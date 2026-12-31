use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use jf_auth::stream_token::StreamScope;
use jf_db::{Db, ItemAccess, ItemRow, LibraryRow, UserRow};
use jf_library::ScanKind;
use jf_media::{HwAccel, TranscodeLimits, TranscodeManager};
use serde_json::json;
use tracing::{error, info, warn};

use crate::error::ApiError;
use crate::syncplay::SyncPlayManager;
use crate::tasks::TaskManager;
use crate::ws::WsHub;

/// The data dir's folders of artwork the server downloads. Only these: the data dir also holds
/// the database, which artwork symlinked out of the media dir must not reach.
const SERVER_IMAGE_DIRS: [&str; 3] = ["posters", "backdrops", "people"];

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub data_dir: PathBuf,
    pub media_dir: PathBuf,
    pub server_version: String,
    pub build_commit: String,
    pub build_dirty: bool,
    pub transcode: TranscodeManager,
    pub ws_hub: WsHub,
    pub tasks: TaskManager,
    pub syncplay: SyncPlayManager,
    pub tmdb_api_key: Option<String>,
    pub dlna_enabled: bool,
    pub login_limiter: Arc<jf_auth::LoginLimiter>,
    pub trusted_proxies: crate::client_ip::TrustedProxies,
    /// Token required to run the setup wizard from a non-local client.
    pub setup_token: Option<Arc<str>>,
    /// Running plugins. Starts without any; the server replaces it with a sandboxed host.
    pub plugins: jf_plugins::PluginHost,
    /// Downloads remote images (public addresses only).
    pub image_fetcher: Arc<dyn crate::net::ImageFetcher>,
    /// Image URLs recently offered to admins in the image picker, the only ones it downloads.
    pub offered_images: Arc<crate::routes::remote::OfferedImages>,
    /// Signs and verifies stream tokens (see `jf_auth::stream_token`). Random per process
    /// unless set with [`Self::with_stream_token_secret`].
    pub stream_token_secret: Arc<[u8]>,
    /// Trickplay work in progress (see `crate::trickplay`).
    pub trickplay: crate::trickplay::Trickplay,
    /// How far the fMP4 streams being sent have got (see `crate::stream_progress`).
    pub stream_progress: crate::stream_progress::StreamProgress,
    /// Held while a playback report is recorded, so that each sees what the one before it stored.
    pub playback_reports: Arc<tokio::sync::Mutex<()>>,
    scheduler_notify: Arc<tokio::sync::Notify>,
    scan_in_progress: Arc<AtomicBool>,
    metadata_refresh_in_progress: Arc<AtomicBool>,
}

impl axum::extract::FromRef<AppState> for crate::client_ip::TrustedProxies {
    fn from_ref(state: &AppState) -> Self {
        state.trusted_proxies.clone()
    }
}

impl AppState {
    pub fn new(db: Db, data_dir: PathBuf) -> Self {
        Self::with_options(db, data_dir, HwAccel::None, None)
    }

    pub fn with_options(
        db: Db,
        data_dir: PathBuf,
        hwaccel: HwAccel,
        tmdb_api_key: Option<String>,
    ) -> Self {
        let transcode_dir = data_dir.join("transcodes");
        // Unsandboxed: only tests start plugins through this default host. The server installs
        // its own, which launches plugins through the sandbox, with `with_plugins`.
        let plugins = jf_plugins::PluginHost::new(
            db.clone(),
            jf_plugins::Launcher::Direct,
            data_dir.join("plugin-data"),
            jf_plugin_sdk::ServerInfo { name: "Jellyfin Rust".into(), version: "12.4.0".into() },
            "en".into(),
            "US".into(),
        );
        Self {
            plugins,
            image_fetcher: Arc::new(crate::net::PublicImageFetcher),
            offered_images: Arc::default(),
            db: db.clone(),
            data_dir,
            media_dir: PathBuf::from("/"),
            server_version: "12.4.0".to_string(),
            build_commit: "unknown".to_string(),
            build_dirty: false,
            transcode: TranscodeManager::new(transcode_dir, hwaccel),
            ws_hub: WsHub::new(),
            tasks: TaskManager::new().with_db(db),
            syncplay: SyncPlayManager::new(),
            tmdb_api_key,
            dlna_enabled: false,
            login_limiter: Arc::new(jf_auth::LoginLimiter::default()),
            trusted_proxies: Default::default(),
            setup_token: None,
            stream_token_secret: Arc::from(jf_auth::stream_token::generate_secret()),
            trickplay: Default::default(),
            stream_progress: Default::default(),
            playback_reports: Arc::default(),
            scheduler_notify: Arc::default(),
            scan_in_progress: Arc::new(AtomicBool::new(false)),
            metadata_refresh_in_progress: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_dlna_enabled(mut self, enabled: bool) -> Self {
        self.dlna_enabled = enabled;
        self
    }

    pub fn with_trusted_proxies(mut self, trusted: crate::client_ip::TrustedProxies) -> Self {
        self.trusted_proxies = trusted;
        self
    }

    pub fn with_transcode_limits(mut self, limits: TranscodeLimits) -> Self {
        self.transcode = TranscodeManager::with_limits(
            self.transcode.base_dir().to_path_buf(),
            self.transcode.default_hwaccel(),
            limits,
        )
        .with_hwaccel_device(self.transcode.hwaccel_device().map(str::to_owned));
        self
    }

    /// Makes hardware transcodes use `device`, see [`TranscodeManager::with_hwaccel_device`].
    pub fn with_hwaccel_device(mut self, device: Option<String>) -> Self {
        self.transcode = self.transcode.with_hwaccel_device(device);
        self
    }

    pub fn with_image_fetcher(mut self, fetcher: Arc<dyn crate::net::ImageFetcher>) -> Self {
        self.image_fetcher = fetcher;
        self
    }

    pub fn with_plugins(mut self, plugins: jf_plugins::PluginHost) -> Self {
        self.plugins = plugins;
        self
    }

    /// The git commit the server binary was built from, as `GET /System/Info` reports it.
    pub fn with_build_info(mut self, commit: impl Into<String>, dirty: bool) -> Self {
        self.build_commit = commit.into();
        self.build_dirty = dirty;
        self
    }

    pub fn with_setup_token(mut self, token: Option<String>) -> Self {
        self.setup_token = token.map(Arc::from);
        self
    }

    /// Uses the server's stored secret, so stream tokens outlive a restart.
    pub fn with_stream_token_secret(mut self, secret: [u8; 32]) -> Self {
        self.stream_token_secret = Arc::from(secret);
        self
    }

    pub fn with_media_dir(mut self, media_dir: PathBuf) -> Self {
        self.media_dir = media_dir;
        self
    }

    /// Replaces the clock used for scheduled task timing and timestamps (for tests).
    pub fn with_task_clock(mut self, clock: Arc<dyn crate::scheduler::Clock>) -> Self {
        self.tasks = self.tasks.with_clock(clock);
        self
    }

    /// Overrides the startup grace delay before overdue scheduled tasks run (for tests).
    pub fn with_startup_grace(mut self, grace: Duration) -> Self {
        self.tasks = self.tasks.with_startup_grace(grace);
        self
    }

    /// Wakes the unified scheduled-task scheduler so it re-evaluates due tasks promptly.
    pub fn notify_scheduler(&self) {
        self.scheduler_notify.notify_one();
    }

    /// Builds a [`crate::scheduler::TaskScheduler`] bound to this server state.
    pub fn task_scheduler(&self) -> crate::scheduler::TaskScheduler {
        let runner = Arc::new(AppStateRunner { state: self.clone() });
        crate::scheduler::TaskScheduler::new(
            self.tasks.clone(),
            self.tasks.clock(),
            runner,
            self.scheduler_notify.clone(),
        )
        .with_startup_at(self.tasks.startup_at())
        .with_startup_grace(self.tasks.startup_grace())
    }

    /// Starts the unified background scheduler for built-in and plugin tasks.
    pub fn spawn_task_scheduler(&self) -> tokio::task::JoinHandle<()> {
        self.task_scheduler().spawn()
    }

    /// A stream token for `user_id` and `scope` that lasts `ttl`.
    pub fn mint_stream_token(&self, user_id: &str, scope: &StreamScope, ttl: Duration) -> String {
        jf_auth::stream_token::mint(&self.stream_token_secret, user_id, scope, ttl)
    }

    /// The item if `user` may see it. A hidden item is `NotFound`, the same as a
    /// missing one, so restricted users cannot probe for item ids.
    pub async fn get_accessible_item(
        &self,
        user: &UserRow,
        item_id: &str,
    ) -> Result<ItemRow, ApiError> {
        let access = ItemAccess::for_user(user);
        self.db
            .get_item_with_access(item_id, access.as_ref())
            .await?
            .ok_or_else(|| ApiError::NotFound(format!("Item {item_id} not found")))
    }

    /// Drops the rows `user` may not see, keeping their order. Costs one query
    /// for restricted users and none otherwise.
    pub async fn filter_accessible(
        &self,
        user: &UserRow,
        rows: Vec<ItemRow>,
    ) -> Result<Vec<ItemRow>, ApiError> {
        let Some(access) = ItemAccess::for_user(user) else {
            return Ok(rows);
        };
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let allowed = self.db.accessible_item_ids(&ids, &access).await?;
        Ok(rows.into_iter().filter(|r| allowed.contains(&r.id)).collect())
    }

    /// Validates that `raw_path` resolves inside `self.media_dir` (preventing
    /// path traversal and symlink escapes outside the configured media volume).
    pub fn validate_path_in_media_dir(&self, raw_path: &str) -> Result<PathBuf, crate::error::ApiError> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(crate::error::ApiError::BadRequest("Path is required".to_string()));
        }
        let media_root = std::fs::canonicalize(&self.media_dir)
            .unwrap_or_else(|_| self.media_dir.clone());
        let candidate = std::path::Path::new(trimmed);
        // Reject explicit parent-dir traversal segments up front
        if candidate
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(crate::error::ApiError::Forbidden);
        }
        let resolved = if candidate.exists() {
            std::fs::canonicalize(candidate).map_err(|_| crate::error::ApiError::Forbidden)?
        } else {
            // For non-existent paths, canonicalize nearest existing ancestor to prevent existence oracle
            let mut cur = candidate;
            while !cur.exists() {
                cur = match cur.parent() {
                    Some(p) => p,
                    None => return Err(crate::error::ApiError::Forbidden),
                };
            }
            let canon_anc =
                std::fs::canonicalize(cur).map_err(|_| crate::error::ApiError::Forbidden)?;
            if !canon_anc.starts_with(&media_root) {
                return Err(crate::error::ApiError::Forbidden);
            }
            // Stored canonical too: the ancestor resolved, then the components still missing.
            let missing = candidate
                .strip_prefix(cur)
                .map_err(|_| crate::error::ApiError::Forbidden)?;
            canon_anc.join(missing)
        };
        if !resolved.starts_with(&media_root) {
            return Err(crate::error::ApiError::Forbidden);
        }
        Ok(resolved)
    }

    /// The canonical path of the media file `raw` names (an item's file, or a subtitle or
    /// artwork next to it), which the caller opens instead of `raw`. A file that resolves
    /// outside the media dir or into the server's data dir, such as one swapped for a symlink
    /// pointing there, is logged and `NotFound`, the same as a missing one.
    ///
    /// A component of the returned path can still be swapped for a symlink between this check
    /// and the caller's open. That window is accepted: closing it would take opening every
    /// component without following symlinks.
    pub fn resolve_media_file(&self, raw: &str) -> Result<PathBuf, ApiError> {
        self.resolve_inside(raw, &[])
    }

    /// [`Self::resolve_media_file`] for an image the server serves, which may also be artwork
    /// the server downloaded into one of its image dirs.
    pub fn resolve_image_file(&self, raw: &str) -> Result<PathBuf, ApiError> {
        self.resolve_inside(raw, &SERVER_IMAGE_DIRS.map(|dir| self.data_dir.join(dir)))
    }

    /// `raw` canonicalized, if it lies in the media dir but not in a data dir the media dir
    /// holds (as $HOME can), or in one of `data_subdirs`. A media dir inside the data dir needs
    /// no such exclusion: the rest of the data dir is outside it. The dirs are canonicalized on
    /// each call; one that doesn't exist contains nothing, so a missing media dir allows nothing.
    fn resolve_inside(&self, raw: &str, data_subdirs: &[PathBuf]) -> Result<PathBuf, ApiError> {
        let not_found = || ApiError::NotFound("Media file not found".to_string());
        let canonical = std::fs::canonicalize(raw).map_err(|_| not_found())?;
        let media = std::fs::canonicalize(&self.media_dir).ok();
        let data = std::fs::canonicalize(&self.data_dir).ok();
        let in_media = media.as_ref().is_some_and(|m| canonical.starts_with(m));
        let in_held_data = data.as_ref().is_some_and(|d| {
            canonical.starts_with(d) && !media.as_ref().is_some_and(|m| m.starts_with(d))
        });
        let within =
            |dir: &Path| std::fs::canonicalize(dir).is_ok_and(|d| canonical.starts_with(d));
        let allowed =
            (in_media && !in_held_data) || data_subdirs.iter().any(|dir| within(dir));
        if !allowed {
            warn!(
                path = raw,
                resolved = %canonical.display(),
                "refused to open a file that resolves outside the media dir or into the data dir"
            );
            return Err(not_found());
        }
        Ok(canonical)
    }

    /// Whether a library scan started by `trigger_library_scan` is still running.
    pub fn library_scan_running(&self) -> bool {
        self.scan_in_progress.load(Ordering::SeqCst)
    }

    pub fn trigger_library_scan(&self) -> bool {
        self.spawn_library_scan(None)
    }

    /// Scans one library in the background, as `trigger_library_scan` does all of them. Returns
    /// false, and starts nothing, while another scan runs.
    pub fn trigger_single_library_scan(&self, library: LibraryRow) -> bool {
        self.spawn_library_scan(Some(library))
    }

    /// Takes the flag that keeps library scans from overlapping, or `None` while a scan runs.
    pub fn try_begin_scan(&self) -> Option<ScanGuard> {
        self.scan_in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then(|| ScanGuard(self.scan_in_progress.clone()))
    }

    fn spawn_library_scan(&self, library: Option<LibraryRow>) -> bool {
        let Some(guard) = self.try_begin_scan() else {
            return false;
        };
        let state = self.clone();
        tokio::spawn(async move {
            if let Err(err) = state.run_library_scan(library, ScanKind::Manual, guard).await {
                error!(error = %err, "background library scan failed");
            }
        });
        true
    }

    /// A library scan and everything that follows one, for all libraries or `library`: the
    /// segment step, thumbnails, `LibraryChanged` and trickplay. The scan flag is held until
    /// the end.
    async fn run_library_scan(
        &self,
        library: Option<LibraryRow>,
        kind: ScanKind,
        _guard: ScanGuard,
    ) -> anyhow::Result<()> {
        let only = library.as_ref().map(|l| l.name.as_str());
        info!(library = ?only, "starting background library scan");
        let started = Utc::now();
        let summary = match &library {
            Some(lib) => jf_library::scan_library(&self.db, lib, &self.media_dir, kind).await,
            None => jf_library::scan_all_libraries(&self.db, &self.media_dir, kind).await,
        }?;
        crate::segments::extract::spawn_after_scan(self);
        let library_id = library.as_ref().map(|l| l.id.as_str());
        let thumbs =
            crate::routes::metadata::pregenerate_missing_thumbnails(self, library_id).await;
        info!(
            library = ?only,
            libraries = summary.libraries_scanned,
            upserted = summary.items_upserted,
            removed = summary.items_removed,
            thumbnails_generated = thumbs,
            "background library scan complete"
        );
        self.ws_hub.broadcast(
            "LibraryChanged",
            Some(json!({
                "ItemsUpdated": summary.items_upserted,
                "ItemsRemoved": summary.items_removed
            })),
        );
        // Clients hear of new items first; with ScanBehavior Blocking the scan then waits for
        // their trickplay sheets.
        crate::trickplay::after_scan(self, started).await;
        Ok(())
    }

    pub fn trigger_metadata_refresh(
        &self,
        library_id: Option<String>,
        full_refresh: bool,
        replace_images: bool,
    ) -> bool {
        if self
            .metadata_refresh_in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let state = self.clone();
        let flag = self.metadata_refresh_in_progress.clone();
        tokio::spawn(async move {
            info!(
                library_id = ?library_id,
                full_refresh,
                replace_images,
                "starting background library metadata refresh"
            );
            // Scan first so new/renamed files are picked up before refreshing metadata & thumbs
            let scan_started = Utc::now();
            if let Some(ref lid) = library_id {
                if let Ok(libs) = state.db.list_libraries().await
                    && let Some(lib) = libs.into_iter().find(|l| l.id == *lid)
                    && let Err(e) =
                        jf_library::scan_library(&state.db, &lib, &state.media_dir, ScanKind::Manual).await
                {
                    error!(error = %e, library = %lib.name, "library scan before metadata refresh failed");
                }
            } else if let Err(e) =
                jf_library::scan_all_libraries(&state.db, &state.media_dir, ScanKind::Manual).await
            {
                error!(error = %e, "library scan before metadata refresh failed");
            }

            let (refreshed, failed) = crate::routes::metadata::refresh_library_metadata(
                &state,
                library_id.as_deref(),
                full_refresh,
                replace_images,
            )
            .await;
            info!(
                library_id = ?library_id,
                refreshed,
                failed,
                "background library metadata refresh complete"
            );
            state.ws_hub.broadcast(
                "LibraryChanged",
                Some(json!({
                    "ItemsUpdated": refreshed,
                    "ItemsRemoved": 0
                })),
            );
            crate::trickplay::after_scan(&state, scan_started).await;
            flag.store(false, Ordering::SeqCst);
        });
        true
    }

    /// Keeps the task list in step with the running plugins' declared tasks.
    pub async fn sync_plugin_tasks(&self) {
        if self.tasks.sync_plugin_tasks(&self.plugins.active().await).await {
            self.notify_scheduler();
        }
    }

    /// Runs a plugin's task (`<pluginId>.<taskKey>`): the plugin's part reports 0–90 % of the
    /// progress, then every item (and person) whose provider ids match one of the result's
    /// targets gets a full refresh.
    async fn run_plugin_task(&self, task_id: &str) -> Result<(), String> {
        let (plugin_id, key) = task_id.split_once('.').ok_or_else(|| format!("Unknown task {task_id}"))?;
        let last_run_utc = self
            .tasks
            .get(task_id)
            .await
            .and_then(|t| t.last_execution_result)
            .filter(|r| r.status == "Completed")
            .map(|r| r.start_time_utc);
        let (tasks, id) = (self.tasks.clone(), task_id.to_string());
        let on_progress = Arc::new(move |percent: f64| {
            let (tasks, id) = (tasks.clone(), id.clone());
            tokio::spawn(async move { tasks.set_progress(&id, percent * 0.9).await });
        });
        let params = jf_plugin_sdk::TaskRunParams { key: key.to_string(), last_run_utc, progress_token: String::new() };
        let result = self.plugins.run_task(plugin_id, params, on_progress).await.map_err(|e| e.to_string())?;
        self.tasks.set_progress(task_id, 90.0).await;

        let opts = crate::refresh::RefreshOptions { full_refresh: true, replace_images: false };
        let mut done = std::collections::HashSet::new();
        for target in &result.refresh {
            for (k, v) in &target.provider_ids {
                if target.kind == jf_plugin_sdk::ItemKind::Person {
                    for person in self.db.find_persons_by_provider_id(k, v).await.map_err(|e| e.to_string())? {
                        if done.insert(person.id.clone()) {
                            let _ = crate::refresh::refresh_person(self, &person.id, opts).await;
                        }
                    }
                    continue;
                }
                let items = self.db.find_items_by_provider_id(target.kind.as_str(), k, v).await.map_err(|e| e.to_string())?;
                for item in items {
                    if done.insert(item.id.clone())
                        && let Err(e) = crate::refresh::refresh_item(self, &item.id, opts).await
                    {
                        tracing::warn!(item = %item.id, error = %e, "refresh asked by a plugin task failed");
                    }
                }
            }
        }
        if let Some(message) = result.message {
            tracing::info!(task = %task_id, refreshed = done.len(), "{message}");
        }
        Ok(())
    }

    /// Runs `work` inside an inner task so a panic cannot leave `task_id` stuck in `"Running"`
    /// or permanently block other heavy tasks. Always logs failures, persists completion,
    /// broadcasts `ScheduledTasksInfo`, and wakes the scheduler.
    pub async fn run_task_guarded<F>(&self, task_id: &str, started: String, work: F)
    where
        F: std::future::Future<Output = Option<String>> + Send + 'static,
    {
        let err = join_task(task_id, work).await;
        self.tasks.mark_finished(task_id, started, err).await;
        self.task_stopped().await;
    }

    /// As `run_task_guarded`, for work that only borrows the task's running state: the task's
    /// last run, and with it its schedule, stays as it was.
    pub async fn run_task_unrecorded<F>(&self, task_id: &str, work: F)
    where
        F: std::future::Future<Output = Option<String>> + Send + 'static,
    {
        join_task(task_id, work).await;
        self.tasks.mark_idle(task_id).await;
        self.task_stopped().await;
    }

    async fn task_stopped(&self) {
        let list = self.tasks.list().await;
        self.ws_hub
            .broadcast("ScheduledTasksInfo", serde_json::to_value(list).ok());
        self.notify_scheduler();
    }

    /// Attempts to start a scheduled task immediately, returning `false` if it is already running,
    /// does not exist, or is the library scan while another scan runs. `kind` says who asked: it
    /// matters to the library scan. Acquires the task's running lock before spawning so concurrent manual
    /// and scheduled triggers can never overlap.
    pub async fn start_scheduled_task(&self, task_id: &str, kind: ScanKind) -> bool {
        // The scan task doesn't start beside another scan: the scheduler tries again.
        let scan = match task_id {
            "RefreshLibrary" => match self.try_begin_scan() {
                Some(guard) => Some(guard),
                None => return false,
            },
            _ => None,
        };
        if !self.tasks.mark_running(task_id).await {
            return false;
        }
        let id = task_id.to_string();
        let state = self.clone();
        let started = self.tasks.clock().now_utc().to_rfc3339();
        tokio::spawn(async move {
            let work_state = state.clone();
            let work_id = id.clone();
            state
                .run_task_guarded(&id, started, async move {
                    match work_id.as_str() {
                        "RefreshLibrary" => work_state
                            .run_library_scan(None, kind, scan.expect("taken above"))
                            .await
                            .err()
                            .map(|e| e.to_string()),
                        "TaskExtractMediaSegments" => {
                            let (tasks, task_id) = (work_state.tasks.clone(), work_id.clone());
                            let progress = move |percent: f64| {
                                let (tasks, task_id) = (tasks.clone(), task_id.clone());
                                tokio::spawn(
                                    async move { tasks.set_progress(&task_id, percent).await },
                                );
                            };
                            let ask = crate::segments::extract::AskPlugins::Always;
                            crate::segments::extract::run_all(&work_state, ask, progress)
                                .await
                                .err()
                                .map(|e| e.to_string())
                        }
                        "CleanTranscodeDirectory" => {
                            work_state.transcode.cleanup_orphans().await;
                            None
                        }
                        crate::trickplay::TASK_ID => {
                            crate::trickplay::run_task(&work_state).await.err()
                        }
                        plugin_task if crate::tasks::is_plugin_task(plugin_task) => {
                            work_state.run_plugin_task(plugin_task).await.err()
                        }
                        _ => Some(format!("Unknown task {work_id}")),
                    }
                })
                .await;
        });
        true
    }

    pub fn run_scheduled_task(&self, task_id: &str) {
        let id = task_id.to_string();
        let state = self.clone();
        tokio::spawn(async move {
            state.start_scheduled_task(&id, ScanKind::Manual).await;
        });
    }
}

/// Runs a task's work in a task of its own and logs how it failed: its error, or that it
/// panicked.
async fn join_task<F>(task_id: &str, work: F) -> Option<String>
where
    F: std::future::Future<Output = Option<String>> + Send + 'static,
{
    let err = match tokio::spawn(work).await {
        Ok(err) => err,
        Err(join_err) => Some(format!("Task panicked: {join_err}")),
    };
    if let Some(ref msg) = err {
        if msg.eq_ignore_ascii_case("cancelled") {
            info!(task = %task_id, "scheduled task cancelled");
        } else {
            error!(task = %task_id, error = %msg, "scheduled task failed");
        }
    }
    err
}

/// Held while a library scan runs; releases the scan flag when dropped, also by a panic.
pub struct ScanGuard(Arc<AtomicBool>);

impl Drop for ScanGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct AppStateRunner {
    state: AppState,
}

impl crate::scheduler::TaskRunner for AppStateRunner {
    fn sync_plugin_tasks(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(self.state.sync_plugin_tasks())
    }

    fn has_transcode_headroom(&self) -> bool {
        self.state.transcode.has_headroom_for_heavy_task()
    }

    fn spawn_task(
        &self,
        task_id: String,
        _started_at: chrono::DateTime<Utc>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            self.state
                .start_scheduled_task(&task_id, ScanKind::Automatic)
                .await
        })
    }
}
