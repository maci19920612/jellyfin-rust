//! Limits on concurrent video transcodes: a server-wide cap and a per-user cap.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::transcode::TranscodeError;

#[derive(Debug, Clone)]
pub struct TranscodeLimits {
    /// Most transcodes (HLS and fMP4) one user may run at once.
    pub per_user: usize,
    /// Most transcodes the server runs at once.
    pub global: usize,
    /// How long a new transcode waits for a free slot before it is refused as busy.
    pub slot_wait: Duration,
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
            per_user: 2,
            global: 4,
            slot_wait: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(300),
            reap_interval: Duration::from_secs(30),
            max_ahead_segments: 10,
            max_dir_bytes: 20 * 1024 * 1024 * 1024,
        }
    }
}

/// The global and per-user permits of one running transcode. Dropping it frees both.
#[derive(Debug)]
pub(crate) struct TranscodeSlot {
    _global: OwnedSemaphorePermit,
    _user: OwnedSemaphorePermit,
}

/// Hands out transcode slots: a global semaphore plus one semaphore per user.
#[derive(Clone)]
pub(crate) struct TranscodeSlots {
    per_user: usize,
    global: Arc<Semaphore>,
    users: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
}

impl TranscodeSlots {
    pub(crate) fn new(limits: &TranscodeLimits) -> Self {
        Self {
            per_user: limits.per_user,
            global: Arc::new(Semaphore::new(limits.global)),
            users: Arc::new(Mutex::new(HashMap::new())),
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
        acquire_until(self.user_semaphore(user_id), deadline).await
    }

    /// Waits until `deadline` for a global permit and pairs it with the user's.
    pub(crate) async fn acquire_global(
        &self,
        user: OwnedSemaphorePermit,
        deadline: Instant,
    ) -> Result<TranscodeSlot, TranscodeError> {
        let global = acquire_until(self.global.clone(), deadline).await?;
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

async fn acquire_until(
    sem: Arc<Semaphore>,
    deadline: Instant,
) -> Result<OwnedSemaphorePermit, TranscodeError> {
    match tokio::time::timeout_at(deadline, sem.acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        _ => Err(TranscodeError::Busy),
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
