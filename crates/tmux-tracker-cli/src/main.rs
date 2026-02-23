use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};

mod dispatch;
mod formatters;
mod ipc_client;
mod launchd;
mod tmux_ctx;
mod tui;

#[derive(Debug, Parser)]
#[command(
    name = "tmux-tracker",
    version,
    about = "Track claude-code runs in tmux."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    Hook {
        #[command(subcommand)]
        cmd: HookCmd,
    },
    Health,
    List,
    Status {
        #[arg(long)]
        compact: bool,
    },
    Tui,
    Launchd {
        #[command(subcommand)]
        cmd: LaunchdCmd,
    },
}

#[derive(Debug, Subcommand)]
enum HookCmd {
    Start {
        #[arg(long)]
        ts_ms: Option<i64>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        run_id: Option<String>,
    },
    End {
        #[arg(long)]
        ts_ms: Option<i64>,
        #[arg(long)]
        exit_code: Option<i32>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        run_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum LaunchdCmd {
    PrintPlist {
        #[arg(long, default_value = "tmux-tracker-daemon")]
        daemon_path: String,
    },
}

#[tokio::main]
async fn main() -> io::Result<()> {
    dispatch::run(Cli::parse()).await
}

pub(crate) fn now_ms() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0));
    dur.as_millis() as i64
}
