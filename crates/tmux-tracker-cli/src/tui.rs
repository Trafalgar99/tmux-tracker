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

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum FocusPane {
    Done,
    Active,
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

fn partition_runs(runs: &[AgentRunView]) -> (Vec<usize>, Vec<usize>) {
    let mut done = Vec::new();
    let mut active = Vec::new();
    for (idx, r) in runs.iter().enumerate() {
        match r.state {
            RunState::Ended => done.push(idx),
            RunState::Running | RunState::Stale => active.push(idx),
        }
    }

    // Sort within each pane so the most recently updated items appear at the top.
    done.sort_by_key(|idx| std::cmp::Reverse(runs[*idx].ended_ts_ms.unwrap_or(runs[*idx].last_seen_ts_ms)));
    active.sort_by_key(|idx| std::cmp::Reverse(runs[*idx].last_seen_ts_ms));

    (done, active)
}

fn selected_run<'a>(
    runs: &'a [AgentRunView],
    indices: &[usize],
    list_state: &ListState,
) -> Option<&'a AgentRunView> {
    let selected_idx = list_state.selected()?;
    let run_idx = *indices.get(selected_idx)?;
    runs.get(run_idx)
}

async fn refresh_runs(
    runs: &mut Vec<AgentRunView>,
    done_indices: &mut Vec<usize>,
    active_indices: &mut Vec<usize>,
    done_state: &mut ListState,
    active_state: &mut ListState,
    focus: &mut FocusPane,
    last_err: &mut Option<String>,
    clear_err_on_success: bool,
) {
    let prev_selected_run_id = match focus {
        FocusPane::Done => selected_run(runs, done_indices, done_state)
            .map(|r| r.run_id.clone()),
        FocusPane::Active => selected_run(runs, active_indices, active_state)
            .map(|r| r.run_id.clone()),
    };
    match ipc_client::query(Query::ListRuns).await {
        Ok(ResponseData::ListRuns { runs: r }) => {
            *runs = r;
            let (done, active) = partition_runs(runs);
            *done_indices = done;
            *active_indices = active;

            // Prefer restoring selection by previously selected run_id.
            if let Some(prev_id) = prev_selected_run_id {
                let mut restored = false;

                if let Some(pos) = done_indices.iter().position(|idx| {
                    runs.get(*idx)
                        .is_some_and(|run| run.run_id == prev_id)
                }) {
                    done_state.select(Some(pos));
                    *focus = FocusPane::Done;
                    restored = true;
                } else if let Some(pos) = active_indices.iter().position(|idx| {
                    runs.get(*idx)
                        .is_some_and(|run| run.run_id == prev_id)
                }) {
                    active_state.select(Some(pos));
                    *focus = FocusPane::Active;
                    restored = true;
                }

                if !restored {
                    // Keep focus unchanged; just clamp selections into valid range.
                    // (Normalization happens below for both panes.)
                }
            } else {
                // No previous selection: keep focus (initially Done) and normalize both.
                // (Normalization happens below for both panes.)
            }

            // Always clamp selections into valid range after refresh.
            normalize_list_selection(done_state, done_indices.len());
            normalize_list_selection(active_state, active_indices.len());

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
    runs: &[AgentRunView],
    indices: &[usize],
    list_state: &mut ListState,
    last_err: &mut Option<String>,
) -> bool {
    let Some(run) = selected_run(runs, indices, list_state) else {
        normalize_list_selection(list_state, indices.len());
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
    runs: &[AgentRunView],
    done_indices: &[usize],
    active_indices: &[usize],
    done_state: &mut ListState,
    active_state: &mut ListState,
    focus: FocusPane,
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
            "tmux-tracker   (q: quit, r: refresh, d: delete, enter: jump, \u{2191}/\u{2193}: move, \u{2190}/\u{2192}: switch pane)"
                .to_string(),
        )
    };
    f.render_widget(header, chunks[0]);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(chunks[1]);

    let to_items = |indices: &[usize]| -> Vec<ListItem> {
        indices
            .iter()
            .filter_map(|idx| runs.get(*idx))
            .map(|r| {
                let state_style = match &r.state {
                    RunState::Running => Style::default().fg(Color::Green),
                    RunState::Ended => Style::default().fg(Color::DarkGray),
                    RunState::Stale => Style::default().fg(Color::Yellow),
                };
                let line = formatters::format_run_line(r);
                ListItem::new(Line::from(vec![Span::styled(line, state_style)]))
            })
            .collect()
    };

    let (done_hl, done_sym, active_hl, active_sym) = match focus {
        FocusPane::Done => (
            Style::default().bg(Color::Blue).fg(Color::White),
            "> ",
            Style::default(),
            "  ",
        ),
        FocusPane::Active => (
            Style::default(),
            "  ",
            Style::default().bg(Color::Blue).fg(Color::White),
            "> ",
        ),
    };

    let done_list = List::new(to_items(done_indices))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("Done ({})", done_indices.len())),
        )
        .highlight_style(done_hl)
        .highlight_symbol(done_sym);
    f.render_stateful_widget(done_list, cols[0], done_state);

    let active_list = List::new(to_items(active_indices))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("Active ({})", active_indices.len())),
        )
        .highlight_style(active_hl)
        .highlight_symbol(active_sym);
    f.render_stateful_widget(active_list, cols[1], active_state);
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
    let mut done_indices: Vec<usize> = Vec::new();
    let mut active_indices: Vec<usize> = Vec::new();
    let mut done_state = ListState::default();
    let mut active_state = ListState::default();
    let mut focus = FocusPane::Done;
    let mut last_err: Option<String> = None;
    let mut jump_target: Option<TmuxRef> = None;

    // Fetch once so the first draw uses the two-column layout; default focus is Done.
    refresh_runs(
        &mut runs,
        &mut done_indices,
        &mut active_indices,
        &mut done_state,
        &mut active_state,
        &mut focus,
        &mut last_err,
        true,
    )
    .await;

    loop {
        terminal.draw(|f| {
            render(
                f,
                &runs,
                &done_indices,
                &active_indices,
                &mut done_state,
                &mut active_state,
                focus,
                &last_err,
            )
        })?;

        let timeout = tick_rate
            .checked_sub(last_tick.elapsed().unwrap_or(Duration::from_secs(0)))
            .unwrap_or(Duration::from_secs(0));

        if event::poll(timeout)? {
            if let CEvent::Key(key) = event::read()? {
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Up | KeyCode::Char('k') => {
                        let (indices, state) = match focus {
                            FocusPane::Done => (&done_indices, &mut done_state),
                            FocusPane::Active => (&active_indices, &mut active_state),
                        };
                        if let Some(i) = state.selected() {
                            let next = i.saturating_sub(1);
                            state.select(Some(next));
                        } else {
                            normalize_list_selection(state, indices.len());
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let (indices, state) = match focus {
                            FocusPane::Done => (&done_indices, &mut done_state),
                            FocusPane::Active => (&active_indices, &mut active_state),
                        };
                        if let Some(i) = state.selected() {
                            let next = (i + 1).min(indices.len().saturating_sub(1));
                            state.select(Some(next));
                        } else {
                            normalize_list_selection(state, indices.len());
                        }
                    }
                    KeyCode::Left => {
                        focus = FocusPane::Done;
                        normalize_list_selection(&mut done_state, done_indices.len());
                    }
                    KeyCode::Right => {
                        focus = FocusPane::Active;
                        normalize_list_selection(&mut active_state, active_indices.len());
                    }
                    KeyCode::Char('r') => {
                        refresh_runs(
                            &mut runs,
                            &mut done_indices,
                            &mut active_indices,
                            &mut done_state,
                            &mut active_state,
                            &mut focus,
                            &mut last_err,
                            true,
                        )
                        .await;
                    }
                    KeyCode::Char('d') => {
                        let (indices, state) = match focus {
                            FocusPane::Done => (&done_indices, &mut done_state),
                            FocusPane::Active => (&active_indices, &mut active_state),
                        };
                        let should_refresh =
                            delete_selected(&runs, indices, state, &mut last_err).await;
                        if should_refresh {
                            refresh_runs(
                                &mut runs,
                                &mut done_indices,
                                &mut active_indices,
                                &mut done_state,
                                &mut active_state,
                                &mut focus,
                                &mut last_err,
                                false,
                            )
                            .await;
                        }
                    }
                    KeyCode::Enter => {
                        let (indices, state) = match focus {
                            FocusPane::Done => (&done_indices, &mut done_state),
                            FocusPane::Active => (&active_indices, &mut active_state),
                        };
                        let Some(run) = selected_run(&runs, indices, state) else {
                            normalize_list_selection(state, indices.len());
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
            refresh_runs(
                &mut runs,
                &mut done_indices,
                &mut active_indices,
                &mut done_state,
                &mut active_state,
                &mut focus,
                &mut last_err,
                true,
            )
            .await;
        }
    }

    disable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, LeaveAlternateScreen)?;
    Ok(jump_target)
}
