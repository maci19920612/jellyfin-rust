use std::collections::BTreeMap;
use std::path::Path;

use chrono::Utc;
use jf_db::{new_id, Db, ItemLocks, ItemRow, LibraryRow};
use jf_media::{probe_file, ProbeResult};
use jf_metadata::{discover_dir_images, discover_file_images, parse_nfo_file, NfoMetadata};
use jf_model::make_sort_name;
use jf_naming::{
    is_audio_file, is_extra_or_sample_path, is_video_file, parse_episode_path, parse_season_dir,
    parse_track_name, resolve_movie_from_path, resolve_series_name,
};
use tracing::{info, warn};

use crate::merge::{merge_scanned, Guessed};
use walkdir::WalkDir;

#[derive(Debug, Clone, Default)]
pub struct ScanSummary {
    pub libraries_scanned: usize,
    pub items_upserted: usize,
    pub items_removed: u64,
}

/// Who asked for a scan, which decides what it removes below a library root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanKind {
    /// Runs by itself. A folder that is there but empty keeps its items: it may be the mount
    /// point of a disk that isn't mounted.
    Automatic,
    /// A person asked for it: the items of an emptied folder go, so that it can be cleaned up.
    Manual,
}

pub async fn scan_all_libraries(
    db: &Db,
    media_dir: &Path,
    kind: ScanKind,
) -> anyhow::Result<ScanSummary> {
    let libraries = db.list_libraries().await?;
    let mut total = ScanSummary::default();
    for lib in libraries {
        let s = scan_library(db, &lib, media_dir, kind).await?;
        total.libraries_scanned += 1;
        total.items_upserted += s.items_upserted;
        total.items_removed += s.items_removed;
    }
    Ok(total)
}

/// Respect `.ignore` files inside subdirectories (matching Jellyfin `DotIgnoreLibraryRootTests`).
fn should_descend(root: &Path, dir: &Path) -> bool {
    if dir == root {
        return true;
    }
    !dir.join(".ignore").is_file()
}

/// Whether `root` holds nothing but hidden files, as the mount point of a disk that isn't mounted
/// does.
fn is_bare(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok_and(|mut entries| {
        entries.all(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().starts_with('.')))
    })
}

/// Scans each library root. What cannot be looked at keeps its items: a root that is missing,
/// unreadable or empty (a disk that isn't mounted), one that resolves outside `media_dir` (swapped
/// for a symlink out of it, or left out by a narrower media dir), and any folder or file the walk
/// cannot read, and in an automatic scan any empty folder with items. Items of a path that is no
/// longer the library's are removed. Items keep paths under
/// the root as stored, so their ids survive; files are checked again when they are opened. The
/// walk follows no symlinks below the root.
pub async fn scan_library(
    db: &Db,
    lib: &LibraryRow,
    media_dir: &Path,
    kind: ScanKind,
) -> anyhow::Result<ScanSummary> {
    let mut summary = ScanSummary {
        libraries_scanned: 1,
        ..Default::default()
    };
    let mut seen_paths = Vec::new();
    let mut kept_paths = Vec::new();
    let media_root = std::fs::canonicalize(media_dir).ok();

    for root_str in lib.paths() {
        let Ok(canonical_root) = std::fs::canonicalize(&root_str) else {
            warn!(library = %lib.name, path = %root_str, "library path cannot be read, keeping its items");
            kept_paths.push(root_str);
            continue;
        };
        if !media_root
            .as_ref()
            .is_some_and(|media| canonical_root.starts_with(media))
        {
            warn!(
                library = %lib.name,
                path = %root_str,
                resolved = %canonical_root.display(),
                "skipping library path that resolves outside the media dir, keeping its items"
            );
            kept_paths.push(root_str);
            continue;
        }
        let root = Path::new(&root_str);
        // If root itself contains `.ignore`, skip everything (matching DotIgnoreLibraryRootTests)
        if root.join(".ignore").is_file() {
            info!(library = %lib.name, path = %root_str, "skipping library root due to .ignore");
            continue;
        }

        if is_bare(root) {
            warn!(library = %lib.name, path = %root_str, "library path is empty, keeping its items");
            kept_paths.push(root_str);
            continue;
        }

        let walker = WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| !e.file_type().is_dir() || should_descend(root, e.path()));

        for entry in walker {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    // What cannot be read is not gone. An error without a path (while a folder
                    // was being listed) may be anywhere under the root.
                    let unread = err
                        .path()
                        .map_or_else(|| root_str.clone(), |p| p.to_string_lossy().into_owned());
                    warn!(library = %lib.name, path = %unread, error = %err, "could not read part of a library, keeping its items");
                    kept_paths.push(unread);
                    continue;
                }
            };
            if kind == ScanKind::Automatic
                && entry.depth() > 0
                && entry.file_type().is_dir()
                && is_bare(entry.path())
            {
                let folder = entry.path().to_string_lossy().into_owned();
                if db.has_items_below(&lib.id, &folder).await? {
                    warn!(library = %lib.name, path = %folder, "folder is empty, keeping its items: a scan started by hand removes them");
                    kept_paths.push(folder);
                }
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let path_str = path.to_string_lossy().to_string();

            if is_video_file(path) {
                if is_extra_or_sample_path(root, path) {
                    continue;
                }
                seen_paths.push(path_str.clone());
                match lib.collection_type.to_ascii_lowercase().as_str() {
                    "tvshows" => {
                        if let Some(series_dir) = scan_episode(db, lib, root, path).await? {
                            seen_paths.push(series_dir);
                            summary.items_upserted += 1;
                        } else {
                            summary.items_upserted += 1;
                        }
                    }
                    "movies" => {
                        scan_movie(db, lib, root, path).await?;
                        summary.items_upserted += 1;
                    }
                    _ => {
                        if parse_episode_path(&path_str).is_some() {
                            if let Some(series_dir) = scan_episode(db, lib, root, path).await? {
                                seen_paths.push(series_dir);
                            }
                            summary.items_upserted += 1;
                        } else {
                            scan_movie(db, lib, root, path).await?;
                            summary.items_upserted += 1;
                        }
                    }
                }
            } else if is_audio_file(path) {
                seen_paths.push(path_str);
                scan_audio_track(db, lib, root, path).await?;
                summary.items_upserted += 1;
            }
        }
    }

    summary.items_removed = db
        .delete_missing_paths(&lib.id, &seen_paths, &kept_paths)
        .await?;
    // Series of loose files have no folder to go with: they go with their last file.
    summary.items_removed += db.delete_series_without_files(&lib.id).await?;
    // Link the casts of newly scanned items (from their NFO files) to people.
    db.migrate_people_json().await?;
    info!(
        library = %lib.name,
        upserted = summary.items_upserted,
        removed = summary.items_removed,
        "finished scanning library"
    );
    Ok(summary)
}

async fn scan_movie(db: &Db, lib: &LibraryRow, root: &Path, path: &Path) -> anyhow::Result<()> {
    let path_str = path.to_string_lossy().to_string();
    let existing = db.get_item_by_path(&path_str).await?;
    let id = existing.as_ref().map(|i| i.id.clone()).unwrap_or_else(new_id);
    let parsed = resolve_movie_from_path(root, path);

    let nfo = path
        .with_extension("nfo")
        .exists()
        .then(|| parse_nfo_file(&path.with_extension("nfo")))
        .flatten()
        .or_else(|| {
            path.parent()
                .map(|p| p.join("movie.nfo"))
                .filter(|p| p.exists())
                .and_then(|p| parse_nfo_file(&p))
        })
        .unwrap_or_default();

    let probe = probe_file(path).await.unwrap_or_default();
    let size_bytes = probe
        .size_bytes
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len() as i64));
    let container = probe.container.or_else(|| {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    });

    let guessed = Guessed {
        name: nfo.title.is_none(),
        production_year: nfo.year.is_none(),
        sort_title_from_nfo: nfo.sort_title.is_some(),
    };
    let name = nfo.title.clone().unwrap_or(parsed.title);
    let sort_name = nfo
        .sort_title
        .as_deref()
        .map(make_sort_name)
        .unwrap_or_else(|| make_sort_name(&name));
    let now = Utc::now().to_rfc3339();

    let mut row = ItemRow {
        id: id.clone(),
        parent_id: None,
        library_id: lib.id.clone(),
        item_type: "Movie".to_string(),
        name,
        sort_name,
        original_title: nfo.original_title,
        overview: nfo.overview,
        path: Some(path_str),
        container,
        production_year: nfo.year.or(parsed.year),
        premiere_date: nfo.premiere_date,
        index_number: None,
        parent_index_number: None,
        series_id: None,
        series_name: None,
        season_id: None,
        album_id: None,
        album_name: None,
        artist_names_json: "[]".to_string(),
        genres_json: serde_json::to_string(&nfo.genres).unwrap_or_else(|_| "[]".into()),
        studios_json: serde_json::to_string(&nfo.studios).unwrap_or_else(|_| "[]".into()),
        people_json: serde_json::to_string(&nfo.people).unwrap_or_else(|_| "[]".into()),
        chapters_json: serde_json::to_string(&probe.chapters).unwrap_or_else(|_| "[]".into()),
        community_rating: nfo.community_rating,
        official_rating: nfo.official_rating,
        runtime_ticks: probe.runtime_ticks,
        media_streams_json: serde_json::to_string(&probe.streams).unwrap_or_else(|_| "[]".into()),
        size_bytes,
        date_created: existing
            .as_ref()
            .map(|i| i.date_created.clone())
            .unwrap_or_else(|| now.clone()),
        date_modified: now,
        ..Default::default()
    };
    row.set_provider_ids(&ids_from_names(&[path.parent(), Some(path)]));
    if let Some(existing) = &existing {
        row.keep_provider_fields(existing);
    }

    let locks = stored_locks(db, existing.as_ref()).await?;
    let row = merge_scanned(existing.as_ref(), row, guessed, &locks);
    db.upsert_item(&row).await?;
    attach_images(db, &id, path, path.parent(), locks.is_locked).await?;
    Ok(())
}

async fn scan_episode(
    db: &Db,
    lib: &LibraryRow,
    root: &Path,
    path: &Path,
) -> anyhow::Result<Option<String>> {
    let path_str = path.to_string_lossy().to_string();
    let parsed = parse_episode_path(&path_str);

    let rel = path.strip_prefix(root).unwrap_or(path);
    let components: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();

    let (dir_series, dir_season, series_dir_path) = if components.len() >= 3 {
        (
            Some(components[0].to_string()),
            parse_season_dir(components[1]),
            Some(root.join(components[0])),
        )
    } else if components.len() == 2 {
        (Some(components[0].to_string()), None, Some(root.join(components[0])))
    } else {
        (None, None, None)
    };

    let nfo = path
        .with_extension("nfo")
        .exists()
        .then(|| parse_nfo_file(&path.with_extension("nfo")))
        .flatten()
        .unwrap_or_default();

    let raw_series_name = dir_series
        .or_else(|| parsed.as_ref().and_then(|p| p.series_name.clone()))
        .unwrap_or_else(|| "Unknown Series".to_string());
    let resolved_series = resolve_series_name(&raw_series_name);
    let series_name = resolved_series.name;
    let season_num = nfo
        .season
        .or_else(|| parsed.as_ref().and_then(|p| p.season_number))
        .or(dir_season)
        .unwrap_or(1);
    let episode_num = nfo
        .episode
        .or_else(|| parsed.as_ref().and_then(|p| p.episode_number))
        .unwrap_or(1);

    let series_id = ensure_series(
        db,
        lib,
        &series_name,
        resolved_series.year,
        series_dir_path.as_deref(),
    )
    .await?;
    let season_id =
        ensure_season(db, lib, &series_id, &series_name, season_num, path.parent()).await?;

    let existing = db.get_item_by_path(&path_str).await?;
    let id = existing.as_ref().map(|i| i.id.clone()).unwrap_or_else(new_id);
    // The file replaces a missing-episode placeholder at its numbers.
    db.delete_virtual_episode_at(&series_id, season_num, episode_num).await?;

    let probe = probe_file(path).await.unwrap_or_default();
    let size_bytes = probe
        .size_bytes
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len() as i64));
    let container = probe.container.or_else(|| {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    });

    let guessed = Guessed {
        name: nfo.title.is_none(),
        ..Default::default()
    };
    let name = nfo
        .title
        .or_else(|| parsed.and_then(|p| p.title))
        .unwrap_or_else(|| format!("Episode {episode_num}"));
    let now = Utc::now().to_rfc3339();

    let mut row = ItemRow {
        id: id.clone(),
        parent_id: Some(season_id.clone()),
        library_id: lib.id.clone(),
        item_type: "Episode".to_string(),
        sort_name: make_sort_name(&name),
        name,
        original_title: nfo.original_title,
        overview: nfo.overview,
        path: Some(path_str),
        container,
        production_year: nfo.year,
        premiere_date: nfo.premiere_date,
        index_number: Some(episode_num),
        parent_index_number: Some(season_num),
        series_id: Some(series_id),
        // The name the file was scanned under, even when a provider renamed the series:
        // `find_series` finds the series of loose files by it.
        series_name: Some(series_name),
        season_id: Some(season_id),
        album_id: None,
        album_name: None,
        artist_names_json: "[]".to_string(),
        genres_json: serde_json::to_string(&nfo.genres).unwrap_or_else(|_| "[]".into()),
        studios_json: serde_json::to_string(&nfo.studios).unwrap_or_else(|_| "[]".into()),
        people_json: serde_json::to_string(&nfo.people).unwrap_or_else(|_| "[]".into()),
        chapters_json: serde_json::to_string(&probe.chapters).unwrap_or_else(|_| "[]".into()),
        community_rating: nfo.community_rating,
        official_rating: nfo.official_rating,
        runtime_ticks: probe.runtime_ticks,
        media_streams_json: serde_json::to_string(&probe.streams).unwrap_or_else(|_| "[]".into()),
        size_bytes,
        date_created: existing
            .as_ref()
            .map(|i| i.date_created.clone())
            .unwrap_or_else(|| now.clone()),
        date_modified: now,
        ..Default::default()
    };
    row.set_provider_ids(&ids_from_names(&[Some(path)]));
    if let Some(existing) = &existing {
        row.keep_provider_fields(existing);
    }

    let locks = stored_locks(db, existing.as_ref()).await?;
    let row = merge_scanned(existing.as_ref(), row, guessed, &locks);
    db.upsert_item(&row).await?;
    attach_images(db, &id, path, None, locks.is_locked).await?;
    Ok(series_dir_path.map(|d| d.to_string_lossy().to_string()))
}

/// Provider ids written in these file or folder names (`[tvdbid-123]`, `{imdb-tt…}`); later
/// names win.
fn ids_from_names(paths: &[Option<&Path>]) -> BTreeMap<String, String> {
    let mut ids = BTreeMap::new();
    for name in paths.iter().flatten().filter_map(|p| p.file_name()?.to_str()) {
        ids.extend(jf_naming::parse_provider_ids(name));
    }
    ids
}

/// The library's series for files scanned under `series_name`, in `series_dir` if they are in a
/// series folder. A provider may have given the series its own name (the refresh names items
/// after their first provider), so a folder's series is found by its path and loose files' by
/// the name their episodes were scanned under; the series' current name comes last.
async fn find_series(
    db: &Db,
    lib: &LibraryRow,
    series_name: &str,
    series_dir: Option<&Path>,
) -> anyhow::Result<Option<ItemRow>> {
    let found = match series_dir {
        Some(dir) => db.find_series_by_path(&lib.id, &dir.to_string_lossy()).await?,
        None => db.find_series_by_scanned_name(&lib.id, series_name).await?,
    };
    match found {
        Some(series) => Ok(Some(series)),
        None => Ok(db.find_container_item(&lib.id, "Series", None, series_name).await?),
    }
}

async fn ensure_series(
    db: &Db,
    lib: &LibraryRow,
    series_name: &str,
    parsed_year: Option<i32>,
    series_dir: Option<&Path>,
) -> anyhow::Result<String> {
    if let Some(existing) = find_series(db, lib, series_name, series_dir).await? {
        return Ok(existing.id);
    }

    let nfo: NfoMetadata = series_dir
        .map(|d| d.join("tvshow.nfo"))
        .filter(|p| p.exists())
        .and_then(|p| parse_nfo_file(&p))
        .unwrap_or_default();

    let id = new_id();
    let now = Utc::now().to_rfc3339();
    let display_name = nfo.title.unwrap_or_else(|| series_name.to_string());
    let mut row = ItemRow {
        id: id.clone(),
        parent_id: None,
        library_id: lib.id.clone(),
        item_type: "Series".to_string(),
        sort_name: nfo
            .sort_title
            .as_deref()
            .map(make_sort_name)
            .unwrap_or_else(|| make_sort_name(&display_name)),
        name: display_name,
        original_title: nfo.original_title,
        overview: nfo.overview,
        path: series_dir.map(|d| d.to_string_lossy().to_string()),
        container: None,
        production_year: nfo.year.or(parsed_year),
        premiere_date: nfo.premiere_date,
        index_number: None,
        parent_index_number: None,
        series_id: None,
        series_name: None,
        season_id: None,
        album_id: None,
        album_name: None,
        artist_names_json: "[]".to_string(),
        genres_json: serde_json::to_string(&nfo.genres).unwrap_or_else(|_| "[]".into()),
        studios_json: serde_json::to_string(&nfo.studios).unwrap_or_else(|_| "[]".into()),
        people_json: serde_json::to_string(&nfo.people).unwrap_or_else(|_| "[]".into()),
        chapters_json: "[]".to_string(),
        community_rating: nfo.community_rating,
        official_rating: nfo.official_rating,
        runtime_ticks: None,
        media_streams_json: "[]".to_string(),
        size_bytes: None,
        date_created: now.clone(),
        date_modified: now,
        ..Default::default()
    };
    row.set_provider_ids(&ids_from_names(&[series_dir]));
    db.upsert_item(&row).await?;
    if let Some(dir) = series_dir {
        attach_dir_images(db, &id, dir).await?;
    }
    Ok(id)
}

async fn ensure_season(
    db: &Db,
    lib: &LibraryRow,
    series_id: &str,
    series_name: &str,
    season_num: i32,
    season_dir: Option<&Path>,
) -> anyhow::Result<String> {
    let season_name = if season_num == 0 {
        "Specials".to_string()
    } else {
        format!("Season {season_num}")
    };
    // By number first (the season may have been renamed by a provider), then by name.
    let found = match db.find_season_by_number(series_id, season_num).await? {
        Some(season) => Some(season),
        None => {
            db.find_container_item(&lib.id, "Season", Some(series_id), &season_name)
                .await?
        }
    };
    if let Some(existing) = found {
        // A missing-season placeholder becomes the real season once a file is in it.
        if existing.is_virtual {
            db.clear_virtual(&existing.id).await?;
        }
        return Ok(existing.id);
    }

    let id = new_id();
    let now = Utc::now().to_rfc3339();
    let row = ItemRow {
        id: id.clone(),
        parent_id: Some(series_id.to_string()),
        library_id: lib.id.clone(),
        item_type: "Season".to_string(),
        sort_name: format!("{season_num:04}"),
        name: season_name,
        original_title: None,
        overview: None,
        path: None,
        container: None,
        production_year: None,
        premiere_date: None,
        index_number: Some(season_num),
        parent_index_number: None,
        series_id: Some(series_id.to_string()),
        series_name: Some(series_name.to_string()),
        season_id: None,
        album_id: None,
        album_name: None,
        artist_names_json: "[]".to_string(),
        genres_json: "[]".to_string(),
        studios_json: "[]".to_string(),
        people_json: "[]".to_string(),
        chapters_json: "[]".to_string(),
        community_rating: None,
        official_rating: None,
        runtime_ticks: None,
        media_streams_json: "[]".to_string(),
        size_bytes: None,
        date_created: now.clone(),
        date_modified: now,
        ..Default::default()
    };
    db.upsert_item(&row).await?;
    if let Some(dir) = season_dir {
        attach_dir_images(db, &id, dir).await?;
    }
    Ok(id)
}

async fn scan_audio_track(
    db: &Db,
    lib: &LibraryRow,
    root: &Path,
    path: &Path,
) -> anyhow::Result<()> {
    let path_str = path.to_string_lossy().to_string();
    let existing = db.get_item_by_path(&path_str).await?;
    let id = existing.as_ref().map(|i| i.id.clone()).unwrap_or_else(new_id);

    let probe: ProbeResult = probe_file(path).await.unwrap_or_default();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Unknown");
    let parsed = parse_track_name(stem);

    let rel = path.strip_prefix(root).unwrap_or(path);
    let components: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();

    let dir_artist = (components.len() >= 3).then(|| components[0].to_string());
    let dir_album = if components.len() >= 3 {
        Some(components[1].to_string())
    } else if components.len() == 2 {
        Some(components[0].to_string())
    } else {
        None
    };

    let artist_name = probe
        .tags
        .get("album_artist")
        .or_else(|| probe.tags.get("artist"))
        .cloned()
        .or(dir_artist)
        .unwrap_or_else(|| "Unknown Artist".to_string());
    let album_name = probe
        .tags
        .get("album")
        .cloned()
        .or(dir_album)
        .unwrap_or_else(|| "Unknown Album".to_string());
    let guessed = Guessed {
        name: !probe.tags.contains_key("title"),
        ..Default::default()
    };
    let title = probe.tags.get("title").cloned().unwrap_or(parsed.title);
    let track_num = probe
        .tags
        .get("track")
        .and_then(|t| t.split('/').next()?.parse::<i32>().ok())
        .or(parsed.track_number);
    let disc_num = probe
        .tags
        .get("disc")
        .and_then(|d| d.split('/').next()?.parse::<i32>().ok())
        .or(parsed.disc_number);
    let year = probe
        .tags
        .get("date")
        .or_else(|| probe.tags.get("year"))
        .and_then(|d| d.get(0..4)?.parse::<i32>().ok());

    let artist_id = ensure_artist(db, lib, &artist_name).await?;
    let album_id =
        ensure_album(db, lib, &artist_id, &artist_name, &album_name, year, path.parent()).await?;

    let size_bytes = probe
        .size_bytes
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len() as i64));
    let container = probe.container.or_else(|| {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    });
    let now = Utc::now().to_rfc3339();

    let mut row = ItemRow {
        id: id.clone(),
        parent_id: Some(album_id.clone()),
        library_id: lib.id.clone(),
        item_type: "Audio".to_string(),
        sort_name: make_sort_name(&title),
        name: title,
        original_title: None,
        overview: None,
        path: Some(path_str),
        container,
        production_year: year,
        premiere_date: None,
        index_number: track_num,
        parent_index_number: disc_num,
        series_id: None,
        series_name: None,
        season_id: None,
        album_id: Some(album_id),
        album_name: Some(album_name),
        artist_names_json: serde_json::to_string(&vec![artist_name]).unwrap_or_else(|_| "[]".into()),
        genres_json: "[]".to_string(),
        studios_json: "[]".to_string(),
        people_json: "[]".to_string(),
        chapters_json: "[]".to_string(),
        community_rating: None,
        official_rating: None,
        runtime_ticks: probe.runtime_ticks,
        media_streams_json: serde_json::to_string(&probe.streams).unwrap_or_else(|_| "[]".into()),
        size_bytes,
        date_created: existing
            .as_ref()
            .map(|i| i.date_created.clone())
            .unwrap_or_else(|| now.clone()),
        date_modified: now,
        ..Default::default()
    };
    if let Some(existing) = &existing {
        row.keep_provider_fields(existing);
    }

    let locks = stored_locks(db, existing.as_ref()).await?;
    let row = merge_scanned(existing.as_ref(), row, guessed, &locks);
    db.upsert_item(&row).await?;
    Ok(())
}

async fn stored_locks(db: &Db, existing: Option<&ItemRow>) -> anyhow::Result<ItemLocks> {
    Ok(match existing {
        Some(item) => db.get_item_locks(&item.id).await?,
        None => ItemLocks::default(),
    })
}

async fn ensure_artist(db: &Db, lib: &LibraryRow, artist_name: &str) -> anyhow::Result<String> {
    if let Some(existing) = db
        .find_container_item(&lib.id, "MusicArtist", None, artist_name)
        .await?
    {
        return Ok(existing.id);
    }
    let id = new_id();
    let now = Utc::now().to_rfc3339();
    let row = ItemRow {
        id: id.clone(),
        parent_id: None,
        library_id: lib.id.clone(),
        item_type: "MusicArtist".to_string(),
        sort_name: make_sort_name(artist_name),
        name: artist_name.to_string(),
        original_title: None,
        overview: None,
        path: None,
        container: None,
        production_year: None,
        premiere_date: None,
        index_number: None,
        parent_index_number: None,
        series_id: None,
        series_name: None,
        season_id: None,
        album_id: None,
        album_name: None,
        artist_names_json: "[]".to_string(),
        genres_json: "[]".to_string(),
        studios_json: "[]".to_string(),
        people_json: "[]".to_string(),
        chapters_json: "[]".to_string(),
        community_rating: None,
        official_rating: None,
        runtime_ticks: None,
        media_streams_json: "[]".to_string(),
        size_bytes: None,
        date_created: now.clone(),
        date_modified: now,
        ..Default::default()
    };
    db.upsert_item(&row).await?;
    Ok(id)
}

async fn ensure_album(
    db: &Db,
    lib: &LibraryRow,
    artist_id: &str,
    artist_name: &str,
    album_name: &str,
    year: Option<i32>,
    album_dir: Option<&Path>,
) -> anyhow::Result<String> {
    if let Some(existing) = db
        .find_container_item(&lib.id, "MusicAlbum", Some(artist_id), album_name)
        .await?
    {
        return Ok(existing.id);
    }
    let id = new_id();
    let now = Utc::now().to_rfc3339();
    let row = ItemRow {
        id: id.clone(),
        parent_id: Some(artist_id.to_string()),
        library_id: lib.id.clone(),
        item_type: "MusicAlbum".to_string(),
        sort_name: make_sort_name(album_name),
        name: album_name.to_string(),
        original_title: None,
        overview: None,
        path: None,
        container: None,
        production_year: year,
        premiere_date: None,
        index_number: None,
        parent_index_number: None,
        series_id: None,
        series_name: None,
        season_id: None,
        album_id: None,
        album_name: None,
        artist_names_json: serde_json::to_string(&vec![artist_name]).unwrap_or_else(|_| "[]".into()),
        genres_json: "[]".to_string(),
        studios_json: "[]".to_string(),
        people_json: "[]".to_string(),
        chapters_json: "[]".to_string(),
        community_rating: None,
        official_rating: None,
        runtime_ticks: None,
        media_streams_json: "[]".to_string(),
        size_bytes: None,
        date_created: now.clone(),
        date_modified: now,
        ..Default::default()
    };
    db.upsert_item(&row).await?;
    if let Some(dir) = album_dir {
        attach_dir_images(db, &id, dir).await?;
    }
    Ok(id)
}

/// Sets artwork found next to the media file (file-named images first, then folder images) for
/// each image type the item has none for, or whose file is gone. A locked item gets none.
async fn attach_images(
    db: &Db,
    item_id: &str,
    file_path: &Path,
    dir_path: Option<&Path>,
    locked: bool,
) -> anyhow::Result<()> {
    if locked {
        return Ok(());
    }
    let mut found = discover_file_images(file_path);
    if let Some(dir) = dir_path {
        found.extend(discover_dir_images(dir));
    }
    attach_found_images(db, item_id, found).await
}

/// Folder artwork (`poster.jpg`, `fanart.jpg`, ...) for a series, season or album.
async fn attach_dir_images(db: &Db, item_id: &str, dir: &Path) -> anyhow::Result<()> {
    attach_found_images(db, item_id, discover_dir_images(dir)).await
}

/// Stores the first found image of each type the item has none for, or whose file is gone.
async fn attach_found_images(
    db: &Db,
    item_id: &str,
    found: Vec<jf_metadata::DiscoveredImage>,
) -> anyhow::Result<()> {
    let stored = db.get_item_images(item_id).await?;
    let mut done: Vec<String> = Vec::new();
    for img in found {
        if done.iter().any(|t| t.eq_ignore_ascii_case(&img.image_type)) {
            continue;
        }
        done.push(img.image_type.clone());
        let current = stored
            .iter()
            .find(|s| s.image_type.eq_ignore_ascii_case(&img.image_type));
        // Local artwork replaces a frame grabbed from the video.
        if current.is_some_and(|c| Path::new(&c.path).is_file() && !c.is_screen_grab()) {
            continue;
        }
        db.upsert_item_image(item_id, &img.image_type, &img.path.to_string_lossy())
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jf_db::connect_in_memory;

    /// A movies library with one movie, `Alpha (2001)/Alpha (2001).mp4`, scanned once.
    async fn scanned_movie(tag: &str) -> (Db, LibraryRow, std::path::PathBuf, std::path::PathBuf) {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-merge-{tag}-{}", new_id()));
        let movie_dir = dir.join("Alpha (2001)");
        std::fs::create_dir_all(&movie_dir).unwrap();
        let file = movie_dir.join("Alpha (2001).mp4");
        std::fs::write(&file, b"dummy").unwrap();
        let lib = db
            .create_library("Movies", "movies", &[dir.to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        (db, lib, dir, file)
    }

    async fn item_at(db: &Db, file: &Path) -> ItemRow {
        db.get_item_by_path(&file.to_string_lossy()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn rescan_keeps_edited_overview_without_nfo() {
        let (db, lib, dir, file) = scanned_movie("edit").await;
        let mut item = item_at(&db, &file).await;
        item.name = "Edited Name".into();
        item.overview = Some("Edited overview".into());
        db.upsert_item(&item).await.unwrap();

        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let after = item_at(&db, &file).await;
        assert_eq!(after.id, item.id);
        assert_eq!(after.name, "Edited Name");
        assert_eq!(after.overview.as_deref(), Some("Edited overview"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rescan_applies_new_nfo_title_unless_name_locked() {
        let (db, lib, dir, file) = scanned_movie("nfo").await;
        let nfo = file.with_extension("nfo");
        std::fs::write(&nfo, "<movie><title>New Title</title></movie>").unwrap();
        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let item = item_at(&db, &file).await;
        assert_eq!(item.name, "New Title");

        let locks = jf_db::ItemLocks {
            is_locked: false,
            locked_fields: vec!["Name".into()],
        };
        db.set_item_locks(&item.id, &locks).await.unwrap();
        std::fs::write(&nfo, "<movie><title>Newer Title</title></movie>").unwrap();
        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        assert_eq!(item_at(&db, &file).await.name, "New Title");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rescan_does_not_replace_existing_artwork() {
        let (db, lib, dir, file) = scanned_movie("art").await;
        let item = item_at(&db, &file).await;
        let chosen = dir.join("chosen.jpg");
        std::fs::write(&chosen, b"img").unwrap();
        db.upsert_item_image(&item.id, "Primary", &chosen.to_string_lossy())
            .await
            .unwrap();
        std::fs::write(file.parent().unwrap().join("poster.jpg"), b"img").unwrap();

        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let primary = db.get_item_image(&item.id, "Primary").await.unwrap().unwrap();
        assert_eq!(primary.path, chosen.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rescan_replaces_artwork_whose_file_is_gone() {
        let (db, lib, dir, file) = scanned_movie("gone").await;
        let item = item_at(&db, &file).await;
        db.upsert_item_image(&item.id, "Primary", &dir.join("deleted.jpg").to_string_lossy())
            .await
            .unwrap();
        let poster = file.parent().unwrap().join("poster.jpg");
        std::fs::write(&poster, b"img").unwrap();

        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let primary = db.get_item_image(&item.id, "Primary").await.unwrap().unwrap();
        assert_eq!(primary.path, poster.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn locked_item_gets_no_artwork() {
        let (db, lib, dir, file) = scanned_movie("locked").await;
        let item = item_at(&db, &file).await;
        let locks = jf_db::ItemLocks {
            is_locked: true,
            locked_fields: vec![],
        };
        db.set_item_locks(&item.id, &locks).await.unwrap();
        std::fs::write(file.parent().unwrap().join("poster.jpg"), b"img").unwrap();

        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        assert!(db.get_item_image(&item.id, "Primary").await.unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn scan_stores_provider_ids_from_names() {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-ids-test-{}", new_id()));
        let season = dir.join("shows").join("Show [tvdbid-123]").join("Season 01");
        let movie_dir = dir.join("movies").join("Example Movie (2008) [tmdbid-55]");
        std::fs::create_dir_all(&season).unwrap();
        std::fs::create_dir_all(&movie_dir).unwrap();
        std::fs::write(season.join("Show - S01E01.mkv"), b"dummy").unwrap();
        let movie_path = movie_dir.join("Example Movie (2008) {imdb-tt0000001}.mkv");
        std::fs::write(&movie_path, b"dummy").unwrap();

        let shows = db
            .create_library("Shows", "tvshows", &[dir.join("shows").to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &shows, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let series = db.find_items_by_provider_id("Series", "Tvdb", "123").await.unwrap();
        assert_eq!(series.len(), 1, "series ids from the folder name");

        let movies = db
            .create_library("Movies", "movies", &[dir.join("movies").to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &movies, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let movie = db.get_item_by_path(&movie_path.to_string_lossy()).await.unwrap().unwrap();
        let ids = movie.provider_ids();
        assert_eq!(ids.get("Tmdb").map(String::as_str), Some("55"), "{ids:?}");
        assert_eq!(ids.get("Imdb").map(String::as_str), Some("tt0000001"), "{ids:?}");

        // Ids and fields a metadata provider added survive a rescan.
        let mut enriched = movie.clone();
        let mut more = enriched.provider_ids();
        more.insert("Tvdb".into(), "9".into());
        enriched.set_provider_ids(&more);
        enriched.tagline = Some("A tagline".into());
        db.upsert_item(&enriched).await.unwrap();
        scan_library(&db, &movies, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();
        let again = db.get_item_by_path(&movie_path.to_string_lossy()).await.unwrap().unwrap();
        assert_eq!(again.provider_ids().get("Tvdb").map(String::as_str), Some("9"));
        assert_eq!(again.provider_ids().get("Tmdb").map(String::as_str), Some("55"));
        assert_eq!(again.tagline.as_deref(), Some("A tagline"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // Ported from Jellyfin.Server.Integration.Tests/DotIgnoreLibraryRootTests.cs
    #[tokio::test]
    async fn respects_dot_ignore_in_root_and_subdir() {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-ignore-test-{}", new_id()));
        let kept = dir.join("Kept Movie (2024)");
        let ignored = dir.join("Ignored Movie (2024)");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&ignored).unwrap();
        std::fs::write(kept.join("Kept Movie (2024).mp4"), b"dummy").unwrap();
        std::fs::write(ignored.join(".ignore"), b"").unwrap();
        std::fs::write(ignored.join("Ignored Movie (2024).mp4"), b"dummy").unwrap();

        let lib = db
            .create_library("Movies", "movies", &[dir.to_string_lossy().to_string()])
            .await
            .unwrap();
        let summary = scan_library(&db, &lib, &dir, ScanKind::Manual).await.unwrap();
        assert_eq!(summary.items_upserted, 1);

        // Now place .ignore in root — should skip entire library root and prune existing
        std::fs::write(dir.join(".ignore"), b"").unwrap();
        let summary2 = scan_library(&db, &lib, &dir, ScanKind::Manual).await.unwrap();
        assert_eq!(summary2.items_upserted, 0);
        assert_eq!(summary2.items_removed, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn release_named_episodes_fall_back_to_episode_numbers() {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-episode-names-{}", new_id()));
        let season = dir.join("Show Name").join("Season 03");
        std::fs::create_dir_all(&season).unwrap();
        let files = [
            ("Show.Name.S03E02.480p.x264-GROUP.mkv", "Episode 2"),
            ("Show.Name.S03E07.PL.AMZN.WEB-DL.H264-GROUP.mkv", "Episode 7"),
            ("Show.Name.S03E08.The.Pilot.1080p.WEB-DL.mkv", "The Pilot"),
        ];
        for (file, _) in &files {
            std::fs::write(season.join(file), b"dummy").unwrap();
        }

        let lib = db
            .create_library("Shows", "tvshows", &[dir.to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &lib, std::path::Path::new("/"), ScanKind::Manual).await.unwrap();

        for (file, expected) in &files {
            let path = season.join(file).to_string_lossy().to_string();
            let item = db.get_item_by_path(&path).await.unwrap().unwrap();
            assert_eq!(item.name, *expected, "file={file}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The library's items of `kind`.
    async fn items_of(db: &Db, lib: &LibraryRow, kind: &str) -> Vec<ItemRow> {
        let query = jf_db::ItemQuery {
            library_id: Some(lib.id.clone()),
            recursive: true,
            include_item_types: vec![kind.to_string()],
            ..Default::default()
        };
        db.query_items(&query).await.unwrap().0
    }

    /// What a metadata provider does to a series it knows: gives it the provider's name.
    async fn rename(db: &Db, series: &ItemRow, name: &str) {
        let mut renamed = series.clone();
        renamed.name = name.to_string();
        renamed.sort_name = make_sort_name(name);
        db.upsert_item(&renamed).await.unwrap();
    }

    #[tokio::test]
    async fn rescans_keep_a_loose_file_series_a_provider_renamed() {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-renamed-loose-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |n: u32| dir.join(format!("Example.Show.The.Sequel.S03E0{n}.720p.mkv"));
        std::fs::write(file(1), b"dummy").unwrap();
        std::fs::write(file(2), b"dummy").unwrap();
        let lib = db
            .create_library("Mixed", "mixed", &[dir.to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();
        let series = items_of(&db, &lib, "Series").await;
        assert_eq!(series.len(), 1);
        rename(&db, &series[0], "Example Show: The Sequel").await;

        // A rescan, then one with a new episode.
        scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();
        std::fs::write(file(3), b"dummy").unwrap();
        scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        let after = items_of(&db, &lib, "Series").await;
        let names: Vec<_> = after.iter().map(|s| (s.id.as_str(), s.name.as_str())).collect();
        assert_eq!(names, [(series[0].id.as_str(), "Example Show: The Sequel")]);
        assert_eq!(items_of(&db, &lib, "Season").await.len(), 1);
        for n in 1..=3 {
            let episode = item_at(&db, &file(n)).await;
            assert_eq!(episode.series_id.as_deref(), Some(series[0].id.as_str()), "episode {n}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rescans_keep_a_series_folder_a_provider_renamed() {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-renamed-folder-{}", new_id()));
        let season = dir.join("Example Show").join("Season 03");
        std::fs::create_dir_all(&season).unwrap();
        let file = season.join("Example Show - S03E01.mkv");
        std::fs::write(&file, b"dummy").unwrap();
        let lib = db
            .create_library("Shows", "tvshows", &[dir.to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();
        let series = items_of(&db, &lib, "Series").await;
        assert_eq!(series.len(), 1);
        rename(&db, &series[0], "Example Show: The Sequel").await;

        scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        let after = items_of(&db, &lib, "Series").await;
        assert_eq!(after.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [series[0].id.as_str()]);
        assert_eq!(item_at(&db, &file).await.series_id.as_deref(), Some(series[0].id.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rescans_remove_a_loose_file_series_whose_files_are_gone() {
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-gone-loose-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gone = dir.join("Show.Name.S01E01.720p.mkv");
        std::fs::write(&gone, b"dummy").unwrap();
        std::fs::write(dir.join("Other.Show.S01E01.720p.mkv"), b"dummy").unwrap();
        let lib = db
            .create_library("Mixed", "mixed", &[dir.to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();
        let show = item_at(&db, &gone).await.series_id.unwrap();
        assert_eq!(items_of(&db, &lib, "Series").await.len(), 2);

        std::fs::remove_file(&gone).unwrap();
        let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        let series = items_of(&db, &lib, "Series").await;
        assert_eq!(series.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Other Show"]);
        let seasons = items_of(&db, &lib, "Season").await;
        assert!(seasons.iter().all(|s| s.series_id.as_deref() != Some(show.as_str())), "its season is gone too");
        assert_eq!(seasons.len(), 1);
        assert_eq!(summary.items_removed, 2, "the episode and its series");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn skips_library_roots_outside_media_dir() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-root-test-{}", new_id()));
        let media = base.join("media");
        for dir in [&media.join("real"), &base.join("outside")] {
            let movie = dir.join("Movie (2024)");
            std::fs::create_dir_all(&movie).unwrap();
            std::fs::write(movie.join("Movie (2024).mp4"), b"dummy").unwrap();
        }
        // Two roots that are symlinks: one to a folder in the media dir, one out of it.
        let inside = media.join("inside-link");
        let escape = media.join("escape-link");
        std::os::unix::fs::symlink(media.join("real"), &inside).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), &escape).unwrap();
        let roots = [&inside, &escape].map(|p| p.to_string_lossy().to_string());
        let lib = db.create_library("Movies", "movies", &roots).await.unwrap();

        let summary = scan_library(&db, &lib, &media, ScanKind::Manual).await.unwrap();
        assert_eq!(summary.items_upserted, 1);
        let stored = inside.join("Movie (2024)").join("Movie (2024).mp4");
        let item = db.get_item_by_path(&stored.to_string_lossy()).await.unwrap();
        assert!(item.is_some(), "the item is stored under the library's own root");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_stored_item_paths_for_non_canonical_root() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-root-keep-{}", new_id()));
        let media = base.join("media");
        let movie = media.join("disk1").join("movies").join("Movie (2024)");
        std::fs::create_dir_all(&movie).unwrap();
        std::fs::write(movie.join("Movie (2024).mp4"), b"dummy").unwrap();
        // The library root was stored through a symlinked parent directory.
        std::os::unix::fs::symlink(media.join("disk1"), media.join("current")).unwrap();
        let root = media.join("current").join("movies");
        let lib = db
            .create_library("Movies", "movies", &[root.to_string_lossy().to_string()])
            .await
            .unwrap();
        let stored = root.join("Movie (2024)").join("Movie (2024).mp4");
        let stored = stored.to_string_lossy();

        scan_library(&db, &lib, &media, ScanKind::Manual).await.unwrap();
        let first = db.get_item_by_path(&stored).await.unwrap();
        let first = first.expect("the item is stored under the library's own root");
        let rescan = scan_library(&db, &lib, &media, ScanKind::Manual).await.unwrap();
        assert_eq!(rescan.items_removed, 0);
        let second = db.get_item_by_path(&stored).await.unwrap().unwrap();
        assert_eq!(second.id, first.id);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn keeps_items_of_root_outside_media_dir() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-root-kept-{}", new_id()));
        let roots = [base.join("media").join("a"), base.join("other").join("b")];
        for (root, name) in roots.iter().zip(["Movie A (2024)", "Movie B (2024)"]) {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join(format!("{name}.mp4")), b"dummy").unwrap();
        }
        let paths = roots.clone().map(|p| p.to_string_lossy().to_string());
        let lib = db.create_library("Movies", "movies", &paths).await.unwrap();
        let summary = scan_library(&db, &lib, &base, ScanKind::Manual).await.unwrap();
        assert_eq!(summary.items_upserted, 2);
        let b_path = roots[1].join("Movie B (2024)").join("Movie B (2024).mp4");
        let b_path = b_path.to_string_lossy();
        let b = db.get_item_by_path(&b_path).await.unwrap().unwrap();

        // The media dir is narrowed so root b falls outside it, and a file of root a is gone.
        // Root a isn't left empty.
        std::fs::write(roots[0].join("notes.txt"), b"").unwrap();
        std::fs::remove_dir_all(roots[0].join("Movie A (2024)")).unwrap();
        let summary = scan_library(&db, &lib, &base.join("media"), ScanKind::Manual).await.unwrap();
        assert_eq!(summary.items_removed, 1, "only root a's missing item is removed");
        let kept = db.get_item_by_path(&b_path).await.unwrap();
        assert_eq!(kept.map(|item| item.id), Some(b.id));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A movie library over `roots`, each with the movies named, scanned once.
    async fn scanned_movies(db: &Db, roots: &[(&Path, &[&str])]) -> LibraryRow {
        for (root, names) in roots {
            for name in *names {
                std::fs::create_dir_all(root.join(name)).unwrap();
                std::fs::write(movie_file(root, name), b"dummy").unwrap();
            }
        }
        let paths: Vec<String> = roots.iter().map(|(r, _)| r.to_string_lossy().to_string()).collect();
        let lib = db.create_library("Movies", "movies", &paths).await.unwrap();
        scan_library(db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();
        lib
    }

    fn movie_file(root: &Path, name: &str) -> std::path::PathBuf {
        root.join(name).join(format!("{name}.mp4"))
    }

    #[tokio::test]
    async fn keeps_items_of_a_missing_root() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-missing-root-{}", new_id()));
        let root = base.join("disk");
        let lib = scanned_movies(&db, &[(&root, &["One (2024)"])]).await;
        let before = item_at(&db, &movie_file(&root, "One (2024)")).await;

        std::fs::rename(&root, base.join("unplugged")).unwrap();
        let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        assert_eq!(summary.items_removed, 0);
        assert_eq!(item_at(&db, &movie_file(&root, "One (2024)")).await.id, before.id);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn keeps_items_of_an_empty_root() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-empty-root-{}", new_id()));
        let root = base.join("mount");
        let lib = scanned_movies(&db, &[(&root, &["One (2024)"])]).await;

        std::fs::remove_dir_all(root.join("One (2024)")).unwrap();
        std::fs::write(root.join(".DS_Store"), b"").unwrap();
        let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        assert_eq!(summary.items_removed, 0);
        assert_eq!(items_of(&db, &lib, "Movie").await.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn removes_a_deleted_file_of_a_root_that_holds_others() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-one-gone-{}", new_id()));
        let lib = scanned_movies(&db, &[(&base, &["One (2024)", "Two (2024)"])]).await;

        std::fs::remove_file(movie_file(&base, "One (2024)")).unwrap();
        let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        assert_eq!(summary.items_removed, 1);
        let left = items_of(&db, &lib, "Movie").await;
        assert_eq!(left.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Two"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn removes_the_items_of_a_path_the_library_no_longer_has() {
        let db = connect_in_memory().await.unwrap();
        let base = std::env::temp_dir().join(format!("jf-path-removed-{}", new_id()));
        let (stays, goes) = (base.join("a"), base.join("b"));
        let lib = scanned_movies(&db, &[(&stays, &["One (2024)"]), (&goes, &["Two (2024)"])]).await;

        // The kept root is missing: that doesn't keep the removed one's items.
        std::fs::rename(&stays, base.join("unplugged")).unwrap();
        db.update_library_paths(&lib.id, &[stays.to_string_lossy().to_string()])
            .await
            .unwrap();
        let lib = db.get_library(&lib.id).await.unwrap().unwrap();
        let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();

        assert_eq!(summary.items_removed, 1);
        let left = items_of(&db, &lib, "Movie").await;
        assert_eq!(left.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["One"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_items_of_a_folder_that_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let db = connect_in_memory().await.unwrap();
        let dir = std::env::temp_dir().join(format!("jf-unreadable-{}", new_id()));
        // The series' only season, and a movie folder next to a readable one.
        let season = dir.join("shows").join("Example Show").join("Season 01");
        std::fs::create_dir_all(&season).unwrap();
        let episode = season.join("Example Show - S01E01.mkv");
        std::fs::write(&episode, b"dummy").unwrap();
        let movies = dir.join("movies");
        let movie_lib = scanned_movies(&db, &[(&movies, &["One (2024)", "Two (2024)"])]).await;
        let shows = db
            .create_library("Shows", "tvshows", &[dir.join("shows").to_string_lossy().to_string()])
            .await
            .unwrap();
        scan_library(&db, &shows, Path::new("/"), ScanKind::Manual).await.unwrap();
        let series = items_of(&db, &shows, "Series").await;
        assert_eq!(series.len(), 1);

        let locked = [season.clone(), movies.join("One (2024)")];
        let mode = |m| std::fs::Permissions::from_mode(m);
        for folder in &locked {
            std::fs::set_permissions(folder, mode(0o000)).unwrap();
        }
        // Root reads them anyway; then there is nothing to test.
        let enforced = std::fs::read_dir(&locked[0]).is_err();
        let shows_rescan = scan_library(&db, &shows, Path::new("/"), ScanKind::Manual).await;
        let movies_rescan = scan_library(&db, &movie_lib, Path::new("/"), ScanKind::Manual).await;
        for folder in &locked {
            std::fs::set_permissions(folder, mode(0o755)).unwrap();
        }

        if enforced {
            assert_eq!(shows_rescan.unwrap().items_removed, 0);
            assert_eq!(movies_rescan.unwrap().items_removed, 0);
            assert_eq!(items_of(&db, &shows, "Series").await[0].id, series[0].id);
            assert_eq!(items_of(&db, &shows, "Episode").await.len(), 1);
            assert_eq!(items_of(&db, &movie_lib, "Movie").await.len(), 2);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Movies at two depths below the root, the mount point-like `disk` among them.
    async fn movies_on_a_disk(db: &Db, base: &Path) -> LibraryRow {
        let lib = scanned_movies(db, &[(base, &["One (2024)"])]).await;
        for folder in ["disk/Two (2024)", "disk/more/Three (2024)"] {
            let folder = base.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            let name = folder.file_name().unwrap().to_str().unwrap();
            std::fs::write(folder.join(format!("{name}.mp4")), b"dummy").unwrap();
        }
        scan_library(db, &lib, Path::new("/"), ScanKind::Manual).await.unwrap();
        assert_eq!(items_of(db, &lib, "Movie").await.len(), 3);
        lib
    }

    /// Leaves `folder` as an unmounted disk does: there, with nothing but hidden files.
    fn empty_out(folder: &Path) {
        std::fs::remove_dir_all(folder).unwrap();
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join(".DS_Store"), b"").unwrap();
    }

    #[tokio::test]
    async fn an_automatic_scan_keeps_the_items_of_an_empty_folder_and_a_manual_one_does_not() {
        // The mount point itself, and a folder deeper down.
        for (emptied, gone) in [("disk", 2), ("disk/more", 1)] {
            let db = connect_in_memory().await.unwrap();
            let base = std::env::temp_dir().join(format!("jf-empty-folder-{}", new_id()));
            let lib = movies_on_a_disk(&db, &base).await;
            empty_out(&base.join(emptied));

            let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Automatic)
                .await
                .unwrap();
            assert_eq!(summary.items_removed, 0, "{emptied}");
            let summary = scan_library(&db, &lib, Path::new("/"), ScanKind::Manual)
                .await
                .unwrap();
            assert_eq!(summary.items_removed, gone, "{emptied}");
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[tokio::test]
    async fn both_kinds_of_scan_remove_a_folder_that_is_gone() {
        for kind in [ScanKind::Automatic, ScanKind::Manual] {
            let db = connect_in_memory().await.unwrap();
            let base = std::env::temp_dir().join(format!("jf-gone-folder-{}", new_id()));
            let lib = movies_on_a_disk(&db, &base).await;
            std::fs::remove_dir_all(base.join("disk")).unwrap();

            let summary = scan_library(&db, &lib, Path::new("/"), kind).await.unwrap();
            assert_eq!(summary.items_removed, 2, "{kind:?}");
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[tokio::test]
    async fn both_kinds_of_scan_keep_the_items_of_a_missing_or_empty_root() {
        for kind in [ScanKind::Automatic, ScanKind::Manual] {
            let db = connect_in_memory().await.unwrap();
            let base = std::env::temp_dir().join(format!("jf-gone-root-{}", new_id()));
            let lib = scanned_movies(&db, &[(&base, &["One (2024)"])]).await;

            empty_out(&base);
            let summary = scan_library(&db, &lib, Path::new("/"), kind).await.unwrap();
            assert_eq!(summary.items_removed, 0, "empty, {kind:?}");
            std::fs::remove_dir_all(&base).unwrap();
            let summary = scan_library(&db, &lib, Path::new("/"), kind).await.unwrap();
            assert_eq!(summary.items_removed, 0, "missing, {kind:?}");
        }
    }
}
