use serde::{Deserialize, Serialize};

use crate::ipc::PROTOCOL_VERSION;
use crate::sanitize::{sanitize_text, truncate};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaneKey {
    pub session: String,
    pub window: String,
    pub pane: String,
}

impl PaneKey {
    pub fn display_key(&self) -> String {
        format!("{}:{}:{}", self.session, self.window, self.pane)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub version: u32,
    pub event_type: EventType,
    pub ts_ms: i64,
    pub tmux: TmuxRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<EndInfo>,
}

impl Event {
    pub fn new(event_type: EventType, ts_ms: i64, tmux: TmuxRef) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            event_type,
            ts_ms,
            tmux,
            run_id: None,
            context: None,
            end: None,
        }
    }

    pub fn pane_key(&self) -> PaneKey {
        PaneKey {
            session: self.tmux.session.clone(),
            window: self.tmux.window.clone(),
            pane: self.tmux.pane.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    Start,
    End,
    Heartbeat,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxRef {
    pub session: String,
    pub window: String,
    pub pane: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Context {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Ended,
    Stale,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRun {
    pub run_id: String,
    pub pane: PaneKey,
    pub state: RunState,
    pub first_seen_ts_ms: i64,
    pub last_seen_ts_ms: i64,
    pub ended_ts_ms: Option<i64>,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
    pub display: DisplayInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub repo: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRunView {
    pub run_id: String,
    pub state: RunState,
    pub session: String,
    pub window: String,
    pub pane: String,
    pub first_seen_ts_ms: i64,
    pub last_seen_ts_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ts_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl AgentRunView {
    pub fn from_run(run: &AgentRun) -> Self {
        let title = run.display.title.as_deref().map(sanitize_text);
        let cwd = run.display.cwd.as_deref().map(sanitize_text);
        let repo = run.display.repo.as_deref().map(sanitize_text);
        let agent = run.display.agent.as_deref().map(sanitize_text);

        Self {
            run_id: run.run_id.clone(),
            state: run.state.clone(),
            session: run.pane.session.clone(),
            window: run.pane.window.clone(),
            pane: run.pane.pane.clone(),
            first_seen_ts_ms: run.first_seen_ts_ms,
            last_seen_ts_ms: run.last_seen_ts_ms,
            ended_ts_ms: run.ended_ts_ms,
            exit_code: run.exit_code,
            reason: run
                .reason
                .clone()
                .map(|s| truncate(&sanitize_text(&s), 256)),
            title: title.map(|s| truncate(&s, 80)),
            cwd: cwd.map(|s| truncate(&s, 80)),
            repo: repo.map(|s| truncate(&s, 80)),
            agent: agent.map(|s| truncate(&s, 40)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Stats {
    pub running: usize,
    pub ended: usize,
    pub stale: usize,
    pub total: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_serde_roundtrip() {
        let e = Event {
            version: 1,
            event_type: EventType::Start,
            ts_ms: 123,
            tmux: TmuxRef {
                session: "s".to_string(),
                window: "1".to_string(),
                pane: "0".to_string(),
            },
            run_id: None,
            context: Some(Context {
                title: Some("t".to_string()),
                cwd: Some("/tmp".to_string()),
                repo: None,
                agent: None,
                pid: Some(42),
            }),
            end: None,
        };

        let s = serde_json::to_string(&e).unwrap();
        let e2: Event = serde_json::from_str(&s).unwrap();
        assert_eq!(e2.tmux.session, "s");
        assert!(matches!(e2.event_type, EventType::Start));
    }
}
