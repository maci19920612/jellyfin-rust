//! Background housekeeping of HLS sessions: stops idle ones and keeps the transcode directory
//! under its size cap, as far as that is possible without stopping sessions in use.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tracing::{debug, info, warn};

use super::{
    delete_dirs, hls_segment_index, move_aside, stop_idle_session, ActiveTranscode, SessionTable,
    TranscodeManager,
};
use crate::limits::TranscodeLimits;

/// Segments an HLS session keeps behind the last one its client requested when the transcode
/// directory is over its cap: a minute of video at 4 s segments.
const KEEP_BEHIND_CLIENT: u64 = 15;
/// Segments kept ahead of the client of a session that streams a whole item, beyond those its job
/// may be ahead: it may ask for a few at once.
const KEEP_AHEAD: u64 = 5;

/// Minimum age of a `.deleting-*` directory before [`TranscodeManager::cleanup_orphans`] removes
/// it, so an in-progress background delete isn't raced.
const DELETING_GRACE: Duration = Duration::from_secs(60);

/// How long a stopped session that streams a whole item may go on after its last request: as long
/// as the tokens in its playlist.
pub(super) const REST_FOR: Duration = Duration::from_secs(21_600);
/// The most such sessions that are kept; the ones that rest longest go first.
const MAX_RESTING: usize = 200;

impl TranscodeManager {
    /// Starts the task that, every `reap_interval`, stops HLS sessions idle for longer than
    /// `idle_timeout` and then enforces `max_dir_bytes`. It holds only a weak reference to the
    /// session table, so it ends once every clone of this manager is dropped.
    pub fn spawn_background_reaper(&self) -> JoinHandle<()> {
        let sessions = Arc::downgrade(&self.sessions);
        let base_dir = self.base_dir.clone();
        let limits = self.limits.clone();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(limits.reap_interval);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                let Some(sessions) = sessions.upgrade() else {
                    break;
                };
                reap_idle(&sessions, limits.idle_timeout).await;
                enforce_cap(&sessions, &base_dir, &limits).await;
            }
            debug!("transcode reaper stopped");
        })
    }

    /// Cancels and removes HLS sessions idle longer than `max_idle`.
    pub async fn reap_idle_sessions(&self, max_idle: Duration) -> usize {
        reap_idle(&self.sessions, max_idle).await
    }

    /// While the transcode directory holds more than `max_dir_bytes`, deletes directories that
    /// belong to no session, then the segments of every session more than
    /// [`KEEP_BEHIND_CLIENT`] behind its client, then whole sessions idle for longer than two
    /// `reap_interval`s, least recently accessed first. Sessions in use are not stopped: if
    /// the directory is still over its cap, it stays over it, with a WARN. Returns how many
    /// directories it deleted.
    pub async fn enforce_dir_cap(&self) -> usize {
        enforce_cap(&self.sessions, &self.base_dir, &self.limits).await
    }

    /// Removes orphaned directories and stray files from the transcode directory that belong to
    /// no active HLS session, without interrupting any running session.
    ///
    /// Unlike [`Self::spawn_background_reaper`], which only deletes orphans once total disk usage
    /// exceeds `max_dir_bytes`, this removes stale leftovers (such as directories from a crashed
    /// server or interrupted `.deleting-*` folders older than [`DELETING_GRACE`]) unconditionally.
    pub async fn cleanup_orphans(&self) -> usize {
        self.cleanup_orphans_with_grace(DELETING_GRACE).await
    }

    async fn cleanup_orphans_with_grace(&self, deleting_grace: Duration) -> usize {
        let root = self.base_dir.clone();
        let (doomed_dirs, doomed_files) = {
            let sessions = self.sessions.lock().await;
            let Ok(read) = std::fs::read_dir(&root) else {
                return 0;
            };
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if sessions.contains_key(&name) {
                    continue;
                }
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if name.starts_with(".deleting-") {
                    let is_old = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age >= deleting_grace);
                    if !is_old {
                        continue;
                    }
                    if file_type.is_dir() {
                        dirs.push(path);
                    } else {
                        files.push(path);
                    }
                    continue;
                }
                if file_type.is_dir() {
                    dirs.push(move_aside(&path));
                } else {
                    // Files and symlinks are removed directly without following links.
                    files.push(path);
                }
            }
            (dirs, files)
        };
        let count = doomed_dirs.len() + doomed_files.len();
        delete_dirs(doomed_dirs).await;
        if !doomed_files.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for file in doomed_files {
                    if let Err(e) = std::fs::remove_file(&file)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        warn!(file = %file.display(), error = %e, "could not delete orphaned transcode file");
                    }
                }
            })
            .await;
        }
        if count > 0 {
            info!(removed = count, "cleaned orphaned entries from transcode directory");
        }
        count
    }
}

async fn reap_idle(sessions: &SessionTable, max_idle: Duration) -> usize {
    let dirs: Vec<PathBuf> = {
        let mut sessions = sessions.lock().await;
        let now = Instant::now();
        let idle: Vec<(String, Duration)> = sessions
            .iter()
            .filter(|(_, a)| !a.rests())
            .map(|(id, a)| (id.clone(), now.duration_since(a.last_accessed)))
            .filter(|(_, idle)| *idle > max_idle)
            .collect();
        forget_resting(&mut sessions, now);
        idle.into_iter()
            .filter_map(|(id, idle)| {
                info!(session = %id, idle_secs = idle.as_secs(), "stopping idle HLS session");
                stop_idle_session(&mut sessions, &id)
            })
            .collect()
    };
    let count = dirs.len();
    delete_dirs(dirs).await;
    count
}

/// Forgets sessions that have rested for [`REST_FOR`], and the oldest beyond [`MAX_RESTING`].
pub(super) fn forget_resting(sessions: &mut HashMap<String, ActiveTranscode>, now: Instant) {
    let mut resting: Vec<(Duration, String)> = sessions
        .iter()
        .filter(|(_, a)| a.rests())
        .map(|(id, a)| (now.duration_since(a.last_accessed), id.clone()))
        .collect();
    resting.sort();
    for (nth, (rested, id)) in resting.into_iter().enumerate() {
        if nth >= MAX_RESTING || rested > REST_FOR {
            sessions.remove(&id);
        }
    }
}

/// A top-level entry of the transcode directory and the bytes of the files in it.
struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    bytes: u64,
}

async fn enforce_cap(
    sessions: &SessionTable,
    base_dir: &Path,
    limits: &TranscodeLimits,
) -> usize {
    let max_bytes = limits.max_dir_bytes;
    let root = base_dir.to_path_buf();
    let Ok(entries) = tokio::task::spawn_blocking(move || measure(&root)).await else {
        return 0;
    };
    let mut total: u64 = entries.iter().map(|e| e.bytes).sum();
    if total <= max_bytes {
        return 0;
    }

    let mut doomed = Vec::new();
    let (live, trims) = {
        let sessions = sessions.lock().await;
        let (orphans, live): (Vec<Entry>, Vec<Entry>) = entries
            .into_iter()
            .filter(|e| e.is_dir)
            .partition(|e| !sessions.contains_key(&e.name));
        for orphan in orphans {
            if total <= max_bytes {
                break;
            }
            info!(dir = %orphan.name, "transcode directory over its cap; deleting a directory of no session");
            total = total.saturating_sub(orphan.bytes);
            doomed.push(move_aside(&orphan.path));
        }
        let trims: Vec<Trim> = live
            .iter()
            .map(|e| {
                let active = &sessions[&e.name];
                Trim {
                    session: e.name.clone(),
                    dir: e.path.clone(),
                    keep: match &active.whole {
                        // The player goes back and forth: also what it left ahead goes.
                        Some(whole) => {
                            let client = whole.position;
                            let ahead = client.saturating_add(limits.max_ahead_segments + KEEP_AHEAD);
                            client.saturating_sub(KEEP_BEHIND_CLIENT)..=ahead
                        }
                        None => {
                            let client = active.client_segment.load(Ordering::SeqCst);
                            client.saturating_sub(KEEP_BEHIND_CLIENT)..=u64::MAX
                        }
                    },
                    cancel: active.cancel.clone(),
                }
            })
            .collect();
        (live, trims)
    };

    let mut trimmed: HashMap<String, u64> = HashMap::new();
    if total > max_bytes {
        let freed = tokio::task::spawn_blocking(move || {
            trims
                .iter()
                .map(|t| (t.session.clone(), delete_old_segments(t)))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for (session, (bytes, files)) in freed {
            if files > 0 {
                debug!(
                    session = %session,
                    files,
                    "transcode directory over its cap; deleted segments far behind the player"
                );
            }
            total = total.saturating_sub(bytes);
            trimmed.insert(session, bytes);
        }
    }

    if total > max_bytes {
        let mut sessions = sessions.lock().await;
        let now = Instant::now();
        let max_idle = limits.reap_interval.saturating_mul(2);
        let mut idle: Vec<(Instant, Entry)> = live
            .into_iter()
            .filter_map(|e| {
                let accessed = sessions.get(&e.name).filter(|a| !a.rests())?.last_accessed;
                (now.duration_since(accessed) > max_idle).then_some((accessed, e))
            })
            .collect();
        idle.sort_by_key(|(accessed, _)| *accessed);
        for (_, session) in idle {
            if total <= max_bytes {
                break;
            }
            let Some(dir) = stop_idle_session(&mut sessions, &session.name) else {
                continue;
            };
            info!(
                session = %session.name,
                "transcode directory over its cap; stopping an idle HLS session"
            );
            let trimmed = trimmed.get(&session.name).copied().unwrap_or(0);
            total = total.saturating_sub(session.bytes.saturating_sub(trimmed));
            doomed.push(dir);
        }
    }

    if total > max_bytes {
        warn!(
            bytes = total,
            max_bytes,
            "transcode directory over its cap, but every HLS session in it is in use"
        );
    }
    let count = doomed.len();
    delete_dirs(doomed).await;
    count
}

/// A session's directory and the segments around its client, for [`delete_old_segments`].
struct Trim {
    session: String,
    dir: PathBuf,
    keep: std::ops::RangeInclusive<u64>,
    /// Set once the session is stopped.
    cancel: Arc<AtomicBool>,
}

/// Deletes the finished segments of a session outside `keep`. Its playlist still lists them: a
/// player that seeks back into them gets `404` and starts over, unless the session streams a whole
/// item, which makes them again. Stops if the session is stopped meanwhile, as a new session with
/// the same id gets the same directory. Returns the bytes and the number of files deleted.
fn delete_old_segments(trim: &Trim) -> (u64, usize) {
    let Ok(read) = std::fs::read_dir(&trim.dir) else {
        return (0, 0);
    };
    let mut freed = (0, 0);
    for entry in read.flatten() {
        let old = entry
            .file_name()
            .to_str()
            .and_then(hls_segment_index)
            .is_some_and(|index| !trim.keep.contains(&index));
        if !old {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if trim.cancel.load(Ordering::SeqCst) {
            break;
        }
        if std::fs::remove_file(entry.path()).is_ok() {
            freed.0 += meta.len();
            freed.1 += 1;
        }
    }
    freed
}

/// The top-level entries of the transcode directory with the bytes of the files they hold.
fn measure(base_dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(base_dir) else {
        return Vec::new();
    };
    read.flatten()
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            let path = entry.path();
            let bytes = if file_type.is_dir() {
                dir_size(&path)
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            };
            Some(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                path,
                is_dir: file_type.is_dir(),
                bytes,
            })
        })
        .collect()
}

/// Bytes of the files below `dir`. Symlinks are not followed.
pub(super) fn dir_size(dir: &Path) -> u64 {
    let Ok(read) = std::fs::read_dir(dir) else {
        return 0;
    };
    read.flatten()
        .map(|entry| match entry.file_type() {
            Ok(t) if t.is_dir() => dir_size(&entry.path()),
            Ok(t) if t.is_file() => entry.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hwaccel::HwAccel;
    use crate::transcode::{has_transcode_headroom, ActiveTranscode};

    #[tokio::test]
    async fn cleanup_orphans_keeps_active_sessions_and_removes_stale_entries() {
        let base = std::env::temp_dir().join(format!(
            "jf_transcode_orphans_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mgr = TranscodeManager::new(base.clone(), HwAccel::None);

        let active_dir = base.join("active-session");
        let orphan_dir = base.join("orphan-session");
        let deleting_dir = base.join(".deleting-old-1234");
        let stray_file = base.join("leftover.tmp");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::create_dir_all(&orphan_dir).unwrap();
        std::fs::create_dir_all(&deleting_dir).unwrap();
        std::fs::write(active_dir.join("seg_00000.ts"), b"live").unwrap();
        std::fs::write(orphan_dir.join("seg_00000.ts"), b"stale").unwrap();
        std::fs::write(&stray_file, b"tmp").unwrap();

        mgr.sessions.lock().await.insert(
            "active-session".into(),
            ActiveTranscode::new(active_dir.clone(), "u1", "i1"),
        );

        // Fresh .deleting-* is spared when grace > 0.
        let removed = mgr.cleanup_orphans_with_grace(Duration::from_secs(60)).await;
        assert_eq!(removed, 2);
        assert!(active_dir.exists());
        assert!(!orphan_dir.exists());
        assert!(!stray_file.exists());
        assert!(deleting_dir.exists());

        // Stale .deleting-* is removed once past grace.
        let removed = mgr.cleanup_orphans_with_grace(Duration::ZERO).await;
        assert_eq!(removed, 1);
        assert!(!deleting_dir.exists());
        assert!(active_dir.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn transcode_headroom_leaves_room_for_playback() {
        assert!(has_transcode_headroom(0, 4));
        assert!(has_transcode_headroom(2, 4));
        assert!(!has_transcode_headroom(3, 4));
        assert!(!has_transcode_headroom(4, 4));

        assert!(has_transcode_headroom(0, 2));
        assert!(!has_transcode_headroom(1, 2));

        assert!(has_transcode_headroom(0, 1));
        assert!(!has_transcode_headroom(1, 1));

        assert!(has_transcode_headroom(0, 0));
    }
}
