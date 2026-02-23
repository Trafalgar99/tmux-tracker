use std::io;
use std::time::{Duration, SystemTime};

use crossterm::event::{self, Event as CEvent, KeyCode};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{ExecutableCommand, execute};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use tmux_tracker_model::ipc::{Query, ResponseData};
use tmux_tracker_model::model::{AgentRunView, RunState, TmuxRef};

use crate::formatters;
use crate::ipc_client;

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

async fn refresh_runs(
    runs: &mut Vec<AgentRunView>,
    list_state: &mut ListState,
    last_err: &mut Option<String>,
    clear_err_on_success: bool,
) {
    match ipc_client::query(Query::ListRuns).await {
        Ok(ResponseData::ListRuns { runs: r }) => {
            *runs = r;
            normalize_list_selection(list_state, runs.len());
            if clear_err_on_success {
                *last_err = None;
            }
        }
        Ok(_) => {
            *last_err = Some("unexpected response".to_string());
        }
        Err(e) => {
            *last_err = Some(e.to_string());
        }
    }
}

async fn delete_selected(
    runs: &Vec<AgentRunView>,
    list_state: &mut ListState,
    last_err: &mut Option<String>,
) -> bool {
    let Some(i) = list_state.selected() else {
        return false;
    };
    let Some(run) = runs.get(i) else {
        normalize_list_selection(list_state, runs.len());
        return false;
    };

    match ipc_client::query(Query::DeleteRun {
        run_id: run.run_id.clone(),
    })
    .await
    {
        Ok(ResponseData::DeleteRun { deleted }) => {
            if !deleted {
                *last_err = Some("record not found".to_string());
            } else {
                *last_err = None;
            }
        }
        Ok(_) => {
            *last_err = Some("unexpected response".to_string());
        }
        Err(e) => {
            *last_err = Some(e.to_string());
        }
    }

    true
}

fn render(
    f: &mut Frame<'_>,
    runs: &Vec<AgentRunView>,
    list_state: &mut ListState,
    last_err: &Option<String>,
) {
    let size = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(size);

    let header = if let Some(err) = last_err {
        Paragraph::new(format!("ERR: {err}   (press q to quit)"))
            .style(Style::default().fg(Color::Red))
    } else {
        Paragraph::new(
            "tmux-tracker   (q: quit, r: refresh, d: delete, enter: jump, \u{2191}/\u{2193}: move)"
                .to_string(),
        )
    };
    f.render_widget(header, chunks[0]);

    let items: Vec<ListItem> = runs
        .iter()
        .map(|r| {
            let state_style = match &r.state {
                RunState::Running => Style::default().fg(Color::Green),
                RunState::Ended => Style::default().fg(Color::DarkGray),
                RunState::Stale => Style::default().fg(Color::Yellow),
            };
            let line = formatters::format_run_line(r);
            ListItem::new(Line::from(vec![Span::styled(line, state_style)]))
        })
        .collect();

    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title("Runs"))
        .highlight_style(Style::default().bg(Color::Blue).fg(Color::White))
        .highlight_symbol("> ");
    f.render_stateful_widget(list, chunks[1], list_state);
}

pub async fn run_tui() -> io::Result<Option<TmuxRef>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let tick_rate = Duration::from_millis(500);
    let mut last_tick = SystemTime::now();
    let mut runs: Vec<AgentRunView> = Vec::new();
    let mut list_state = ListState::default();
    let mut last_err: Option<String> = None;
    let mut jump_target: Option<TmuxRef> = None;

    loop {
        terminal.draw(|f| render(f, &runs, &mut list_state, &last_err))?;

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
                        refresh_runs(&mut runs, &mut list_state, &mut last_err, true).await;
                    }
                    KeyCode::Char('d') => {
                        let should_refresh =
                            delete_selected(&runs, &mut list_state, &mut last_err).await;
                        if should_refresh {
                            refresh_runs(&mut runs, &mut list_state, &mut last_err, false).await;
                        }
                    }
                    KeyCode::Enter => {
                        let Some(i) = list_state.selected() else {
                            last_err = Some("no run selected".to_string());
                            continue;
                        };
                        let Some(run) = runs.get(i) else {
                            normalize_list_selection(&mut list_state, runs.len());
                            last_err = Some("no run selected".to_string());
                            continue;
                        };

                        jump_target = Some(TmuxRef {
                            session: run.session.clone(),
                            window: run.window.clone(),
                            pane: run.pane.clone(),
                        });
                        break;
                    }
                    _ => {}
                }
            }
        }

        if last_tick.elapsed().unwrap_or(Duration::from_secs(0)) >= tick_rate {
            last_tick = SystemTime::now();
            refresh_runs(&mut runs, &mut list_state, &mut last_err, true).await;
        }
    }

    disable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, LeaveAlternateScreen)?;
    Ok(jump_target)
}
