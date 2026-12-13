//! Trickplay: sheets of video frames that clients show while seeking, as upstream Jellyfin
//! makes them (see [`jf_media::trickplay`] for the sheets themselves).
//!
//! Sheets are made for the videos of libraries with `EnableTrickplayImageExtraction`, by the
//! daily "Generate Trickplay Images" task ([`TASK_ID`]) and, in libraries with
//! `ExtractTrickplayImagesDuringLibraryScan`, after each library scan. They are kept in
//! `{data}/trickplay/{id[0..2]}/{id}/{width} - {tileW}x{tileH}/{n}.jpg`, or with
//! `SaveTrickplayWithMedia` in a `<file name>.trickplay` folder next to the video, and listed in
//! `trickplay_info`. A video is made again when its file or the settings change; sheets that no
//! longer match are deleted, as are those of items that are gone.

pub mod settings;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDateTime, Utc};
use jf_db::{ItemQuery, ItemRow, TrickplayInfoRow};
use jf_media::trickplay::{capped_width, generate_trickplay, sheet_dir_name, TrickplayParams};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::dto::{BaseItemDto, TrickplayInfoDto};
use crate::providers::ProviderOptions;
use crate::state::AppState;
use crate::tasks::{TaskInfoDto, TaskTriggerDto};

pub use settings::{LibraryTrickplay, ProcessPriority, ScanBehavior, TrickplayOptions};

/// The scheduled task's id and key (upstream's).
pub const TASK_ID: &str = "RefreshTrickplayImages";
/// The hour of the day, local time, the task runs at (upstream's default trigger).
pub const DAILY_HOUR: u32 = 3;
/// The item types whose videos get sheets.
const VIDEO_TYPES: [&str; 2] = ["Movie", "Episode"];
/// Disc images and disc structures, which upstream skips too.
const DISC_EXTENSIONS: [&str; 5] = ["iso", "img", "bdmv", "ifo", "vob"];
/// The name a folder of sheets being made starts with.
const TEMP_PREFIX: &str = ".tmp-";

/// The trickplay work of a server: one item at a time, and a way to stop it.
#[derive(Clone)]
pub struct Trickplay {
    /// Held while one item's sheets are checked, made and stored.
    one_item: Arc<tokio::sync::Mutex<()>>,
    /// Cancelled (and replaced) to stop all work in progress.
    cancel: Arc<Mutex<CancellationToken>>,
}

impl Default for Trickplay {
    fn default() -> Self {
        Self { one_item: Arc::default(), cancel: Arc::new(Mutex::new(CancellationToken::new())) }
    }
}

impl Trickplay {
    /// A token that [`Self::cancel`] cancels.
    pub fn token(&self) -> CancellationToken {
        self.cancel.lock().unwrap_or_else(|e| e.into_inner()).child_token()
    }

    /// Stops the task and every job after a scan that run now.
    pub fn cancel(&self) {
        let mut current = self.cancel.lock().unwrap_or_else(|e| e.into_inner());
        current.cancel();
        *current = CancellationToken::new();
    }
}

/// What refreshing an item's sheets did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refreshed {
    /// Sheets were made for this many widths.
    Made(usize),
    /// The sheets match the file and the settings.
    Current,
    /// The item gets no sheets (its library has trickplay off, or it is no video that can have
    /// them); any it had are deleted.
    Skipped(&'static str),
}

/// Where an item's sheets are kept in the data folder.
pub fn data_root(data_dir: &Path, item_id: &str) -> PathBuf {
    let id = jf_db::normalize_id(item_id);
    let prefix: String = id.chars().take(2).collect();
    data_dir.join("trickplay").join(prefix).join(id)
}

/// Where a video's sheets are kept with `SaveTrickplayWithMedia`: `<file name>.trickplay` next
/// to it.
pub fn media_root(video: &Path) -> Option<PathBuf> {
    let stem = video.file_stem()?.to_string_lossy();
    Some(video.parent()?.join(format!("{stem}.trickplay")))
}

/// The folder of the sheets a row lists.
pub fn sheet_dir(data_dir: &Path, row: &TrickplayInfoRow) -> PathBuf {
    row_root(data_dir, row).join(sheet_dir_name(
        u32::try_from(row.width).unwrap_or(0),
        u32::try_from(row.tile_width).unwrap_or(0),
        u32::try_from(row.tile_height).unwrap_or(0),
    ))
}

fn row_root(data_dir: &Path, row: &TrickplayInfoRow) -> PathBuf {
    row.media_dir.as_deref().map(PathBuf::from).unwrap_or_else(|| data_root(data_dir, &row.item_id))
}

/// The video file of `item` sheets can be made of, or why there is none: it is a movie or
/// episode with a file (not a disc image), which has a video stream and lasts one interval at
/// least, as far as the scan found.
fn video_file(state: &AppState, item: &ItemRow, options: &TrickplayOptions) -> Result<PathBuf, &'static str> {
    if !VIDEO_TYPES.contains(&item.item_type.as_str()) || item.is_virtual {
        return Err("not a video");
    }
    let path = item.path.as_deref().ok_or("no file")?;
    let extension = Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    if extension.is_some_and(|e| DISC_EXTENSIONS.contains(&e.as_str())) {
        return Err("a disc image");
    }
    let streams = item.media_streams();
    if !streams.is_empty() && !streams.iter().any(|s| s.stream_type == "Video") {
        return Err("no video stream");
    }
    if item.runtime_ticks.is_some_and(|t| t < i64::from(options.interval) * 10_000) {
        return Err("shorter than one interval");
    }
    state.resolve_media_file(path).map_err(|_| UNREACHABLE)
}

/// Why [`video_file`] found no file: it may be gone for now only, such as on a share that is not
/// mounted, so the sheets stay. Those of items a scan removed go in [`prune_orphans`].
const UNREACHABLE: &str = "file not found";

/// The width of the item's video, as the scan found it.
fn video_width(item: &ItemRow) -> Option<u32> {
    item.media_streams()
        .iter()
        .find(|s| s.stream_type == "Video")
        .and_then(|s| s.width)
        .and_then(|w| u32::try_from(w).ok())
}

fn modified_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Brings the item's sheets in line with its file, its library's switches and `options`:
/// deletes those that no longer match and makes the missing ones. One item at a time.
pub async fn refresh_item(
    state: &AppState,
    item: &ItemRow,
    options: &TrickplayOptions,
    library: LibraryTrickplay,
    cancel: &CancellationToken,
) -> Result<Refreshed, String> {
    let _one_item = state.trickplay.one_item.lock().await;
    if !library.enable_trickplay_image_extraction {
        remove_item(state, &item.id).await;
        return Ok(Refreshed::Skipped("trickplay is off in its library"));
    }
    let video = match video_file(state, item, options) {
        Ok(video) => video,
        Err(UNREACHABLE) => return Ok(Refreshed::Skipped(UNREACHABLE)),
        Err(why) => {
            remove_item(state, &item.id).await;
            return Ok(Refreshed::Skipped(why));
        }
    };
    let meta = tokio::fs::metadata(&video).await.map_err(|e| format!("could not read the file: {e}"))?;
    let (size, mtime) = (i64::try_from(meta.len()).unwrap_or(i64::MAX), modified_ms(&meta));
    let root = match media_folder(state, item, &video, library).await? {
        Some(folder) => folder,
        None => data_root(&state.data_dir, &item.id),
    };
    let media_dir = (root != data_root(&state.data_dir, &item.id)).then(|| root.to_string_lossy().into_owned());
    let rows = state.db.get_trickplay_infos(&item.id).await.map_err(|e| e.to_string())?;
    // The decoded width a job found caps the widths as the worker caps them; before any job,
    // the scanned width does (none: the requested widths, capped by the job).
    let cap = rows
        .iter()
        .find(|r| r.source_size == size && r.source_mtime == mtime && r.video_width > 0)
        .and_then(|r| u32::try_from(r.video_width).ok())
        .or_else(|| video_width(item));
    let mut wanted: Vec<u32> = options.width_resolutions.iter().map(|&w| capped_width(w, cap)).collect();
    wanted.sort_unstable();
    wanted.dedup();

    let current = |row: &TrickplayInfoRow| {
        wanted.iter().any(|&w| i64::from(w) == row.width)
            && row.tile_width == i64::from(options.tile_width)
            && row.tile_height == i64::from(options.tile_height)
            && row.interval_ms == i64::from(options.interval)
            && row.source_size == size
            && row.source_mtime == mtime
            && row.media_dir == media_dir
            && is_real_dir(&sheet_dir(&state.data_dir, row))
    };
    let (kept, stale): (Vec<TrickplayInfoRow>, Vec<TrickplayInfoRow>) = rows.into_iter().partition(|r| current(r));
    for row in &stale {
        remove_row(state, row).await;
    }
    // Only sheets kept in the data folder keep their folders there.
    let kept_dirs: Vec<String> = kept
        .iter()
        .filter(|r| r.media_dir.is_none())
        .map(|r| sheet_dir_name(r.width as u32, r.tile_width as u32, r.tile_height as u32))
        .collect();
    remove_untracked(&data_root(&state.data_dir, &item.id), &kept_dirs).await;
    let missing: Vec<u32> = wanted.into_iter().filter(|&w| !kept.iter().any(|r| r.width == i64::from(w))).collect();
    if missing.is_empty() {
        return Ok(Refreshed::Current);
    }
    let made = match make(item, &video, &root, missing, options, cancel).await {
        Ok((temp, sheets)) => {
            let stored = store(state, item, &root, &temp, &sheets, options, (size, mtime), media_dir).await;
            let _ = tokio::fs::remove_dir_all(&temp).await;
            stored
        }
        Err(e) => Err(e),
    };
    remove_if_empty(&root).await;
    made
}

/// The `<file name>.trickplay` folder next to `video` the item's sheets go to, when its library
/// saves them with the media and no other item's are there already: videos of the same name and
/// another extension (`Movie.mkv`, `Movie.mp4`) would share it, so the second keeps its sheets in
/// the data folder.
async fn media_folder(
    state: &AppState,
    item: &ItemRow,
    video: &Path,
    library: LibraryTrickplay,
) -> Result<Option<PathBuf>, String> {
    if !library.save_trickplay_with_media {
        return Ok(None);
    }
    let folder = media_root(video).ok_or("the file has no folder")?;
    let users = state
        .db
        .trickplay_media_dir_items(&folder.to_string_lossy())
        .await
        .map_err(|e| e.to_string())?;
    let id = jf_db::normalize_id(&item.id);
    Ok((!users.iter().any(|other| *other != id)).then_some(folder))
}

/// Makes the sheets of `missing` widths into a new folder in `root`, which it returns with the
/// sheets.
async fn make(
    item: &ItemRow,
    video: &Path,
    root: &Path,
    missing: Vec<u32>,
    options: &TrickplayOptions,
    cancel: &CancellationToken,
) -> Result<(PathBuf, Vec<jf_media::trickplay::TrickplaySheets>), String> {
    ensure_real_dir(root).await?;
    remove_temp_dirs(root).await;
    let temp = root.join(format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4().simple()));
    let params = TrickplayParams {
        widths: missing,
        interval_ms: options.interval,
        tile_width: options.tile_width,
        tile_height: options.tile_height,
        jpeg_quality: u8::try_from(options.jpeg_quality).unwrap_or(90),
        keyframes_only: options.enable_key_frame_only_extraction,
        threads: options.process_threads,
    };
    let started = std::time::Instant::now();
    let job = generate_trickplay(video, &temp, params, options.process_priority.nice());
    let result = tokio::select! {
        result = job => result,
        () = cancel.cancelled() => Err("cancelled".to_string()),
    };
    match result {
        Ok(sheets) => {
            info!(item = %item.name, secs = started.elapsed().as_secs_f32(), "made trickplay images");
            Ok((temp, sheets))
        }
        Err(e) => {
            let _ = tokio::fs::remove_dir_all(&temp).await;
            Err(e)
        }
    }
}

/// Moves the sheets made in `temp` into `root`, replacing those there, and lists them.
#[allow(clippy::too_many_arguments)]
async fn store(
    state: &AppState,
    item: &ItemRow,
    root: &Path,
    temp: &Path,
    sheets: &[jf_media::trickplay::TrickplaySheets],
    options: &TrickplayOptions,
    (size, mtime): (i64, i64),
    media_dir: Option<String>,
) -> Result<Refreshed, String> {
    for sheet in sheets {
        let name = sheet_dir_name(sheet.width, options.tile_width, options.tile_height);
        let made = temp.join(&name);
        // Only a folder the worker made, never a link it may have put there instead.
        if !is_real_dir(&made) {
            return Err(format!("the worker made no folder {name}"));
        }
        let dest = root.join(&name);
        remove_tree(&dest).await;
        tokio::fs::rename(&made, &dest)
            .await
            .map_err(|e| format!("could not move the sheets to {}: {e}", dest.display()))?;
        let row = TrickplayInfoRow {
            item_id: item.id.clone(),
            width: i64::from(sheet.width),
            height: i64::from(sheet.height),
            tile_width: i64::from(options.tile_width),
            tile_height: i64::from(options.tile_height),
            thumbnail_count: i64::from(sheet.thumbnail_count),
            interval_ms: i64::from(options.interval),
            bandwidth: i64::from(sheet.bandwidth),
            video_width: i64::from(sheet.video_width),
            source_size: size,
            source_mtime: mtime,
            media_dir: media_dir.clone(),
            created_at: Utc::now().to_rfc3339(),
        };
        state.db.upsert_trickplay_info(&row).await.map_err(|e| e.to_string())?;
    }
    Ok(Refreshed::Made(sheets.len()))
}

/// Whether `path` is a directory itself, not a link to one.
fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Creates `root` unless it is there; refuses one that is a link or no directory, as a
/// `.trickplay` folder in the media folder could be.
async fn ensure_real_dir(root: &Path) -> Result<(), String> {
    match tokio::fs::symlink_metadata(root).await {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(format!("{} is not a folder", root.display())),
        Err(_) => tokio::fs::create_dir_all(root)
            .await
            .map_err(|e| format!("could not create {}: {e}", root.display())),
    }
}

/// Deletes `path`: a folder with its contents, or a link or file itself (never what a link
/// points to).
async fn remove_tree(path: &Path) {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_dir() => {
            let _ = tokio::fs::remove_dir_all(path).await;
        }
        Ok(_) => {
            let _ = tokio::fs::remove_file(path).await;
        }
        Err(_) => {}
    }
}

/// Deletes `dir` if it is an empty folder, and then its parent in the data folder's
/// `trickplay/{id[0..2]}` level if that is empty too.
async fn remove_if_empty(dir: &Path) {
    if tokio::fs::remove_dir(dir).await.is_ok()
        && let Some(parent) = dir.parent()
        && parent.parent().and_then(Path::file_name).is_some_and(|n| n == "trickplay")
    {
        let _ = tokio::fs::remove_dir(parent).await;
    }
}

/// Deletes what is in the item's data folder besides the folders `keep` names: sheets nothing
/// lists and folders of interrupted jobs.
async fn remove_untracked(root: &Path, keep: &[String]) {
    let Ok(mut entries) = tokio::fs::read_dir(root).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if !keep.iter().any(|k| entry.file_name() == k.as_str()) {
            remove_tree(&entry.path()).await;
        }
    }
    remove_if_empty(root).await;
}

/// Deletes the folders of interrupted jobs in `root` (a crash or a restart leaves them). Jobs
/// run one at a time; one running for an item that is being deleted fails.
async fn remove_temp_dirs(root: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(root).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
            remove_tree(&entry.path()).await;
        }
    }
}

/// Deletes the sheets a row lists and the row.
async fn remove_row(state: &AppState, row: &TrickplayInfoRow) {
    let root = row_root(&state.data_dir, row);
    // Nothing is deleted through a `.trickplay` folder next to the video that was swapped for a
    // link: only the row goes then.
    if row.media_dir.is_none() || is_real_dir(&root) {
        remove_tree(&sheet_dir(&state.data_dir, row)).await;
        if row.media_dir.is_some() {
            remove_temp_dirs(&root).await;
        }
        remove_if_empty(&root).await;
    }
    if let Err(e) = state.db.delete_trickplay_infos(&row.item_id, Some(row.width)).await {
        warn!(item = %row.item_id, error = %e, "could not delete a trickplay row");
    }
}

/// Deletes all sheets of an item, wherever they are, and its rows. Returns how many widths it
/// had.
pub async fn remove_item(state: &AppState, item_id: &str) -> usize {
    let rows = state.db.get_trickplay_infos(item_id).await.unwrap_or_default();
    for row in &rows {
        remove_row(state, row).await;
    }
    remove_untracked(&data_root(&state.data_dir, item_id), &[]).await;
    rows.len()
}

/// Forgets an item's sheets when the item leaves the library but its video stays: those in the
/// data folder are deleted, those next to the video are left there; its rows go either way.
pub async fn forget_item(state: &AppState, item_id: &str) {
    let rows = state.db.get_trickplay_infos(item_id).await.unwrap_or_default();
    for row in rows.iter().filter(|r| r.media_dir.is_none()) {
        remove_row(state, row).await;
    }
    if let Err(e) = state.db.delete_trickplay_infos(item_id, None).await {
        warn!(item = %item_id, error = %e, "could not delete the trickplay rows");
    }
    remove_untracked(&data_root(&state.data_dir, item_id), &[]).await;
}

/// Deletes the sheets of items that are gone: those `trickplay_info` lists and folders in the
/// data folder nothing lists.
pub async fn prune_orphans(state: &AppState) {
    match state.db.orphaned_trickplay_infos().await {
        Ok(rows) => {
            for row in &rows {
                remove_row(state, row).await;
            }
            if !rows.is_empty() {
                debug!(count = rows.len(), "deleted the trickplay images of removed items");
            }
        }
        Err(e) => warn!(error = %e, "could not look for the trickplay images of removed items"),
    }
    let base = state.data_dir.join("trickplay");
    let Ok(mut prefixes) = tokio::fs::read_dir(&base).await else {
        return;
    };
    while let Ok(Some(prefix)) = prefixes.next_entry().await {
        let Ok(mut items) = tokio::fs::read_dir(prefix.path()).await else {
            continue;
        };
        while let Ok(Some(entry)) = items.next_entry().await {
            let id = entry.file_name().to_string_lossy().into_owned();
            if matches!(state.db.get_item_by_id(&id).await, Ok(None)) {
                remove_tree(&entry.path()).await;
            }
        }
        remove_if_empty(&prefix.path()).await;
    }
}

/// The videos of the libraries whose switches `want` accepts, with those switches.
async fn videos_of(
    state: &AppState,
    want: impl Fn(&LibraryTrickplay) -> bool,
) -> Result<Vec<(ItemRow, LibraryTrickplay)>, String> {
    let mut out = Vec::new();
    for library in state.db.list_libraries().await.map_err(|e| e.to_string())? {
        let switches = ProviderOptions::from_library(&library).trickplay;
        if !want(&switches) {
            continue;
        }
        let (items, _) = state
            .db
            .query_items(&ItemQuery {
                library_id: Some(library.id.clone()),
                include_item_types: VIDEO_TYPES.iter().map(|t| t.to_string()).collect(),
                limit: Some(1_000_000),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        out.extend(items.into_iter().filter(|i| !i.is_virtual).map(|i| (i, switches)));
    }
    Ok(out)
}

/// Refreshes the sheets of `videos` in order, reporting progress to task `task_id` if given.
/// Stops when `cancel` is.
async fn refresh_all(
    state: &AppState,
    options: &TrickplayOptions,
    videos: Vec<(ItemRow, LibraryTrickplay)>,
    cancel: &CancellationToken,
    task_id: Option<&str>,
) -> Result<(), String> {
    let total = videos.len().max(1) as f64;
    let (mut made, mut failed) = (0usize, 0usize);
    for (done, (item, switches)) in videos.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        match refresh_item(state, &item, options, switches, cancel).await {
            Ok(Refreshed::Made(_)) => made += 1,
            Ok(_) => {}
            Err(_) if cancel.is_cancelled() => return Err("Cancelled".into()),
            Err(e) => {
                failed += 1;
                warn!(item = %item.name, id = %item.id, error = %e, "could not make trickplay images");
            }
        }
        if let Some(id) = task_id {
            state.tasks.set_progress(id, (done + 1) as f64 * 100.0 / total).await;
        }
    }
    if made > 0 || failed > 0 {
        info!(made, failed, "trickplay images refreshed");
    }
    Ok(())
}

/// The "Generate Trickplay Images" task: the sheets of every video, in every library (those of
/// libraries with trickplay off are deleted).
pub async fn run_task(state: &AppState) -> Result<(), String> {
    let cancel = state.trickplay.token();
    let options = settings::load(&state.db).await.map_err(|e| e.to_string())?;
    prune_orphans(state).await;
    let videos = videos_of(state, |_| true).await?;
    refresh_all(state, &options, videos, &cancel, Some(TASK_ID)).await
}

/// After a library scan that started at `since`: deletes the sheets of removed items, and makes
/// those of videos the scan found or whose file changed, in libraries that extract them during
/// scans, as upstream makes them while refreshing those items. With `ScanBehavior` `Blocking`
/// this waits for them; otherwise they are made in the background. Videos of those libraries
/// that have no sheets yet (scanned before trickplay was switched on, or whose last attempt
/// failed) get theirs afterwards, always in the background, so turning trickplay on and
/// rescanning makes them without waiting for the daily task.
pub async fn after_scan(state: &AppState, since: DateTime<Utc>) {
    prune_orphans(state).await;
    let options = match settings::load(&state.db).await {
        Ok(options) => options,
        Err(e) => {
            warn!(error = %e, "could not load the trickplay settings");
            return;
        }
    };
    let videos = match videos_of(state, |s| {
        s.enable_trickplay_image_extraction && s.extract_trickplay_images_during_library_scan
    })
    .await
    {
        Ok(videos) => videos,
        Err(e) => {
            warn!(error = %e, "could not list the videos for trickplay images");
            return;
        }
    };
    let (mut changed, mut missing) = (Vec::new(), Vec::new());
    for (item, switches) in videos {
        match scan_need(state, &item, since).await {
            ScanNeed::NewOrChanged => changed.push((item, switches)),
            ScanNeed::Missing => missing.push((item, switches)),
            ScanNeed::Current => {}
        }
    }
    if changed.is_empty() && missing.is_empty() {
        return;
    }
    let cancel = state.trickplay.token();
    let state = state.clone();
    match options.scan_behavior {
        ScanBehavior::Blocking => {
            refresh_after_scan(&state, &options, changed, &cancel).await;
            if !missing.is_empty() {
                tokio::spawn(async move { refresh_after_scan(&state, &options, missing, &cancel).await });
            }
        }
        ScanBehavior::NonBlocking => {
            changed.extend(missing);
            tokio::spawn(async move { refresh_after_scan(&state, &options, changed, &cancel).await });
        }
    }
}

async fn refresh_after_scan(
    state: &AppState,
    options: &TrickplayOptions,
    videos: Vec<(ItemRow, LibraryTrickplay)>,
    cancel: &CancellationToken,
) {
    if let Err(e) = refresh_all(state, options, videos, cancel, None).await {
        debug!(error = %e, "trickplay images after the scan stopped");
    }
}

/// What a scan does about a video's sheets.
enum ScanNeed {
    /// The scan found the video, or its file changed: make them as `ScanBehavior` says.
    NewOrChanged,
    /// It has none yet, though it was there before the scan: make them in the background.
    Missing,
    /// They are current.
    Current,
}

/// Whether `item` is new since `since` and has no sheets, or its file is not the one its sheets
/// were made from.
async fn scan_need(state: &AppState, item: &ItemRow, since: DateTime<Utc>) -> ScanNeed {
    let rows = state.db.get_trickplay_infos(&item.id).await.unwrap_or_default();
    if rows.is_empty() {
        let new = DateTime::parse_from_rfc3339(&item.date_created).is_ok_and(|created| created >= since);
        return if new { ScanNeed::NewOrChanged } else { ScanNeed::Missing };
    }
    let Some(path) = item.path.as_deref() else {
        return ScanNeed::Current;
    };
    match tokio::fs::metadata(path).await {
        Ok(meta) => {
            let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
            let changed = rows.iter().any(|r| r.source_size != size || r.source_mtime != modified_ms(&meta));
            if changed { ScanNeed::NewOrChanged } else { ScanNeed::Current }
        }
        Err(_) => ScanNeed::Current,
    }
}

/// How long from `now` until the next `hour`:00.
pub fn until_next_run(now: NaiveDateTime, hour: u32) -> Duration {
    let today = now.date().and_hms_opt(hour, 0, 0).unwrap_or(now);
    let next = if today > now { today } else { today + chrono::Duration::days(1) };
    (next - now).to_std().unwrap_or(Duration::from_secs(3600))
}

/// Runs the task every day at [`DAILY_HOUR`] local time, as upstream's default trigger does.
pub fn spawn_daily_task(state: AppState) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(until_next_run(Local::now().naive_local(), DAILY_HOUR)).await;
            state.run_scheduled_task(TASK_ID);
        }
    });
}

/// The task as `/ScheduledTasks` lists it.
pub fn task_info() -> TaskInfoDto {
    TaskInfoDto {
        name: "Generate Trickplay Images".to_string(),
        state: "Idle".to_string(),
        current_progress_percentage: None,
        id: TASK_ID.to_string(),
        last_execution_result: None,
        triggers: vec![TaskTriggerDto { trigger_type: "DailyTrigger".to_string(), interval_ticks: None }],
        description: "Creates trickplay images for videos in enabled libraries.".to_string(),
        category: "Library".to_string(),
        is_hidden: false,
        key: TASK_ID.to_string(),
    }
}

/// Fills `Trickplay` of the videos among `dtos`: `{mediaSourceId: {width: info}}`, empty for a
/// video without sheets.
pub async fn add_to_dtos(state: &AppState, dtos: &mut [BaseItemDto]) -> Result<(), sqlx::Error> {
    let is_video = |d: &BaseItemDto| !d.is_folder && d.media_type.as_deref() == Some("Video");
    let ids: Vec<String> = dtos.iter().filter(|d| is_video(d)).map(|d| d.id.clone()).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let rows = state.db.get_trickplay_infos_for_items(&ids).await?;
    for dto in dtos.iter_mut().filter(|d| is_video(d)) {
        let widths: BTreeMap<String, TrickplayInfoDto> = rows
            .get(&jf_db::normalize_id(&dto.id))
            .into_iter()
            .flatten()
            .map(|r| (r.width.to_string(), TrickplayInfoDto::from(r)))
            .collect();
        let mut manifest = BTreeMap::new();
        if !widths.is_empty() {
            let source = dto.media_sources.first().map_or_else(|| dto.id.clone(), |m| m.id.clone());
            manifest.insert(source, widths);
        }
        dto.trickplay = Some(manifest);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 12).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn the_task_runs_at_three_every_day() {
        assert_eq!(until_next_run(at(2, 30), 3), Duration::from_secs(30 * 60));
        assert_eq!(until_next_run(at(3, 0), 3), Duration::from_secs(24 * 3600));
        assert_eq!(until_next_run(at(23, 0), 3), Duration::from_secs(4 * 3600));
    }

    #[test]
    fn sheets_live_under_the_items_id_or_next_to_the_video() {
        assert_eq!(
            data_root(Path::new("/data"), "ABCD-ef01"),
            PathBuf::from("/data/trickplay/ab/abcdef01")
        );
        assert_eq!(
            media_root(Path::new("/media/Show/Season 1/Show - S01E01.mkv")),
            Some(PathBuf::from("/media/Show/Season 1/Show - S01E01.trickplay"))
        );
    }
}
