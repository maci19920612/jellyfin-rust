//! Deleting an item's files from disk, for `DELETE /Items/{id}`, or only its rows, with
//! `keepFiles=true`.

use std::path::{Path, PathBuf};

use jf_db::ItemRow;
use jf_naming::{is_audio_file, is_extra_or_sample_path, is_video_file};
use walkdir::WalkDir;

use crate::error::ApiError;
use crate::routes::metadata::clear_cached_visuals;
use crate::state::AppState;

/// Items that group others and have no file of their own.
const CONTAINERS: [&str; 4] = ["Series", "Season", "MusicAlbum", "MusicArtist"];

fn is_container(row: &ItemRow) -> bool {
    CONTAINERS.contains(&row.item_type.as_str())
}

/// Deletes `item`'s files from disk, then the rows of the item and everything under it.
///
/// Every file is checked to be inside the media folder before anything is deleted. Each
/// movie, episode or track loses its file first, then its row, then its sidecars, so the
/// database never lists an item whose file is gone. Afterwards the folders the item owned
/// are removed when [`folder_removable`] allows it.
pub async fn delete_item_media(state: &AppState, item: &ItemRow) -> Result<(), ApiError> {
    let media_root =
        std::fs::canonicalize(&state.media_dir).unwrap_or_else(|_| state.media_dir.clone());
    let library_roots: Vec<PathBuf> = state
        .db
        .list_libraries()
        .await?
        .iter()
        .flat_map(|l| l.paths())
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();

    let descendants = if is_container(item) {
        state.db.item_descendants(&item.id).await?
    } else {
        Vec::new()
    };
    let leaves: Vec<&ItemRow> = std::iter::once(item)
        .chain(descendants.iter())
        .filter(|r| !is_container(r) && r.path.is_some())
        .collect();
    let own_folder = (item.item_type == "Series")
        .then(|| item.path.as_deref().map(PathBuf::from))
        .flatten();

    for path in leaves
        .iter()
        .filter_map(|l| l.path.as_deref())
        .map(Path::new)
        .chain(own_folder.as_deref())
    {
        if entry_location(path).is_some_and(|loc| !loc.starts_with(&media_root)) {
            return Err(ApiError::Refused(format!(
                "{} is outside the media folder; nothing was deleted",
                path.display()
            )));
        }
    }

    let folders = candidate_folders(state, item, &leaves).await?;

    for leaf in &leaves {
        let Some(file) = leaf.path.as_deref().map(Path::new) else {
            continue;
        };
        let sidecars = sidecar_files(file);
        remove_file(file, item)?;
        state.db.delete_item(&leaf.id).await?;
        clear_cached_visuals(state, &leaf.id, None).await;
        for sidecar in sidecars {
            remove_file(&sidecar, item)?;
        }
        crate::trickplay::remove_item(state, &leaf.id).await;
        // Images made from the video: one that cannot be deleted stops nothing else.
        if let Some(folder) = trickplay_folder(file)
            && let Err(e) = std::fs::remove_dir_all(&folder).or_else(not_found_ok)
        {
            tracing::warn!(folder = %folder.display(), error = %e, "could not delete a trickplay folder");
        }
    }

    for folder in folders {
        if folder_removable(&folder, &media_root, &library_roots) {
            std::fs::remove_dir_all(&folder).or_else(not_found_ok).map_err(|e| storage(&folder, item, &e))?;
        }
    }

    for row in descendants.iter().chain(std::iter::once(item)) {
        if state.db.delete_item(&row.id).await? {
            clear_cached_visuals(state, &row.id, None).await;
        }
    }
    tracing::info!(item = %item.name, kind = %item.item_type, files = leaves.len(), "deleted item and its files");
    Ok(())
}

/// Takes `item` and everything under it out of the library and leaves every file on disk,
/// trickplay images saved next to the media included. Only the server's own data for them goes
/// (their rows, cached images, sheets in the data folder). A library scan adds the files back
/// while they are in a library folder.
pub async fn remove_item_keeping_files(state: &AppState, item: &ItemRow) -> Result<(), ApiError> {
    let descendants = if is_container(item) {
        state.db.item_descendants(&item.id).await?
    } else {
        Vec::new()
    };
    for row in descendants.iter().chain(std::iter::once(item)) {
        crate::trickplay::forget_item(state, &row.id).await;
        if state.db.delete_item(&row.id).await? {
            clear_cached_visuals(state, &row.id, None).await;
        }
    }
    tracing::info!(item = %item.name, kind = %item.item_type, "removed item from the library, its files kept");
    Ok(())
}

/// The folders `item` owns, deepest first: a movie's folder, a season's episode folders
/// (not the series folder), a series' episode folders and its own folder, an album's track
/// folders, an artist's track folders and the folders above them.
async fn candidate_folders(
    state: &AppState,
    item: &ItemRow,
    leaves: &[&ItemRow],
) -> Result<Vec<PathBuf>, ApiError> {
    let parents: Vec<PathBuf> = leaves
        .iter()
        .filter_map(|l| l.path.as_deref())
        .filter_map(|p| Path::new(p).parent().map(Path::to_path_buf))
        .collect();
    let mut folders: Vec<PathBuf> = match item.item_type.as_str() {
        "Movie" => parents,
        "Season" => {
            let series_id = item.series_id.as_deref().or(item.parent_id.as_deref());
            let series_dir = match series_id {
                Some(id) => state.db.get_item_by_id(id).await?.and_then(|s| s.path),
                None => None,
            };
            let series_dir = series_dir.map(|d| canonical_or(Path::new(&d)));
            parents
                .into_iter()
                .filter(|p| Some(canonical_or(p)) != series_dir)
                .collect()
        }
        "Series" => parents.into_iter().chain(item.path.as_deref().map(PathBuf::from)).collect(),
        "MusicAlbum" => parents,
        "MusicArtist" => {
            let above: Vec<PathBuf> = parents.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
            parents.into_iter().chain(above).collect()
        }
        _ => Vec::new(),
    };
    folders.sort_by_key(|f| std::cmp::Reverse(f.components().count()));
    folders.dedup();
    Ok(folders)
}

fn canonical_or(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Where the directory entry `path` really is: its canonical folder plus its own name, so a
/// symlink stays the link rather than its target. `None` when its folder does not exist.
fn entry_location(path: &Path) -> Option<PathBuf> {
    let folder = std::fs::canonicalize(path.parent()?).ok()?;
    Some(folder.join(path.file_name()?))
}

fn not_found_ok(e: std::io::Error) -> std::io::Result<()> {
    if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }
}

fn remove_file(path: &Path, item: &ItemRow) -> Result<(), ApiError> {
    std::fs::remove_file(path)
        .or_else(not_found_ok)
        .map_err(|e| storage(path, item, &e))
}

fn storage(path: &Path, item: &ItemRow, e: &std::io::Error) -> ApiError {
    ApiError::Storage(format!(
        "Could not delete {} of \"{}\": {e}. The media folder must be writable for deleting items.",
        path.display(),
        item.name
    ))
}

/// Files next to `media_file` that belong to it: named `<stem>.<anything>` or
/// `<stem>-<anything>` (subtitles, NFO, artwork), and not video or audio files themselves.
pub fn sidecar_files(media_file: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (
        media_file.parent(),
        media_file.file_stem().and_then(|s| s.to_str()),
    ) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.as_path() != media_file)
        .filter(|p| {
            std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir())
                && !is_video_file(p)
                && !is_audio_file(p)
                && p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                    name.strip_prefix(stem)
                        .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('-'))
                })
        })
        .collect();
    found.sort();
    found
}

/// The `<stem>.trickplay` folder of trickplay images next to `media_file`, as the server or
/// upstream Jellyfin saves them with "Save trickplay images next to media", if there is one (a
/// folder, not a link) and no other video of that name (`Movie.mkv`, `Movie.mp4`) is there to own
/// it.
pub fn trickplay_folder(media_file: &Path) -> Option<PathBuf> {
    let stem = media_file.file_stem()?;
    let dir = media_file.parent()?;
    let folder = dir.join(format!("{}.trickplay", stem.to_string_lossy()));
    if !std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let twin = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).any(|p| {
        p != media_file && p.file_stem() == Some(stem) && is_video_file(&p)
    });
    (!twin).then_some(folder)
}

/// Whether `folder` may be removed after an item's files are gone: it is inside the media
/// folder, it is not a library folder or a folder above one, it is a real folder (not a
/// link), and no video or audio file other than extras and samples is left in it.
/// `media_root` and `library_roots` are canonical.
pub fn folder_removable(folder: &Path, media_root: &Path, library_roots: &[PathBuf]) -> bool {
    if !std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let Ok(canon) = std::fs::canonicalize(folder) else {
        return false;
    };
    if canon == media_root || !canon.starts_with(media_root) {
        return false;
    }
    if library_roots.iter().any(|root| root.starts_with(&canon)) {
        return false;
    }
    !holds_media(&canon)
}

/// Whether a video or audio file other than an extra or sample is anywhere under `folder`.
fn holds_media(folder: &Path) -> bool {
    WalkDir::new(folder)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .any(|e| {
            let p = e.path();
            (is_video_file(p) || is_audio_file(p)) && !is_extra_or_sample_path(folder, p)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jf-del-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    fn names(files: Vec<PathBuf>) -> Vec<String> {
        let mut n: Vec<String> = files
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        n.sort();
        n
    }

    #[test]
    fn sidecars_match_stem_with_dot_or_dash() {
        let d = temp("side");
        for f in ["A.mkv", "A.nfo", "A.en.srt", "A-poster.jpg", "A 2.srt", "AB.nfo", "A-part2.mkv", "a.nfo"] {
            touch(&d.join(f));
        }
        std::fs::create_dir_all(d.join("A.trickplay")).unwrap();
        assert_eq!(
            names(sidecar_files(&d.join("A.mkv"))),
            vec!["A-poster.jpg", "A.en.srt", "A.nfo"]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_trickplay_folder_is_a_real_folder_named_after_the_file() {
        let d = temp("tp");
        touch(&d.join("A.mkv"));
        assert_eq!(trickplay_folder(&d.join("A.mkv")), None);
        std::fs::create_dir_all(d.join("A.trickplay/320 - 10x10")).unwrap();
        std::fs::create_dir_all(d.join("AB.trickplay")).unwrap();
        assert_eq!(trickplay_folder(&d.join("A.mkv")), Some(d.join("A.trickplay")));
        #[cfg(unix)]
        {
            touch(&d.join("B.mkv"));
            std::os::unix::fs::symlink(d.join("A.trickplay"), d.join("B.trickplay")).unwrap();
            assert_eq!(trickplay_folder(&d.join("B.mkv")), None);
        }
        // Another video of that name may own it.
        touch(&d.join("A.mp4"));
        assert_eq!(trickplay_folder(&d.join("A.mkv")), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sidecars_of_episode_1_skip_episode_10() {
        let d = temp("ep");
        for f in ["Episode 1.mkv", "Episode 1.srt", "Episode 10.mkv", "Episode 10.srt", "Episode 10-thumb.jpg"] {
            touch(&d.join(f));
        }
        assert_eq!(names(sidecar_files(&d.join("Episode 1.mkv"))), vec!["Episode 1.srt"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn folder_guard_refuses_library_root_and_above() {
        let media = temp("roots");
        let lib = media.join("movies");
        let movie = lib.join("Alpha");
        std::fs::create_dir_all(&movie).unwrap();
        let roots = vec![lib.clone()];
        assert!(!folder_removable(&lib, &media, &roots));
        assert!(!folder_removable(&media, &media, &roots));
        assert!(folder_removable(&movie, &media, &roots));
        let _ = std::fs::remove_dir_all(&media);
    }

    #[test]
    fn folder_guard_refuses_folder_with_other_media() {
        let media = temp("other");
        let folder = media.join("movies/Mixed");
        touch(&folder.join("Other.mkv"));
        touch(&folder.join("poster.jpg"));
        assert!(!folder_removable(&folder, &media, &[media.join("movies")]));
        let music = media.join("movies/Tracks");
        touch(&music.join("song.flac"));
        assert!(!folder_removable(&music, &media, &[media.join("movies")]));
        let _ = std::fs::remove_dir_all(&media);
    }

    #[test]
    fn folder_guard_ignores_extras() {
        let media = temp("extras");
        let folder = media.join("movies/Alpha");
        touch(&folder.join("Extras/Making of.mkv"));
        touch(&folder.join("Alpha-trailer/../trailers/t.mp4"));
        touch(&folder.join("fanart.jpg"));
        assert!(folder_removable(&folder, &media, &[media.join("movies")]));
        let _ = std::fs::remove_dir_all(&media);
    }

    #[test]
    fn folder_guard_refuses_outside_media_root() {
        let media = temp("inside");
        let outside = temp("outside");
        assert!(!folder_removable(&outside, &media, &[]));
        assert!(!folder_removable(&media.join("missing"), &media, &[]));
        let _ = std::fs::remove_dir_all(&media);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn folder_guard_refuses_symlinked_folder() {
        let media = temp("link");
        let real = media.join("movies/Real");
        std::fs::create_dir_all(&real).unwrap();
        let link = media.join("movies/Link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(!folder_removable(&link, &media, &[media.join("movies")]));
        let _ = std::fs::remove_dir_all(&media);
    }
}
