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
