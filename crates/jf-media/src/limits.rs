//! Limits on concurrent video transcodes: a server-wide cap and a per-user cap.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::transcode::TranscodeError;

#[derive(Debug, Clone)]
pub struct TranscodeLimits {
    /// Most transcodes (HLS, and fMP4 that encodes the video again) one user may run at once.
    pub per_user: usize,
    /// Most transcodes the server runs at once.
    pub global: usize,
    /// Most remuxes (fMP4 streams that copy the video and convert only the audio) one user
    /// may run at once. Remuxes have slots of their own and never take a transcode slot.
    pub remux_per_user: usize,
    /// Most remuxes the server runs at once.
    pub remux_global: usize,
    /// How long a new transcode waits for a free slot before it is refused as busy.
    pub slot_wait: Duration,
    /// A user at their transcode limit may take over the slot of one of their HLS sessions
    /// that has had no segment request for this long. A session in use is never stopped for a
    /// new one: the new one waits, and is refused, instead.
    pub evict_idle_after: Duration,
    /// HLS sessions not accessed for this long are stopped.
    pub idle_timeout: Duration,
    /// How often to look for idle HLS sessions.
    pub reap_interval: Duration,
    /// How many segments an HLS transcode may get ahead of the client.
    pub max_ahead_segments: u64,
    /// Most bytes the transcode directory may hold.
    pub max_dir_bytes: u64,
}

impl Default for TranscodeLimits {
    fn default() -> Self {
        Self {
            // Three devices of one household, while one slot stays free for everyone else.
            per_user: 3,
            global: 4,
            remux_per_user: 6,
            remux_global: 16,
            slot_wait: Duration::from_secs(10),
            evict_idle_after: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(300),
            reap_interval: Duration::from_secs(30),
            max_ahead_segments: 10,
            max_dir_bytes: 20 * 1024 * 1024 * 1024,
        }
    }
}

/// What a slot is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// A stream whose video is encoded again.
    Transcode,
    /// An fMP4 stream whose video is copied as it is; only the audio is converted.
    Remux,
}

/// The limit that refused a new stream: it waited `slot_wait` for a slot in vain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitReached {
    pub kind: StreamKind,
    /// The user's own limit; otherwise the server's.
    pub per_user: bool,
    /// The limit's value.
    pub max: usize,
}

impl LimitReached {
    /// The name of the setting that sets this limit, as in the config file.
    pub fn setting(&self) -> &'static str {
        match (self.kind, self.per_user) {
            (StreamKind::Transcode, true) => "max_transcodes_per_user",
            (StreamKind::Transcode, false) => "max_transcodes",
            (StreamKind::Remux, true) => "max_remuxes_per_user",
            (StreamKind::Remux, false) => "max_remuxes",
        }
    }
}

impl fmt::Display for LimitReached {
    /// For example "this user is already running 3 transcodes (max_transcodes_per_user)".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let who = if self.per_user { "this user" } else { "the server" };
        let what = match (self.kind, self.max == 1) {
            (StreamKind::Transcode, true) => "transcode",
            (StreamKind::Transcode, false) => "transcodes",
            (StreamKind::Remux, true) => "remux",
            (StreamKind::Remux, false) => "remuxes",
        };
        write!(
            f,
            "{who} is already running {} {what} ({})",
            self.max,
            self.setting()
        )
    }
}

/// How long the last refusal of a user is reported, see [`Refusals`].
const REMEMBER_REFUSAL: Duration = Duration::from_secs(600);

type RefusalTable = HashMap<String, (Instant, LimitReached)>;

/// The streams of one kind a user runs, the limits on them, and whether there is room for one
/// more right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotUsage {
    /// The user's streams of this kind that hold a slot (or wait for a global one).
    pub running: usize,
    pub max_per_user: usize,
    /// The server's limit for all users together.
    pub max: usize,
    /// Whether a new stream of this kind would get a slot at once.
    pub can_start: bool,
}

/// A user's transcodes and remuxes, and the last stream a limit refused them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TranscodeUsage {
    pub transcodes: SlotUsage,
    pub remuxes: SlotUsage,
    /// The latest refusal of the last 10 minutes.
    pub last_refusal: Option<Refusal>,
}

/// A stream a limit refused.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Refusal {
    pub limit: LimitReached,
    /// How long ago.
    pub ago: Duration,
}

/// The last refusal of each user, so a player that only saw its stream fail can ask why (a
/// `<video>` element cannot read a `503`). Refusals are reported for [`REMEMBER_REFUSAL`];
/// older ones are dropped whenever another is added, so the table holds at most one entry per
/// user who was refused in that time.
#[derive(Clone)]
pub(crate) struct Refusals {
    table: Arc<Mutex<RefusalTable>>,
    keep: Duration,
}

impl Default for Refusals {
    fn default() -> Self {
        Self::keeping(REMEMBER_REFUSAL)
    }
}

impl Refusals {
    fn keeping(keep: Duration) -> Self {
        Self {
            table: Arc::default(),
            keep,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RefusalTable> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn note(&self, user_id: &str, limit: LimitReached) {
        let mut table = self.lock();
        table.retain(|_, (at, _)| at.elapsed() < self.keep);
        table.insert(user_id.to_string(), (Instant::now(), limit));
    }

    pub(crate) fn last(&self, user_id: &str) -> Option<Refusal> {
        let table = self.lock();
        let (at, limit) = table.get(user_id)?;
        let ago = at.elapsed();
        (ago < self.keep).then_some(Refusal { limit: *limit, ago })
    }
}

/// The global and per-user permits of one running transcode. Dropping it frees both.
#[derive(Debug)]
pub(crate) struct TranscodeSlot {
    _global: OwnedSemaphorePermit,
    _user: OwnedSemaphorePermit,
}

/// Hands out the slots of one kind of stream: a global semaphore plus one semaphore per user.
#[derive(Clone)]
pub(crate) struct TranscodeSlots {
    kind: StreamKind,
    per_user: usize,
    max_global: usize,
    global: Arc<Semaphore>,
    users: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
}

impl TranscodeSlots {
    /// The slots `limits` sets for streams of `kind`.
    pub(crate) fn new(limits: &TranscodeLimits, kind: StreamKind) -> Self {
        let (per_user, global) = match kind {
            StreamKind::Transcode => (limits.per_user, limits.global),
            StreamKind::Remux => (limits.remux_per_user, limits.remux_global),
        };
        Self {
            kind,
            per_user,
            max_global: global,
            global: Arc::new(Semaphore::new(global)),
            users: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn limit(&self, per_user: bool) -> LimitReached {
        LimitReached {
            kind: self.kind,
            per_user,
            max: if per_user { self.per_user } else { self.max_global },
        }
    }

    fn user_semaphore(&self, user_id: &str) -> Arc<Semaphore> {
        let mut users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        users
            .entry(user_id.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(self.per_user)))
            .clone()
    }

    /// One of the user's permits, if one is free right now.
    pub(crate) fn try_acquire_user(&self, user_id: &str) -> Option<OwnedSemaphorePermit> {
        self.user_semaphore(user_id).try_acquire_owned().ok()
    }

    /// Waits until `deadline` for one of the user's permits.
    pub(crate) async fn acquire_user(
        &self,
        user_id: &str,
        deadline: Instant,
    ) -> Result<OwnedSemaphorePermit, TranscodeError> {
        acquire_until(self.user_semaphore(user_id), deadline)
            .await
            .ok_or(TranscodeError::Busy(self.limit(true)))
    }

    /// Waits until `deadline` for a global permit and pairs it with the user's.
    pub(crate) async fn acquire_global(
        &self,
        user: OwnedSemaphorePermit,
        deadline: Instant,
    ) -> Result<TranscodeSlot, TranscodeError> {
        let global = acquire_until(self.global.clone(), deadline)
            .await
            .ok_or(TranscodeError::Busy(self.limit(false)))?;
        Ok(TranscodeSlot {
            _global: global,
            _user: user,
        })
    }

    /// What `user_id` runs of this kind of stream. Looks the user up without adding them.
    pub(crate) fn usage(&self, user_id: &str) -> SlotUsage {
        let available = self
            .users
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(user_id)
            .map_or(self.per_user, |sem| sem.available_permits());
        SlotUsage {
            running: self.per_user.saturating_sub(available),
            max_per_user: self.per_user,
            max: self.max_global,
            can_start: available > 0 && self.global.available_permits() > 0,
        }
    }

    /// Global slots currently in use and the server-wide limit.
    pub(crate) fn global_usage(&self) -> (usize, usize) {
        let available = self.global.available_permits();
        (self.max_global.saturating_sub(available), self.max_global)
    }

    #[cfg(test)]
    pub(crate) fn in_use(&self, user_id: &str) -> usize {
        self.per_user - self.user_semaphore(user_id).available_permits()
    }

    #[cfg(test)]
    pub(crate) fn global_available(&self) -> usize {
        self.global.available_permits()
    }
}

/// A permit of `sem`, or `None` if none came free by `deadline`.
async fn acquire_until(sem: Arc<Semaphore>, deadline: Instant) -> Option<OwnedSemaphorePermit> {
    match tokio::time::timeout_at(deadline, sem.acquire_owned()).await {
        Ok(Ok(permit)) => Some(permit),
        _ => None,
    }
}

/// The slot of an HLS session, shared by the session entry and its job. Whichever lets go
/// first frees it: the job when it ends, or the entry when the session is stopped, evicted
/// or reaped.
#[derive(Clone, Default)]
pub(crate) struct SharedSlot(Arc<Mutex<Option<TranscodeSlot>>>);

impl SharedSlot {
    pub(crate) fn hold(&self, slot: TranscodeSlot) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(slot);
    }

    /// Whether the slot is still held, by the session or its job.
    pub(crate) fn is_held(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Takes the slot out, so it can be handed to another job without being freed.
    pub(crate) fn take(&self) -> Option<TranscodeSlot> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub(crate) fn release(&self) {
        self.take();
    }
}

/// Frees a [`SharedSlot`] when dropped, so every way a job ends frees its slot.
pub(crate) struct ReleaseOnDrop(pub(crate) SharedSlot);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_account_may_play_three_transcodes_but_not_take_every_slot() {
        let limits = TranscodeLimits::default();
        assert_eq!((limits.per_user, limits.global), (3, 4));
        assert_eq!((limits.remux_per_user, limits.remux_global), (6, 16));
    }

    #[test]
    fn a_refusal_is_reported_to_its_user_for_a_while() {
        let refusals = Refusals::keeping(Duration::from_millis(200));
        let limit = LimitReached {
            kind: StreamKind::Remux,
            per_user: true,
            max: 6,
        };
        refusals.note("userA", limit);
        let reported = refusals.last("userA").expect("userA's refusal");
        assert_eq!(reported.limit, limit);
        assert!(reported.ago < Duration::from_millis(200));
        assert_eq!(refusals.last("userB"), None);

        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(refusals.last("userA"), None);
        // Old entries go when another one is added.
        refusals.note("userB", limit);
        assert_eq!(refusals.lock().len(), 1);
        assert!(refusals.last("userB").is_some());
    }

    #[test]
    fn a_reached_limit_names_its_setting_and_value() {
        let limit = |per_user, max| LimitReached {
            kind: StreamKind::Transcode,
            per_user,
            max,
        };
        assert_eq!(limit(true, 3).setting(), "max_transcodes_per_user");
        assert_eq!(limit(false, 4).setting(), "max_transcodes");
        let remux = |per_user, max| LimitReached {
            kind: StreamKind::Remux,
            per_user,
            max,
        };
        assert_eq!(remux(true, 6).setting(), "max_remuxes_per_user");
        assert_eq!(remux(false, 16).setting(), "max_remuxes");
        assert_eq!(
            remux(true, 6).to_string(),
            "this user is already running 6 remuxes (max_remuxes_per_user)"
        );
        assert_eq!(
            limit(true, 3).to_string(),
            "this user is already running 3 transcodes (max_transcodes_per_user)"
        );
        assert_eq!(
            limit(false, 1).to_string(),
            "the server is already running 1 transcode (max_transcodes)"
        );
    }
}
