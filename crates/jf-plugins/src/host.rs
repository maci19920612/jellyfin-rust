//! The plugin host: one supervised process per enabled plugin, and typed calls into them.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jf_db::{normalize_id, Db};
use jf_plugin_sdk::client::ClientError;
use jf_plugin_sdk::manifest::{Manifest, SettingField};
use jf_plugin_sdk::*;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tracing::{info, warn};

pub use crate::supervisor::{cut_line, LineLimiter, Launcher};
use crate::supervisor::{PluginProcess, ProgressFn, ProgressMap, StderrTail};

/// Time limits and supervision rules.
#[derive(Debug, Clone)]
pub struct Timings {
    pub init_timeout: Duration,
    /// For `metadata.*`, `images.list`, `episodes.list` and `segments.get`.
    pub call_timeout: Duration,
    pub max_in_flight: usize,
    /// Delays before restarts after a crash; the last one repeats.
    pub backoff: Vec<Duration>,
    /// This many crashes within `crash_window` mark the plugin `Malfunctioned`.
    pub crash_limit: usize,
    pub crash_window: Duration,
    pub term_after: Duration,
    pub kill_after: Duration,
    /// After [`SEGMENT_FAILURE_LIMIT`] failed `segments.get` calls in a row, how long the host
    /// answers them at once with [`HostError::Unavailable`] before asking the plugin again.
    pub segments_pause: Duration,
}

/// Failed `segments.get` calls in a row after which a plugin is not asked for a while (so a
/// plugin whose service is down does not cost 30 s per item in scans and refreshes).
pub const SEGMENT_FAILURE_LIMIT: u32 = 3;

impl Default for Timings {
    fn default() -> Self {
        Self {
            init_timeout: Duration::from_secs(10),
            call_timeout: Duration::from_secs(30),
            max_in_flight: 8,
            backoff: [1, 5, 30, 300].into_iter().map(Duration::from_secs).collect(),
            crash_limit: 3,
            crash_window: Duration::from_secs(600),
            term_after: Duration::from_secs(5),
            kill_after: Duration::from_secs(10),
            segments_pause: Duration::from_secs(300),
        }
    }
}

/// What a plugin process is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeStatus {
    Stopped,
    Starting,
    Running { ready: bool, message: Option<String> },
    /// Waiting to restart after a crash; `reason` says why it stopped.
    Backoff { until: Instant, reason: String },
    Malfunctioned { reason: String, stderr_tail: Vec<String> },
}

/// A running, ready plugin.
#[derive(Debug, Clone)]
pub struct ActivePlugin {
    /// Normalized id (32 hex digits).
    pub id: String,
    pub name: String,
    pub provider_name: String,
    pub manifest: Arc<Manifest>,
    pub capabilities: Vec<Capability>,
}

impl ActivePlugin {
    pub fn supports(&self, capability: Capability, kind: ItemKind) -> bool {
        self.capabilities.contains(&capability) && self.manifest.kinds.contains(&kind)
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum HostError {
    #[error("the plugin is not running")]
    NotRunning,
    #[error("the plugin is not configured: {0}")]
    NotConfigured(String),
    #[error("the plugin rejected the settings")]
    Rejected(BTreeMap<String, String>),
    #[error("the plugin did not answer in time")]
    Timeout,
    #[error("the plugin failed: {0}")]
    Plugin(RpcError),
    #[error("the plugin is unavailable: {0}")]
    Unavailable(String),
}

#[derive(Clone)]
struct Running {
    client: jf_plugin_sdk::client::RpcClient,
    ready: bool,
    message: Option<String>,
    capabilities: Vec<Capability>,
    permits: Arc<Semaphore>,
    pid: Option<u32>,
}

enum SlotState {
    Stopped,
    Starting,
    Running(Running),
    Backoff(Instant, String),
    Malfunctioned(String),
}

struct Slot {
    manifest: Arc<Manifest>,
    state: SlotState,
    cancel: Option<tokio_util_cancel::Token>,
    supervisor: Option<JoinHandle<()>>,
    tail: StderrTail,
    progress: ProgressMap,
}

/// A tiny cancellation flag (avoids depending on tokio-util here).
mod tokio_util_cancel {
    use std::sync::Arc;
    use tokio::sync::watch;

    #[derive(Clone)]
    pub struct Token(Arc<watch::Sender<bool>>, watch::Receiver<bool>);

    impl Token {
        pub fn new() -> Self {
            let (tx, rx) = watch::channel(false);
            Token(Arc::new(tx), rx)
        }
        pub fn cancel(&self) {
            let _ = self.0.send(true);
        }
        pub fn is_cancelled(&self) -> bool {
            *self.1.borrow()
        }
        pub async fn cancelled(&self) {
            let mut rx = self.1.clone();
            while !*rx.borrow_and_update() {
                if rx.changed().await.is_err() {
                    return;
                }
            }
        }
    }
}
use tokio_util_cancel::Token;

struct Inner {
    db: Db,
    launcher: Launcher,
    data_root: PathBuf,
    server: ServerInfo,
    language: String,
    country: String,
    timings: Timings,
    slots: Mutex<HashMap<String, Slot>>,
    next_token: AtomicU64,
    /// Per plugin: failed `segments.get` calls in a row, and when the last one failed.
    segment_failures: Mutex<HashMap<String, (u32, Instant)>>,
}

/// Starts, supervises and calls plugins. Cheap to clone.
#[derive(Clone)]
pub struct PluginHost {
    inner: Arc<Inner>,
}

impl PluginHost {
    pub fn new(
        db: Db,
        launcher: Launcher,
        data_root: PathBuf,
        server: ServerInfo,
        metadata_language: String,
        metadata_country: String,
    ) -> Self {
        PluginHost {
            inner: Arc::new(Inner {
                db,
                launcher,
                data_root,
                server,
                language: metadata_language,
                country: metadata_country,
                timings: Timings::default(),
                slots: Mutex::new(HashMap::new()),
                next_token: AtomicU64::new(1),
                segment_failures: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Replaces the time limits (tests). Call before starting plugins.
    pub fn with_timings(self, timings: Timings) -> Self {
        let inner = Arc::try_unwrap(self.inner).unwrap_or_else(|_| panic!("with_timings after cloning"));
        PluginHost { inner: Arc::new(Inner { timings, ..inner }) }
    }

    /// Starts every `Active` plugin without problems.
    pub async fn start_all(&self) {
        let rows = match self.inner.db.list_plugins().await {
            Ok(rows) => rows,
            Err(e) => {
                warn!(error = %e, "cannot list plugins");
                return;
            }
        };
        let starts = rows
            .into_iter()
            .filter(|r| r.status == "Active" && r.last_error.is_none())
            .map(|r| {
                let host = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = host.start(&r.id).await {
                        warn!(plugin = %r.name, error = %e, "plugin did not start");
                    }
                })
            })
            .collect::<Vec<_>>();
        for s in starts {
            let _ = s.await;
        }
    }

    /// Starts the plugin and waits until it has initialized (or failed to).
    pub async fn start(&self, id: &str) -> Result<(), HostError> {
        let id = normalize_id(id);
        let row = self
            .inner
            .db
            .get_plugin(&id)
            .await
            .map_err(|e| HostError::Unavailable(e.to_string()))?
            .ok_or_else(|| HostError::Unavailable("the plugin is not installed".into()))?;
        let manifest = Manifest::parse(&row.manifest_json).map_err(HostError::Unavailable)?;
        let dir = PathBuf::from(row.dir_path.clone().unwrap_or_default());
        {
            let mut slots = self.inner.slots.lock().unwrap();
            if let Some(slot) = slots.get(&id)
                && slot.supervisor.as_ref().is_some_and(|h| !h.is_finished())
            {
                return Ok(());
            }
            let cancel = Token::new();
            let tail: StderrTail = Arc::default();
            let progress: ProgressMap = Arc::default();
            let manifest = Arc::new(manifest);
            let supervisor = tokio::spawn(supervise(
                self.inner.clone(),
                id.clone(),
                manifest.clone(),
                dir,
                cancel.clone(),
                tail.clone(),
                progress.clone(),
            ));
            slots.insert(
                id.clone(),
                Slot {
                    manifest,
                    state: SlotState::Starting,
                    cancel: Some(cancel),
                    supervisor: Some(supervisor),
                    tail,
                    progress,
                },
            );
        }
        let deadline = Instant::now() + self.inner.timings.init_timeout + Duration::from_secs(2);
        loop {
            match self.runtime_status(&id).await {
                RuntimeStatus::Running { .. } => return Ok(()),
                RuntimeStatus::Starting if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                RuntimeStatus::Malfunctioned { reason, .. } => {
                    return Err(HostError::Unavailable(reason));
                }
                RuntimeStatus::Stopped => return Err(HostError::NotRunning),
                RuntimeStatus::Backoff { reason, .. } => return Err(HostError::Unavailable(reason)),
                RuntimeStatus::Starting => {
                    return Err(HostError::Unavailable("the plugin did not start in time".into()));
                }
            }
        }
    }

    /// Stops the plugin's process (gracefully) and waits for it.
    pub async fn stop(&self, id: &str) {
        let id = normalize_id(id);
        let (cancel, handle) = {
            let mut slots = self.inner.slots.lock().unwrap();
            match slots.get_mut(&id) {
                Some(slot) => (slot.cancel.take(), slot.supervisor.take()),
                None => return,
            }
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        if let Some(handle) = handle {
            let limit = self.inner.timings.kill_after + Duration::from_secs(2);
            let _ = tokio::time::timeout(limit, handle).await;
        }
        if let Some(slot) = self.inner.slots.lock().unwrap().get_mut(&id)
            && !matches!(slot.state, SlotState::Malfunctioned(_))
        {
            slot.state = SlotState::Stopped;
        }
    }

    /// Stops and starts the plugin again (after its settings changed).
    pub async fn restart(&self, id: &str) -> Result<(), HostError> {
        self.stop(id).await;
        self.start(id).await
    }

    /// Stops every plugin.
    pub async fn shutdown_all(&self) {
        let ids: Vec<String> = self.inner.slots.lock().unwrap().keys().cloned().collect();
        let stops: Vec<_> = ids
            .into_iter()
            .map(|id| {
                let host = self.clone();
                tokio::spawn(async move { host.stop(&id).await })
            })
            .collect();
        for s in stops {
            let _ = s.await;
        }
    }

    pub async fn runtime_status(&self, id: &str) -> RuntimeStatus {
        let slots = self.inner.slots.lock().unwrap();
        let Some(slot) = slots.get(&normalize_id(id)) else {
            return RuntimeStatus::Stopped;
        };
        match &slot.state {
            SlotState::Stopped => RuntimeStatus::Stopped,
            SlotState::Starting => RuntimeStatus::Starting,
            SlotState::Running(r) => {
                RuntimeStatus::Running { ready: r.ready, message: r.message.clone() }
            }
            SlotState::Backoff(until, reason) => {
                RuntimeStatus::Backoff { until: *until, reason: reason.clone() }
            }
            SlotState::Malfunctioned(reason) => RuntimeStatus::Malfunctioned {
                reason: reason.clone(),
                stderr_tail: slot.tail.lock().unwrap().iter().cloned().collect(),
            },
        }
    }

    /// The last stderr lines of the plugin.
    pub async fn stderr_tail(&self, id: &str) -> Vec<String> {
        let slots = self.inner.slots.lock().unwrap();
        slots
            .get(&normalize_id(id))
            .map(|s| s.tail.lock().unwrap().iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The running process id (tests).
    #[doc(hidden)]
    pub async fn pid(&self, id: &str) -> Option<u32> {
        match &self.inner.slots.lock().unwrap().get(&normalize_id(id))?.state {
            SlotState::Running(r) => r.pid,
            _ => None,
        }
    }

    /// Running, ready plugins.
    pub async fn active(&self) -> Vec<ActivePlugin> {
        let slots = self.inner.slots.lock().unwrap();
        let mut out: Vec<ActivePlugin> = slots
            .iter()
            .filter_map(|(id, slot)| match &slot.state {
                SlotState::Running(r) if r.ready => Some(ActivePlugin {
                    id: id.clone(),
                    name: slot.manifest.name.clone(),
                    provider_name: slot.manifest.provider_display_name().to_owned(),
                    manifest: slot.manifest.clone(),
                    capabilities: r
                        .capabilities
                        .iter()
                        .copied()
                        .filter(|c| slot.manifest.capabilities.contains(c))
                        .collect(),
                }),
                _ => None,
            })
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        out
    }

    /// Lets the running plugin check `settings`, stores them, and restarts it. A plugin that is
    /// not running only gets them stored. `settings` must already be valid for the schema.
    pub async fn configure(&self, id: &str, settings: Value) -> Result<(), HostError> {
        let id = normalize_id(id);
        let running = self.running(&id);
        if let Some(r) = &running {
            let params = ConfigureParams { settings: settings.clone() };
            match r
                .client
                .request::<Value>(methods::CONFIGURE, params, Some(self.inner.timings.call_timeout))
                .await
            {
                Ok(_) => {}
                Err(ClientError::Rpc(e)) if e.code == error_codes::INVALID_PARAMS => {
                    return Err(HostError::Rejected(rejected_fields(&e)));
                }
                Err(e) => return Err(map_client_error(e)),
            }
        }
        self.inner
            .db
            .set_plugin_config(&id, &settings.to_string())
            .await
            .map_err(|e| HostError::Unavailable(e.to_string()))?;
        if running.is_some() {
            self.restart(&id).await?;
        }
        Ok(())
    }

    pub async fn search(&self, id: &str, params: SearchParams) -> Result<Vec<RemoteSearchResult>, HostError> {
        self.call(id, methods::METADATA_SEARCH, params, Some(self.inner.timings.call_timeout)).await
    }

    pub async fn get_metadata(&self, id: &str, params: GetParams) -> Result<Option<ItemMetadata>, HostError> {
        let r: GetResult =
            self.call(id, methods::METADATA_GET, params, Some(self.inner.timings.call_timeout)).await?;
        Ok(r.item)
    }

    pub async fn list_images(&self, id: &str, params: ImagesParams) -> Result<Vec<RemoteImage>, HostError> {
        self.call(id, methods::IMAGES_LIST, params, Some(self.inner.timings.call_timeout)).await
    }

    pub async fn list_episodes(&self, id: &str, params: EpisodesParams) -> Result<EpisodeListResult, HostError> {
        self.call(id, methods::EPISODES_LIST, params, Some(self.inner.timings.call_timeout)).await
    }

    /// `segments.get`. After [`SEGMENT_FAILURE_LIMIT`] failures in a row the plugin is not
    /// asked for `segments_pause`; then one call goes through again.
    pub async fn get_segments(&self, id: &str, params: SegmentsParams) -> Result<Vec<SegmentInfo>, HostError> {
        let key = normalize_id(id);
        let paused_until = self
            .inner
            .segment_failures
            .lock()
            .unwrap()
            .get(&key)
            .filter(|(n, _)| *n >= SEGMENT_FAILURE_LIMIT)
            .map(|(_, at)| *at + self.inner.timings.segments_pause);
        if paused_until.is_some_and(|until| Instant::now() < until) {
            return Err(HostError::Unavailable(format!(
                "segments.get failed {SEGMENT_FAILURE_LIMIT} times in a row; not asked again yet"
            )));
        }
        let r: Result<SegmentsResult, HostError> =
            self.call(id, methods::SEGMENTS_GET, params, Some(self.inner.timings.call_timeout)).await;
        let mut failures = self.inner.segment_failures.lock().unwrap();
        match r {
            Ok(r) => {
                failures.remove(&key);
                Ok(r.segments)
            }
            Err(e) => {
                let entry = failures.entry(key).or_insert((0, Instant::now()));
                *entry = (entry.0 + 1, Instant::now());
                Err(e)
            }
        }
    }

    /// Runs a task with no time limit, reporting its progress (0 to 100).
    pub async fn run_task(
        &self,
        id: &str,
        mut params: TaskRunParams,
        on_progress: ProgressFn,
    ) -> Result<TaskRunResult, HostError> {
        let id = normalize_id(id);
        let token = format!("{id}-{}", self.inner.next_token.fetch_add(1, Ordering::SeqCst));
        let progress = self.inner.slots.lock().unwrap().get(&id).map(|s| s.progress.clone());
        if let Some(p) = &progress {
            p.lock().unwrap().insert(token.clone(), on_progress);
        }
        params.progress_token = token.clone();
        let result = self.call(&id, methods::TASKS_RUN, params, None).await;
        if let Some(p) = &progress {
            p.lock().unwrap().remove(&token);
        }
        result
    }

    fn running(&self, id: &str) -> Option<Running> {
        match &self.inner.slots.lock().unwrap().get(id)?.state {
            SlotState::Running(r) => Some(r.clone()),
            _ => None,
        }
    }

    async fn call<P: Serialize, T: DeserializeOwned>(
        &self,
        id: &str,
        method: &str,
        params: P,
        timeout: Option<Duration>,
    ) -> Result<T, HostError> {
        let id = normalize_id(id);
        let running = {
            let slots = self.inner.slots.lock().unwrap();
            match slots.get(&id).map(|s| &s.state) {
                Some(SlotState::Running(r)) => r.clone(),
                Some(SlotState::Starting) | Some(SlotState::Backoff(..)) => {
                    return Err(HostError::Unavailable("the plugin is starting".into()));
                }
                _ => return Err(HostError::NotRunning),
            }
        };
        if !running.ready {
            return Err(HostError::NotConfigured(running.message.unwrap_or_default()));
        }
        let _permit = running
            .permits
            .acquire_owned()
            .await
            .map_err(|_| HostError::Unavailable("the plugin stopped".into()))?;
        running.client.request(method, params, timeout).await.map_err(map_client_error)
    }
}

fn map_client_error(e: ClientError) -> HostError {
    match e {
        ClientError::Rpc(e) if e.code == error_codes::NOT_CONFIGURED => HostError::NotConfigured(e.message),
        ClientError::Rpc(e) => HostError::Plugin(e),
        ClientError::Timeout => HostError::Timeout,
        ClientError::Closed => HostError::Unavailable("the plugin stopped".into()),
        ClientError::Protocol(m) => HostError::Unavailable(m),
    }
}

fn rejected_fields(e: &RpcError) -> BTreeMap<String, String> {
    let fields: BTreeMap<String, String> = e
        .data
        .as_ref()
        .and_then(|d| d.get("fields"))
        .and_then(|f| serde_json::from_value(f.clone()).ok())
        .unwrap_or_default();
    if fields.is_empty() { [("_".to_owned(), e.message.clone())].into() } else { fields }
}

/// The manifest's defaults overlaid with the stored settings.
fn effective_settings(fields: &[SettingField], stored: &str) -> Value {
    let mut out = Map::new();
    for f in fields {
        if let Some(d) = &f.default {
            out.insert(f.key.clone(), d.clone());
        }
    }
    if let Ok(Value::Object(stored)) = serde_json::from_str::<Value>(stored) {
        for (k, v) in stored {
            if !v.is_null() {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn set_state(inner: &Inner, id: &str, state: SlotState) {
    if let Some(slot) = inner.slots.lock().unwrap().get_mut(id) {
        slot.state = state;
    }
}

/// Keeps one plugin running: start, initialize, wait, and restart after crashes with backoff
/// until it crashes too often.
async fn supervise(
    inner: Arc<Inner>,
    id: String,
    manifest: Arc<Manifest>,
    dir: PathBuf,
    cancel: Token,
    tail: StderrTail,
    progress: ProgressMap,
) {
    let entry = dir.join(&manifest.entry);
    let data_dir = inner.data_root.join(&id);
    let mut crashes: VecDeque<Instant> = VecDeque::new();
    let mut attempt = 0usize;
    loop {
        if cancel.is_cancelled() {
            set_state(&inner, &id, SlotState::Stopped);
            return;
        }
        set_state(&inner, &id, SlotState::Starting);
        let stored = match inner.db.get_plugin(&id).await {
            Ok(Some(row)) => row.config_json,
            _ => "{}".to_owned(),
        };
        let settings = effective_settings(&manifest.settings, &stored);
        let reason = match PluginProcess::spawn(
            &inner.launcher,
            &manifest.name,
            &dir,
            &entry,
            &data_dir,
            progress.clone(),
            tail.clone(),
        )
        .await
        {
            Err(e) => format!("the plugin could not be started: {e}"),
            Ok(mut process) => {
                let params = InitializeParams {
                    protocol_version: PROTOCOL_VERSION,
                    server: inner.server.clone(),
                    settings,
                    metadata_language: inner.language.clone(),
                    metadata_country: inner.country.clone(),
                    data_dir: data_dir.to_string_lossy().into_owned(),
                };
                let init = tokio::select! {
                    r = process.client.request::<InitializeResult>(
                        methods::INITIALIZE, params, Some(inner.timings.init_timeout)) => Some(r),
                    _ = cancel.cancelled() => None,
                };
                match init {
                    None => {
                        process.kill().await;
                        set_state(&inner, &id, SlotState::Stopped);
                        return;
                    }
                    Some(Ok(r)) if r.protocol_version != PROTOCOL_VERSION => {
                        process.kill().await;
                        let reason = format!(
                            "the plugin speaks protocol {}, this server speaks {PROTOCOL_VERSION}",
                            r.protocol_version
                        );
                        malfunction(&inner, &id, reason).await;
                        return;
                    }
                    Some(Ok(r)) => {
                        info!(plugin = %manifest.name, ready = r.ready, "plugin started");
                        set_state(
                            &inner,
                            &id,
                            SlotState::Running(Running {
                                client: process.client.clone(),
                                ready: r.ready,
                                message: r.message,
                                capabilities: r.capabilities,
                                permits: Arc::new(Semaphore::new(inner.timings.max_in_flight)),
                                pid: process.pid,
                            }),
                        );
                        let ran_from = Instant::now();
                        tokio::select! {
                            reason = process.wait_closed() => {
                                if ran_from.elapsed() > inner.timings.crash_window {
                                    attempt = 0;
                                }
                                process.kill().await;
                                reason
                            }
                            _ = cancel.cancelled() => {
                                process.stop(inner.timings.term_after, inner.timings.kill_after).await;
                                set_state(&inner, &id, SlotState::Stopped);
                                return;
                            }
                        }
                    }
                    Some(Err(e)) => {
                        let why = match e {
                            // It went away: say how, from its exit status.
                            ClientError::Closed | ClientError::Protocol(_) => {
                                match process.exit_status(Duration::from_secs(1)).await {
                                    Some(status) => format!("the plugin exited ({status})"),
                                    None => map_client_error(e).to_string(),
                                }
                            }
                            e => map_client_error(e).to_string(),
                        };
                        process.kill().await;
                        format!("the plugin did not initialize: {why}")
                    }
                }
            }
        };
        warn!(plugin = %manifest.name, %reason, "plugin stopped unexpectedly");
        let now = Instant::now();
        crashes.push_back(now);
        while crashes.front().is_some_and(|t| now.duration_since(*t) > inner.timings.crash_window) {
            crashes.pop_front();
        }
        if crashes.len() >= inner.timings.crash_limit {
            let last = tail.lock().unwrap().back().cloned();
            let reason = match last {
                Some(line) => format!("{reason}; last output: {line}"),
                None => reason,
            };
            malfunction(&inner, &id, reason).await;
            return;
        }
        let backoff = &inner.timings.backoff;
        let delay = backoff.get(attempt).or(backoff.last()).copied().unwrap_or(Duration::from_secs(1));
        attempt += 1;
        set_state(&inner, &id, SlotState::Backoff(Instant::now() + delay, reason));
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = cancel.cancelled() => {
                set_state(&inner, &id, SlotState::Stopped);
                return;
            }
        }
    }
}

async fn malfunction(inner: &Inner, id: &str, reason: String) {
    warn!(plugin = %id, %reason, "plugin marked Malfunctioned");
    set_state(inner, id, SlotState::Malfunctioned(reason.clone()));
    if let Err(e) = inner.db.set_plugin_error(id, "Malfunctioned", Some(&reason)).await {
        warn!(error = %e, "cannot record the plugin error");
    }
}
