use std::io;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use crossterm::event::{self, Event as CEvent, KeyCode};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, ExecutableCommand};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use tmux_tracker_model::ipc::{ClientRequest, DaemonResponse, Query, ResponseData};
use tmux_tracker_model::model::{Context, EndInfo, Event, EventType, RunState, TmuxRef};
use tmux_tracker_model::paths::default_socket_paths;

#[derive(Debug, Parser)]
#[command(name = "tmux-tracker", version, about = "Track claude-code runs in tmux.")]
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
    Heartbeat {
        #[arg(long)]
        ts_ms: Option<i64>,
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
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Hook { cmd } => match cmd {
            HookCmd::Start {
                ts_ms,
                title,
                cwd,
                repo,
                agent,
                pid,
                run_id,
            } => {
                let tmux = tmux_ref()?;
                let ts_ms = ts_ms.unwrap_or_else(now_ms);
                let mut event = Event::new(EventType::Start, ts_ms, tmux);
                event.run_id = run_id;
                event.context = Some(Context {
                    title,
                    cwd: cwd.or_else(|| std::env::current_dir().ok().map(|p| p.display().to_string())),
                    repo,
                    agent,
                    pid,
                });
                send_event(event).await?;
                println!("OK");
            }
            HookCmd::End {
                ts_ms,
                exit_code,
                reason,
                run_id,
            } => {
                let tmux = tmux_ref()?;
                let ts_ms = ts_ms.unwrap_or_else(now_ms);
                let mut event = Event::new(EventType::End, ts_ms, tmux);
                event.run_id = run_id;
                event.end = Some(EndInfo { exit_code, reason });
                send_event(event).await?;
                println!("OK");
            }
            HookCmd::Heartbeat { ts_ms, run_id } => {
                let tmux = tmux_ref()?;
                let ts_ms = ts_ms.unwrap_or_else(now_ms);
                let mut event = Event::new(EventType::Heartbeat, ts_ms, tmux);
                event.run_id = run_id;
                send_event(event).await?;
                println!("OK");
            }
        },
        Cmd::Health => {
            let resp = query(Query::Health).await?;
            match resp {
                ResponseData::Health { version } => println!("OK version={version}"),
                _ => println!("ERR unexpected_response"),
            }
        }
        Cmd::List => {
            let resp = query(Query::ListRuns).await?;
            match resp {
                ResponseData::ListRuns { runs } => {
                    if runs.is_empty() {
                        println!("(empty)");
                        return Ok(());
                    }
                    for r in runs {
                        let state = match r.state {
                            RunState::Running => "RUNNING",
                            RunState::Ended => "ENDED",
                            RunState::Stale => "STALE",
                        };
                        let title = r.title.unwrap_or_else(|| "-".to_string());
                        println!("[{}/{}:{}] {state} {title}", r.session, r.window, r.pane);
                    }
                }
                _ => println!("ERR unexpected_response"),
            }
        }
        Cmd::Status { compact } => {
            let resp = query(Query::Stats).await?;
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
        }
        Cmd::Tui => {
            run_tui().await?;
        }
        Cmd::Launchd { cmd } => match cmd {
            LaunchdCmd::PrintPlist { daemon_path } => {
                print_launchd_plist(&daemon_path);
            }
        },
    }

    Ok(())
}

fn now_ms() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0));
    dur.as_millis() as i64
}

fn tmux_ref() -> io::Result<TmuxRef> {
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

async fn send_event(event: Event) -> io::Result<()> {
    let req = ClientRequest::Event { event };
    let _ = send_request(req).await?;
    Ok(())
}

async fn query(query: Query) -> io::Result<ResponseData> {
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

    let mut s = serde_json::to_string(&req)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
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
    let resp: DaemonResponse = serde_json::from_str(&line)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    Ok(resp)
}

fn print_launchd_plist(daemon_path: &str) {
    let label = "com.tmux-tracker.daemon";
    let plist = format!(
        r#"<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{daemon_path}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
</dict>
</plist>
"#
    );
    print!("{plist}");
}

fn normalize_list_selection(state: &mut ListState, len: usize) {
    if len == 0 {
        state.select(None);
        return;
    }
    match state.selected() {
        None => state.select(Some(0)),
        Some(i) if i >= len => state.select(Some(len - 1)),
        Some(_) => {}
    }
}

async fn run_tui() -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let tick_rate = Duration::from_millis(500);
    let mut last_tick = SystemTime::now();
    let mut runs: Vec<tmux_tracker_model::model::AgentRunView> = Vec::new();
    let mut list_state = ListState::default();
    let mut last_err: Option<String> = None;

    loop {
        terminal.draw(|f| {
            let size = f.area();
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(0)])
                .split(size);

            let header = if let Some(err) = &last_err {
                Paragraph::new(format!("ERR: {err}   (press q to quit)"))
                    .style(Style::default().fg(Color::Red))
            } else {
                Paragraph::new("tmux-tracker   (q: quit, r: refresh, d: delete, \u{2191}/\u{2193}: move)".to_string())
            };
            f.render_widget(header, chunks[0]);

            let items: Vec<ListItem> = runs
                .iter()
                .map(|r| {
                    let state_style = match r.state {
                        RunState::Running => Style::default().fg(Color::Green),
                        RunState::Ended => Style::default().fg(Color::DarkGray),
                        RunState::Stale => Style::default().fg(Color::Yellow),
                    };
                    let state = match r.state {
                        RunState::Running => "RUNNING",
                        RunState::Ended => "ENDED",
                        RunState::Stale => "STALE",
                    };
                    let title = r.title.clone().unwrap_or_else(|| "-".to_string());
                    let line = format!("[{}/{}:{}] {state} {title}", r.session, r.window, r.pane);
                    ListItem::new(Line::from(vec![Span::styled(line, state_style)]))
                })
                .collect();

            let list = List::new(items)
                .block(Block::default().borders(Borders::ALL).title("Runs"))
                .highlight_style(Style::default().bg(Color::Blue).fg(Color::White))
                .highlight_symbol("> ");
            f.render_stateful_widget(list, chunks[1], &mut list_state);
        })?;

        let timeout = tick_rate
            .checked_sub(last_tick.elapsed().unwrap_or(Duration::from_secs(0)))
            .unwrap_or(Duration::from_secs(0));

        if event::poll(timeout)? {
            if let CEvent::Key(key) = event::read()? {
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Up | KeyCode::Char('k') => {
                        if let Some(i) = list_state.selected() {
                            let next = i.saturating_sub(1);
                            list_state.select(Some(next));
                        } else {
                            normalize_list_selection(&mut list_state, runs.len());
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(i) = list_state.selected() {
                            let next = (i + 1).min(runs.len().saturating_sub(1));
                            list_state.select(Some(next));
                        } else {
                            normalize_list_selection(&mut list_state, runs.len());
                        }
                    }
                    KeyCode::Char('r') => {
                        match query(Query::ListRuns).await {
                            Ok(ResponseData::ListRuns { runs: r }) => {
                                runs = r;
                                normalize_list_selection(&mut list_state, runs.len());
                                last_err = None;
                            }
                            Ok(_) => {
                                last_err = Some("unexpected response".to_string());
                            }
                            Err(e) => {
                                last_err = Some(e.to_string());
                            }
                        }
                    }
                    KeyCode::Char('d') => {
                        let Some(i) = list_state.selected() else {
                            continue;
                        };
                        let Some(run) = runs.get(i) else {
                            normalize_list_selection(&mut list_state, runs.len());
                            continue;
                        };

                        match query(Query::DeleteRun {
                            run_id: run.run_id.clone(),
                        })
                        .await
                        {
                            Ok(ResponseData::DeleteRun { deleted }) => {
                                if !deleted {
                                    last_err = Some("record not found".to_string());
                                } else {
                                    last_err = None;
                                }
                            }
                            Ok(_) => {
                                last_err = Some("unexpected response".to_string());
                            }
                            Err(e) => {
                                last_err = Some(e.to_string());
                            }
                        }

                        match query(Query::ListRuns).await {
                            Ok(ResponseData::ListRuns { runs: r }) => {
                                runs = r;
                                normalize_list_selection(&mut list_state, runs.len());
                            }
                            Ok(_) => {
                                last_err = Some("unexpected response".to_string());
                            }
                            Err(e) => {
                                last_err = Some(e.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if last_tick.elapsed().unwrap_or(Duration::from_secs(0)) >= tick_rate {
            last_tick = SystemTime::now();
            match query(Query::ListRuns).await {
                Ok(ResponseData::ListRuns { runs: r }) => {
                    runs = r;
                    normalize_list_selection(&mut list_state, runs.len());
                    last_err = None;
                }
                Ok(_) => {
                    last_err = Some("unexpected response".to_string());
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
        }
    }

    disable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, LeaveAlternateScreen)?;
    Ok(())
}
