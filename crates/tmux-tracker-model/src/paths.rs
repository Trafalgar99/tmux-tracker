use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SocketPaths {
    pub dir: PathBuf,
    pub socket: PathBuf,
}

#[derive(Debug, Clone)]
pub struct StatePaths {
    pub dir: PathBuf,
    pub file: PathBuf,
}

pub fn default_socket_paths() -> SocketPaths {
    let uid = unsafe { libc::geteuid() };

    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let dir = PathBuf::from(dir).join("tmux-tracker");
        return SocketPaths {
            socket: dir.join("tmux-tracker.sock"),
            dir,
        };
    }

    if let Ok(tmp) = std::env::var("TMPDIR") {
        let dir = PathBuf::from(tmp).join(format!("tmux-tracker-{uid}"));
        return SocketPaths {
            socket: dir.join("tmux-tracker.sock"),
            dir,
        };
    }

    let dir = Path::new("/tmp").join(format!("tmux-tracker-{uid}"));
    SocketPaths {
        socket: dir.join("tmux-tracker.sock"),
        dir,
    }
}

pub fn default_state_paths() -> StatePaths {
    if let Ok(dir) = std::env::var("XDG_STATE_HOME") {
        let dir = PathBuf::from(dir).join("tmux-tracker");
        return StatePaths {
            file: dir.join("state.json"),
            dir,
        };
    }

    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        let dir = if cfg!(target_os = "macos") {
            home.join("Library")
                .join("Application Support")
                .join("tmux-tracker")
        } else {
            home.join(".local").join("state").join("tmux-tracker")
        };
        return StatePaths {
            file: dir.join("state.json"),
            dir,
        };
    }

    // Last-resort fallback (may be non-persistent if runtime dir is under /tmp).
    let sock = default_socket_paths();
    let dir = sock.dir;
    StatePaths {
        file: dir.join("state.json"),
        dir,
    }
}
