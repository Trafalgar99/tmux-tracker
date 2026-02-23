use std::io;

use tmux_tracker_model::ipc::{Query, ResponseData};
use tmux_tracker_model::model::{Context, EndInfo, Event, EventType};

use crate::{formatters, ipc_client, launchd, tmux_ctx, tui};

pub async fn run(cli: crate::Cli) -> io::Result<()> {
    match cli.cmd {
        crate::Cmd::Hook { cmd } => match cmd {
            crate::HookCmd::Start {
                ts_ms,
                title,
                cwd,
                repo,
                agent,
                pid,
                run_id,
            } => handle_hook_start(ts_ms, title, cwd, repo, agent, pid, run_id).await?,
            crate::HookCmd::End {
                ts_ms,
                exit_code,
                reason,
                run_id,
            } => handle_hook_end(ts_ms, exit_code, reason, run_id).await?,
        },
        crate::Cmd::Health => handle_health().await?,
        crate::Cmd::List => handle_list().await?,
        crate::Cmd::Status { compact } => handle_status(compact).await?,
        crate::Cmd::Tui => handle_tui().await?,
        crate::Cmd::Launchd { cmd } => match cmd {
            crate::LaunchdCmd::PrintPlist { daemon_path } => {
                handle_launchd_print_plist(&daemon_path)
            }
        },
    }

    Ok(())
}

fn default_cwd(cwd: Option<String>) -> Option<String> {
    cwd.or_else(|| {
        std::env::current_dir()
            .ok()
            .map(|p| p.display().to_string())
    })
}

async fn handle_hook_start(
    ts_ms: Option<i64>,
    title: Option<String>,
    cwd: Option<String>,
    repo: Option<String>,
    agent: Option<String>,
    pid: Option<u32>,
    run_id: Option<String>,
) -> io::Result<()> {
    let tmux = tmux_ctx::tmux_ref()?;
    let ts_ms = ts_ms.unwrap_or_else(crate::now_ms);
    let mut event = Event::new(EventType::Start, ts_ms, tmux);
    event.run_id = run_id;
    event.context = Some(Context {
        title,
        cwd: default_cwd(cwd),
        repo,
        agent,
        pid,
    });
    ipc_client::send_event(event).await?;
    println!("OK");
    Ok(())
}

async fn handle_hook_end(
    ts_ms: Option<i64>,
    exit_code: Option<i32>,
    reason: Option<String>,
    run_id: Option<String>,
) -> io::Result<()> {
    let tmux = tmux_ctx::tmux_ref()?;
    let ts_ms = ts_ms.unwrap_or_else(crate::now_ms);
    let mut event = Event::new(EventType::End, ts_ms, tmux);
    event.run_id = run_id;
    event.end = Some(EndInfo { exit_code, reason });
    ipc_client::send_event(event).await?;
    println!("OK");
    Ok(())
}

async fn handle_health() -> io::Result<()> {
    let resp = ipc_client::query(Query::Health).await?;
    match resp {
        ResponseData::Health { version } => println!("OK version={version}"),
        _ => println!("ERR unexpected_response"),
    }
    Ok(())
}

async fn handle_list() -> io::Result<()> {
    let resp = ipc_client::query(Query::ListRuns).await?;
    match resp {
        ResponseData::ListRuns { runs } => {
            if runs.is_empty() {
                println!("(empty)");
                return Ok(());
            }
            for r in runs {
                println!("{}", formatters::format_run_line(&r));
            }
        }
        _ => println!("ERR unexpected_response"),
    }
    Ok(())
}

async fn handle_status(compact: bool) -> io::Result<()> {
    let resp = ipc_client::query(Query::Stats).await?;
    match resp {
        ResponseData::Stats { stats } => {
            if compact {
                print!("CC:{}", stats.running);
            } else {
                println!(
                    "running={} ended={} stale={} total={}",
                    stats.running, stats.ended, stats.stale, stats.total
                );
            }
        }
        _ => println!("ERR unexpected_response"),
    }
    Ok(())
}

async fn handle_tui() -> io::Result<()> {
    let jump = tui::run_tui().await?;
    if let Some(target) = jump {
        tmux_ctx::jump_to(&target)?;
    }
    Ok(())
}

fn handle_launchd_print_plist(daemon_path: &str) {
    launchd::print_launchd_plist(daemon_path);
}
