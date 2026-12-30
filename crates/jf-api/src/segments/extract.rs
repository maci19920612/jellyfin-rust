//! The segment step: each library's segment providers (chapter names, then plugins with the
//! `segments` capability) are asked about an item, and what each finds replaces what it stored
//! before. Runs in the background after library scans, as a run of the "Media Segment Scan"
//! task that asks plugins only about items they have not answered for yet; when an item is
//! refreshed; and when an admin runs that task, which asks every provider again.

use std::collections::{HashMap, HashSet};

use jf_db::{ItemRow, MediaSegmentDto};
use jf_plugin_sdk::{Capability, ChapterMarker, ItemKind, SegmentsParams};
use jf_plugins::ActivePlugin;
use tracing::{debug, info, warn};

use super::{plugin_provider, segment_id, ChapterMatcher, SegmentOptions, CHAPTERS_PROVIDER};
use crate::state::AppState;

/// Items fetched at a time.
const PAGE: i64 = 200;

/// Most segments kept from one provider for one item.
const MAX_SEGMENTS: usize = 100;

/// A plugin that fails this many times in a row is not asked again during the same run, so a
/// plugin whose service is down does not hold a run up for 30 s per item.
const MAX_CONSECUTIVE_FAILURES: u32 = 3;

/// The Media Segment Scan task's key (upstream's).
pub const TASK_ID: &str = "TaskExtractMediaSegments";

/// Consecutive failures of each plugin during one run.
#[derive(Debug, Default)]
struct Failures(HashMap<String, u32>);

impl Failures {
    fn gave_up(&self, plugin: &str) -> bool {
        self.0.get(plugin).is_some_and(|n| *n >= MAX_CONSECUTIVE_FAILURES)
    }

    /// Counts a failure; true when the run now gives up on the plugin.
    fn failed(&mut self, plugin: &str) -> bool {
        let n = self.0.entry(plugin.to_owned()).or_insert(0);
        *n += 1;
        *n == MAX_CONSECUTIVE_FAILURES
    }

    fn succeeded(&mut self, plugin: &str) {
        self.0.remove(plugin);
    }
}

/// Which plugins a run asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskPlugins {
    /// Every enabled plugin (refreshes and the task).
    Always,
    /// Only plugins that have not answered for the item yet (after scans).
    IfNew,
}

/// A library's segment providers, ready to run.
struct Providers {
    /// `None` when the library does not use chapter names.
    chapters: Option<ChapterMatcher>,
    /// Running plugins with the capability that the library does not disable.
    plugins: Vec<ActivePlugin>,
}

impl Providers {
    fn new(options: &SegmentOptions, active: &[ActivePlugin]) -> Providers {
        Providers {
            chapters: options.chapters_enabled().then(|| options.matcher()),
            plugins: active
                .iter()
                .filter(|p| p.capabilities.contains(&Capability::Segments))
                .filter(|p| !options.is_disabled(&p.provider_name))
                .cloned()
                .collect(),
        }
    }
}

/// What a run keeps between items: each library's providers, series rows, and the items each
/// plugin has answered for.
struct Run<'a> {
    state: &'a AppState,
    active: Vec<ActivePlugin>,
    ask: AskPlugins,
    libraries: HashMap<String, Providers>,
    series: HashMap<String, Option<ItemRow>>,
    answered: HashMap<String, HashSet<String>>,
    failures: Failures,
}

impl<'a> Run<'a> {
    async fn new(state: &'a AppState, ask: AskPlugins) -> Run<'a> {
        Run {
            state,
            active: state.plugins.active().await,
            ask,
            libraries: HashMap::new(),
            series: HashMap::new(),
            answered: HashMap::new(),
            failures: Failures::default(),
        }
    }

    async fn providers(&mut self, library_id: &str) -> &Providers {
        if !self.libraries.contains_key(library_id) {
            let options = match self.state.db.get_library(library_id).await {
                Ok(Some(lib)) => SegmentOptions::from_library(&lib),
                _ => SegmentOptions::default(),
            };
            self.libraries.insert(library_id.to_owned(), Providers::new(&options, &self.active));
        }
        &self.libraries[library_id]
    }

    async fn series_of(&mut self, item: &ItemRow) -> Option<ItemRow> {
        let id = item.series_id.clone()?;
        if !self.series.contains_key(&id) {
            let row = self.state.db.get_item_by_id(&id).await.ok().flatten();
            self.series.insert(id.clone(), row);
        }
        self.series[&id].clone()
    }

    async fn has_answered(&mut self, provider: &str, item_id: &str) -> bool {
        if !self.answered.contains_key(provider) {
            let ids = self.state.db.segment_runs_for_provider(provider).await.unwrap_or_default();
            self.answered.insert(provider.to_owned(), ids);
        }
        self.answered[provider].contains(item_id)
    }

    /// Runs the item's providers; returns how many changed what they stored.
    async fn item(&mut self, item: &ItemRow) -> usize {
        let mut changed = 0;
        let (chapters, plugins) = {
            let p = self.providers(&item.library_id).await;
            (p.chapters.as_ref().map(|m| m.segments(item)), p.plugins.clone())
        };
        // A library that does not use chapter names keeps no chapter segments.
        let chapter_segments = chapters.unwrap_or_default();
        changed += usize::from(self.store(item, CHAPTERS_PROVIDER, &chapter_segments).await.unwrap_or(false));

        let Some(kind) = ItemKind::parse(&item.item_type).filter(|k| matches!(k, ItemKind::Episode | ItemKind::Movie))
        else {
            return changed;
        };
        for plugin in plugins.iter().filter(|p| p.manifest.kinds.contains(&kind)) {
            let provider = plugin_provider(&plugin.id);
            if self.failures.gave_up(&plugin.id) {
                continue;
            }
            if self.ask == AskPlugins::IfNew && self.has_answered(&provider, &item.id).await {
                continue;
            }
            let series = self.series_of(item).await;
            let params = SegmentsParams {
                kind,
                lookup: crate::refresh::lookup_for(item, series.as_ref()),
                runtime_ticks: item.runtime_ticks,
                chapters: item
                    .chapters()
                    .into_iter()
                    .map(|c| ChapterMarker { start_ticks: c.start_position_ticks, name: c.name })
                    .collect(),
            };
            match self.state.plugins.get_segments(&plugin.id, params).await {
                Ok(found) => {
                    self.failures.succeeded(&plugin.id);
                    let segments = from_plugin(item, &provider, found);
                    // Only an answer that was stored counts as answered: the next scan asks again.
                    let Some(stored) = self.store(item, &provider, &segments).await else {
                        continue;
                    };
                    changed += usize::from(stored);
                    if let Err(e) = self.state.db.record_segment_run(&item.id, &provider).await {
                        warn!(item = %item.id, error = %e, "could not record a segment provider run");
                    }
                    if let Some(ids) = self.answered.get_mut(&provider) {
                        ids.insert(item.id.clone());
                    }
                }
                Err(e) => {
                    warn!(plugin = %plugin.name, item = %item.id, error = %e, "segment provider failed");
                    if self.failures.failed(&plugin.id) {
                        warn!(plugin = %plugin.name, "segment provider failed {MAX_CONSECUTIVE_FAILURES} times in a row, not asked again in this run");
                    }
                }
            }
        }
        changed
    }

    /// Stores what `provider` found: whether that changed anything, or `None` when it failed.
    async fn store(&self, item: &ItemRow, provider: &str, segments: &[MediaSegmentDto]) -> Option<bool> {
        match self.state.db.replace_provider_segments(&item.id, provider, segments).await {
            Ok(changed) => Some(changed),
            Err(e) => {
                warn!(item = %item.id, provider, error = %e, "could not store segments");
                None
            }
        }
    }
}

/// A plugin's segments that make sense (start ≥ 0, end after start), at most
/// [`MAX_SEGMENTS`], with ids.
fn from_plugin(item: &ItemRow, provider: &str, found: Vec<jf_plugin_sdk::SegmentInfo>) -> Vec<MediaSegmentDto> {
    let mut out: Vec<MediaSegmentDto> = Vec::new();
    for seg in found {
        if seg.start_ticks < 0 || seg.end_ticks <= seg.start_ticks || out.len() >= MAX_SEGMENTS {
            continue;
        }
        let segment_type = seg.segment_type.as_str();
        let id = segment_id(&item.id, provider, segment_type, seg.start_ticks, seg.end_ticks);
        if out.iter().any(|s| s.id == id) {
            continue;
        }
        out.push(MediaSegmentDto {
            id,
            item_id: item.id.clone(),
            segment_type: segment_type.to_owned(),
            start_ticks: seg.start_ticks,
            end_ticks: seg.end_ticks,
        });
    }
    out
}

/// Runs the segment providers for one item, asking every enabled plugin.
pub async fn refresh_item(state: &AppState, item: &ItemRow) {
    if !is_segment_item(item) {
        return;
    }
    let mut run = Run::new(state, AskPlugins::Always).await;
    run.item(item).await;
}

fn is_segment_item(item: &ItemRow) -> bool {
    matches!(item.item_type.as_str(), "Movie" | "Episode" | "Video" | "MusicVideo")
        && item.path.is_some()
        && !item.is_virtual
}

/// Runs the segment providers for every item with media, reporting progress (0–100).
pub async fn run_all(state: &AppState, ask: AskPlugins, progress: impl Fn(f64)) -> Result<usize, sqlx::Error> {
    let total = state.db.count_segment_items().await?;
    let mut run = Run::new(state, ask).await;
    let (mut after, mut done, mut changed) = (None::<String>, 0i64, 0usize);
    loop {
        let page = state.db.list_segment_items(after.as_deref(), PAGE).await?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.id.clone());
        for item in &page {
            changed += run.item(item).await;
        }
        done += page.len() as i64;
        if total > 0 {
            progress((100.0 * done as f64 / total as f64).min(100.0));
        }
    }
    if changed > 0 {
        info!(items = total, changed, "media segments updated");
    } else {
        debug!(items = total, "media segments unchanged");
    }
    Ok(changed)
}

/// The segment step after a library scan: chapter names for every item, plugins for the items
/// they have not answered for.
pub async fn after_scan(state: &AppState) {
    if let Err(e) = run_all(state, AskPlugins::IfNew, |_| {}).await {
        warn!(error = %e, "media segment step after the scan failed");
    }
}

/// How often a scan's step checks whether the Media Segment Scan task has finished, and how long
/// it waits at most.
const WAIT_STEP: std::time::Duration = std::time::Duration::from_secs(2);
const MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// Starts [`after_scan`] in the background as a run of the Media Segment Scan task, so the scan
/// does not wait for plugins and the dashboard shows the progress. When the task is already
/// running (it may have passed this scan's new items), waits for it to finish first.
pub fn spawn_after_scan(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut waited = std::time::Duration::ZERO;
        while !state.tasks.mark_running(TASK_ID).await {
            if waited >= MAX_WAIT {
                warn!("media segment step after the scan skipped: the task kept running");
                return;
            }
            tokio::time::sleep(WAIT_STEP).await;
            waited += WAIT_STEP;
        }
        let started = state.tasks.clock().now_utc().to_rfc3339();
        let (tasks, id) = (state.tasks.clone(), TASK_ID);
        let progress = move |percent: f64| {
            let tasks = tasks.clone();
            tokio::spawn(async move { tasks.set_progress(id, percent).await });
        };
        let err = run_all(&state, AskPlugins::IfNew, progress).await.err().map(|e| e.to_string());
        if let Some(ref msg) = err {
            warn!(task = TASK_ID, error = %msg, "media segment step after scan failed");
        }
        state.tasks.mark_finished(TASK_ID, started, err).await;
        let list = state.tasks.list().await;
        state.ws_hub.broadcast("ScheduledTasksInfo", serde_json::to_value(list).ok());
        state.notify_scheduler();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_gives_up_on_a_plugin_after_three_failures_in_a_row() {
        let mut f = Failures::default();
        assert!(!f.gave_up("p"));
        assert!(!f.failed("p"));
        f.succeeded("p");
        assert!(!f.failed("p"));
        assert!(!f.failed("p"));
        assert!(!f.gave_up("p"), "a success started the count again");
        assert!(f.failed("p"), "the third failure in a row gives up");
        assert!(f.gave_up("p"));
        assert!(!f.gave_up("q"), "other plugins are still asked");
    }
}
