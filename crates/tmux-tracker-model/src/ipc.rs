use serde::{Deserialize, Serialize};

use crate::model::{AgentRunView, Event, Stats};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientRequest {
    Event { event: Event },
    Query { query: Query },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum Query {
    Health,
    ListRuns,
    Stats,
    DeleteRun { run_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonResponse {
    Ok { data: ResponseData },
    Err { code: String, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum ResponseData {
    Health { version: u32 },
    ListRuns { runs: Vec<AgentRunView> },
    Stats { stats: Stats },
    DeleteRun { deleted: bool },
}
