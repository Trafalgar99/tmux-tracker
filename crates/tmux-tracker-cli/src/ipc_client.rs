use std::io;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use tmux_tracker_model::ipc::{ClientRequest, DaemonResponse, Query, ResponseData};
use tmux_tracker_model::model::Event;
use tmux_tracker_model::paths::default_socket_paths;

pub async fn send_event(event: Event) -> io::Result<()> {
    let req = ClientRequest::Event { event };
    let _ = send_request(req).await?;
    Ok(())
}

pub async fn query(query: Query) -> io::Result<ResponseData> {
    let req = ClientRequest::Query { query };
    let resp = send_request(req).await?;
    match resp {
        DaemonResponse::Ok { data } => Ok(data),
        DaemonResponse::Err { code, message } => Err(io::Error::new(
            io::ErrorKind::Other,
            format!("daemon error: {code}: {message}"),
        )),
    }
}

async fn send_request(req: ClientRequest) -> io::Result<DaemonResponse> {
    let paths = default_socket_paths();
    let stream = UnixStream::connect(&paths.socket).await.map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "daemon is not running (cannot connect to socket)",
        )
    })?;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let mut s = serde_json::to_string(&req).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    s.push('\n');
    write_half.write_all(s.as_bytes()).await?;
    write_half.flush().await?;

    let mut line = String::new();
    reader.read_line(&mut line).await?;
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "daemon closed connection",
        ));
    }
    let resp: DaemonResponse =
        serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    Ok(resp)
}
