use std::collections::HashMap;
use std::ffi::{c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use ffmpeg_next::packet::Mut as PacketMut;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, Mutex, Notify, Semaphore};
use tracing::{debug, error, info, warn};

use crate::hwaccel::{self, HwAccel, HwDevices, HwFrames};
use crate::limits::{
    LimitReached, Refusals, ReleaseOnDrop, SharedSlot, StreamKind, TranscodeLimits,
    TranscodeSlot, TranscodeSlots, TranscodeUsage,
};
use crate::probe::ensure_ffmpeg_init;
use crate::worker::{HlsJob, WorkerProcess, WorkerRequest};

mod on_demand;
mod reaper;
mod whole;

pub(crate) use on_demand::RunProgress;
pub(crate) use whole::{keyframe_index_sync, run_whole_hls_sync, WholeJob};
#[cfg(doc)]
pub(crate) use whole::KeyframeIndex;

/// Bounds concurrent FFmpeg image decode/scale/thumbnail jobs to avoid >1 GB RAM
/// spikes when a library grid loads dozens of uncached posters simultaneously.
fn image_job_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(2)))
}

#[derive(Debug, Error)]
pub enum TranscodeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ffmpeg error: {0}")]
    Ffmpeg(String),
    #[error("transcode session not found")]
    SessionNotFound,
    #[error("timed out waiting for HLS playlist")]
    PlaylistTimeout,
    /// No slot came free within `slot_wait`.
    #[error("transcode limit reached: {0}")]
    Busy(LimitReached),
    #[error("transcode job failed, start a new play session")]
    JobFailed,
    /// The player has asked for another part of the item since.
    #[error("another part of the item was asked for since")]
    Superseded,
    #[error("the stream has no such segment")]
    SegmentNotFound,
    #[error("the play session belongs to another item or user")]
    Denied(SessionDenied),
}

/// Who asks to use an HLS play session, and for which item.
#[derive(Debug, Clone, Copy)]
pub struct SessionRequester<'a> {
    pub user_id: &'a str,
    /// The item's canonical (normalized) id. A session only serves the item it was started for.
    pub item_id: &'a str,
    /// May use a session another user started, for the same item.
    pub any_owner: bool,
}

/// Why a request may not use an existing play session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionDenied {
    /// The session was started for another item.
    OtherItem,
    /// The session belongs to another user.
    OtherUser,
}

/// The audio bitrate of a transcode that is not asked for another.
pub const DEFAULT_AUDIO_BITRATE: u32 = 192_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsParams {
    pub video_bitrate: u32,
    pub audio_bitrate: u32,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub hwaccel: HwAccel,
    pub segment_seconds: u32,
    pub start_time_secs: Option<f64>,
    pub audio_stream_index: Option<usize>,
    /// Forces video re-encoding even when source is already 8-bit H.264 (e.g. user selected a bitrate cap).
    pub force_video_transcode: bool,
}

impl Default for HlsParams {
    fn default() -> Self {
        Self {
            video_bitrate: 4_000_000,
            audio_bitrate: DEFAULT_AUDIO_BITRATE,
            max_width: None,
            max_height: Some(1080),
            hwaccel: HwAccel::None,
            segment_seconds: 4,
            start_time_secs: None,
            audio_stream_index: None,
            force_video_transcode: false,
        }
    }
}

struct ActiveTranscode {
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    owner_user_id: String,
    /// The item the session plays, by canonical id.
    item_id: String,
    /// Session start or last segment request; playlist requests don't count, as a paused
    /// player may keep polling the playlist. The background reaper stops idle sessions.
    last_accessed: Instant,
    /// Highest segment index the client has requested. The job stays at most
    /// `max_ahead_segments` ahead of it.
    client_segment: Arc<AtomicU64>,
    /// Woken when `client_segment` may have moved, so a worker job hears of it.
    segment_requested: Arc<Notify>,
    /// Held while the job runs. Empty until the job has a slot and after it ends.
    slot: SharedSlot,
    /// The job's worker process, when jobs run in workers.
    worker: Option<WorkerProcess>,
    /// Set if the session streams a whole item, which it makes on demand. Then `cancel`, `failed`,
    /// `client_segment`, `slot` and `worker` are those of its latest job.
    whole: Option<on_demand::WholeItem>,
}

impl ActiveTranscode {
    fn new(dir: PathBuf, owner_user_id: &str, item_id: &str) -> Self {
        Self {
            dir,
            cancel: Arc::new(AtomicBool::new(false)),
            failed: Arc::new(AtomicBool::new(false)),
            owner_user_id: owner_user_id.to_string(),
            item_id: item_id.to_string(),
            last_accessed: Instant::now(),
            client_segment: Arc::new(AtomicU64::new(0)),
            segment_requested: Arc::new(Notify::new()),
            slot: SharedSlot::default(),
            worker: None,
            whole: None,
        }
    }

    /// Whether `who` may use this session: only for its item, and only as its owner unless
    /// `who.any_owner`. A session without an owner is open to every user.
    fn admits(&self, who: &SessionRequester<'_>) -> Result<(), SessionDenied> {
        if self.item_id != who.item_id {
            return Err(SessionDenied::OtherItem);
        }
        if !who.any_owner && !self.owner_user_id.is_empty() && self.owner_user_id != who.user_id
        {
            return Err(SessionDenied::OtherUser);
        }
        Ok(())
    }
}

impl Drop for ActiveTranscode {
    /// A session leaving the table (stopped, evicted, reaped, replaced) cancels its job, kills
    /// its worker and frees its slot at once.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(worker) = &self.worker {
            worker.kill();
        }
        self.slot.release();
    }
}

type SessionTable = Mutex<HashMap<String, ActiveTranscode>>;

/// Takes a session out of the table. Dropping the entry cancels its job, kills its worker and
/// frees its slot, before its directory is moved aside. Returns the directory to delete with
/// [`delete_dirs`] once the table lock is released.
fn remove_session(sessions: &mut HashMap<String, ActiveTranscode>, id: &str) -> Option<PathBuf> {
    let active = sessions.remove(id)?;
    let dir = active.dir.clone();
    drop(active);
    Some(move_aside(&dir))
}

/// Stops a session whose player has gone quiet, as [`remove_session`] does. One that streams a
/// whole item stays in the table without a job, a slot or files, and goes on when its player does.
fn stop_idle_session(sessions: &mut HashMap<String, ActiveTranscode>, id: &str) -> Option<PathBuf> {
    let active = sessions.get_mut(id)?;
    if active.rest() {
        return Some(move_aside(&active.dir));
    }
    remove_session(sessions, id)
}

/// Renames a directory that is about to be deleted to a name no session id can have (session
/// ids never contain a dot), so a session started with the same id before the delete runs gets
/// a fresh directory instead of losing it. Returns the path to delete.
fn move_aside(dir: &Path) -> PathBuf {
    let Some(name) = dir.file_name() else {
        return dir.to_path_buf();
    };
    let aside = dir.with_file_name(format!(
        ".deleting-{}-{}",
        name.to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));
    match std::fs::rename(dir, &aside) {
        Ok(()) => aside,
        Err(_) => dir.to_path_buf(),
    }
}

/// Deletes transcode directories on the blocking pool. Call it without holding the table lock.
async fn delete_dirs(dirs: Vec<PathBuf>) {
    if dirs.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        let failed = |r: &std::io::Result<()>| {
            r.as_ref()
                .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
        };
        for dir in dirs {
            let mut removed = std::fs::remove_dir_all(&dir);
            if failed(&removed) {
                // A just-killed worker may have still been writing into it.
                std::thread::sleep(Duration::from_millis(200));
                removed = std::fs::remove_dir_all(&dir);
            }
            if failed(&removed)
                && let Err(e) = removed
            {
                warn!(dir = %dir.display(), error = %e, "could not delete transcode directory");
            }
        }
    })
    .await;
}

fn playlist_has_segment(path: &Path) -> bool {
    use std::io::Read;
    let mut playlist = String::new();
    crate::stream::open_worker_output_sync(path)
        .and_then(|mut file| file.read_to_string(&mut playlist))
        .is_ok_and(|_| {
            playlist.lines().any(|l| {
                let t = l.trim();
                !t.starts_with('#') && t.ends_with(".ts")
            })
        })
}

/// Validates that `play_session_id` is a safe single-segment identifier
/// (alphanumeric, `-`, or `_`, max 64 chars) so it can never traverse outside `base_dir`.
pub fn is_valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validates that an HLS asset filename is a safe single path component.
pub fn is_valid_hls_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Whether `in_use` out of `max_global` transcode slots leaves room for both a heavy background
/// task and a playback that needs transcoding.
pub fn has_transcode_headroom(in_use: usize, max_global: usize) -> bool {
    if max_global == 0 {
        return true;
    }
    if max_global == 1 {
        return in_use == 0;
    }
    max_global.saturating_sub(in_use) >= 2
}

/// File name pattern of HLS segments, as passed to the muxer.
const HLS_SEGMENT_PATTERN: &str = "seg_%05d.ts";

/// The finished segment `index` of a session. The muxer writes `seg_NNNNN.ts.tmp` and renames
/// it once the segment is complete.
fn hls_segment_path(session_dir: &Path, index: u64) -> PathBuf {
    session_dir.join(hls_segment_name(index))
}

/// The file name of segment `index`.
pub fn hls_segment_name(index: u64) -> String {
    format!("seg_{index:05}.ts")
}

/// The index of an HLS segment file name such as `seg_00012.ts`; `None` for anything else.
pub fn hls_segment_index(filename: &str) -> Option<u64> {
    let digits = filename.strip_prefix("seg_")?.strip_suffix(".ts")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

#[derive(Clone)]
pub struct TranscodeManager {
    base_dir: PathBuf,
    default_hwaccel: HwAccel,
    /// The GPU hardware transcodes use, see `--hwaccel-device`; `None` for the default one.
    hwaccel_device: Option<String>,
    limits: TranscodeLimits,
    slots: TranscodeSlots,
    remux_slots: TranscodeSlots,
    refusals: Refusals,
    sessions: Arc<Mutex<HashMap<String, ActiveTranscode>>>,
}

impl TranscodeManager {
    pub fn new(base_dir: PathBuf, default_hwaccel: HwAccel) -> Self {
        Self::with_limits(base_dir, default_hwaccel, TranscodeLimits::default())
    }

    pub fn with_limits(
        base_dir: PathBuf,
        default_hwaccel: HwAccel,
        limits: TranscodeLimits,
    ) -> Self {
        let _ = std::fs::create_dir_all(&base_dir);
        Self {
            base_dir,
            default_hwaccel,
            hwaccel_device: None,
            slots: TranscodeSlots::new(&limits, StreamKind::Transcode),
            remux_slots: TranscodeSlots::new(&limits, StreamKind::Remux),
            refusals: Refusals::default(),
            limits,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Takes a slot of `kind` for `owner_user_id`, see [`Self::acquire_slot`] and
    /// [`Self::acquire_remux_slot`]. A refusal is remembered for [`Self::usage`].
    async fn take_slot(
        &self,
        owner_user_id: &str,
        kind: StreamKind,
    ) -> Result<TranscodeSlot, TranscodeError> {
        let taken = match kind {
            StreamKind::Transcode => self.acquire_slot(owner_user_id).await,
            StreamKind::Remux => self.acquire_remux_slot(owner_user_id).await,
        };
        if let Err(TranscodeError::Busy(limit)) = &taken {
            self.refusals.note(owner_user_id, *limit);
        }
        taken
    }

    /// What `user_id` runs, the limits on it, and the last stream a limit refused them.
    pub fn usage(&self, user_id: &str) -> TranscodeUsage {
        TranscodeUsage {
            transcodes: self.slots.usage(user_id),
            remuxes: self.remux_slots.usage(user_id),
            last_refusal: self.refusals.last(user_id),
        }
    }

    /// Global video transcode slots currently in use and the server-wide limit.
    pub fn transcode_slot_usage(&self) -> (usize, usize) {
        self.slots.global_usage()
    }

    /// Whether enough transcode capacity is free to start a heavy background task while leaving
    /// room for a playback that needs transcoding.
    pub fn has_headroom_for_heavy_task(&self) -> bool {
        let (in_use, max_global) = self.transcode_slot_usage();
        has_transcode_headroom(in_use, max_global)
    }

    /// Takes a transcode slot for `owner_user_id`. When the owner is at the per-user limit,
    /// their least recently accessed HLS session idle for `evict_idle_after` is stopped and its
    /// slot handed over; without one, this waits for one of their transcodes to end or one of
    /// their sessions to turn idle. Waits `slot_wait` at most, then `Busy`.
    async fn acquire_slot(&self, owner_user_id: &str) -> Result<TranscodeSlot, TranscodeError> {
        let deadline = tokio::time::Instant::now() + self.limits.slot_wait;
        let user = loop {
            if let Some(permit) = self.slots.try_acquire_user(owner_user_id) {
                break permit;
            }
            let wake = match self.evict_least_recent_hls_session(owner_user_id).await {
                Ok(slot) => return Ok(slot),
                Err(Some(idle_at)) => deadline.min(tokio::time::Instant::from_std(idle_at)),
                Err(None) => deadline,
            };
            match self.slots.acquire_user(owner_user_id, wake).await {
                Ok(permit) => break permit,
                Err(e) if wake >= deadline => return Err(e),
                // A session may be idle by now: look again.
                Err(_) => {}
            }
        };
        self.slots.acquire_global(user, deadline).await
    }

    /// Takes a remux slot for `owner_user_id`, waiting `slot_wait` at most, then `Busy`. No HLS
    /// session is stopped for it: HLS sessions hold transcode slots.
    async fn acquire_remux_slot(&self, owner_user_id: &str) -> Result<TranscodeSlot, TranscodeError> {
        let deadline = tokio::time::Instant::now() + self.limits.slot_wait;
        let user = self.remux_slots.acquire_user(owner_user_id, deadline).await?;
        self.remux_slots.acquire_global(user, deadline).await
    }

    /// Stops the owner's least recently accessed HLS session that holds a slot and has had no
    /// segment request (nor started) for `evict_idle_after`, and returns that slot, taken out
    /// of the session first: freed, its global permit would go to whoever waits for one,
    /// possibly another user, and the caller would be left without. Sessions in use are not
    /// stopped, or two players of one user at their limit would keep stopping each other's
    /// sessions. Without an idle session, the error says when the first of the owner's
    /// sessions that hold a slot turns idle, if they have any.
    async fn evict_least_recent_hls_session(
        &self,
        owner_user_id: &str,
    ) -> Result<TranscodeSlot, Option<Instant>> {
        let (slot, dir) = {
            let mut sessions = self.sessions.lock().await;
            let now = Instant::now();
            let mut owned: Vec<(&String, &ActiveTranscode)> = sessions
                .iter()
                .filter(|(_, a)| a.owner_user_id == owner_user_id && a.slot.is_held())
                .collect();
            owned.sort_by_key(|(_, a)| a.last_accessed);
            let idle_after = self.limits.evict_idle_after;
            let is_idle = |a: &ActiveTranscode| now.duration_since(a.last_accessed) >= idle_after;
            // A job that ends meanwhile frees its slot; such a session is skipped.
            let taken = owned.iter().filter(|(_, a)| is_idle(a)).find_map(|(key, a)| {
                let slot = a.slot.take()?;
                Some(((*key).clone(), slot, now.duration_since(a.last_accessed)))
            });
            let Some((key, slot, idle_for)) = taken else {
                let next_idle = owned.first().map(|(_, a)| a.last_accessed + idle_after);
                return Err(next_idle);
            };
            info!(
                session = %key,
                idle_secs = idle_for.as_secs(),
                "stopping the user's idle HLS session to free a transcode slot"
            );
            (slot, stop_idle_session(&mut sessions, &key))
        };
        delete_dirs(dir.into_iter().collect()).await;
        Ok(slot)
    }

    pub fn default_hwaccel(&self) -> HwAccel {
        self.default_hwaccel
    }

    /// Makes hardware transcodes use `device`: a DRM render node for VAAPI and QSV, a CUDA
    /// device index for NVENC. `None` takes the backend's default device.
    pub fn with_hwaccel_device(mut self, device: Option<String>) -> Self {
        self.hwaccel_device = device;
        self
    }

    pub fn hwaccel_device(&self) -> Option<&str> {
        self.hwaccel_device.as_deref()
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Removes `id` if its job failed (crashed or errored). Such a session never gets the rest
    /// of its playlist, so its client is told it is gone and starts over with a new session.
    /// True if the session was removed.
    async fn remove_if_failed(&self, id: &str) -> bool {
        let dir = {
            let mut sessions = self.sessions.lock().await;
            if !sessions
                .get(id)
                .is_some_and(|a| a.failed.load(Ordering::SeqCst))
            {
                return false;
            }
            info!(session = %id, "HLS transcode failed, removing its session");
            remove_session(&mut sessions, id)
        };
        delete_dirs(dir.into_iter().collect()).await;
        true
    }

    /// Keeps a session alive and lets its job run up to `max_ahead_segments` past
    /// `segment_index`. The client position only moves forward. Playlist requests have no
    /// counterpart: they must not keep a session alive. A session whose job failed is removed
    /// instead, with [`TranscodeError::JobFailed`].
    pub async fn note_segment_request(
        &self,
        play_session_id: &str,
        segment_index: u64,
    ) -> Result<(), TranscodeError> {
        if self.remove_if_failed(play_session_id).await {
            return Err(TranscodeError::JobFailed);
        }
        let mut sessions = self.sessions.lock().await;
        if let Some(active) = sessions.get_mut(play_session_id) {
            active.last_accessed = Instant::now();
            active.client_segment.fetch_max(segment_index, Ordering::SeqCst);
            active.segment_requested.notify_one();
        }
        Ok(())
    }

    /// Hands a session's worker to its entry, which kills it when the session goes. Kills the
    /// worker at once if the session was stopped while it started.
    async fn attach_worker(&self, id: &str, cancel: &Arc<AtomicBool>, process: WorkerProcess) {
        let mut sessions = self.sessions.lock().await;
        match sessions.get_mut(id) {
            Some(active) if Arc::ptr_eq(&active.cancel, cancel) => active.worker = Some(process),
            _ => process.kill(),
        }
    }

    /// [`Self::ensure_hls_session_for`] for a session that is not tied to an item, which
    /// reuses a running session whoever started it.
    pub async fn ensure_hls_session_for_user(
        &self,
        play_session_id: &str,
        owner_user_id: &str,
        input_path: &Path,
        params: &HlsParams,
    ) -> Result<PathBuf, TranscodeError> {
        let who = SessionRequester {
            user_id: owner_user_id,
            item_id: "",
            any_owner: true,
        };
        self.ensure_hls_session_for(play_session_id, &who, input_path, params)
            .await
    }

    /// Starts play session `play_session_id` of `input_path` for `who`, owned by `who.user_id`
    /// and tied to `who.item_id`, or reuses it if it runs. Reusing a session that `who` may not
    /// use is [`TranscodeError::Denied`].
    pub async fn ensure_hls_session_for(
        &self,
        play_session_id: &str,
        who: &SessionRequester<'_>,
        input_path: &Path,
        params: &HlsParams,
    ) -> Result<PathBuf, TranscodeError> {
        let owner_user_id = who.user_id;
        if !is_valid_session_id(play_session_id) {
            return Err(TranscodeError::SessionNotFound);
        }
        if self.remove_if_failed(play_session_id).await {
            return Err(TranscodeError::JobFailed);
        }
        let session_dir = self.base_dir.join(play_session_id);
        let playlist_path = session_dir.join("main.m3u8");

        // `new_job` is set when this request starts the job.
        let (cancel, failed, new_job) = {
            let mut sessions = self.sessions.lock().await;
            // A playlist request for a running session doesn't refresh `last_accessed`.
            let reuse = match sessions.get(play_session_id) {
                Some(existing) => {
                    existing.admits(who).map_err(TranscodeError::Denied)?;
                    if playlist_has_segment(&playlist_path) {
                        return Ok(session_dir);
                    }
                    if !existing.failed.load(Ordering::SeqCst)
                        && !existing.cancel.load(Ordering::SeqCst)
                    {
                        true
                    } else {
                        existing.cancel.store(true, Ordering::SeqCst);
                        false
                    }
                }
                None => false,
            };
            if reuse {
                // Another request already started this HLS session; wait for the same job
                let existing = &sessions[play_session_id];
                (existing.cancel.clone(), existing.failed.clone(), None)
            } else {
                // Inserted before the slot is taken, so concurrent requests for this
                // session wait for this job instead of starting their own.
                std::fs::create_dir_all(&session_dir)?;
                let active = ActiveTranscode::new(session_dir.clone(), owner_user_id, who.item_id);
                let handles = (
                    active.cancel.clone(),
                    active.failed.clone(),
                    Some((
                        active.slot.clone(),
                        active.client_segment.clone(),
                        active.segment_requested.clone(),
                    )),
                );
                sessions.insert(play_session_id.to_string(), active);
                handles
            }
        };

        // Set when the session is stopped; the job below takes `cancel` itself.
        let stopped = cancel.clone();
        if let Some((slot, client_segment, segment_requested)) = new_job {
            match self.take_slot(owner_user_id, StreamKind::Transcode).await {
                Ok(taken) => slot.hold(taken),
                Err(e) => {
                    failed.store(true, Ordering::SeqCst);
                    let dir = {
                        let mut sessions = self.sessions.lock().await;
                        if sessions
                            .get(play_session_id)
                            .is_some_and(|a| Arc::ptr_eq(&a.cancel, &cancel))
                        {
                            remove_session(&mut sessions, play_session_id)
                        } else {
                            None
                        }
                    };
                    delete_dirs(dir.into_iter().collect()).await;
                    return Err(e);
                }
            }
            if cancel.load(Ordering::SeqCst) {
                // Stopped while waiting for the slot.
                slot.release();
                return Err(TranscodeError::SessionNotFound);
            }
            let job_slot = ReleaseOnDrop(slot);
            let in_path = input_path.to_path_buf();
            let out_dir = session_dir.clone();
            let hls_params = params.clone();
            let sid = play_session_id.to_string();
            let failed_flag = failed.clone();
            info!(session = %sid, hwaccel = ?hls_params.hwaccel, "starting native libav HLS transcode");

            if let Some(exe) = crate::worker::worker_executable() {
                let request = WorkerRequest::Hls {
                    input: in_path,
                    out_dir,
                    params: hls_params,
                    hwaccel_device: self.hwaccel_device.clone(),
                    max_ahead_segments: self.limits.max_ahead_segments,
                    whole: None,
                };
                let job = HlsJob {
                    session: sid.clone(),
                    cancel: cancel.clone(),
                    failed: failed.clone(),
                    client_segment,
                    segment_requested,
                    slot: job_slot,
                    progress: None,
                };
                // A task of its own, so a request that goes away meanwhile cannot leave a
                // started worker without its session entry.
                let manager = self.clone();
                tokio::spawn(async move {
                    match crate::worker::spawn_hls(&exe, request, job).await {
                        Ok(process) => manager.attach_worker(&sid, &cancel, process).await,
                        Err(e) => {
                            failed_flag.store(true, Ordering::SeqCst);
                            error!(session = %sid, error = %e, "could not start the HLS media worker");
                        }
                    }
                });
            } else {
                let pacer = HlsPacer::new(&client_segment, self.limits.max_ahead_segments);
                let device = self.hwaccel_device.clone();
                tokio::task::spawn_blocking(move || {
                    let _slot = job_slot;
                    if let Err(e) = run_hls_transcode_sync(
                        &in_path,
                        &out_dir,
                        &hls_params,
                        device.as_deref(),
                        &cancel,
                        pacer,
                    ) {
                        failed_flag.store(true, Ordering::SeqCst);
                        error!(session = %sid, error = %e, "native libav HLS transcode failed");
                    }
                });
            }
        }

        for _ in 0..200 {
            if playlist_has_segment(&playlist_path) {
                return Ok(session_dir);
            }
            if failed.load(Ordering::SeqCst) {
                return Err(TranscodeError::Ffmpeg(
                    "HLS transcode failed before first segment".into(),
                ));
            }
            // Stopped (by its player, another session or the reaper) before its first segment.
            if stopped.load(Ordering::SeqCst) {
                return Err(TranscodeError::SessionNotFound);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        Err(TranscodeError::PlaylistTimeout)
    }

    pub async fn ensure_hls_session(
        &self,
        play_session_id: &str,
        input_path: &Path,
        params: &HlsParams,
    ) -> Result<PathBuf, TranscodeError> {
        self.ensure_hls_session_for_user(play_session_id, "", input_path, params)
            .await
    }

    /// Starts an fMP4 stream for `owner_user_id`. Its slot, a remux slot if it copies the video
    /// (see [`fmp4_copies_video`]) and a transcode slot otherwise, is taken before this returns,
    /// so a busy server answers `Busy` before any response starts. The slot is freed when the
    /// job ends for any reason, including the receiver being dropped, which also kills the
    /// job's worker.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_fmp4_stream(
        &self,
        owner_user_id: &str,
        input_path: &Path,
        copy_video: bool,
        hwaccel: HwAccel,
        start_secs: Option<f64>,
        max_height: Option<u32>,
        video_bitrate: Option<u32>,
        audio_stream_index: Option<usize>,
    ) -> Result<mpsc::Receiver<Result<Bytes, std::io::Error>>, TranscodeError> {
        let kind = if fmp4_copies_video(copy_video, max_height, video_bitrate) {
            StreamKind::Remux
        } else {
            StreamKind::Transcode
        };
        let slot = self.take_slot(owner_user_id, kind).await?;
        let in_path = input_path.to_path_buf();
        if let Some(exe) = crate::worker::worker_executable() {
            let request = WorkerRequest::Fmp4 {
                input: in_path,
                copy_video,
                hwaccel,
                hwaccel_device: self.hwaccel_device.clone(),
                start_secs,
                max_height,
                video_bitrate,
                audio_stream_index,
            };
            return Ok(crate::worker::spawn_fmp4(&exe, request, slot).await?);
        }
        let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
        let device = self.hwaccel_device.clone();

        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if let Err(e) = run_fmp4_stream_sync(
                &in_path,
                copy_video,
                hwaccel,
                device.as_deref(),
                start_secs,
                max_height,
                video_bitrate,
                audio_stream_index,
                tx.clone(),
            ) {
                warn!(error = %e, "native libav fMP4 stream ended with error");
                let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
            }
        });

        Ok(rx)
    }

    /// Whether `who` may use play session `play_session_id` (see [`SessionRequester`]). A
    /// session that doesn't exist yet is allowed: the request may start it.
    pub async fn check_session_access(
        &self,
        play_session_id: &str,
        who: &SessionRequester<'_>,
    ) -> Result<(), SessionDenied> {
        match self.sessions.lock().await.get(play_session_id) {
            Some(active) => active.admits(who),
            None => Ok(()),
        }
    }

    pub async fn stop_session_for_user(
        &self,
        play_session_id: &str,
        user_id: &str,
        is_admin: bool,
    ) -> Result<bool, TranscodeError> {
        if !is_valid_session_id(play_session_id) {
            return Ok(false);
        }
        let dir = {
            let mut sessions = self.sessions.lock().await;
            if let Some(active) = sessions.get(play_session_id)
                && !is_admin
                && !active.owner_user_id.is_empty()
                && active.owner_user_id != user_id
            {
                return Err(TranscodeError::SessionNotFound);
            }
            remove_session(&mut sessions, play_session_id)
        };
        let stopped = dir.is_some();
        delete_dirs(dir.into_iter().collect()).await;
        Ok(stopped)
    }

    pub fn session_file_path(&self, play_session_id: &str, filename: &str) -> Option<PathBuf> {
        if !is_valid_session_id(play_session_id) || !is_valid_hls_filename(filename) {
            return None;
        }
        Some(self.base_dir.join(play_session_id).join(filename))
    }

    pub async fn stop_session(&self, play_session_id: &str) -> bool {
        if !is_valid_session_id(play_session_id) {
            return false;
        }
        let dir = remove_session(&mut *self.sessions.lock().await, play_session_id);
        let stopped = dir.is_some();
        delete_dirs(dir.into_iter().collect()).await;
        stopped
    }

    pub async fn cleanup_all(&self) -> usize {
        let dirs: Vec<PathBuf> = {
            let mut sessions = self.sessions.lock().await;
            let ids: Vec<String> = sessions.keys().cloned().collect();
            ids.iter()
                .filter_map(|id| remove_session(&mut sessions, id))
                .collect()
        };
        let count = dirs.len();
        delete_dirs(dirs).await;
        count
    }
}

pub fn build_master_playlist(
    item_id: &str,
    play_session_id: &str,
    bandwidth: u32,
    width: u32,
    height: u32,
) -> String {
    build_master_playlist_with_codecs(item_id, play_session_id, bandwidth, width, height, true)
}

pub fn build_master_playlist_with_codecs(
    item_id: &str,
    play_session_id: &str,
    bandwidth: u32,
    width: u32,
    height: u32,
    has_audio: bool,
) -> String {
    // Use H.264 High Level 5.1 for >1080p streams and Level 4.1 for <=1080p
    let video_codec = if height > 1080 || width > 1920 {
        "avc1.640033"
    } else {
        "avc1.640029"
    };
    let codecs = if has_audio {
        format!("{video_codec},mp4a.40.2")
    } else {
        video_codec.to_string()
    };
    format!(
        "#EXTM3U\n\
         #EXT-X-VERSION:3\n\
         #EXT-X-INDEPENDENT-SEGMENTS\n\
         #EXT-X-STREAM-INF:BANDWIDTH={bandwidth},RESOLUTION={width}x{height},CODECS=\"{codecs}\"\n\
         /Videos/{item_id}/hls/{play_session_id}/main.m3u8\n"
    )
}

/// The video's thumbnail (see [`crate::screen_grab`]) written to `output_path`, in one of the
/// image jobs' slots. False when there is none.
pub async fn extract_thumbnail_jpeg(media_path: &Path, output_path: &Path) -> bool {
    grab_in_slot(image_job_semaphore(), media_path, output_path).await
}

/// One grab at a time for background work (taking old thumbnails again), outside the image jobs'
/// slots, so resizes and grabs for the pages people look at never wait behind it.
fn background_grab_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(1)))
}

/// [`extract_thumbnail_jpeg`] for background work, in a slot of its own.
pub async fn extract_thumbnail_jpeg_in_background(media_path: &Path, output_path: &Path) -> bool {
    grab_in_slot(background_grab_semaphore(), media_path, output_path).await
}

async fn grab_in_slot(slots: &Arc<Semaphore>, media_path: &Path, output_path: &Path) -> bool {
    let _permit = match slots.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return false,
    };
    let in_path = media_path.to_path_buf();
    let out_path = output_path.to_path_buf();
    if let Some(exe) = crate::worker::worker_executable() {
        let request = WorkerRequest::Thumbnail {
            media: in_path,
            out: out_path,
        };
        return crate::worker::run_for_result(&exe, request)
            .await
            .unwrap_or(false);
    }
    tokio::task::spawn_blocking(move || extract_thumbnail_sync(&in_path, &out_path))
        .await
        .unwrap_or(false)
}

/// The video's thumbnail, as upstream's screen grabber takes it (see [`crate::screen_grab`]).
pub(crate) fn extract_thumbnail_sync(media_path: &Path, output_path: &Path) -> bool {
    crate::screen_grab::grab_to_file(media_path, output_path)
}

/// Computes proportional downscaled dimensions to fit within `(max_width, max_height)` without
/// ever upscaling. Returns `None` if the source image already fits within the requested bounds.
pub fn compute_image_resize_dimensions(
    src_w: u32,
    src_h: u32,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let scale_w = max_width
        .filter(|&mw| mw > 0 && src_w > mw)
        .map(|mw| mw as f64 / src_w as f64)
        .unwrap_or(1.0);
    let scale_h = max_height
        .filter(|&mh| mh > 0 && src_h > mh)
        .map(|mh| mh as f64 / src_h as f64)
        .unwrap_or(1.0);
    let scale = scale_w.min(scale_h);
    if scale >= 1.0 {
        return None;
    }
    let dst_w = (((src_w as f64 * scale).round() as u32) & !1).max(2);
    let dst_h = (((src_h as f64 * scale).round() as u32) & !1).max(2);
    if dst_w >= src_w && dst_h >= src_h {
        return None;
    }
    Some((dst_w, dst_h))
}

/// Downscales an image at `src_path` natively via libavcodec + libswscale (LANCZOS) into a JPEG
/// cached at `dst_path`. Returns `Some(jpeg_bytes)` when downscaled, or `None` if the image is
/// already within bounds or cannot be decoded.
pub async fn resize_image_jpeg(
    src_path: &Path,
    dst_path: &Path,
    max_width: Option<u32>,
    max_height: Option<u32>,
    quality: Option<u8>,
) -> Option<Vec<u8>> {
    let _permit = image_job_semaphore().clone().acquire_owned().await.ok()?;
    let src = src_path.to_path_buf();
    let dst = dst_path.to_path_buf();
    if let Some(exe) = crate::worker::worker_executable() {
        let request = WorkerRequest::ResizeImage {
            src,
            dst,
            max_width,
            max_height,
            quality,
        };
        return crate::worker::run_for_result(&exe, request)
            .await
            .ok()
            .flatten();
    }
    tokio::task::spawn_blocking(move || {
        resize_image_jpeg_sync(&src, &dst, max_width, max_height, quality)
    })
    .await
    .ok()
    .flatten()
}

pub(crate) fn resize_image_jpeg_sync(
    src_path: &Path,
    dst_path: &Path,
    max_width: Option<u32>,
    max_height: Option<u32>,
    quality: Option<u8>,
) -> Option<Vec<u8>> {
    ensure_ffmpeg_init();
    let mut ictx = crate::input::open_input(src_path).ok()?;
    let stream = ictx.streams().best(ffmpeg::media::Type::Video)?;
    let stream_idx = stream.index();
    let mut decoder = crate::input::open_bounded_video_decoder(&stream)?;

    let mut decoded = ffmpeg::frame::Video::empty();
    let mut got_frame = false;
    for (s, pkt) in ictx.packets() {
        if s.index() != stream_idx {
            continue;
        }
        if decoder.send_packet(&pkt).is_ok() && decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
            break;
        }
    }
    if !got_frame {
        let _ = decoder.send_eof();
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
        }
    }
    if !got_frame {
        return None;
    }

    let src_w = decoded.width();
    let src_h = decoded.height();
    let (dst_w, dst_h) = compute_image_resize_dimensions(src_w, src_h, max_width, max_height)?;

    let mut scaler = ffmpeg::software::scaling::Context::get(
        decoded.format(),
        src_w,
        src_h,
        ffmpeg::format::Pixel::YUVJ420P,
        dst_w,
        dst_h,
        ffmpeg::software::scaling::Flags::LANCZOS,
    )
    .ok()?;

    let mut scaled = ffmpeg::frame::Video::empty();
    scaler.run(&decoded, &mut scaled).ok()?;
    scaled.set_pts(Some(0));

    let q_pct = quality.unwrap_or(90).clamp(10, 100);
    // Map JPEG quality (100=best..10=lowest) to FFmpeg MJPEG qscale (2..=20)
    let qscale = ((100 - q_pct) as i32 * 18 / 90 + 2).clamp(2, 20);
    unsafe {
        (*scaled.as_mut_ptr()).quality = qscale * ffi::FF_QP2LAMBDA as i32;
    }

    let mjpeg_codec = ffmpeg::encoder::find(ffmpeg::codec::Id::MJPEG)?;
    let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(mjpeg_codec);
    let mut enc_video = enc_ctx.encoder().video().ok()?;
    enc_video.set_width(dst_w);
    enc_video.set_height(dst_h);
    enc_video.set_format(ffmpeg::format::Pixel::YUVJ420P);
    enc_video.set_time_base(ffmpeg::Rational::new(1, 25));
    unsafe {
        (*enc_video.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_QSCALE as c_int;
        (*enc_video.as_mut_ptr()).global_quality = qscale * ffi::FF_QP2LAMBDA as i32;
    }

    let mut encoder = enc_video.open_as(mjpeg_codec).ok()?;
    encoder.send_frame(&scaled).ok()?;
    let _ = encoder.send_eof();

    let mut jpeg_pkt = ffmpeg::Packet::empty();
    if encoder.receive_packet(&mut jpeg_pkt).is_ok()
        && let Some(data) = jpeg_pkt.data()
    {
        let out = data.to_vec();
        if let Some(parent) = dst_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp_path = dst_path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4().simple()));
        if std::fs::write(&tmp_path, &out).is_ok() {
            let _ = std::fs::rename(&tmp_path, dst_path);
        }
        return Some(out);
    }
    None
}

struct StreamSink {
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    closed: bool,
}

unsafe extern "C" fn avio_write_packet(
    opaque: *mut c_void,
    buf: *const u8,
    buf_size: c_int,
) -> c_int {
    if opaque.is_null() || buf.is_null() || buf_size <= 0 {
        return 0;
    }
    let sink = unsafe { &mut *(opaque as *mut StreamSink) };
    if sink.closed {
        return ffi::AVERROR_EOF;
    }
    let slice = unsafe { std::slice::from_raw_parts(buf, buf_size as usize) };
    match sink.tx.blocking_send(Ok(Bytes::copy_from_slice(slice))) {
        Ok(()) => buf_size,
        Err(_) => {
            sink.closed = true;
            ffi::AVERROR_EOF
        }
    }
}

struct AudioTranscoder {
    decoder: ffmpeg::decoder::Audio,
    encoder: ffmpeg::encoder::Audio,
    /// Built from the first decoded frame and rebuilt whenever a frame's layout, format or rate
    /// differs from the `swr_in_*` config it was built for. Null until then, or after a failed
    /// rebuild (the next frame retries).
    swr: *mut ffi::SwrContext,
    swr_in_layout: ffi::AVChannelLayout,
    swr_in_format: c_int,
    swr_in_rate: c_int,
    fifo: *mut ffi::AVAudioFifo,
    decoded: ffmpeg::frame::Audio,
    /// Output shell for `swr_convert_frame`: libswresample allocates its buffers on each call and
    /// they are unreferenced once the samples are in the FIFO.
    resampled: *mut ffi::AVFrame,
    enc_frame: ffmpeg::frame::Audio,
    out_pkt: ffmpeg::Packet,
    next_pts: i64,
    frame_size: usize,
    /// Set when the output has to keep the source's times; otherwise samples are only counted.
    clock: Option<AudioClock>,
}

/// The output's sample rate.
const AUDIO_RATE: i64 = 48_000;
/// How far (samples) the source's times may be from the samples counted before silence is put in
/// or sound left out: containers round times, and a tenth of a second is not noticed.
const AUDIO_DRIFT: i64 = AUDIO_RATE / 10;

/// Turns the source's audio times into samples on the item's timeline.
struct AudioClock {
    time_base: ffmpeg::Rational,
    /// The source's time that is 0 on the item's timeline, in seconds.
    zero_secs: f64,
    /// Where the item ends, in samples. A later time is damage.
    end: i64,
    started: bool,
}

impl Drop for AudioTranscoder {
    fn drop(&mut self) {
        unsafe {
            if !self.resampled.is_null() {
                ffi::av_frame_free(&mut self.resampled);
            }
            if !self.swr.is_null() {
                ffi::swr_free(&mut self.swr);
            }
            if !self.fifo.is_null() {
                ffi::av_audio_fifo_free(self.fifo);
            }
            ffi::av_channel_layout_uninit(&mut self.swr_in_layout);
        }
    }
}

impl AudioTranscoder {
    fn new(in_params: ffmpeg::codec::Parameters, bitrate: usize) -> Result<Self, TranscodeError> {
        let dec_ctx = ffmpeg::codec::context::Context::from_parameters(in_params)
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        let decoder = dec_ctx
            .decoder()
            .audio()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

        let aac_codec = ffmpeg::encoder::find(ffmpeg::codec::Id::AAC)
            .ok_or_else(|| TranscodeError::Ffmpeg("AAC encoder not found".to_string()))?;
        let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(aac_codec);
        let mut enc_audio = enc_ctx
            .encoder()
            .audio()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

        let out_rate = 48_000i32;
        enc_audio.set_rate(out_rate);
        enc_audio.set_channel_layout(ffmpeg::ChannelLayout::STEREO);
        enc_audio.set_format(ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar));
        enc_audio.set_bit_rate(bitrate);
        enc_audio.set_time_base(ffmpeg::Rational::new(1, out_rate));
        unsafe {
            (*enc_audio.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }

        let encoder = enc_audio
            .open_as(aac_codec)
            .map_err(|e| TranscodeError::Ffmpeg(format!("open AAC encoder: {e}")))?;

        let frame_size = encoder.frame_size().max(1024) as usize;
        let mut enc_frame = ffmpeg::frame::Audio::new(
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar),
            frame_size,
            ffmpeg::ChannelLayout::STEREO,
        );
        enc_frame.set_rate(48_000);

        // The resampler is built from the first decoded frame (see `resample_and_queue`). From
        // here on `Drop` frees whatever has been allocated if a later step fails.
        let mut this = Self {
            decoder,
            encoder,
            swr: ptr::null_mut(),
            swr_in_layout: unsafe { std::mem::zeroed() },
            swr_in_format: -1,
            swr_in_rate: 0,
            fifo: ptr::null_mut(),
            decoded: ffmpeg::frame::Audio::empty(),
            resampled: ptr::null_mut(),
            enc_frame,
            out_pkt: ffmpeg::Packet::empty(),
            next_pts: 0,
            frame_size,
            clock: None,
        };
        unsafe {
            this.fifo = ffi::av_audio_fifo_alloc(
                ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP,
                2,
                frame_size as c_int * 2,
            );
            if this.fifo.is_null() {
                return Err(TranscodeError::Ffmpeg("av_audio_fifo_alloc failed".into()));
            }
            this.resampled = ffi::av_frame_alloc();
            if this.resampled.is_null() {
                return Err(TranscodeError::Ffmpeg("av_frame_alloc failed".into()));
            }
        }
        Ok(this)
    }

    fn process_packet(
        &mut self,
        pkt: Option<&ffmpeg::Packet>,
        mut on_encoded: impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<(), TranscodeError> {
        if let Some(p) = pkt {
            if self.decoder.send_packet(p).is_err() {
                return Ok(());
            }
        } else {
            let _ = self.decoder.send_eof();
        }

        while self.decoder.receive_frame(&mut self.decoded).is_ok() {
            if !self.follow_clock(&mut on_encoded)? {
                continue;
            }
            self.resample_and_queue()?;
            self.drain_fifo(false, &mut on_encoded)?;
        }

        if pkt.is_none() {
            if !self.swr.is_null() {
                let ret = unsafe { self.convert_into_fifo(ptr::null()) };
                if ret < 0 {
                    return Err(TranscodeError::Ffmpeg(format!(
                        "swr_convert_frame flush failed: {}",
                        ffmpeg::Error::from(ret)
                    )));
                }
            }
            self.drain_fifo(true, &mut on_encoded)?;
            let _ = self.encoder.send_eof();
            while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                let res = on_encoded(&mut self.out_pkt);
                unsafe {
                    ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                }
                res?;
            }
        }
        Ok(())
    }

    /// Makes the output keep the source's times (in `time_base`, `zero_secs` being the item's
    /// start), up to `end_secs`: a gap in the sound becomes silence. The encoded frames start at
    /// multiples of the frame size, so that jobs which start at different places make the same
    /// ones.
    fn keep_time(&mut self, time_base: ffmpeg::Rational, zero_secs: f64, end_secs: f64) {
        // SAFETY: the decoder context is valid; it reads this with the next packet.
        unsafe {
            (*self.decoder.as_mut_ptr()).pkt_timebase = time_base.into();
        }
        self.clock = Some(AudioClock {
            time_base,
            zero_secs,
            end: (end_secs * AUDIO_RATE as f64) as i64,
            started: false,
        });
    }

    /// Brings the sample count to the time of the frame just decoded. False if the frame is to be
    /// left out.
    fn follow_clock(
        &mut self,
        on_encoded: &mut impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<bool, TranscodeError> {
        let Some(clock) = &mut self.clock else {
            return Ok(true);
        };
        let Some(secs) = packet_ts_seconds(self.decoded.timestamp(), clock.time_base) else {
            return Ok(clock.started);
        };
        let at = ((secs - clock.zero_secs) * AUDIO_RATE as f64).round() as i64;
        if at > clock.end {
            return Ok(false);
        }
        let frame = self.frame_size as i64;
        let mut missing = if clock.started {
            let queued = unsafe { ffi::av_audio_fifo_size(self.fifo) } as i64;
            match at - (self.next_pts + queued) {
                late if late < -AUDIO_DRIFT => return Ok(false),
                early if early > AUDIO_DRIFT => early,
                _ => 0,
            }
        } else {
            clock.started = true;
            self.next_pts = at.div_euclid(frame) * frame;
            at - self.next_pts
        };
        let mut silence = vec![0f32; if missing > 0 { self.frame_size } else { 0 }];
        while missing > 0 {
            let samples = missing.min(frame);
            let planes = [silence.as_mut_ptr() as *mut c_void; 2];
            // SAFETY: the FIFO takes two planes of floats, and `silence` holds a frame of them.
            let written = unsafe {
                ffi::av_audio_fifo_write(self.fifo, planes.as_ptr(), samples as c_int)
            };
            if written < 0 {
                return Err(TranscodeError::Ffmpeg("av_audio_fifo_write failed".into()));
            }
            missing -= samples;
            self.drain_fifo(false, on_encoded)?;
        }
        Ok(true)
    }

    fn resample_and_queue(&mut self) -> Result<(), TranscodeError> {
        unsafe {
            let in_ptr = self.decoded.as_mut_ptr();
            if (*in_ptr).nb_samples <= 0 {
                return Ok(());
            }
            // Discrete layouts (e.g. Opus mapping family 255) carry only a channel count, which
            // gives libswresample no basis for a downmix matrix.
            if (*in_ptr).ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
                let nb_channels = (*in_ptr).ch_layout.nb_channels;
                ffi::av_channel_layout_uninit(&mut (*in_ptr).ch_layout);
                ffi::av_channel_layout_default(&mut (*in_ptr).ch_layout, nb_channels);
            }
            // Broadcast streams change layout mid-stream (e.g. AC-3 5.1 <-> 2.0), so the
            // resampler must always match the frame it is given.
            if self.swr.is_null()
                || ffi::av_channel_layout_compare(&self.swr_in_layout, &(*in_ptr).ch_layout) != 0
                || self.swr_in_format != (*in_ptr).format
                || self.swr_in_rate != (*in_ptr).sample_rate
            {
                self.rebuild_resampler()?;
            }
            let mut ret = self.convert_into_fifo(in_ptr);
            if ret == ffi::AVERROR_INPUT_CHANGED {
                self.rebuild_resampler()?;
                ret = self.convert_into_fifo(in_ptr);
            }
            if ret < 0 {
                return Err(TranscodeError::Ffmpeg(format!(
                    "swr_convert_frame failed: {}",
                    ffmpeg::Error::from(ret)
                )));
            }
        }
        Ok(())
    }

    /// Replaces the resampler with one converting the current decoded frame's layout, format
    /// and rate to FLTP / 48 kHz / stereo. Samples still buffered in the old one are dropped.
    fn rebuild_resampler(&mut self) -> Result<(), TranscodeError> {
        unsafe {
            let in_ptr = self.decoded.as_ptr();
            if !self.swr.is_null() {
                debug!(
                    from_channels = self.swr_in_layout.nb_channels,
                    to_channels = (*in_ptr).ch_layout.nb_channels,
                    from_format = self.swr_in_format,
                    to_format = (*in_ptr).format,
                    from_rate = self.swr_in_rate,
                    to_rate = (*in_ptr).sample_rate,
                    "audio input changed, rebuilding resampler"
                );
                // Leaves `self.swr` null, so a failure below makes the next frame retry.
                ffi::swr_free(&mut self.swr);
            }

            let mut out_layout: ffi::AVChannelLayout = std::mem::zeroed();
            ffi::av_channel_layout_default(&mut out_layout, 2);
            let mut swr: *mut ffi::SwrContext = ptr::null_mut();
            let ret = ffi::swr_alloc_set_opts2(
                &mut swr,
                &out_layout,
                ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP,
                48_000,
                &(*in_ptr).ch_layout,
                self.decoded.format().into(),
                (*in_ptr).sample_rate,
                0,
                ptr::null_mut(),
            );
            ffi::av_channel_layout_uninit(&mut out_layout);
            if ret < 0 || swr.is_null() {
                // swr_alloc_set_opts2 frees the context itself on failure.
                return Err(TranscodeError::Ffmpeg(format!(
                    "swr_alloc_set_opts2 failed: {}",
                    ffmpeg::Error::from(ret)
                )));
            }
            let ret = ffi::swr_init(swr);
            if ret < 0 {
                ffi::swr_free(&mut swr);
                return Err(TranscodeError::Ffmpeg(format!(
                    "swr_init failed for {} channels: {}",
                    (*in_ptr).ch_layout.nb_channels,
                    ffmpeg::Error::from(ret)
                )));
            }
            let ret = ffi::av_channel_layout_copy(&mut self.swr_in_layout, &(*in_ptr).ch_layout);
            if ret < 0 {
                ffi::swr_free(&mut swr);
                return Err(TranscodeError::Ffmpeg(format!(
                    "av_channel_layout_copy failed: {}",
                    ffmpeg::Error::from(ret)
                )));
            }
            self.swr_in_format = (*in_ptr).format;
            self.swr_in_rate = (*in_ptr).sample_rate;
            self.swr = swr;
        }
        Ok(())
    }

    /// Converts `input` (null flushes the resampler) through `swr_convert_frame`, which reads
    /// every plane via `extended_data`, and appends the output to the FIFO. Returns the libav
    /// status. `self.swr` must be non-null.
    unsafe fn convert_into_fifo(&mut self, input: *const ffi::AVFrame) -> c_int {
        unsafe {
            let out = self.resampled;
            // With nb_samples = 0 and no buffers, libswresample sizes and allocates the frame.
            (*out).format = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as c_int;
            (*out).sample_rate = 48_000;
            ffi::av_channel_layout_default(&mut (*out).ch_layout, 2);
            (*out).nb_samples = 0;
            let ret = ffi::swr_convert_frame(self.swr, out, input);
            let converted = (*out).nb_samples;
            if ret >= 0 && converted > 0 {
                let new_size = ffi::av_audio_fifo_size(self.fifo) + converted;
                if ffi::av_audio_fifo_realloc(self.fifo, new_size) >= 0 {
                    ffi::av_audio_fifo_write(
                        self.fifo,
                        (*out).extended_data as *mut *mut c_void,
                        converted,
                    );
                }
            }
            ffi::av_frame_unref(out);
            ret
        }
    }

    fn drain_fifo(
        &mut self,
        flush: bool,
        on_encoded: &mut impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<(), TranscodeError> {
        loop {
            let avail = unsafe { ffi::av_audio_fifo_size(self.fifo) } as usize;
            if (!flush && avail < self.frame_size) || avail == 0 {
                break;
            }
            let take = avail.min(self.frame_size);
            unsafe {
                let fptr = self.enc_frame.as_mut_ptr();
                ffi::av_frame_make_writable(fptr);
                (*fptr).nb_samples = take as c_int;
                (*fptr).pts = self.next_pts;
                ffi::av_audio_fifo_read(
                    self.fifo,
                    (*fptr).data.as_mut_ptr() as *mut *mut c_void,
                    take as c_int,
                );
            }
            self.next_pts += take as i64;

            if self.encoder.send_frame(&self.enc_frame).is_ok() {
                while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                    let res = on_encoded(&mut self.out_pkt);
                    unsafe {
                        ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                    }
                    res?;
                }
            }
        }
        Ok(())
    }
}

struct VideoTranscoder {
    decoder: ffmpeg::decoder::Video,
    encoder: ffmpeg::encoder::Video,
    /// The scaler and the frames it was made for. Made again when they change, as when the
    /// decoder falls back from hardware to software decoding mid-stream.
    scaler: Option<(ScalerInput, ffmpeg::software::scaling::Context)>,
    decoded: ffmpeg::frame::Video,
    /// The last hardware-decoded frame, copied to system memory.
    downloaded: ffmpeg::frame::Video,
    /// The scaled frame: NV12 for a hardware encoder, YUV420P for libx264.
    scaled: ffmpeg::frame::Video,
    /// The pool scaled frames are uploaded into, when the encoder is a hardware one.
    upload: Option<HwFrames>,
    out_pkt: ffmpeg::Packet,
    dst_w: u32,
    dst_h: u32,
    next_pts: i64,
    /// Whether a frame that could not be prepared for the encoder has been logged.
    frame_error_logged: bool,
    /// Set when the output has to keep the source's times; otherwise frames are only counted.
    clock: Option<VideoClock>,
}

/// Turns the source's frame times into the times of the item, and says where the encoder has to
/// put keyframes.
struct VideoClock {
    time_base: ffmpeg::Rational,
    /// The source's time that is 0 on the item's timeline, in seconds.
    zero_secs: f64,
    /// Frames before this time are only decoded.
    from: i64,
    /// The times ([`whole::TICKS`]) at which a segment starts, and the next of them to come.
    cuts: Vec<i64>,
    next_cut: usize,
    last: Option<i64>,
    frame_ticks: i64,
}

impl VideoClock {
    /// The time of the frame with timestamp `ts` in [`whole::TICKS`], and whether it has to be a
    /// keyframe: the first one of a segment. `None` for one that comes before the job's start.
    fn time(&mut self, ts: Option<i64>) -> Option<(i64, bool)> {
        let ticks = match packet_ts_seconds(ts, self.time_base) {
            Some(secs) => whole::ticks(secs - self.zero_secs),
            None => self.last.map_or(self.from, |last| last + self.frame_ticks),
        };
        if ticks < self.from - whole::CUT_TOLERANCE {
            return None;
        }
        // An encoder takes no two frames of one time.
        let ticks = self.last.map_or(ticks, |last| ticks.max(last + 1));
        self.last = Some(ticks);
        let passed = self.cuts[self.next_cut..].partition_point(|cut| cut - whole::CUT_TOLERANCE <= ticks);
        self.next_cut += passed;
        Some((ticks, passed > 0))
    }
}

/// The pixel format and size of the frames a scaler takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScalerInput {
    format: ffmpeg::format::Pixel,
    width: u32,
    height: u32,
}

/// Computes square-pixel (SAR 1:1) output dimensions that preserve the source's true
/// display aspect ratio (DAR = coded_w/coded_h * sar_num/sar_den) when scaling to `max_height`.
pub fn compute_scaled_dimensions(
    src_w: u32,
    src_h: u32,
    sar: ffmpeg::Rational,
    max_height: Option<u32>,
) -> (u32, u32) {
    let src_w = src_w.max(2);
    let src_h = src_h.max(2);
    let (sar_num, sar_den) = if sar.numerator() > 0 && sar.denominator() > 0 {
        (sar.numerator() as u128, sar.denominator() as u128)
    } else {
        (1u128, 1u128)
    };

    let dst_h = match max_height {
        Some(mh) if src_h > mh => (mh & !1).max(2),
        _ => (src_h & !1).max(2),
    };
    let numer = src_w as u128 * sar_num * dst_h as u128;
    let denom = src_h as u128 * sar_den;
    let raw_w = ((numer + denom / 2) / denom) as u32;
    let dst_w = ((raw_w + 1) & !1).max(2);
    (dst_w, dst_h)
}

/// Opens the H.264 encoder `codec_name` for `dst_w` x `dst_h` frames at `fps`, with the
/// encoder options `extra` on top of its usual ones. With `hw_frames` it takes the frames of
/// that pool, as a hardware encoder needs; without, YUV420P frames in system memory.
#[allow(clippy::too_many_arguments)]
fn open_h264_encoder(
    codec_name: &str,
    dst_w: u32,
    dst_h: u32,
    fps: ffmpeg::Rational,
    time_base: ffmpeg::Rational,
    bitrate: usize,
    global_header: bool,
    hw_frames: Option<&HwFrames>,
    extra: &[(&str, &str)],
) -> Result<ffmpeg::encoder::Video, TranscodeError> {
    let named = ffmpeg::encoder::find_by_name(codec_name);
    let codec = if hw_frames.is_some() {
        // Another H.264 encoder would not take hardware frames.
        named
    } else {
        named.or_else(|| ffmpeg::encoder::find(ffmpeg::codec::Id::H264))
    }
    .ok_or_else(|| TranscodeError::Ffmpeg(format!("encoder {codec_name} not found")))?;

    let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
    let mut enc_v = enc_ctx
        .encoder()
        .video()
        .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
    enc_v.set_width(dst_w);
    enc_v.set_height(dst_h);
    enc_v.set_aspect_ratio(ffmpeg::Rational::new(1, 1));
    match hw_frames {
        // SAFETY: the context is not opened yet; it owns the new reference to the pool.
        Some(frames) => unsafe {
            (*enc_v.as_mut_ptr()).pix_fmt = frames.format();
            (*enc_v.as_mut_ptr()).hw_frames_ctx = ffi::av_buffer_ref(frames.as_ptr());
        },
        None => enc_v.set_format(ffmpeg::format::Pixel::YUV420P),
    }
    enc_v.set_bit_rate(bitrate);
    enc_v.set_time_base(time_base);
    enc_v.set_frame_rate(Some(fps));
    let gop = (fps.numerator() / fps.denominator().max(1)).clamp(24, 60) as u32 * 2;
    enc_v.set_gop(gop);
    if global_header {
        unsafe {
            (*enc_v.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
        }
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);
    let mut opts = ffmpeg::Dictionary::new();
    match codec.name() {
        "libx264" => {
            let preset = if dst_h > 1080 { "superfast" } else { "veryfast" };
            opts.set("preset", preset);
            opts.set("tune", "zerolatency");
            opts.set("threads", &threads.to_string());
            if !global_header {
                // MPEG-TS / HLS requires inline SPS/PPS on every IDR keyframe and AUD NALUs for Apple AVPlayer
                let params = format!("repeat-headers=1:aud=1:scenecut=0:keyint={gop}:min-keyint={gop}");
                opts.set("x264-params", &params);
            }
        }
        "h264_videotoolbox" => {
            opts.set("allow_sw", "1");
            opts.set("realtime", "1");
        }
        // These repeat SPS/PPS on every IDR keyframe by themselves without global headers;
        // AUD NALUs they write only when asked.
        "h264_vaapi" | "h264_qsv" | "h264_nvenc" if !global_header => {
            opts.set("aud", "1");
        }
        _ => {}
    }
    // A frame that has to be a keyframe becomes one a decoder can start at.
    match codec.name() {
        "libx264" | "h264_nvenc" => opts.set("forced-idr", "1"),
        "h264_qsv" => opts.set("forced_idr", "1"),
        _ => {}
    }
    for (key, value) in extra {
        opts.set(key, value);
    }

    enc_v
        .open_as_with(codec, opts)
        .map_err(|e| TranscodeError::Ffmpeg(format!("open {} encoder: {e}", codec.name())))
}

/// Opens the hardware encoder of `devices`, taking its frames from a new pool of `dst_w` x
/// `dst_h` frames on the encoder's device, and returns it with that pool.
fn open_hw_encoder(
    devices: &HwDevices,
    dst_w: u32,
    dst_h: u32,
    fps: ffmpeg::Rational,
    time_base: ffmpeg::Rational,
    bitrate: usize,
    global_header: bool,
) -> Result<(ffmpeg::encoder::Video, HwFrames), TranscodeError> {
    let format = devices.mode.frames_format().ok_or_else(|| {
        TranscodeError::Ffmpeg(format!("{} has no hardware frames", devices.mode))
    })?;
    let frames = HwFrames::new(&devices.encode, format, dst_w, dst_h).map_err(TranscodeError::Ffmpeg)?;
    let name = devices.mode.video_encoder();
    let open = |extra: &[(&str, &str)]| {
        open_h264_encoder(name, dst_w, dst_h, fps, time_base, bitrate, global_header, Some(&frames), extra)
    };
    let encoder = match open(&[]) {
        // Recent Intel GPUs, and older ones without the non-free media driver, encode H.264 on
        // the low-power entry point only.
        Err(err) if devices.mode == HwAccel::Vaapi => open(&[("low_power", "1")])
            .map_err(|lp| TranscodeError::Ffmpeg(format!("{err}; with low_power=1: {lp}")))?,
        result => result?,
    };
    Ok((encoder, frames))
}

/// Checks that hardware encoding with `mode` works here: opens its devices and encoder as a
/// transcode would and encodes a few black frames. Returns the encoder and device used, for the
/// log.
pub(crate) fn probe_hw_encoding_sync(mode: HwAccel, device: Option<&str>) -> Result<String, String> {
    ensure_ffmpeg_init();
    let devices = HwDevices::open(mode, device)?;
    let (width, height) = (640, 360);
    let fps = ffmpeg::Rational::new(24, 1);
    let (mut encoder, mut pool) =
        open_hw_encoder(&devices, width, height, fps, fps.invert(), 1_000_000, false).map_err(|e| e.to_string())?;
    let mut black = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
    black.data_mut(0).fill(16);
    black.data_mut(1).fill(128);
    let mut packet = ffmpeg::Packet::empty();
    let mut packets = 0;
    for pts in 0..8 {
        pool.upload(&black)?;
        pool.frame_mut().set_pts(Some(pts));
        encoder
            .send_frame(pool.frame())
            .map_err(|e| format!("the encoder took no frame: {e}"))?;
        while encoder.receive_packet(&mut packet).is_ok() {
            packets += 1;
        }
    }
    encoder
        .send_eof()
        .map_err(|e| format!("the encoder could not be flushed: {e}"))?;
    while encoder.receive_packet(&mut packet).is_ok() {
        packets += 1;
    }
    if packets == 0 {
        return Err(format!("{} encoded nothing", mode.video_encoder()));
    }
    let codec = encoder
        .codec()
        .map_or_else(|| mode.video_encoder().to_string(), |c| c.name().to_string());
    Ok(match device.filter(|_| mode.takes_device()) {
        Some(device) => format!("{codec} on {device}"),
        None => format!("{codec} on the default device"),
    })
}

impl VideoTranscoder {
    #[allow(clippy::too_many_arguments)]
    fn new(
        in_params: ffmpeg::codec::Parameters,
        in_fps: ffmpeg::Rational,
        stream_sar: ffmpeg::Rational,
        hwaccel: HwAccel,
        hwaccel_device: Option<&str>,
        max_height: Option<u32>,
        bitrate: usize,
        global_header: bool,
    ) -> Result<Self, TranscodeError> {
        Self::with_clock(
            in_params,
            in_fps,
            stream_sar,
            hwaccel,
            hwaccel_device,
            max_height,
            bitrate,
            global_header,
            None,
        )
    }

    /// [`Self::new`], whose frames keep the source's times if there is a `clock`.
    #[allow(clippy::too_many_arguments)]
    fn with_clock(
        in_params: ffmpeg::codec::Parameters,
        in_fps: ffmpeg::Rational,
        stream_sar: ffmpeg::Rational,
        hwaccel: HwAccel,
        hwaccel_device: Option<&str>,
        max_height: Option<u32>,
        bitrate: usize,
        global_header: bool,
        clock: Option<VideoClock>,
    ) -> Result<Self, TranscodeError> {
        let devices = match hwaccel {
            HwAccel::None => None,
            mode => match HwDevices::open(mode, hwaccel_device) {
                Ok(devices) => Some(devices),
                Err(e) => {
                    warn!(hwaccel = %mode, error = %e, "hardware device unavailable, transcoding with libx264 on the CPU");
                    None
                }
            },
        };

        let mut dec_ctx = ffmpeg::codec::context::Context::from_parameters(in_params)
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        let dec_threads = std::thread::available_parallelism()
            .map(|n| n.get().min(8) as c_int)
            .unwrap_or(4);
        unsafe {
            (*dec_ctx.as_mut_ptr()).thread_count = dec_threads;
        }
        // SAFETY: the decoder context is valid and not opened yet.
        let hw_decoding = devices.as_ref().is_some_and(|d| unsafe {
            hwaccel::enable_hw_decoding(dec_ctx.as_mut_ptr(), &d.decode)
        });
        let decoder = dec_ctx
            .decoder()
            .video()
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

        let effective_sar = if stream_sar.numerator() > 0 && stream_sar.denominator() > 0 {
            stream_sar
        } else {
            decoder.aspect_ratio()
        };
        let (dst_w, dst_h) =
            compute_scaled_dimensions(decoder.width(), decoder.height(), effective_sar, max_height);

        let fps = if in_fps.numerator() > 0 && in_fps.denominator() > 0 {
            in_fps
        } else {
            ffmpeg::Rational::new(24, 1)
        };

        let time_base = if clock.is_some() { whole::TICKS } else { fps.invert() };

        let software = || {
            open_h264_encoder("libx264", dst_w, dst_h, fps, time_base, bitrate, global_header, None, &[])
        };
        let (encoder, upload) = match &devices {
            Some(devices) => {
                match open_hw_encoder(devices, dst_w, dst_h, fps, time_base, bitrate, global_header) {
                    Ok((encoder, frames)) => (encoder, Some(frames)),
                    Err(err) => {
                        warn!(encoder = hwaccel.video_encoder(), error = %err, "hardware encoder unavailable, falling back to libx264");
                        (software()?, None)
                    }
                }
            }
            None => (software()?, None),
        };
        info!(
            decoding = if hw_decoding { "hardware" } else { "software" },
            encoder = encoder.codec().map(|c| c.name().to_string()).unwrap_or_default(),
            width = dst_w,
            height = dst_h,
            "video transcode"
        );

        let scaled_format = if upload.is_some() {
            ffmpeg::format::Pixel::NV12
        } else {
            ffmpeg::format::Pixel::YUV420P
        };
        Ok(Self {
            decoder,
            encoder,
            scaler: None,
            decoded: ffmpeg::frame::Video::empty(),
            downloaded: ffmpeg::frame::Video::empty(),
            scaled: ffmpeg::frame::Video::new(scaled_format, dst_w, dst_h),
            upload,
            out_pkt: ffmpeg::Packet::empty(),
            dst_w,
            dst_h,
            next_pts: 0,
            frame_error_logged: false,
            clock,
        })
    }

    /// Turns the decoded frame into the encoder's next input: copies it to system memory if it
    /// was decoded on the GPU, scales it and, for a hardware encoder, uploads it into the
    /// encoder's pool. `at` is its time and whether it has to be a keyframe; without it, it is the
    /// next one in the count.
    fn prepare_frame(&mut self, at: Option<(i64, bool)>) -> Result<(), TranscodeError> {
        let source = if hwaccel::is_hw_frame(&self.decoded) {
            hwaccel::download(&self.decoded, &mut self.downloaded).map_err(TranscodeError::Ffmpeg)?;
            &self.downloaded
        } else {
            &self.decoded
        };
        let input = ScalerInput {
            format: source.format(),
            width: source.width(),
            height: source.height(),
        };
        if self.scaler.as_ref().is_none_or(|(made_for, _)| *made_for != input) {
            let scaler = ffmpeg::software::scaling::Context::get(
                input.format,
                input.width,
                input.height,
                self.scaled.format(),
                self.dst_w,
                self.dst_h,
                ffmpeg::software::scaling::Flags::BILINEAR,
            )
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
            self.scaler = Some((input, scaler));
        }
        let Some((_, scaler)) = self.scaler.as_mut() else {
            unreachable!("the scaler was made above");
        };
        unsafe {
            ffi::av_frame_make_writable(self.scaled.as_mut_ptr());
        }
        scaler
            .run(source, &mut self.scaled)
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        let (pts, keyframe) = at.unwrap_or((self.next_pts, false));
        self.next_pts += 1;
        let frame = match &mut self.upload {
            Some(pool) => {
                pool.upload(&self.scaled).map_err(TranscodeError::Ffmpeg)?;
                pool.frame_mut()
            }
            None => &mut self.scaled,
        };
        frame.set_pts(Some(pts));
        frame.set_kind(if keyframe {
            ffmpeg::picture::Type::I
        } else {
            ffmpeg::picture::Type::None
        });
        Ok(())
    }

    fn process_packet(
        &mut self,
        pkt: Option<&ffmpeg::Packet>,
        mut on_encoded: impl FnMut(&mut ffmpeg::Packet) -> Result<(), TranscodeError>,
    ) -> Result<(), TranscodeError> {
        if let Some(p) = pkt {
            if self.decoder.send_packet(p).is_err() {
                return Ok(());
            }
        } else {
            let _ = self.decoder.send_eof();
        }

        while self.decoder.receive_frame(&mut self.decoded).is_ok() {
            let at = match &mut self.clock {
                Some(clock) => match clock.time(self.decoded.timestamp()) {
                    Some(at) => Some(at),
                    None => continue,
                },
                None => None,
            };
            if let Err(e) = self.prepare_frame(at) {
                if !self.frame_error_logged {
                    self.frame_error_logged = true;
                    warn!(error = %e, "a decoded video frame could not be prepared for the encoder");
                }
                return Err(e);
            }
            let frame = match &self.upload {
                Some(pool) => pool.frame(),
                None => &self.scaled,
            };
            if self.encoder.send_frame(frame).is_ok() {
                while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                    let res = on_encoded(&mut self.out_pkt);
                    unsafe {
                        ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                    }
                    res?;
                }
            }
        }

        if pkt.is_none() {
            let _ = self.encoder.send_eof();
            while self.encoder.receive_packet(&mut self.out_pkt).is_ok() {
                let res = on_encoded(&mut self.out_pkt);
                unsafe {
                    ffi::av_packet_unref(self.out_pkt.as_mut_ptr());
                }
                res?;
            }
        }
        Ok(())
    }
}

/// Estimates one video frame's duration in `in_vid_tb` ticks for backfilling
/// missing Matroska DTS values on leading I/P frames after a seek.
fn estimate_frame_duration(in_vid_fps: ffmpeg::Rational, in_vid_tb: ffmpeg::Rational) -> i64 {
    if in_vid_fps.numerator() > 0
        && in_vid_fps.denominator() > 0
        && in_vid_tb.numerator() > 0
        && in_vid_tb.denominator() > 0
    {
        let num = in_vid_fps.denominator() as i128 * in_vid_tb.denominator() as i128;
        let den = in_vid_fps.numerator() as i128 * in_vid_tb.numerator() as i128;
        if den > 0 {
            return ((num + den / 2) / den).max(1) as i64;
        }
    }
    if in_vid_tb.numerator() > 0 && in_vid_tb.denominator() > 0 {
        ((in_vid_tb.denominator() as i64) / (24 * in_vid_tb.numerator() as i64)).max(1)
    } else {
        1
    }
}

/// Pure timestamp rebaser for video remuxing.
///
/// Matroska containers omit DTS on the first few packets after a seek (until
/// libavformat observes enough frames to infer B-frame reorder delay). Naively
/// substituting PTS for missing DTS on a future-displayed P-frame jumps DTS
/// forward, crushing all subsequent B-frames and freezing the first video frame.
/// Instead, we buffer leading `dts = None` packets until the first real DTS
/// anchor arrives and backfill their DTS by stepping backward by `frame_dur`.
#[derive(Debug)]
struct RemuxVideoTimestampState {
    frame_dur: i64,
    base_dts: Option<i64>,
    last_dts: Option<i64>,
}

impl RemuxVideoTimestampState {
    fn new(frame_dur: i64) -> Self {
        Self {
            frame_dur: frame_dur.max(1),
            base_dts: None,
            last_dts: None,
        }
    }

    /// [`Self::new`] with the time that becomes 0, instead of the first packet's.
    fn starting_at(frame_dur: i64, base: i64) -> Self {
        Self {
            base_dts: Some(base),
            ..Self::new(frame_dur)
        }
    }

    /// Computes `(rebased_dts, rebased_pts)` for a packet once `base_dts` is set.
    fn rebase_packet(&mut self, raw_dts: Option<i64>, raw_pts: Option<i64>) -> (i64, i64) {
        let base = *self
            .base_dts
            .get_or_insert_with(|| raw_dts.or(raw_pts).unwrap_or(0));
        let mut dts = match raw_dts {
            Some(d) => d - base,
            None => self.last_dts.map(|prev| prev + self.frame_dur).unwrap_or(0),
        };
        if let Some(prev) = self.last_dts
            && dts <= prev
        {
            dts = prev + 1;
        }
        self.last_dts = Some(dts);
        let mut pts = match raw_pts {
            Some(p) => p - base,
            None => dts,
        };
        if pts < dts {
            pts = dts;
        }
        (dts, pts)
    }

    /// Establishes `base_dts` from the first observed real `anchor_dts` after
    /// `pending_count` leading packets that had `dts = None`, returning the
    /// synthetic raw DTS values for each pending packet.
    fn backfill_leading_dts(&mut self, pending_count: usize, anchor_dts: i64) -> Vec<i64> {
        let first_dts = anchor_dts - (pending_count as i64) * self.frame_dur;
        self.base_dts = Some(first_dts);
        (0..pending_count)
            .map(|i| first_dts + (i as i64) * self.frame_dur)
            .collect()
    }
}

fn packet_ts_seconds(ts: Option<i64>, tb: ffmpeg::Rational) -> Option<f64> {
    let v = ts?;
    if tb.denominator() > 0 {
        Some(v as f64 * tb.numerator() as f64 / tb.denominator() as f64)
    } else {
        None
    }
}

fn select_audio_stream<'a>(
    ictx: &'a ffmpeg::format::context::Input,
    requested_index: Option<usize>,
) -> Option<ffmpeg::Stream<'a>> {
    if let Some(idx) = requested_index
        && let Some(s) = ictx
            .streams()
            .find(|s| s.index() == idx && s.parameters().medium() == ffmpeg::media::Type::Audio)
    {
        return Some(s);
    }
    ictx.streams().best(ffmpeg::media::Type::Audio)
}

/// Whether an fMP4 stream copies the video (a remux) rather than encoding it again: when the
/// source's codec may be copied and neither a height nor a bitrate cap asks for an encode.
fn fmp4_copies_video(copy_video: bool, max_height: Option<u32>, video_bitrate: Option<u32>) -> bool {
    copy_video && max_height.is_none() && video_bitrate.is_none()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_fmp4_stream_sync(
    input_path: &Path,
    copy_video: bool,
    hwaccel: HwAccel,
    hwaccel_device: Option<&str>,
    start_secs: Option<f64>,
    max_height: Option<u32>,
    video_bitrate: Option<u32>,
    audio_stream_index: Option<usize>,
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> Result<(), TranscodeError> {
    ensure_ffmpeg_init();
    let mut ictx =
        crate::input::open_input(input_path).map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    if let Some(secs) = start_secs
        && secs > 0.0
    {
        let ts = (secs * 1_000_000.0) as i64;
        let _ = ictx.seek(ts, ..ts);
    }

    let video_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| TranscodeError::Ffmpeg("no video stream found".into()))?;
    let in_vid_idx = video_stream.index();
    let in_vid_tb = video_stream.time_base();
    let in_vid_fps = video_stream.avg_frame_rate();
    let in_vid_sar: ffmpeg::Rational =
        unsafe { (*video_stream.as_ptr()).sample_aspect_ratio.into() };
    let in_vid_params = video_stream.parameters();

    let audio_info = select_audio_stream(&ictx, audio_stream_index)
        .map(|s| (s.index(), s.time_base(), s.parameters()));

    let target_bitrate = video_bitrate.unwrap_or(4_000_000).clamp(150_000, 40_000_000) as usize;
    let mut video_tx = if fmp4_copies_video(copy_video, max_height, video_bitrate) {
        None
    } else {
        Some(VideoTranscoder::new(
            in_vid_params.clone(),
            in_vid_fps,
            in_vid_sar,
            hwaccel,
            hwaccel_device,
            max_height,
            target_bitrate,
            true,
        )?)
    };

    let mut audio_tx = match &audio_info {
        Some((_, _, params)) => Some(AudioTranscoder::new(params.clone(), DEFAULT_AUDIO_BITRATE as usize)?),
        None => None,
    };

    unsafe {
        let fmt_name = CString::new("mp4").unwrap();
        let mut octx: *mut ffi::AVFormatContext = ptr::null_mut();
        if ffi::avformat_alloc_output_context2(&mut octx, ptr::null(), fmt_name.as_ptr(), ptr::null())
            < 0
            || octx.is_null()
        {
            return Err(TranscodeError::Ffmpeg("avformat_alloc_output_context2 failed".into()));
        }

        let avio_buf_size = 64 * 1024;
        let avio_buf = ffi::av_malloc(avio_buf_size) as *mut u8;
        let sink = Box::into_raw(Box::new(StreamSink { tx, closed: false }));
        let avio_ctx = ffi::avio_alloc_context(
            avio_buf,
            avio_buf_size as c_int,
            1,
            sink as *mut c_void,
            None,
            Some(avio_write_packet),
            None,
        );
        if avio_ctx.is_null() {
            ffi::av_free(avio_buf as *mut c_void);
            let _ = Box::from_raw(sink);
            ffi::avformat_free_context(octx);
            return Err(TranscodeError::Ffmpeg("avio_alloc_context failed".into()));
        }
        (*octx).pb = avio_ctx;
        (*octx).flags |= ffi::AVFMT_FLAG_CUSTOM_IO;

        let out_vid_stream = ffi::avformat_new_stream(octx, ptr::null());
        if let Some(ref vtx) = video_tx {
            ffi::avcodec_parameters_from_context((*out_vid_stream).codecpar, vtx.encoder.as_ptr());
            (*out_vid_stream).time_base = (*vtx.encoder.as_ptr()).time_base;
            (*out_vid_stream).sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
            (*(*out_vid_stream).codecpar).sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
        } else {
            ffi::avcodec_parameters_copy((*out_vid_stream).codecpar, in_vid_params.as_ptr());
            // Browsers (Safari & Chrome) require the `hvc1` FourCC tag for HEVC in fMP4
            (*(*out_vid_stream).codecpar).codec_tag = if in_vid_params.id() == ffmpeg::codec::Id::HEVC {
                u32::from_le_bytes(*b"hvc1")
            } else {
                0
            };
            (*out_vid_stream).time_base = in_vid_tb.into();
            if in_vid_sar.numerator() > 0 && in_vid_sar.denominator() > 0 {
                (*out_vid_stream).sample_aspect_ratio = in_vid_sar.into();
                (*(*out_vid_stream).codecpar).sample_aspect_ratio = in_vid_sar.into();
            }
        }
        let out_vid_idx = (*out_vid_stream).index;

        let out_aud_idx = if let Some(ref atx) = audio_tx {
            let out_aud_stream = ffi::avformat_new_stream(octx, ptr::null());
            ffi::avcodec_parameters_from_context((*out_aud_stream).codecpar, atx.encoder.as_ptr());
            (*out_aud_stream).time_base = (*atx.encoder.as_ptr()).time_base;
            Some((*out_aud_stream).index)
        } else {
            None
        };

        let mut opts: *mut ffi::AVDictionary = ptr::null_mut();
        let k = CString::new("movflags").unwrap();
        let v = CString::new("frag_keyframe+empty_moov+default_base_moof").unwrap();
        ffi::av_dict_set(&mut opts, k.as_ptr(), v.as_ptr(), 0);
        let hdr_ret = ffi::avformat_write_header(octx, &mut opts);
        ffi::av_dict_free(&mut opts);

        if hdr_ret < 0 {
            cleanup_custom_octx(octx, avio_ctx, sink);
            return Err(TranscodeError::Ffmpeg("avformat_write_header failed".into()));
        }

        let out_vid_tb = (*(*(*octx).streams.offset(out_vid_idx as isize))).time_base;
        let out_aud_tb = out_aud_idx
            .map(|idx| (*(*(*octx).streams.offset(idx as isize))).time_base);

        let frame_dur = estimate_frame_duration(in_vid_fps, in_vid_tb);
        let mut vid_ts = RemuxVideoTimestampState::new(frame_dur);
        let mut pending_vid: Vec<ffmpeg::Packet> = Vec::new();
        let mut waiting_keyframe = true;
        let mut first_vid_pts_sec: Option<f64> = None;
        let mut audio_started = false;

        let write_remux_vid = |mut pkt: ffmpeg::Packet,
                               raw_dts: Option<i64>,
                               vid_ts: &mut RemuxVideoTimestampState| {
            let raw_pts = pkt.pts();
            let (dts, pts) = vid_ts.rebase_packet(raw_dts, raw_pts);
            let p = pkt.as_mut_ptr();
            (*p).dts = dts;
            (*p).pts = pts;
            (*p).stream_index = out_vid_idx;
            (*p).pos = -1;
            ffi::av_packet_rescale_ts(p, in_vid_tb.into(), out_vid_tb);
            let _ = ffi::av_interleaved_write_frame(octx, p);
        };

        for (stream, packet) in ictx.packets() {
            if (*sink).closed || (*sink).tx.is_closed() {
                (*sink).closed = true;
                info!(path = %input_path.display(), "stopping fMP4 transcode: client disconnected");
                break;
            }
            let s_idx = stream.index();
            if s_idx == in_vid_idx {
                if waiting_keyframe {
                    if !packet.is_key() {
                        continue;
                    }
                    waiting_keyframe = false;
                    first_vid_pts_sec = packet_ts_seconds(packet.pts().or(packet.dts()), in_vid_tb);
                }
                if let Some(ref mut vtx) = video_tx {
                    let enc_tb = (*vtx.encoder.as_ptr()).time_base;
                    let _ = vtx.process_packet(Some(&packet), |out_pkt| {
                        let p = out_pkt.as_mut_ptr();
                        (*p).stream_index = out_vid_idx;
                        ffi::av_packet_rescale_ts(p, enc_tb, out_vid_tb);
                        let _ = ffi::av_interleaved_write_frame(octx, p);
                        Ok(())
                    });
                } else if vid_ts.base_dts.is_none() {
                    if let Some(anchor_dts) = packet.dts() {
                        let synth = vid_ts.backfill_leading_dts(pending_vid.len(), anchor_dts);
                        for (p_pkt, s_dts) in pending_vid.drain(..).zip(synth) {
                            write_remux_vid(p_pkt, Some(s_dts), &mut vid_ts);
                        }
                        write_remux_vid(packet, Some(anchor_dts), &mut vid_ts);
                    } else {
                        pending_vid.push(packet);
                        if pending_vid.len() >= 16 {
                            for p_pkt in pending_vid.drain(..) {
                                let d = p_pkt.dts();
                                write_remux_vid(p_pkt, d, &mut vid_ts);
                            }
                        }
                    }
                } else {
                    let d = packet.dts();
                    write_remux_vid(packet, d, &mut vid_ts);
                }
            } else if let Some((in_aud_idx, in_aud_tb, _)) = audio_info
                && s_idx == in_aud_idx
                && !waiting_keyframe
                && let (Some(atx), Some(aud_out_idx), Some(aud_tb)) =
                    (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
            {
                if let (Some(vid_start), Some(aud_ts)) = (
                    first_vid_pts_sec,
                    packet_ts_seconds(packet.pts().or(packet.dts()), in_aud_tb),
                ) {
                    // Drop audio packets that belong before the first video keyframe
                    if !audio_started && aud_ts < vid_start - 0.04 {
                        continue;
                    }
                    if !audio_started {
                        let delta = aud_ts - vid_start;
                        if delta > 0.04 && delta < 5.0 {
                            atx.next_pts = (delta * 48_000.0).round() as i64;
                        }
                        audio_started = true;
                    }
                } else {
                    audio_started = true;
                }
                let enc_tb = (*atx.encoder.as_ptr()).time_base;
                let _ = atx.process_packet(Some(&packet), |out_pkt| {
                    let p = out_pkt.as_mut_ptr();
                    (*p).stream_index = aud_out_idx;
                    ffi::av_packet_rescale_ts(p, enc_tb, aud_tb);
                    let _ = ffi::av_interleaved_write_frame(octx, p);
                    Ok(())
                });
            }
        }

        if !(*sink).closed && !(*sink).tx.is_closed() {
            for p_pkt in pending_vid.drain(..) {
                let d = p_pkt.dts();
                write_remux_vid(p_pkt, d, &mut vid_ts);
            }
            if let Some(ref mut vtx) = video_tx {
                let enc_tb = (*vtx.encoder.as_ptr()).time_base;
                let _ = vtx.process_packet(None, |out_pkt| {
                    let p = out_pkt.as_mut_ptr();
                    (*p).stream_index = out_vid_idx;
                    ffi::av_packet_rescale_ts(p, enc_tb, out_vid_tb);
                    let _ = ffi::av_interleaved_write_frame(octx, p);
                    Ok(())
                });
            }
            if let (Some(atx), Some(aud_out_idx), Some(aud_tb)) =
                (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
            {
                let enc_tb = (*atx.encoder.as_ptr()).time_base;
                let _ = atx.process_packet(None, |out_pkt| {
                    let p = out_pkt.as_mut_ptr();
                    (*p).stream_index = aud_out_idx;
                    ffi::av_packet_rescale_ts(p, enc_tb, aud_tb);
                    let _ = ffi::av_interleaved_write_frame(octx, p);
                    Ok(())
                });
            }
            let _ = ffi::av_write_trailer(octx);
            ffi::avio_flush(avio_ctx);
        }

        cleanup_custom_octx(octx, avio_ctx, sink);
    }

    Ok(())
}

unsafe fn cleanup_custom_octx(
    octx: *mut ffi::AVFormatContext,
    mut avio_ctx: *mut ffi::AVIOContext,
    sink: *mut StreamSink,
) {
    unsafe {
        (*octx).pb = ptr::null_mut();
        ffi::avformat_free_context(octx);
        if !avio_ctx.is_null() {
            if !(*avio_ctx).buffer.is_null() {
                ffi::av_freep(&mut (*avio_ctx).buffer as *mut _ as *mut c_void);
            }
            ffi::avio_context_free(&mut avio_ctx);
        }
        if !sink.is_null() {
            let _ = Box::from_raw(sink);
        }
    }
}

fn is_8bit_h264_yuv420p(params: &ffmpeg::codec::Parameters) -> bool {
    if params.id() != ffmpeg::codec::Id::H264 {
        return false;
    }
    let fmt = unsafe { (*params.as_ptr()).format };
    fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as c_int
        || fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P as c_int
}

/// Whether an HLS transcode copies the video (`source`) rather than encoding it again.
fn hls_copies_video(source: &ffmpeg::codec::Parameters, params: &HlsParams) -> bool {
    is_8bit_h264_yuv420p(source) && params.max_height.is_none() && !params.force_video_transcode
}

/// Pure-Rust converter from ISO/IEC 14496-15 AVCC length-prefixed H.264 packets
/// (used in MP4/MKV) into Annex-B start-code NALUs with AUD + inline SPS/PPS on
/// every IDR keyframe, as required by MPEG-TS / Apple HLS (AVPlayer).
struct H264AnnexBConverter {
    nal_length_size: usize,
    sps_pps_annexb: Vec<u8>,
}

impl H264AnnexBConverter {
    fn from_avcc_extradata(extradata: &[u8]) -> Option<Self> {
        if extradata.len() < 7 || extradata[0] != 1 {
            return None;
        }
        let nal_length_size = ((extradata[4] & 0x03) + 1) as usize;
        let num_sps = (extradata[5] & 0x1f) as usize;
        let mut pos = 6usize;
        let mut sps_pps = Vec::new();
        for _ in 0..num_sps {
            if pos + 2 > extradata.len() {
                return None;
            }
            let len = u16::from_be_bytes([extradata[pos], extradata[pos + 1]]) as usize;
            pos += 2;
            if pos + len > extradata.len() {
                return None;
            }
            sps_pps.extend_from_slice(&[0, 0, 0, 1]);
            sps_pps.extend_from_slice(&extradata[pos..pos + len]);
            pos += len;
        }
        if pos >= extradata.len() {
            return None;
        }
        let num_pps = extradata[pos] as usize;
        pos += 1;
        for _ in 0..num_pps {
            if pos + 2 > extradata.len() {
                return None;
            }
            let len = u16::from_be_bytes([extradata[pos], extradata[pos + 1]]) as usize;
            pos += 2;
            if pos + len > extradata.len() {
                return None;
            }
            sps_pps.extend_from_slice(&[0, 0, 0, 1]);
            sps_pps.extend_from_slice(&extradata[pos..pos + len]);
            pos += len;
        }
        if sps_pps.is_empty() {
            return None;
        }
        Some(Self {
            nal_length_size,
            sps_pps_annexb: sps_pps,
        })
    }

    unsafe fn from_codecpar(in_par: *const ffi::AVCodecParameters) -> Option<Self> {
        unsafe {
            if in_par.is_null() {
                return None;
            }
            let ptr = (*in_par).extradata;
            let len = (*in_par).extradata_size;
            if ptr.is_null() || len < 7 {
                return None;
            }
            let slice = std::slice::from_raw_parts(ptr, len as usize);
            Self::from_avcc_extradata(slice)
        }
    }

    fn convert_avcc_packet(&self, data: &[u8], is_key: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + self.sps_pps_annexb.len() + 32);
        let mut pos = 0usize;
        let mut has_aud = false;
        let mut emitted_sps_pps = false;
        let mut first_nalu = true;

        while pos + self.nal_length_size <= data.len() {
            let mut nalu_len = 0usize;
            for b in &data[pos..pos + self.nal_length_size] {
                nalu_len = (nalu_len << 8) | (*b as usize);
            }
            pos += self.nal_length_size;
            if nalu_len == 0 || pos + nalu_len > data.len() {
                break;
            }
            let nalu = &data[pos..pos + nalu_len];
            pos += nalu_len;

            let nalu_type = nalu[0] & 0x1f;
            if first_nalu {
                first_nalu = false;
                if nalu_type == 9 {
                    has_aud = true;
                } else {
                    // Emit H.264 Access Unit Delimiter (AUD) for Apple HLS / MPEG-TS compliance
                    out.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xF0]);
                    has_aud = true;
                }
            }
            if nalu_type == 7 || nalu_type == 8 {
                emitted_sps_pps = true;
            }
            if (nalu_type == 5 || is_key) && !emitted_sps_pps && nalu_type != 9 && nalu_type != 6 {
                out.extend_from_slice(&self.sps_pps_annexb);
                emitted_sps_pps = true;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nalu);
        }
        let _ = has_aud;
        out
    }

    unsafe fn apply_annexb_extradata(&self, dst_par: *mut ffi::AVCodecParameters) {
        unsafe {
            if dst_par.is_null() {
                return;
            }
            if !(*dst_par).extradata.is_null() {
                ffi::av_freep(&mut (*dst_par).extradata as *mut _ as *mut c_void);
                (*dst_par).extradata_size = 0;
            }
            let sz = self.sps_pps_annexb.len();
            let buf = ffi::av_mallocz(sz + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
            if !buf.is_null() {
                ptr::copy_nonoverlapping(self.sps_pps_annexb.as_ptr(), buf, sz);
                (*dst_par).extradata = buf;
                (*dst_par).extradata_size = sz as c_int;
            }
            (*dst_par).codec_tag = 0;
        }
    }
}

/// Holds an HLS job back while it is more than `max_ahead` segments ahead of the client.
pub(crate) struct HlsPacer {
    /// The session's client position. Weak, so a job whose session entry is gone (even
    /// without a cancel, e.g. when the whole manager is dropped) stops instead of waiting
    /// forever.
    client_segment: Weak<AtomicU64>,
    max_ahead: u64,
    /// Finished segments seen so far.
    written: u64,
}

impl HlsPacer {
    pub(crate) fn new(client_segment: &Arc<AtomicU64>, max_ahead: u64) -> Self {
        Self {
            client_segment: Arc::downgrade(client_segment),
            max_ahead,
            written: 0,
        }
    }

    /// Blocks while more segments are written than the client may have ahead of it, checking
    /// `cancel` every 100 ms. Returns false once the job is cancelled or its session is gone.
    fn wait_for_client(&mut self, session_dir: &Path, cancel: &AtomicBool) -> bool {
        while hls_segment_path(session_dir, self.written).exists() {
            self.written += 1;
        }
        self.wait_until_wanted(self.written, cancel)
    }

    /// [`Self::wait_for_client`] for a job that counts its segments itself: `written` is the one
    /// it makes now, counted from the start of the playlist.
    fn wait_until_wanted(&self, written: u64, cancel: &AtomicBool) -> bool {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let Some(client_segment) = self.client_segment.upgrade() else {
                return false;
            };
            let allowed = client_segment
                .load(Ordering::SeqCst)
                .saturating_add(self.max_ahead);
            if written <= allowed {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

pub(crate) fn run_hls_transcode_sync(
    input_path: &Path,
    output_dir: &Path,
    params: &HlsParams,
    hwaccel_device: Option<&str>,
    cancel: &AtomicBool,
    mut pacer: HlsPacer,
) -> Result<(), TranscodeError> {
    ensure_ffmpeg_init();
    let mut ictx =
        crate::input::open_input(input_path).map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    if let Some(secs) = params.start_time_secs
        && secs > 0.0
    {
        let ts = (secs * 1_000_000.0) as i64;
        let _ = ictx.seek(ts, ..ts);
    }

    let video_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| TranscodeError::Ffmpeg("no video stream".into()))?;
    let in_vid_idx = video_stream.index();
    let in_vid_tb = video_stream.time_base();
    let in_vid_fps = video_stream.avg_frame_rate();
    let in_vid_sar: ffmpeg::Rational =
        unsafe { (*video_stream.as_ptr()).sample_aspect_ratio.into() };
    let in_vid_params = video_stream.parameters();

    let audio_info = select_audio_stream(&ictx, params.audio_stream_index)
        .map(|s| (s.index(), s.time_base(), s.parameters()));

    let can_copy_h264 = hls_copies_video(&in_vid_params, params);
    let mut video_tx = if can_copy_h264 {
        None
    } else {
        Some(VideoTranscoder::new(
            in_vid_params.clone(),
            in_vid_fps,
            in_vid_sar,
            params.hwaccel,
            hwaccel_device,
            params.max_height,
            params.video_bitrate as usize,
            false,
        )?)
    };
    let annexb_conv = if video_tx.is_none() {
        unsafe { H264AnnexBConverter::from_codecpar(in_vid_params.as_ptr()) }
    } else {
        None
    };
    let mut audio_tx = match &audio_info {
        Some((_, _, p)) => Some(AudioTranscoder::new(p.clone(), params.audio_bitrate as usize)?),
        None => None,
    };

    let playlist_path = output_dir.join("main.m3u8");
    let seg_pattern = output_dir.join(HLS_SEGMENT_PATTERN);

    let mut octx = ffmpeg::format::output_as(&playlist_path, "hls")
        .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    let out_vid_idx = {
        let mut s = octx
            .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::H264))
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        if let Some(ref vtx) = video_tx {
            s.set_parameters(&vtx.encoder);
            unsafe {
                (*s.as_mut_ptr()).sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
                (*(*s.as_mut_ptr()).codecpar).sample_aspect_ratio =
                    ffi::AVRational { num: 1, den: 1 };
                (*(*s.as_mut_ptr()).codecpar).codec_tag = 0;
            }
        } else if let Some(ref conv) = annexb_conv {
            s.set_parameters(in_vid_params);
            unsafe {
                conv.apply_annexb_extradata((*s.as_mut_ptr()).codecpar);
            }
        } else {
            s.set_parameters(in_vid_params);
            unsafe {
                (*(*s.as_mut_ptr()).codecpar).codec_tag = 0;
            }
        }
        s.index()
    };

    let out_aud_idx = if let Some(ref atx) = audio_tx {
        let mut s = octx
            .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::AAC))
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;
        s.set_parameters(&atx.encoder);
        unsafe {
            (*(*s.as_mut_ptr()).codecpar).codec_tag = 0;
        }
        Some(s.index())
    } else {
        None
    };

    let mut opts = ffmpeg::Dictionary::new();
    let seg_secs = params.segment_seconds.to_string();
    let seg_pat_str = seg_pattern.to_string_lossy().to_string();
    opts.set("hls_init_time", "2");
    opts.set("hls_time", &seg_secs);
    opts.set("hls_list_size", "0");
    opts.set("hls_playlist_type", "event");
    opts.set("hls_flags", "temp_file+independent_segments");
    opts.set("hls_segment_filename", &seg_pat_str);

    octx.write_header_with(opts)
        .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?;

    let out_vid_tb = octx.stream(out_vid_idx).unwrap().time_base();
    let out_aud_tb = out_aud_idx.map(|i| octx.stream(i).unwrap().time_base());

    let frame_dur = estimate_frame_duration(in_vid_fps, in_vid_tb);
    let mut vid_ts = RemuxVideoTimestampState::new(frame_dur);
    let mut pending_vid: Vec<ffmpeg::Packet> = Vec::new();
    let mut waiting_keyframe = true;
    let mut first_vid_pts_sec: Option<f64> = None;
    let mut audio_started = false;

    let write_remux_vid = |mut pkt: ffmpeg::Packet,
                           raw_dts: Option<i64>,
                           vid_ts: &mut RemuxVideoTimestampState,
                           annexb: Option<&H264AnnexBConverter>,
                           octx: &mut ffmpeg::format::context::Output| {
        let raw_pts = pkt.pts();
        let (dts, pts) = vid_ts.rebase_packet(raw_dts, raw_pts);
        if let Some(conv) = annexb
            && let Some(data) = pkt.data()
        {
            let is_key = pkt.is_key();
            let converted = conv.convert_avcc_packet(data, is_key);
            if converted.is_empty() {
                return;
            }
            let mut out_pkt = ffmpeg::Packet::copy(&converted);
            unsafe {
                let src_p = pkt.as_mut_ptr();
                let dst_p = out_pkt.as_mut_ptr();
                (*dst_p).dts = dts;
                (*dst_p).pts = pts;
                (*dst_p).duration = (*src_p).duration;
                (*dst_p).flags = (*src_p).flags;
                (*dst_p).pos = -1;
            }
            out_pkt.set_stream(out_vid_idx);
            out_pkt.rescale_ts(in_vid_tb, out_vid_tb);
            let _ = out_pkt.write_interleaved(octx);
            return;
        }
        unsafe {
            let p = pkt.as_mut_ptr();
            (*p).dts = dts;
            (*p).pts = pts;
            (*p).pos = -1;
        }
        pkt.set_stream(out_vid_idx);
        pkt.rescale_ts(in_vid_tb, out_vid_tb);
        let _ = pkt.write_interleaved(octx);
    };

    for (stream, packet) in ictx.packets() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let s_idx = stream.index();
        // A segment can only end on a video packet, so checking before each one holds the job
        // at the first finished segment past the client's allowance.
        if s_idx == in_vid_idx && !pacer.wait_for_client(output_dir, cancel) {
            break;
        }
        if s_idx == in_vid_idx {
            if waiting_keyframe {
                if !packet.is_key() {
                    continue;
                }
                waiting_keyframe = false;
                first_vid_pts_sec = packet_ts_seconds(packet.pts().or(packet.dts()), in_vid_tb);
            }
            if let Some(ref mut vtx) = video_tx {
                let enc_tb = vtx.encoder.time_base();
                let _ = vtx.process_packet(Some(&packet), |out_pkt| {
                    out_pkt.set_stream(out_vid_idx);
                    out_pkt.rescale_ts(enc_tb, out_vid_tb);
                    let _ = out_pkt.write_interleaved(&mut octx);
                    Ok(())
                });
            } else if vid_ts.base_dts.is_none() {
                if let Some(anchor_dts) = packet.dts() {
                    let synth = vid_ts.backfill_leading_dts(pending_vid.len(), anchor_dts);
                    for (p_pkt, s_dts) in pending_vid.drain(..).zip(synth) {
                        write_remux_vid(
                            p_pkt,
                            Some(s_dts),
                            &mut vid_ts,
                            annexb_conv.as_ref(),
                            &mut octx,
                        );
                    }
                    write_remux_vid(
                        packet,
                        Some(anchor_dts),
                        &mut vid_ts,
                        annexb_conv.as_ref(),
                        &mut octx,
                    );
                } else {
                    pending_vid.push(packet);
                    if pending_vid.len() >= 16 {
                        for p_pkt in pending_vid.drain(..) {
                            let d = p_pkt.dts();
                            write_remux_vid(p_pkt, d, &mut vid_ts, annexb_conv.as_ref(), &mut octx);
                        }
                    }
                }
            } else {
                let d = packet.dts();
                write_remux_vid(packet, d, &mut vid_ts, annexb_conv.as_ref(), &mut octx);
            }
        } else if let Some((in_aud_idx, in_aud_tb, _)) = audio_info
            && s_idx == in_aud_idx
            && !waiting_keyframe
            && let (Some(atx), Some(aud_idx), Some(aud_tb)) =
                (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
        {
            if let (Some(vid_start), Some(aud_ts)) = (
                first_vid_pts_sec,
                packet_ts_seconds(packet.pts().or(packet.dts()), in_aud_tb),
            ) {
                if !audio_started && aud_ts < vid_start - 0.04 {
                    continue;
                }
                if !audio_started {
                    let delta = aud_ts - vid_start;
                    if delta > 0.04 && delta < 5.0 {
                        atx.next_pts = (delta * 48_000.0).round() as i64;
                    }
                    audio_started = true;
                }
            } else {
                audio_started = true;
            }
            let enc_tb = atx.encoder.time_base();
            let _ = atx.process_packet(Some(&packet), |out_pkt| {
                out_pkt.set_stream(aud_idx);
                out_pkt.rescale_ts(enc_tb, aud_tb);
                let _ = out_pkt.write_interleaved(&mut octx);
                Ok(())
            });
        }
    }

    if !cancel.load(Ordering::SeqCst) {
        for p_pkt in pending_vid.drain(..) {
            let d = p_pkt.dts();
            write_remux_vid(p_pkt, d, &mut vid_ts, annexb_conv.as_ref(), &mut octx);
        }
        if let Some(ref mut vtx) = video_tx {
            let enc_tb = vtx.encoder.time_base();
            let _ = vtx.process_packet(None, |out_pkt| {
                out_pkt.set_stream(out_vid_idx);
                out_pkt.rescale_ts(enc_tb, out_vid_tb);
                let _ = out_pkt.write_interleaved(&mut octx);
                Ok(())
            });
        }
        if let (Some(atx), Some(aud_idx), Some(aud_tb)) =
            (audio_tx.as_mut(), out_aud_idx, out_aud_tb)
        {
            let enc_tb = atx.encoder.time_base();
            let _ = atx.process_packet(None, |out_pkt| {
                out_pkt.set_stream(aud_idx);
                out_pkt.rescale_ts(enc_tb, aud_tb);
                let _ = out_pkt.write_interleaved(&mut octx);
                Ok(())
            });
        }
        let _ = octx.write_trailer();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::SlotUsage;

    #[tokio::test]
    async fn background_grabs_do_not_wait_for_the_image_job_slots() {
        let _held = image_job_semaphore().clone().acquire_many_owned(2).await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-bg-grab-{}", uuid::Uuid::new_v4().simple()));
        let done = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            extract_thumbnail_jpeg_in_background(&dir.join("missing.mkv"), &dir.join("x.jpg")),
        )
        .await;
        assert_eq!(done, Ok(false));
    }

    #[test]
    fn builds_valid_master_playlist() {
        let m3u8 = build_master_playlist("abc123", "sess1", 4_000_000, 1920, 1080);
        assert!(m3u8.starts_with("#EXTM3U"));
        assert!(m3u8.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
        assert!(m3u8.contains("CODECS=\"avc1.640029,mp4a.40.2\""));
        assert!(m3u8.contains("/Videos/abc123/hls/sess1/main.m3u8"));

        let m3u8_4k = build_master_playlist_with_codecs("abc123", "sess2", 12_000_000, 3840, 2160, false);
        assert!(m3u8_4k.contains("RESOLUTION=3840x2160"));
        assert!(m3u8_4k.contains("CODECS=\"avc1.640033\""));
        assert!(!m3u8_4k.contains("mp4a.40.2"));
    }

    #[test]
    fn avcc_to_annexb_injects_aud_and_sps_pps_on_keyframes() {
        // Minimal valid avcC box: version=1, 4-byte length, 1 SPS (0x67, 0x42, 0x00), 1 PPS (0x68, 0xCE)
        let avcc = [
            0x01, 0x64, 0x00, 0x29, 0xFF, 0xE1, 0x00, 0x03, 0x67, 0x42, 0x00, 0x01, 0x00, 0x02,
            0x68, 0xCE,
        ];
        let conv = H264AnnexBConverter::from_avcc_extradata(&avcc).expect("valid avcC");

        // Keyframe IDR NALU (type 5 = 0x65)
        let idr_avcc = [0x00, 0x00, 0x00, 0x03, 0x65, 0x88, 0x99];
        let idr_annexb = conv.convert_avcc_packet(&idr_avcc, true);
        assert_eq!(
            idr_annexb,
            vec![
                0, 0, 0, 1, 0x09, 0xF0, // AUD
                0, 0, 0, 1, 0x67, 0x42, 0x00, // SPS
                0, 0, 0, 1, 0x68, 0xCE, // PPS
                0, 0, 0, 1, 0x65, 0x88, 0x99, // IDR slice
            ]
        );

        // Non-keyframe P-slice (type 1 = 0x41) gets AUD + start code, no duplicate SPS/PPS
        let p_avcc = [0x00, 0x00, 0x00, 0x02, 0x41, 0xAA];
        let p_annexb = conv.convert_avcc_packet(&p_avcc, false);
        assert_eq!(
            p_annexb,
            vec![
                0, 0, 0, 1, 0x09, 0xF0, // AUD
                0, 0, 0, 1, 0x41, 0xAA, // P-slice
            ]
        );
    }

    #[test]
    fn compute_scaled_dimensions_preserves_anamorphic_sar() {
        // Square pixels 1920x800 (2.40:1) scaled to 240p -> 576x240
        assert_eq!(
            compute_scaled_dimensions(1920, 800, ffmpeg::Rational::new(1, 1), Some(240)),
            (576, 240)
        );
        // Anamorphic 480p 640x480 with SAR 4:3 (16:9 DAR) scaled to 240p -> 428x240 (16:9 square pixels)
        assert_eq!(
            compute_scaled_dimensions(640, 480, ffmpeg::Rational::new(4, 3), Some(240)),
            (428, 240)
        );
        // Anamorphic 480p 640x480 with SAR 16:9 (2.37:1 DAR) scaled to 240p -> 570x240
        assert_eq!(
            compute_scaled_dimensions(640, 480, ffmpeg::Rational::new(16, 9), Some(240)),
            (570, 240)
        );
        // Unspecified SAR (0/1) falls back to 1:1
        assert_eq!(
            compute_scaled_dimensions(1280, 720, ffmpeg::Rational::new(0, 1), Some(360)),
            (640, 360)
        );
    }

    #[test]
    fn compute_image_resize_dimensions_scales_without_upscaling() {
        // 1000x1500 portrait poster -> maxWidth=300 -> 300x450
        assert_eq!(
            compute_image_resize_dimensions(1000, 1500, Some(300), None),
            Some((300, 450))
        );
        // 1920x1080 backdrop -> maxWidth=480, maxHeight=480 -> 480x270
        assert_eq!(
            compute_image_resize_dimensions(1920, 1080, Some(480), Some(480)),
            Some((480, 270))
        );
        // Never upscales when already smaller than requested bounds
        assert_eq!(
            compute_image_resize_dimensions(240, 360, Some(300), None),
            None
        );
        // Both None -> None
        assert_eq!(compute_image_resize_dimensions(1920, 1080, None, None), None);
    }

    #[test]
    fn remux_timestamp_state_backfills_missing_mkv_dts_after_seek() {
        // 23.976fps in 1/1000ms timebase -> 42ms frame duration
        let fd = estimate_frame_duration(
            ffmpeg::Rational::new(24000, 1001),
            ffmpeg::Rational::new(1, 1000),
        );
        assert_eq!(fd, 42);

        // Real-world Matroska packet sequence after seeking to 600s:
        // P0 (I): pts=598598, dts=None
        // P1 (P): pts=598765, dts=None
        // P2 (B): pts=598681, dts=Some(598598)
        // P3 (B): pts=598640, dts=Some(598640)
        // P4 (B): pts=598723, dts=Some(598681)
        let mut state = RemuxVideoTimestampState::new(fd);
        let synth = state.backfill_leading_dts(2, 598_598);
        assert_eq!(synth, vec![598_514, 598_556]);

        let p0 = state.rebase_packet(Some(synth[0]), Some(598_598));
        let p1 = state.rebase_packet(Some(synth[1]), Some(598_765));
        let p2 = state.rebase_packet(Some(598_598), Some(598_681));
        let p3 = state.rebase_packet(Some(598_640), Some(598_640));
        let p4 = state.rebase_packet(Some(598_681), Some(598_723));

        // DTS must be strictly monotonic ~42ms steps starting at 0
        assert_eq!(p0, (0, 84));
        assert_eq!(p1, (42, 251));
        assert_eq!(p2, (84, 167));
        assert_eq!(p3, (126, 126));
        assert_eq!(p4, (167, 209));

        // Sorted presentation timestamps must form smooth ~42ms intervals (no frozen first frame)
        let mut pts_order = [p0.1, p1.1, p2.1, p3.1, p4.1];
        pts_order.sort_unstable();
        assert_eq!(pts_order, [84, 126, 167, 209, 251]);
        for pair in pts_order.windows(2) {
            let step = pair[1] - pair[0];
            assert!((41..=42).contains(&step), "unexpected PTS gap: {step}ms");
        }
    }

    pub(super) fn limits_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jf-limits-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// FFmpeg's `ffmpeg` tool, for making fixtures: Homebrew's where it is installed, otherwise
    /// the one on `PATH`.
    pub(super) fn ffmpeg() -> &'static str {
        if Path::new("/opt/homebrew/bin/ffmpeg").exists() {
            "/opt/homebrew/bin/ffmpeg"
        } else {
            "ffmpeg"
        }
    }

    /// Writes a clip.mkv-style clip (H.264 + AAC, 320x240, 25 fps) with a keyframe every `gop` frames.
    /// Tests ask for the same few shapes, so each is encoded once per test process; every test
    /// gets a file of its own with those bytes.
    pub(super) fn make_clip(path: &Path, seconds: u32, gop: u32) {
        type Clips = std::sync::Mutex<HashMap<(u32, u32), Arc<std::sync::OnceLock<Vec<u8>>>>>;
        static CLIPS: std::sync::LazyLock<Clips> = std::sync::LazyLock::new(Default::default);
        assert_eq!(path.extension().unwrap(), "mkv", "the cache holds Matroska clips");
        let clip = CLIPS.lock().unwrap().entry((seconds, gop)).or_default().clone();
        let bytes = clip.get_or_init(|| {
            encode_clip(path, seconds, gop);
            std::fs::read(path).unwrap()
        });
        std::fs::write(path, bytes).unwrap();
    }

    fn encode_clip(path: &Path, seconds: u32, gop: u32) {
        let status = std::process::Command::new(ffmpeg())
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg(format!("testsrc=duration={seconds}:size=320x240:rate=25"))
            .args(["-f", "lavfi", "-i"])
            .arg(format!("sine=frequency=440:duration={seconds}"))
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g"])
            .arg(gop.to_string())
            .args(["-c:a", "aac", "-shortest"])
            .arg(path)
            .status()
            .expect("run ffmpeg");
        assert!(status.success());
    }

    /// A clip with a keyframe on every frame. Remuxed to fMP4 that is one fragment per frame,
    /// more than the stream channel buffers, so a stream nobody reads blocks and keeps its slot.
    fn make_blocking_clip(dir: &Path) -> PathBuf {
        let clip = dir.join("all-intra.mkv");
        make_clip(&clip, 4, 1);
        clip
    }

    /// A named pipe that serves `data` and then stays open, so a transcode reading it keeps
    /// running, and keeps its slot, until this is dropped.
    struct HeldSource {
        path: PathBuf,
        _release: std::sync::mpsc::Sender<()>,
    }

    impl HeldSource {
        fn new(path: PathBuf, data: Arc<Vec<u8>>) -> Self {
            let status = std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .expect("run mkfifo");
            assert!(status.success());
            let (release, released) = std::sync::mpsc::channel::<()>();
            let fifo = path.clone();
            std::thread::spawn(move || {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&fifo) {
                    let _ = f.write_all(&data);
                    let _ = released.recv();
                }
            });
            Self {
                path,
                _release: release,
            }
        }
    }

    async fn start_remux(
        mgr: &TranscodeManager,
        user: &str,
        clip: &Path,
    ) -> Result<mpsc::Receiver<Result<Bytes, std::io::Error>>, TranscodeError> {
        mgr.start_fmp4_stream(user, clip, true, HwAccel::None, None, None, None, None)
            .await
    }

    /// An fMP4 stream that encodes the video again, so it takes a transcode slot.
    async fn start_transcode(
        mgr: &TranscodeManager,
        user: &str,
        clip: &Path,
    ) -> Result<mpsc::Receiver<Result<Bytes, std::io::Error>>, TranscodeError> {
        mgr.start_fmp4_stream(user, clip, false, HwAccel::None, None, None, None, None)
            .await
    }

    async fn has_session(mgr: &TranscodeManager, sid: &str) -> bool {
        mgr.sessions.lock().await.contains_key(sid)
    }

    /// An `evict_idle_after` that no test lasts: a session is idle only once [`make_idle`] says so,
    /// however slow the machine is.
    const IDLE_AFTER: Duration = Duration::from_secs(60);

    /// Dates the session's last use back, as if it had been left alone for [`IDLE_AFTER`].
    async fn make_idle(mgr: &TranscodeManager, sid: &str) {
        let idle_since = Instant::now().checked_sub(IDLE_AFTER + Duration::from_secs(1)).unwrap();
        mgr.sessions.lock().await.get_mut(sid).unwrap().last_accessed = idle_since;
    }

    #[tokio::test]
    async fn a_new_session_stops_only_an_idle_session_of_the_user() {
        let dir = limits_test_dir("evict");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 10, 25);
        let data = Arc::new(std::fs::read(&clip).unwrap());
        let limits = TranscodeLimits {
            per_user: 2,
            slot_wait: Duration::from_millis(200),
            evict_idle_after: IDLE_AFTER,
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);

        let mut sources = Vec::new();
        for sid in ["s1", "s2", "s3"] {
            sources.push(HeldSource::new(dir.join(format!("{sid}.mkv")), data.clone()));
        }
        for (sid, src) in ["s1", "s2"].into_iter().zip(&sources) {
            mgr.ensure_hls_session_for_user(sid, "userA", &src.path, &HlsParams::default())
                .await
                .unwrap_or_else(|e| panic!("{sid}: {e}"));
        }
        // Their players fetch the first segment.
        for sid in ["s1", "s2"] {
            mgr.note_segment_request(sid, 0).await.unwrap();
        }

        // Both sessions are in use, so neither is stopped: the third one is refused.
        let res = mgr
            .ensure_hls_session_for_user("s3", "userA", &sources[2].path, &HlsParams::default())
            .await;
        let per_user = LimitReached { kind: StreamKind::Transcode, per_user: true, max: 2 };
        assert!(matches!(res, Err(TranscodeError::Busy(l)) if l == per_user), "got {res:?}");
        assert!(has_session(&mgr, "s1").await && has_session(&mgr, "s2").await);
        assert!(!has_session(&mgr, "s3").await);

        // s2's player keeps fetching segments, s1's goes quiet: s1 makes room for s3.
        for sid in ["s1", "s2"] {
            make_idle(&mgr, sid).await;
        }
        mgr.note_segment_request("s2", 1).await.unwrap();
        mgr.ensure_hls_session_for_user("s3", "userA", &sources[2].path, &HlsParams::default())
            .await
            .expect("the idle session makes room");

        assert!(!has_session(&mgr, "s1").await, "s1 should have been evicted");
        assert!(!dir.join("hls").join("s1").exists());
        for sid in ["s2", "s3"] {
            assert!(has_session(&mgr, sid).await, "{sid} should still run");
            let user = |user_id| SessionRequester { user_id, item_id: "", any_owner: false };
            assert_eq!(mgr.check_session_access(sid, &user("userA")).await, Ok(()));
            let denied = mgr.check_session_access(sid, &user("userB")).await;
            assert_eq!(denied, Err(SessionDenied::OtherUser));
        }

        // Fetching a running session's playlist again starts nothing and evicts nothing.
        mgr.ensure_hls_session_for_user("s2", "userA", &sources[1].path, &HlsParams::default())
            .await
            .unwrap();
        assert!(has_session(&mgr, "s2").await && has_session(&mgr, "s3").await);
        assert_eq!(mgr.slots.in_use("userA"), 2);

        // Cancel before closing the pipes, so the jobs stop without writing a final segment.
        mgr.cleanup_all().await;
        drop(sources);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_waiting_transcode_takes_over_a_session_that_turns_idle() {
        let dir = limits_test_dir("turns-idle");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 10, 25);
        let data = Arc::new(std::fs::read(&clip).unwrap());
        let limits = TranscodeLimits {
            per_user: 1,
            slot_wait: Duration::from_secs(4),
            evict_idle_after: Duration::from_secs(1),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let sources = [
            HeldSource::new(dir.join("s1.mkv"), data.clone()),
            HeldSource::new(dir.join("s2.mkv"), data),
        ];
        mgr.ensure_hls_session_for_user("s1", "userA", &sources[0].path, &HlsParams::default())
            .await
            .unwrap();
        mgr.note_segment_request("s1", 0).await.unwrap();

        // s1 is in use when s2 asks for a slot, and turns idle while s2 waits.
        let asked = Instant::now();
        mgr.ensure_hls_session_for_user("s2", "userA", &sources[1].path, &HlsParams::default())
            .await
            .expect("s1 makes room once it is idle");
        let waited = asked.elapsed();
        assert!(waited >= Duration::from_millis(500), "s1 was stopped while in use: {waited:?}");
        assert!(waited < Duration::from_secs(3), "waited {waited:?}");
        assert!(!has_session(&mgr, "s1").await, "s1 should have been evicted");

        mgr.cleanup_all().await;
        drop(sources);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn fmp4_transcode_at_user_limit_stops_an_idle_hls_session() {
        let dir = limits_test_dir("fmp4-evict");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 10, 25);
        let data = Arc::new(std::fs::read(&clip).unwrap());
        let limits = TranscodeLimits {
            per_user: 1,
            slot_wait: Duration::from_millis(200),
            evict_idle_after: IDLE_AFTER,
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);

        let src = HeldSource::new(dir.join("s1.mkv"), data);
        mgr.ensure_hls_session_for_user("s1", "userA", &src.path, &HlsParams::default())
            .await
            .unwrap();
        mgr.note_segment_request("s1", 0).await.unwrap();
        // A remux has slots of its own and stops nothing.
        let remux = start_remux(&mgr, "userA", &clip)
            .await
            .expect("a remux slot is free");
        assert!(has_session(&mgr, "s1").await, "a remux stopped an HLS session");
        // A transcode does not stop a session in use either.
        let res = start_transcode(&mgr, "userA", &clip).await;
        assert!(matches!(res, Err(TranscodeError::Busy(_))), "got {res:?}");
        assert!(has_session(&mgr, "s1").await, "a session in use was stopped");
        // Once the session has had no segment request for a while, it does.
        make_idle(&mgr, "s1").await;
        let rx = start_transcode(&mgr, "userA", &clip)
            .await
            .expect("the idle HLS session should make room");
        assert!(!has_session(&mgr, "s1").await, "s1 should have been evicted");

        drop((remux, rx));
        mgr.cleanup_all().await;
        drop(src);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn evicted_session_hands_its_slot_to_the_new_one() {
        let dir = limits_test_dir("handover");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 10, 25);
        let data = Arc::new(std::fs::read(&clip).unwrap());
        let limits = TranscodeLimits {
            per_user: 1,
            global: 1,
            slot_wait: Duration::from_secs(1),
            // Every session counts as idle, so the seek below may stop the first one.
            evict_idle_after: Duration::ZERO,
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let first = HeldSource::new(dir.join("s1.mkv"), data.clone());
        mgr.ensure_hls_session_for_user("s1", "userA", &first.path, &HlsParams::default())
            .await
            .unwrap();

        // User B waits for the only global transcode slot, which user A's session holds.
        let waiting = tokio::spawn({
            let mgr = mgr.clone();
            let clip = clip.clone();
            async move { start_transcode(&mgr, "userB", &clip).await }
        });
        wait_for("user B to wait for a slot", Duration::from_secs(5), || {
            mgr.slots.in_use("userB") == 1
        })
        .await;

        // A seek: user A starts a new session, which stops the old one and takes over its
        // slot instead of freeing it to user B.
        let second = HeldSource::new(dir.join("s2.mkv"), data);
        mgr.ensure_hls_session_for_user("s2", "userA", &second.path, &HlsParams::default())
            .await
            .expect("the new session should get the slot of the one it stopped");
        assert!(!has_session(&mgr, "s1").await, "s1 should have been evicted");
        assert!(has_session(&mgr, "s2").await);
        let res = waiting.await.unwrap();
        let global = LimitReached { kind: StreamKind::Transcode, per_user: false, max: 1 };
        assert!(matches!(res, Err(TranscodeError::Busy(l)) if l == global), "user B got {res:?}");
        assert_eq!(mgr.slots.in_use("userA"), 1);
        assert_eq!(mgr.slots.global_available(), 0);

        mgr.cleanup_all().await;
        drop((first, second));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn global_limits_time_out_with_busy() {
        let dir = limits_test_dir("global");
        let clip = make_blocking_clip(&dir);
        let long_clip = dir.join("clip.mkv");
        make_clip(&long_clip, 10, 25);
        let limits = TranscodeLimits {
            global: 1,
            remux_global: 1,
            slot_wait: Duration::from_millis(200),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("t"), HwAccel::None, limits);

        let held = start_remux(&mgr, "userA", &clip)
            .await
            .expect("user A gets the only remux slot");
        let started = Instant::now();
        let res = start_remux(&mgr, "userB", &clip).await;
        let waited = started.elapsed();
        let remuxes = LimitReached { kind: StreamKind::Remux, per_user: false, max: 1 };
        assert!(matches!(res, Err(TranscodeError::Busy(l)) if l == remuxes), "got {res:?}");
        assert!(waited >= Duration::from_millis(200), "gave up after {waited:?}");
        assert!(waited < Duration::from_secs(1), "gave up after {waited:?}");

        // The remux holds no transcode slot: user B's transcode gets the only one, and user
        // A's transcode then waits for it in vain.
        let src = HeldSource::new(dir.join("b1.mkv"), Arc::new(std::fs::read(&long_clip).unwrap()));
        mgr.ensure_hls_session_for_user("b1", "userB", &src.path, &HlsParams::default())
            .await
            .expect("the transcode slot is free");
        let res = start_transcode(&mgr, "userA", &clip).await;
        let transcodes = LimitReached { kind: StreamKind::Transcode, per_user: false, max: 1 };
        assert!(matches!(res, Err(TranscodeError::Busy(l)) if l == transcodes), "got {res:?}");

        mgr.cleanup_all().await;
        drop((held, src));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn usage_reports_running_streams_limits_and_the_last_refusal() {
        let dir = limits_test_dir("usage");
        let clip = make_blocking_clip(&dir);
        let limits = TranscodeLimits {
            per_user: 2,
            global: 3,
            remux_per_user: 1,
            remux_global: 5,
            slot_wait: Duration::from_millis(100),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("t"), HwAccel::None, limits);
        let idle = SlotUsage { running: 0, max_per_user: 2, max: 3, can_start: true };
        let fresh = TranscodeUsage {
            transcodes: idle,
            remuxes: SlotUsage { running: 0, max_per_user: 1, max: 5, can_start: true },
            last_refusal: None,
        };
        assert_eq!(mgr.usage("userA"), fresh);

        let held = start_remux(&mgr, "userA", &clip).await.unwrap();
        let usage = mgr.usage("userA");
        assert_eq!(usage.transcodes, idle);
        assert_eq!(
            usage.remuxes,
            SlotUsage { running: 1, max_per_user: 1, max: 5, can_start: false }
        );
        assert_eq!(usage.last_refusal, None);

        let res = start_remux(&mgr, "userA", &clip).await;
        assert!(matches!(res, Err(TranscodeError::Busy(_))), "got {res:?}");
        let refusal = mgr.usage("userA").last_refusal.expect("the refusal is reported");
        let remuxes = LimitReached { kind: StreamKind::Remux, per_user: true, max: 1 };
        assert_eq!(refusal.limit, remuxes);
        assert!(refusal.ago < Duration::from_secs(2), "{:?}", refusal.ago);
        // Only to the user it refused.
        assert_eq!(mgr.usage("userB"), fresh);

        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dropped_fmp4_receiver_frees_its_slot() {
        let dir = limits_test_dir("drop");
        let clip = make_blocking_clip(&dir);
        let limits = TranscodeLimits {
            per_user: 1,
            remux_per_user: 2,
            slot_wait: Duration::from_millis(200),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("t"), HwAccel::None, limits);

        let first = start_remux(&mgr, "userA", &clip).await.unwrap();
        assert_eq!(mgr.remux_slots.in_use("userA"), 1);
        assert_eq!(mgr.slots.in_use("userA"), 0, "a remux took a transcode slot");
        drop(first);
        let deadline = Instant::now() + Duration::from_secs(10);
        while mgr.remux_slots.in_use("userA") > 0
            || mgr.remux_slots.global_available() < mgr.limits.remux_global
        {
            assert!(Instant::now() < deadline, "slot not freed after the receiver was dropped");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let mut held = Vec::new();
        for _ in 0..2 {
            held.push(start_remux(&mgr, "userA", &clip).await.expect("a free slot"));
        }
        // At the per-user remux limit, more remuxes are refused.
        let per_user = LimitReached { kind: StreamKind::Remux, per_user: true, max: 2 };
        let res = start_remux(&mgr, "userA", &clip).await;
        assert!(matches!(res, Err(TranscodeError::Busy(l)) if l == per_user), "got {res:?}");
        // A transcode still gets its own slot, and then the user is at both limits.
        let session = mgr
            .ensure_hls_session_for_user("s9", "userA", &clip, &HlsParams::default())
            .await
            .expect("the transcode slots are free");
        assert!(has_session(&mgr, "s9").await);
        mgr.cleanup_all().await;
        assert!(!session.exists());

        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finished `.ts` segments in an HLS session directory.
    pub(super) fn segment_count(session: &Path) -> usize {
        std::fs::read_dir(session)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".ts"))
                    .count()
            })
            .unwrap_or(0)
    }

    fn hls_finished(session: &Path) -> bool {
        std::fs::read_to_string(session.join("main.m3u8"))
            .is_ok_and(|m3u8| m3u8.contains("#EXT-X-ENDLIST"))
    }

    pub(super) async fn wait_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + timeout;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Starts an HLS session for `clip` and waits until its job has written the whole clip.
    async fn finished_session(mgr: &TranscodeManager, sid: &str, clip: &Path) -> PathBuf {
        let session = mgr
            .ensure_hls_session_for_user(sid, "userA", clip, &HlsParams::default())
            .await
            .unwrap_or_else(|e| panic!("{sid}: {e}"));
        wait_for(&format!("{sid} to finish"), Duration::from_secs(20), || {
            hls_finished(&session)
        })
        .await;
        session
    }

    #[test]
    fn hls_segment_index_reads_segment_file_names() {
        assert_eq!(hls_segment_index("seg_00012.ts"), Some(12));
        assert_eq!(hls_segment_index("seg_00000.ts"), Some(0));
        assert_eq!(hls_segment_index("seg_123456.ts"), Some(123_456));
        assert_eq!(hls_segment_index("main.m3u8"), None);
        assert_eq!(hls_segment_index("seg_00012.ts.tmp"), None);
        assert_eq!(hls_segment_index("seg_.ts"), None);
        assert_eq!(hls_segment_index("seg_+1.ts"), None);
    }

    #[tokio::test]
    async fn note_segment_request_only_moves_forward() {
        let dir = limits_test_dir("note");
        let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
        let active = ActiveTranscode::new(dir.join("hls").join("s1"), "userA", "");
        let client_segment = active.client_segment.clone();
        let created = active.last_accessed;
        mgr.sessions.lock().await.insert("s1".to_string(), active);
        tokio::time::sleep(Duration::from_millis(5)).await;

        mgr.note_segment_request("s1", 7).await.unwrap();
        mgr.note_segment_request("s1", 3).await.unwrap();
        assert_eq!(client_segment.load(Ordering::SeqCst), 7);
        assert!(mgr.sessions.lock().await["s1"].last_accessed > created);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn session_serves_only_its_item_and_owner() {
        let dir = limits_test_dir("bound");
        let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
        let session = dir.join("hls").join("s1");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(session.join("main.m3u8"), "#EXTM3U\n#EXTINF:4.0,\nseg_00000.ts\n")
            .unwrap();
        let active = ActiveTranscode::new(session.clone(), "userA", "itemA");
        mgr.sessions.lock().await.insert("s1".to_string(), active);

        let who = |user_id, item_id, any_owner| SessionRequester { user_id, item_id, any_owner };
        for (requester, want) in [
            (who("userA", "itemA", false), Ok(())),
            (who("userB", "itemA", true), Ok(())),
            (who("userA", "itemB", false), Err(SessionDenied::OtherItem)),
            (who("userA", "itemB", true), Err(SessionDenied::OtherItem)),
            (who("userB", "itemA", false), Err(SessionDenied::OtherUser)),
        ] {
            assert_eq!(mgr.check_session_access("s1", &requester).await, want, "{requester:?}");
        }
        // A session that doesn't exist yet may be started by anyone.
        let res = mgr.check_session_access("s2", &who("userB", "itemB", false)).await;
        assert_eq!(res, Ok(()));

        // Reusing the session for another item or user is refused as well.
        let clip = Path::new("/nonexistent/clip.mkv");
        let params = HlsParams::default();
        for (requester, want) in [
            (who("userA", "itemB", true), SessionDenied::OtherItem),
            (who("userB", "itemA", false), SessionDenied::OtherUser),
        ] {
            let res = mgr.ensure_hls_session_for("s1", &requester, clip, &params).await;
            assert!(matches!(res, Err(TranscodeError::Denied(d)) if d == want), "got {res:?}");
        }
        let owner = who("userA", "itemA", false);
        let res = mgr.ensure_hls_session_for("s1", &owner, clip, &params).await;
        assert_eq!(res.unwrap(), session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn failed_session_is_removed_on_its_next_request() {
        let dir = limits_test_dir("failed");
        let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
        for sid in ["f-playlist", "f-segment"] {
            let session = dir.join("hls").join(sid);
            std::fs::create_dir_all(&session).unwrap();
            // A job that wrote a segment and then failed: its playlist never gets an end.
            std::fs::write(session.join("main.m3u8"), "#EXTM3U\n#EXTINF:4.0,\nseg_00000.ts\n")
                .unwrap();
            let active = ActiveTranscode::new(session, "userA", "");
            active.failed.store(true, Ordering::SeqCst);
            mgr.sessions.lock().await.insert(sid.to_string(), active);
        }

        let res = mgr
            .ensure_hls_session_for_user(
                "f-playlist",
                "userA",
                Path::new("/nonexistent/clip.mkv"),
                &HlsParams::default(),
            )
            .await;
        assert!(matches!(res, Err(TranscodeError::JobFailed)), "got {res:?}");
        let res = mgr.note_segment_request("f-segment", 1).await;
        assert!(matches!(res, Err(TranscodeError::JobFailed)), "got {res:?}");
        for sid in ["f-playlist", "f-segment"] {
            assert!(!has_session(&mgr, sid).await, "{sid} is still in the session table");
            assert!(!dir.join("hls").join(sid).exists(), "{sid}'s directory was not deleted");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_stopped_session_ends_the_wait_for_its_first_segment() {
        let dir = limits_test_dir("stop-wait");
        // A source that sends nothing, so its job never writes a segment.
        let silent = HeldSource::new(dir.join("silent.mkv"), Arc::new(Vec::new()));
        let mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
        let waiting = tokio::spawn({
            let mgr = mgr.clone();
            let path = silent.path.clone();
            async move {
                mgr.ensure_hls_session_for_user("w1", "userA", &path, &HlsParams::default())
                    .await
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.slots.in_use("userA") == 0 {
            assert!(Instant::now() < deadline, "the session did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Its player went away, or another session took its place: the request that waits
        // for its playlist ends at once, as not found, so a player starts over.
        let stopped = Instant::now();
        assert!(mgr.stop_session("w1").await);
        let res = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the playlist request still waits")
            .unwrap();
        assert!(matches!(res, Err(TranscodeError::SessionNotFound)), "got {res:?}");
        assert!(stopped.elapsed() < Duration::from_secs(1), "{:?}", stopped.elapsed());

        drop(silent);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn hls_job_waits_for_client() {
        let dir = limits_test_dir("pace");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 60, 25);
        let limits = TranscodeLimits {
            max_ahead_segments: 2,
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        // A remux, which on its own writes the whole minute in well under a second.
        let params = HlsParams {
            max_height: None,
            ..Default::default()
        };
        let session = mgr
            .ensure_hls_session_for_user("pace1", "userA", &clip, &params)
            .await
            .unwrap();

        // Once it has written up to the client's allowance, it has a while to overrun it.
        wait_for("the job to write its allowance", Duration::from_secs(20), || {
            segment_count(&session) >= 2
        })
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let written = segment_count(&session);
        assert!(written <= 3, "{written} segments written with no segment request");
        assert!(!hls_finished(&session));

        mgr.note_segment_request("pace1", 10).await.unwrap();
        wait_for("the job to go on", Duration::from_secs(20), || {
            segment_count(&session) > 3
        })
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let written = segment_count(&session);
        assert!(written <= 13, "{written} segments written after a request for segment 10");

        mgr.cleanup_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn background_reaper_removes_idle_session() {
        let dir = limits_test_dir("reaper");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 4, 25);
        let limits = TranscodeLimits {
            idle_timeout: Duration::from_secs(1),
            reap_interval: Duration::from_millis(200),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let session = mgr
            .ensure_hls_session_for_user("idle1", "userA", &clip, &HlsParams::default())
            .await
            .unwrap();
        let _reaper = mgr.spawn_background_reaper();

        let deadline = Instant::now() + Duration::from_secs(3);
        while session.exists() || has_session(&mgr, "idle1").await {
            assert!(Instant::now() < deadline, "idle session still there after 3 s");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(mgr.slots.in_use("userA"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn playlist_polls_do_not_keep_a_session_alive() {
        let dir = limits_test_dir("polls");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 60, 25);
        let limits = TranscodeLimits {
            idle_timeout: Duration::from_secs(1),
            reap_interval: Duration::from_millis(200),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let remux = HlsParams {
            max_height: None,
            ..Default::default()
        };
        for sid in ["polled", "fetched"] {
            mgr.ensure_hls_session_for_user(sid, "userA", &clip, &remux)
                .await
                .unwrap();
        }
        let polled = mgr.sessions.lock().await["polled"].cancel.clone();
        let fetched = mgr.sessions.lock().await["fetched"].cancel.clone();
        let _reaper = mgr.spawn_background_reaper();

        // A paused player may keep polling the playlist; only segment requests count as use.
        let deadline = Instant::now() + Duration::from_secs(3);
        while !polled.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "a session that only gets playlist requests was not reaped"
            );
            mgr.ensure_hls_session_for_user("polled", "userA", &clip, &remux)
                .await
                .unwrap();
            mgr.note_segment_request("fetched", 0).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(
            !fetched.load(Ordering::SeqCst),
            "a session that gets segment requests was reaped"
        );

        mgr.cleanup_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn background_reaper_stops_when_manager_dropped() {
        let dir = limits_test_dir("reaper-drop");
        let limits = TranscodeLimits {
            reap_interval: Duration::from_millis(50),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let reaper = mgr.spawn_background_reaper();
        drop(mgr);
        tokio::time::timeout(Duration::from_secs(2), reaper)
            .await
            .expect("reaper still running after the manager was dropped")
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a segment request does to a session: it counts as use and moves its client on.
    async fn request_segment(mgr: &TranscodeManager, sid: &str, segment: u64) {
        let mut sessions = mgr.sessions.lock().await;
        let active = sessions.get_mut(sid).unwrap();
        active.last_accessed = Instant::now();
        active.client_segment.fetch_max(segment, Ordering::SeqCst);
    }

    #[tokio::test]
    async fn dir_cap_stops_only_idle_sessions() {
        let dir = limits_test_dir("cap");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 4, 25);
        let limits = TranscodeLimits {
            max_dir_bytes: 1,
            reap_interval: Duration::from_millis(100),
            ..Default::default()
        };
        let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let idle = finished_session(&mgr, "idle", &clip).await;
        let watched = [
            finished_session(&mgr, "watched1", &clip).await,
            finished_session(&mgr, "watched2", &clip).await,
        ];
        // Longer than two reap intervals without a segment request, except for the sessions
        // being watched.
        tokio::time::sleep(Duration::from_millis(300)).await;
        for sid in ["watched1", "watched2"] {
            request_segment(&mgr, sid, 0).await;
        }

        mgr.enforce_dir_cap().await;

        assert!(!idle.exists(), "the idle session's directory should be deleted");
        assert!(!has_session(&mgr, "idle").await);
        // Still over the cap, but sessions in use are not stopped for it.
        for (session, sid) in watched.iter().zip(["watched1", "watched2"]) {
            assert!(session.exists() && has_session(&mgr, sid).await, "{sid} was stopped");
        }

        mgr.cleanup_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dir_cap_deletes_segments_far_behind_the_client_first() {
        let dir = limits_test_dir("cap-trim");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 80, 25);
        let limits = TranscodeLimits {
            max_ahead_segments: 100,
            reap_interval: Duration::from_millis(1),
            ..Default::default()
        };
        let mut mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
        let remux = HlsParams {
            max_height: None,
            ..Default::default()
        };
        let session = mgr
            .ensure_hls_session_for_user("long", "userA", &clip, &remux)
            .await
            .unwrap();
        wait_for("the remux to finish", Duration::from_secs(20), || {
            hls_finished(&session)
        })
        .await;
        let written = segment_count(&session) as u64;
        assert!(written >= 18, "only {written} segments");
        request_segment(&mgr, "long", 18).await;
        // Room for all but the segments more than 15 behind the client's segment 18.
        let far_behind: u64 = (0..3)
            .map(|i| std::fs::metadata(hls_segment_path(&session, i)).unwrap().len())
            .sum();
        mgr.limits.max_dir_bytes = reaper::dir_size(&session) - far_behind;
        // Idle by now, but deleting those segments is enough.
        tokio::time::sleep(Duration::from_millis(50)).await;

        mgr.enforce_dir_cap().await;

        for index in 0..written {
            let kept = hls_segment_path(&session, index).exists();
            assert_eq!(kept, index >= 3, "segment {index}");
        }
        assert!(session.join("main.m3u8").exists());
        assert!(has_session(&mgr, "long").await, "the session was stopped");

        mgr.cleanup_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dir_cap_removes_orphans_before_sessions() {
        let dir = limits_test_dir("cap-orphan");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 4, 25);
        let mut mgr = TranscodeManager::new(dir.join("hls"), HwAccel::None);
        let older = finished_session(&mgr, "older", &clip).await;
        let newer = finished_session(&mgr, "newer", &clip).await;
        let orphan = dir.join("hls").join("left-over");
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join("seg_00000.ts"), vec![0u8; 1 << 20]).unwrap();

        // Room for both sessions, but not for the orphan as well.
        mgr.limits.max_dir_bytes = reaper::dir_size(&older) + reaper::dir_size(&newer);
        mgr.enforce_dir_cap().await;

        assert!(!orphan.exists(), "the orphan directory should be deleted");
        assert!(older.exists() && has_session(&mgr, "older").await);
        assert!(newer.exists() && has_session(&mgr, "newer").await);

        mgr.cleanup_all().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The video stream of `path`: its parameters, frame rate, aspect ratio and index.
    fn video_stream_of(
        ictx: &ffmpeg::format::context::Input,
    ) -> (ffmpeg::codec::Parameters, ffmpeg::Rational, ffmpeg::Rational, usize) {
        let stream = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
        let sar = unsafe { (*stream.as_ptr()).sample_aspect_ratio.into() };
        (stream.parameters(), stream.avg_frame_rate(), sar, stream.index())
    }

    /// Feeds every video packet of `ictx` to `vtx` and returns the encoded bytes.
    fn transcode_all(ictx: &mut ffmpeg::format::context::Input, index: usize, vtx: &mut VideoTranscoder) -> Vec<u8> {
        let mut out = Vec::new();
        let mut collect = |pkt: &mut ffmpeg::Packet| {
            out.extend_from_slice(pkt.data().unwrap_or_default());
            Ok(())
        };
        for (stream, packet) in ictx.packets() {
            if stream.index() == index {
                vtx.process_packet(Some(&packet), &mut collect).unwrap();
            }
        }
        vtx.process_packet(None, &mut collect).unwrap();
        out
    }

    #[test]
    fn a_missing_hardware_backend_falls_back_to_libx264() {
        ensure_ffmpeg_init();
        let dir = limits_test_dir("hw-fallback");
        let clip = dir.join("clip.mkv");
        make_clip(&clip, 1, 25);
        let mut ictx = crate::input::open_input(&clip).unwrap();
        let (params, fps, sar, index) = video_stream_of(&ictx);
        let missing = if cfg!(target_os = "macos") {
            HwAccel::Vaapi
        } else {
            HwAccel::VideoToolbox
        };

        let mut vtx =
            VideoTranscoder::new(params, fps, sar, missing, None, Some(180), 500_000, false).unwrap();
        assert!(vtx.upload.is_none());
        assert_eq!(vtx.encoder.codec().unwrap().name(), "libx264");
        assert_eq!(vtx.scaled.format(), ffmpeg::format::Pixel::YUV420P);
        assert!(!transcode_all(&mut ictx, index, &mut vtx).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole hardware pipeline with VideoToolbox, which every Mac has: 10-bit HEVC decoded
    /// on the GPU, copied back, scaled to NV12, uploaded into the encoder's pool and encoded to
    /// H.264 on the GPU.
    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_transcodes_10_bit_hevc_on_the_gpu() {
        ensure_ffmpeg_init();
        let dir = limits_test_dir("vt-hevc");
        let clip = dir.join("hevc10.mp4");
        let status = std::process::Command::new(ffmpeg())
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=duration=2:size=1280x720:rate=24")
            .args(["-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1"])
            .args(["-x265-params", "log-level=error"])
            .arg(&clip)
            .status()
            .expect("run ffmpeg");
        assert!(status.success());
        let mut ictx = crate::input::open_input(&clip).unwrap();
        let (params, fps, sar, index) = video_stream_of(&ictx);

        let mut vtx = VideoTranscoder::new(
            params,
            fps,
            sar,
            HwAccel::VideoToolbox,
            None,
            Some(360),
            1_000_000,
            false,
        )
        .unwrap();
        assert!(unsafe { !(*vtx.decoder.as_ptr()).hw_device_ctx.is_null() });
        assert_eq!(vtx.encoder.codec().unwrap().name(), "h264_videotoolbox");
        assert_eq!(
            vtx.upload.as_ref().map(HwFrames::format),
            Some(ffi::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX)
        );
        let encoded = transcode_all(&mut ictx, index, &mut vtx);

        // Frames came from the GPU: the last one, copied back, is 10-bit at the source's size.
        assert_eq!(vtx.downloaded.format(), ffmpeg::format::Pixel::P010LE);
        assert_eq!((vtx.downloaded.width(), vtx.downloaded.height()), (1280, 720));
        let out = dir.join("out.h264");
        std::fs::write(&out, &encoded).unwrap();
        let probed = crate::probe::probe_file_sync(&out).expect("probe the encoded stream");
        let video = &probed.streams[0];
        assert_eq!(video.codec.as_deref(), Some("h264"));
        assert_eq!((video.width, video.height), (Some(640), Some(360)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
