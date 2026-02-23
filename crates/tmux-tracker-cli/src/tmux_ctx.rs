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

pub fn jump_to(target: &TmuxRef) -> io::Result<()> {
    fn run_tmux(args: &[&str]) -> io::Result<()> {
        let out = Command::new("tmux").args(args).output()?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stderr = stderr.trim();
        let cmd = args.join(" ");
        let msg = if stderr.is_empty() {
            format!("tmux command failed: {cmd}")
        } else {
            format!("tmux command failed: {cmd}: {stderr}")
        };
        Err(io::Error::new(io::ErrorKind::Other, msg))
    }

    let window_target = format!("{}:{}", target.session, target.window);
    let pane_target = format!("{}:{}.{}", target.session, target.window, target.pane);

    // `select-pane` only changes the active pane inside a window; it does not necessarily bring
    // the client to the target window/session. Explicitly switch client + select window first.
    run_tmux(&["switch-client", "-t", &target.session])?;
    run_tmux(&["select-window", "-t", &window_target])?;
    run_tmux(&["select-pane", "-t", &pane_target])?;
    Ok(())
}
