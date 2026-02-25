use std::collections::HashMap;
use std::fs;
use std::fs::OpenOptions;
use std::io;
use std::io::Write as _;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;

use tmux_tracker_model::ipc::{
    ClientRequest, DaemonResponse, PROTOCOL_VERSION, Query, ResponseData,
};
use tmux_tracker_model::model::{
    AgentRun, AgentRunView, Context, Event, EventType, PaneKey, RunState,
};
use tmux_tracker_model::paths::{default_socket_paths, default_state_paths};
use tmux_tracker_model::sanitize::{sanitize_text, truncate};

const RUNNING_TTL: Duration = Duration::from_secs(30 * 60);
const ENDED_RETENTION: Duration = Duration::from_secs(5 * 60 * 60);
const STALE_RETENTION: Duration = Duration::from_secs(5 * 60 * 60);

#[derive(Debug, Clone, Copy)]
enum NotifyTarget {
    AllClients,
    Pane,
}

#[derive(Debug, Clone)]
struct NotifyConfig {
    on_end: bool,
    duration_ms: u64,
    tmux_bin: String,
    target: NotifyTarget,
}

impl NotifyConfig {
    fn from_env() -> Self {
        let on_end = env_bool("TMUX_TRACKER_NOTIFY_ON_END").unwrap_or(false);
        let duration_ms = env_u64("TMUX_TRACKER_NOTIFY_DURATION_MS").unwrap_or(3000);
        let tmux_bin = std::env::var("TMUX_TRACKER_TMUX_BIN").unwrap_or_else(|_| "tmux".into());
        let target = match std::env::var("TMUX_TRACKER_NOTIFY_TARGET")
            .ok()
            .as_deref()
        {
            Some("pane") => NotifyTarget::Pane,
            Some("all_clients") | None => NotifyTarget::AllClients,
            Some(_) => NotifyTarget::AllClients,
        };

        Self {
            on_end,
            duration_ms,
            tmux_bin,
            target,
        }
    }
}

#[derive(Debug, Clone)]
struct Notification {
    pane: PaneKey,
    message: String,
}

fn env_bool(name: &str) -> Option<bool> {
    let v = std::env::var(name).ok()?;
    let v = v.trim().to_ascii_lowercase();
    match v.as_str() {
        "1" | "true" | "yes" | "y" | "on" => Some(true),
        "0" | "false" | "no" | "n" | "off" => Some(false),
        _ => None,
    }
}

fn env_u64(name: &str) -> Option<u64> {
    let v = std::env::var(name).ok()?;
    v.trim().parse::<u64>().ok()
}

fn tmux_target(pane: &PaneKey) -> String {
    format!("{}:{}.{}", pane.session, pane.window, pane.pane)
}

fn build_ended_message(run: &AgentRun) -> String {
    let pane = run.pane.display_key();
    let mut parts: Vec<String> = vec![format!("tmux-tracker: ENDED [{pane}]")];

    if let Some(title) = run.display.title.as_deref() {
        let title = truncate(&sanitize_text(title), 80);
        if !title.is_empty() {
            parts.push(format!("title=\"{title}\""));
        }
    }

    if let Some(agent) = run.display.agent.as_deref() {
        let agent = truncate(&sanitize_text(agent), 40);
        if !agent.is_empty() {
            parts.push(format!("agent={agent}"));
        }
    }

    if let Some(exit) = run.exit_code {
        parts.push(format!("exit={exit}"));
    }

    if let Some(reason) = run.reason.as_deref() {
        let reason = truncate(&sanitize_text(reason), 120);
        if !reason.is_empty() {
            parts.push(format!("reason=\"{reason}\""));
        }
    }

    parts.join(" ")
}

fn tmux_list_clients(tmux_bin: &str) -> io::Result<Vec<String>> {
    let out = Command::new(tmux_bin)
        .args(["list-clients", "-F", "#{client_name}"])
        .output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("tmux list-clients failed: {}", stderr.trim()),
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(stdout
        .lines()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect())
}

fn tmux_display_message_client(
    tmux_bin: &str,
    client: &str,
    duration_ms: u64,
    msg: &str,
) -> io::Result<()> {
    let out = Command::new(tmux_bin)
        .args([
            "display-message",
            "-d",
            &duration_ms.to_string(),
            "-c",
            client,
            msg,
        ])
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::new(
        io::ErrorKind::Other,
        format!("tmux display-message failed: {}", stderr.trim()),
    ))
}

fn tmux_display_message_pane(
    tmux_bin: &str,
    target_pane: &PaneKey,
    duration_ms: u64,
    msg: &str,
) -> io::Result<()> {
    let target = tmux_target(target_pane);
    let out = Command::new(tmux_bin)
        .args([
            "display-message",
            "-d",
            &duration_ms.to_string(),
            "-t",
            &target,
            msg,
        ])
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::new(
        io::ErrorKind::Other,
        format!("tmux display-message failed: {}", stderr.trim()),
    ))
}

async fn notify_tmux(cfg: Arc<NotifyConfig>, n: Notification) {
    if !cfg.on_end {
        return;
    }

    let tmux_bin = cfg.tmux_bin.clone();
    let duration_ms = cfg.duration_ms;
    let target = cfg.target;
    let pane = n.pane;
    let msg = n.message;

    let pane_for_blocking = pane.clone();
    let msg_for_blocking = msg.clone();

    let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        match target {
            NotifyTarget::AllClients => {
                let clients = tmux_list_clients(&tmux_bin).map_err(|e| e.to_string())?;
                if clients.is_empty() {
                    return Err("tmux list-clients returned empty".to_string());
                }

                let mut first_err: Option<String> = None;
                for c in clients {
                    if let Err(e) = tmux_display_message_client(
                        &tmux_bin,
                        &c,
                        duration_ms,
                        &msg_for_blocking,
                    ) {
                        if first_err.is_none() {
                            first_err = Some(e.to_string());
                        }
                    }
                }

                if let Some(err) = first_err {
                    return Err(err);
                }
                Ok(())
            }
            NotifyTarget::Pane => {
                tmux_display_message_pane(
                    &tmux_bin,
                    &pane_for_blocking,
                    duration_ms,
                    &msg_for_blocking,
                )
                .map_err(|e| e.to_string())
            }
        }
    })
    .await;

    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            // Best-effort: fall back to pane-targeted display.
            eprintln!("tmux notification failed ({e}); falling back to pane target");
            let tmux_bin = cfg.tmux_bin.clone();
            let duration_ms = cfg.duration_ms;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = tmux_display_message_pane(&tmux_bin, &pane, duration_ms, &msg);
            })
            .await;
        }
        Err(e) => eprintln!("tmux notification task error: {e}"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedStateV1 {
    schema_version: u32,
    saved_at_ms: i64,
    protocol_version: u32,
    runs: Vec<AgentRun>,
}

#[derive(Debug, Default)]
struct State {
    runs_by_pane: HashMap<PaneKey, AgentRun>,
    last_persist_ms: i64,
}

impl State {
    fn apply_event(&mut self, event: Event) -> Result<(), String> {
        if event.version != PROTOCOL_VERSION {
            return Err("protocol version mismatch".to_string());
        }
        self.gc(now_ms());
        match event.event_type {
            EventType::Start => self.apply_start(event),
            EventType::End => self.apply_end(event),
            _ => Ok(()),
        }
    }

    fn apply_start(&mut self, event: Event) -> Result<(), String> {
        let pane = event.pane_key();
        let now = event.ts_ms;

        if let Some(existing) = self.runs_by_pane.get_mut(&pane) {
            if matches!(existing.state, RunState::Running) {
                existing.state = RunState::Ended;
                existing.ended_ts_ms = Some(now);
                existing.reason = Some("superseded".to_string());
            }
        }

        let run_id = event
            .run_id
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        let display = display_from_context(event.context.as_ref());

        let run = AgentRun {
            run_id,
            pane,
            state: RunState::Running,
            first_seen_ts_ms: now,
            last_seen_ts_ms: now,
            ended_ts_ms: None,
            exit_code: None,
            reason: None,
            display,
        };
        self.runs_by_pane.insert(run.pane.clone(), run);
        Ok(())
    }

    fn apply_end(&mut self, event: Event) -> Result<(), String> {
        let pane = event.pane_key();
        let Some(run) = self.runs_by_pane.get_mut(&pane) else {
            return Err("no active run for pane".to_string());
        };

        if let Some(run_id) = event.run_id.as_deref() {
            if run.run_id != run_id {
                return Err("run_id mismatch".to_string());
            }
        }

        run.state = RunState::Ended;
        run.last_seen_ts_ms = event.ts_ms;
        run.ended_ts_ms = Some(event.ts_ms);
        if let Some(end) = event.end {
            run.exit_code = end.exit_code;
            run.reason = end.reason;
        }
        Ok(())
    }

    fn list_runs(&mut self) -> Vec<AgentRunView> {
        self.gc(now_ms());
        let mut runs: Vec<_> = self
            .runs_by_pane
            .values()
            .map(AgentRunView::from_run)
            .collect();
        runs.sort_by(|a, b| {
            (&a.session, &a.window, &a.pane, &a.last_seen_ts_ms).cmp(&(
                &b.session,
                &b.window,
                &b.pane,
                &b.last_seen_ts_ms,
            ))
        });
        runs
    }

    fn stats(&mut self) -> tmux_tracker_model::model::Stats {
        self.gc(now_ms());
        let mut stats = tmux_tracker_model::model::Stats::default();
        for run in self.runs_by_pane.values() {
            stats.total += 1;
            match run.state {
                RunState::Running => stats.running += 1,
                RunState::Ended => stats.ended += 1,
                RunState::Stale => stats.stale += 1,
            }
        }
        stats
    }

    fn gc(&mut self, now_ms: i64) {
        let running_ttl_ms = RUNNING_TTL.as_millis() as i64;
        let ended_retention_ms = ENDED_RETENTION.as_millis() as i64;
        let stale_retention_ms = STALE_RETENTION.as_millis() as i64;
        let stale_keep_ms = running_ttl_ms + stale_retention_ms;

        self.runs_by_pane.retain(|_, run| {
            match run.state {
                RunState::Running => {
                    if now_ms - run.last_seen_ts_ms > running_ttl_ms {
                        // Mark stale but keep.
                        return true;
                    }
                    true
                }
                RunState::Ended => {
                    let Some(ended) = run.ended_ts_ms else {
                        return false;
                    };
                    now_ms - ended <= ended_retention_ms
                }
                RunState::Stale => now_ms - run.last_seen_ts_ms <= stale_keep_ms,
            }
        });

        // Second pass: update staleness state.
        for run in self.runs_by_pane.values_mut() {
            if matches!(run.state, RunState::Running)
                && now_ms - run.last_seen_ts_ms > running_ttl_ms
            {
                run.state = RunState::Stale;
            }
        }
    }

    fn delete_run_by_id(&mut self, run_id: &str) -> bool {
        self.gc(now_ms());
        let key = self
            .runs_by_pane
            .iter()
            .find(|(_, run)| run.run_id == run_id)
            .map(|(k, _)| k.clone());
        let Some(key) = key else {
            return false;
        };
        self.runs_by_pane.remove(&key).is_some()
    }

    fn snapshot(&self, saved_at_ms: i64) -> PersistedStateV1 {
        PersistedStateV1 {
            schema_version: 1,
            saved_at_ms,
            protocol_version: PROTOCOL_VERSION,
            runs: self.runs_by_pane.values().cloned().collect(),
        }
    }
}

fn display_from_context(ctx: Option<&Context>) -> tmux_tracker_model::model::DisplayInfo {
    let mut display = tmux_tracker_model::model::DisplayInfo::default();
    if let Some(ctx) = ctx {
        display.title = ctx.title.clone();
        display.cwd = ctx.cwd.clone();
        display.repo = ctx.repo.clone();
        display.agent = ctx.agent.clone();
    }
    display
}

fn now_ms() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0));
    dur.as_millis() as i64
}

fn prepare_state_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn load_state_from_disk(path: &Path) -> io::Result<State> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::default()),
        Err(e) => return Err(e),
    };

    let snapshot: PersistedStateV1 = match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load state file: {e}");
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                let corrupt = path.with_file_name(format!("{name}.corrupt.{}", now_ms()));
                let _ = fs::rename(path, corrupt);
            }
            return Ok(State::default());
        }
    };

    if snapshot.schema_version != 1 {
        eprintln!(
            "unsupported state schema version: {}",
            snapshot.schema_version
        );
        return Ok(State::default());
    }

    let mut st = State::default();
    for run in snapshot.runs {
        st.runs_by_pane.insert(run.pane.clone(), run);
    }
    Ok(st)
}

fn persist_state_atomic(path: &Path, snapshot: &PersistedStateV1) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "state path has no parent"))?;
    prepare_state_dir(parent)?;

    let bytes =
        serde_json::to_vec(snapshot).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;

    let pid = unsafe { libc::getpid() };
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("state.json");
    let tmp_path = path.with_file_name(format!("{file_name}.tmp.{pid}"));

    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
        f.write_all(&bytes)?;
        f.flush()?;
        let _ = f.sync_all();
    }

    fs::rename(&tmp_path, path)?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let socket_paths = default_socket_paths();
    let state_paths = default_state_paths();
    let notify_cfg = Arc::new(NotifyConfig::from_env());

    prepare_socket_dir(&socket_paths.dir)?;
    prepare_state_dir(&state_paths.dir)?;
    maybe_cleanup_stale_socket(&socket_paths.socket).await?;

    let listener = UnixListener::bind(&socket_paths.socket)?;
    fs::set_permissions(&socket_paths.socket, fs::Permissions::from_mode(0o600))?;

    let mut initial_state = match load_state_from_disk(&state_paths.file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to read state file: {e}");
            State::default()
        }
    };
    initial_state.gc(now_ms());

    let state = Arc::new(Mutex::new(initial_state));
    let state_file = Arc::new(state_paths.file);

    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        let state_file = Arc::clone(&state_file);
        let notify_cfg = Arc::clone(&notify_cfg);
        tokio::spawn(async move {
            if let Err(err) = handle_client(stream, state, state_file, notify_cfg).await {
                eprintln!("client error: {err}");
            }
        });
    }
}

fn prepare_socket_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

async fn maybe_cleanup_stale_socket(sock: &Path) -> io::Result<()> {
    if !sock.exists() {
        return Ok(());
    }

    match UnixStream::connect(sock).await {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "daemon appears to be already running",
            ));
        }
        Err(_) => {
            // Not reachable. Validate before removing.
        }
    }

    let meta = fs::symlink_metadata(sock)?;
    if !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "existing socket path is not a socket",
        ));
    }

    let uid = unsafe { libc::geteuid() } as u32;
    if meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "existing socket is not owned by current user",
        ));
    }

    fs::remove_file(sock)?;
    Ok(())
}

async fn handle_client(
    stream: UnixStream,
    state: Arc<Mutex<State>>,
    state_file: Arc<PathBuf>,
    notify_cfg: Arc<NotifyConfig>,
) -> Result<(), String> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(());
        }

        if line.len() > 64 * 1024 {
            return Err("request too large".to_string());
        }

        let req: ClientRequest = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(err) => {
                let resp = DaemonResponse::Err {
                    code: "bad_request".to_string(),
                    message: format!("invalid json: {err}"),
                };
                write_json_line(&mut write_half, &resp)
                    .await
                    .map_err(|e| e.to_string())?;
                continue;
            }
        };

        let resp = match req {
            ClientRequest::Event { event } => {
                let event_type = event.event_type.clone();
                let pane_key = event.pane_key();

                let (apply_result, snapshot_opt, notify_opt) = {
                    let mut st = state.lock().await;
                    let prev_state = st
                        .runs_by_pane
                        .get(&pane_key)
                        .map(|r| r.state.clone());

                    match st.apply_event(event) {
                        Ok(()) => {
                            let should_persist =
                                matches!(event_type, EventType::Start | EventType::End);
                            let snapshot_opt = if should_persist {
                                let wall_now = now_ms();
                                st.last_persist_ms = wall_now;
                                Some(st.snapshot(wall_now))
                            } else {
                                None
                            };

                            let notify_opt = if matches!(event_type, EventType::End)
                                && notify_cfg.on_end
                                && !matches!(prev_state, Some(RunState::Ended))
                            {
                                st.runs_by_pane
                                    .get(&pane_key)
                                    .cloned()
                                    .filter(|r| matches!(r.state, RunState::Ended))
                                    .map(|r| Notification {
                                        pane: r.pane.clone(),
                                        message: build_ended_message(&r),
                                    })
                            } else {
                                None
                            };

                            (Ok(()), snapshot_opt, notify_opt)
                        }
                        Err(message) => (Err(message), None, None),
                    }
                };

                match apply_result {
                    Ok(()) => {
                        if let Some(snapshot) = snapshot_opt {
                            let state_path = (*state_file).clone();
                            match tokio::task::spawn_blocking(move || {
                                persist_state_atomic(&state_path, &snapshot)
                            })
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => eprintln!("state persist error: {e}"),
                                Err(e) => eprintln!("state persist task error: {e}"),
                            }
                        }

                        if let Some(n) = notify_opt {
                            let cfg = Arc::clone(&notify_cfg);
                            tokio::spawn(async move {
                                notify_tmux(cfg, n).await;
                            });
                        }

                        DaemonResponse::Ok {
                            data: ResponseData::Health {
                                version: PROTOCOL_VERSION,
                            },
                        }
                    }
                    Err(message) => DaemonResponse::Err {
                        code: "invalid_event".to_string(),
                        message,
                    },
                }
            }
            ClientRequest::Query { query } => match query {
                Query::Health => DaemonResponse::Ok {
                    data: ResponseData::Health {
                        version: PROTOCOL_VERSION,
                    },
                },
                Query::ListRuns => {
                    let mut st = state.lock().await;
                    let runs = st.list_runs();
                    DaemonResponse::Ok {
                        data: ResponseData::ListRuns { runs },
                    }
                }
                Query::Stats => {
                    let mut st = state.lock().await;
                    let stats = st.stats();
                    DaemonResponse::Ok {
                        data: ResponseData::Stats { stats },
                    }
                }
                Query::DeleteRun { run_id } => {
                    let wall_now = now_ms();
                    let (deleted, snapshot) = {
                        let mut st = state.lock().await;
                        let deleted = st.delete_run_by_id(&run_id);
                        let snapshot = if deleted {
                            st.last_persist_ms = wall_now;
                            Some(st.snapshot(wall_now))
                        } else {
                            None
                        };
                        (deleted, snapshot)
                    };

                    if let Some(snapshot) = snapshot {
                        let state_path = (*state_file).clone();
                        match tokio::task::spawn_blocking(move || {
                            persist_state_atomic(&state_path, &snapshot)
                        })
                        .await
                        {
                            Ok(Ok(())) => {}
                            Ok(Err(e)) => eprintln!("state persist error: {e}"),
                            Err(e) => eprintln!("state persist task error: {e}"),
                        }
                    }

                    DaemonResponse::Ok {
                        data: ResponseData::DeleteRun { deleted },
                    }
                }
            },
        };

        write_json_line(&mut write_half, &resp)
            .await
            .map_err(|e| e.to_string())?;
    }
}

async fn write_json_line<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    resp: &DaemonResponse,
) -> io::Result<()> {
    let mut s = serde_json::to_string(resp).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    if !s.ends_with('\n') {
        s.push('\n');
    }
    w.write_all(s.as_bytes()).await
}
