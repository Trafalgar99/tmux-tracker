use tmux_tracker_model::model::{AgentRunView, RunState};

pub fn state_label(state: &RunState) -> &'static str {
    match state {
        RunState::Running => "RUNNING",
        RunState::Ended => "ENDED",
        RunState::Stale => "STALE",
    }
}

pub fn format_run_line(r: &AgentRunView) -> String {
    let title = r.title.clone().unwrap_or_else(|| "-".to_string());
    format!(
        "[{}/{}:{}] {} {title}",
        r.session,
        r.window,
        r.pane,
        state_label(&r.state)
    )
}
