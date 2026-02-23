use std::io;
use std::process::Command;

use tmux_tracker_model::model::TmuxRef;

pub fn tmux_ref() -> io::Result<TmuxRef> {
    let pane = std::env::var("TMUX_PANE").ok();

    let mut cmd = Command::new("tmux");
    cmd.arg("display-message").arg("-p");
    if let Some(pane) = pane.as_deref() {
        cmd.arg("-t").arg(pane);
    }
    cmd.arg("#{session_name}\t#{window_index}\t#{pane_index}");

    let out = cmd.output()?;
    if !out.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "failed to query tmux context",
        ));
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<_> = s.trim().split('\t').collect();
    if parts.len() != 3 {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "unexpected tmux output",
        ));
    }
    Ok(TmuxRef {
        session: parts[0].to_string(),
        window: parts[1].to_string(),
        pane: parts[2].to_string(),
    })
}
