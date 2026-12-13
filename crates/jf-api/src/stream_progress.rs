//! How far each fMP4 stream has been sent, by user and play session, for the web player's loaded
//! bar (`GET /Videos/{id}/StreamProgress`). For a remux or transcode the browser reports only the
//! couple of seconds it has parsed as loaded, though it has downloaded much more; the server
//! knows how much it has sent.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jf_media::fmp4_progress::Fmp4Progress;

type Key = (String, String);

/// The streams being sent, by (user id, play session id).
#[derive(Debug, Clone, Default)]
pub struct StreamProgress {
    streams: Arc<Mutex<HashMap<Key, Entry>>>,
}

#[derive(Debug)]
struct Entry {
    item_id: String,
    /// Seconds of the stream's own timeline (0 at its start) sent so far.
    sent: Arc<Mutex<Option<f64>>>,
}

impl StreamProgress {
    /// Starts tracking a stream of `item_id` for the user's play session, replacing the one
    /// before (a seek starts a new stream). The tracker updates it as the stream's bytes are
    /// sent, and stops tracking it when dropped with the response.
    pub fn track(&self, user_id: &str, play_session_id: &str, item_id: &str) -> Tracker {
        let key = (user_id.to_string(), play_session_id.to_string());
        let sent = Arc::new(Mutex::new(None));
        let entry = Entry { item_id: item_id.to_string(), sent: sent.clone() };
        self.lock().insert(key.clone(), entry);
        Tracker { registry: self.clone(), key, sent, progress: Fmp4Progress::new() }
    }

    /// `None` when the user's play session has no stream of `item_id`; otherwise the seconds
    /// sent so far, `None` until the first fragment has been sent.
    pub fn sent_secs(&self, user_id: &str, play_session_id: &str, item_id: &str) -> Option<Option<f64>> {
        let streams = self.lock();
        let entry = streams.get(&(user_id.to_string(), play_session_id.to_string()))?;
        (entry.item_id == item_id).then(|| *entry.sent.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Entry>> {
        self.streams.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Tracks one stream; see [`StreamProgress::track`].
#[derive(Debug)]
pub struct Tracker {
    registry: StreamProgress,
    key: Key,
    sent: Arc<Mutex<Option<f64>>>,
    progress: Fmp4Progress,
}

impl Tracker {
    /// The next bytes the response sends.
    pub fn observe(&mut self, bytes: &[u8]) {
        if let Some(sent) = self.progress.push(bytes) {
            *self.sent.lock().unwrap_or_else(|e| e.into_inner()) = Some(sent);
        }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        let mut streams = self.registry.lock();
        // A later stream of the same session has replaced this one: leave it.
        if streams.get(&self.key).is_some_and(|e| Arc::ptr_eq(&e.sent, &self.sent)) {
            streams.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_stream_does_not_remove_its_successor() {
        let registry = StreamProgress::default();
        let first = registry.track("u1", "ps1", "item1");
        let second = registry.track("u1", "ps1", "item1");
        drop(first);
        assert_eq!(registry.sent_secs("u1", "ps1", "item1"), Some(None));
        assert_eq!(registry.sent_secs("u1", "ps1", "other"), None, "only for its item");
        drop(second);
        assert_eq!(registry.sent_secs("u1", "ps1", "item1"), None);
    }
}
