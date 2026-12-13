//! Screen grabs: a video's frame as its Primary image when it has no other, as upstream
//! Jellyfin's "Screen Grabber" image provider makes them (see `jf_media::screen_grab` for the
//! frame).
//!
//! A grab is kept as `{data}/thumbs/{id}.jpg`. An episode's grab is its Primary image (an
//! `item_images` row, so `ImageTags.Primary` lists it) while its library uses the Screen Grabber
//! and it has no other Primary image; local artwork and the providers ranked before the Screen
//! Grabber replace it. A movie's grab is only made, not listed: its poster comes from the
//! providers, asked when it is first shown, and the grab is served when there is none.

use std::path::{Path, PathBuf};

use jf_db::{ItemImageRow, ItemQuery, ItemRow, LibraryRow};
use jf_plugin_sdk::ItemKind;
use tracing::info;

use crate::providers::{self, Builtin, SourceId};
use crate::state::AppState;

/// The config key of the grabs' version: 2 for grabs at 10 % of the runtime.
const VERSION_KEY: &str = "screen_grab_version";
const VERSION: &str = "2";

/// Where the grab of item `item_id` is kept.
pub fn grab_path(data_dir: &Path, item_id: &str) -> PathBuf {
    data_dir.join("thumbs").join(format!("{}.jpg", jf_db::normalize_id(item_id)))
}

/// Whether `image` is the item's grab rather than artwork.
pub fn is_grab(image: &ItemImageRow) -> bool {
    image.is_screen_grab()
}

/// Whether the library uses the Screen Grabber for items of `kind`.
async fn grabs_in(state: &AppState, library: &LibraryRow, kind: ItemKind) -> bool {
    providers::image_sources(state, library, kind)
        .await
        .iter()
        .any(|s| s.id == SourceId::Builtin(Builtin::ScreenGrabber))
}

/// Makes the item's grab file unless it is there. True when it is there afterwards.
async fn ensure_file(state: &AppState, item: &ItemRow) -> bool {
    let path = grab_path(&state.data_dir, &item.id);
    if path.is_file() {
        return true;
    }
    let Some(video) = item.path.as_deref().and_then(|p| state.resolve_media_file(p).ok()) else {
        return false;
    };
    video.is_file() && jf_media::extract_thumbnail_jpeg(&video, &path).await
}

/// Makes the item's grab if needed and lists it as its Primary image. False for an item that is
/// no movie or episode with a file, or when no frame could be grabbed.
pub async fn register(state: &AppState, item: &ItemRow) -> bool {
    if !matches!(item.item_type.as_str(), "Movie" | "Episode") || item.is_virtual || !ensure_file(state, item).await {
        return false;
    }
    let path = grab_path(&state.data_dir, &item.id);
    state.db.upsert_item_image(&item.id, "Primary", &path.to_string_lossy()).await.is_ok()
}

/// Makes the missing grabs of the movies and episodes of one library, or of all, and lists the
/// episodes' grabs as their Primary images where their library uses the Screen Grabber and they
/// have no other (taking the grab back where it no longer does). Returns how many it made.
pub async fn pregenerate(state: &AppState, library_id: Option<&str>) -> usize {
    let Ok(libraries) = state.db.list_libraries().await else {
        return 0;
    };
    let mut made = 0usize;
    for library in libraries.iter().filter(|l| library_id.is_none_or(|id| jf_db::normalize_id(id) == l.id)) {
        let episodes_grabbed = grabs_in(state, library, ItemKind::Episode).await;
        let Ok((items, _)) = state
            .db
            .query_items(&ItemQuery {
                library_id: Some(library.id.clone()),
                include_item_types: vec!["Movie".to_string(), "Episode".to_string()],
                limit: Some(1_000_000),
                ..Default::default()
            })
            .await
        else {
            continue;
        };
        for item in items.iter().filter(|i| i.path.is_some() && !i.is_virtual) {
            let path = grab_path(&state.data_dir, &item.id);
            let had_file = path.is_file();
            if item.item_type == "Movie" {
                if !had_file && ensure_file(state, item).await {
                    made += 1;
                }
                continue;
            }
            let primary = state.db.get_item_image(&item.id, "Primary").await.ok().flatten();
            if primary.as_ref().is_some_and(|p| !is_grab(p)) {
                continue;
            }
            if state.db.get_item_locks(&item.id).await.is_ok_and(|l| l.is_locked) {
                continue;
            }
            if !episodes_grabbed {
                if primary.is_some() {
                    let _ = state.db.delete_item_images(&item.id, Some("Primary")).await;
                }
                // Made all the same, as images fall back to it, but not listed.
                if !had_file && ensure_file(state, item).await {
                    made += 1;
                }
                continue;
            }
            if register(state, item).await && !had_file {
                made += 1;
            }
        }
    }
    if made > 0 {
        info!(made, library_id = ?library_id, "grabbed video frames for thumbnails");
    }
    made
}

/// Once: takes again the grabs made before they were taken at 10 % of the runtime (the keyframe
/// at or before 15 s, often an intro or a black frame), one at a time, each replacing its file
/// in place, so the old one is served until then. Meant to run in the background after start; a
/// restart before it ends starts it over. Returns how many it took again, or None when it had
/// run before.
pub async fn migrate(state: &AppState) -> Option<usize> {
    if state.db.get_config(VERSION_KEY).await.ok().flatten().as_deref() == Some(VERSION) {
        return None;
    }
    let mut redone = 0usize;
    if let Ok(mut entries) = tokio::fs::read_dir(state.data_dir.join("thumbs")).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Some(id) = path.file_stem().filter(|_| path.extension().is_some_and(|e| e == "jpg")) else {
                continue;
            };
            let Ok(Some(item)) = state.db.get_item_by_id(&id.to_string_lossy()).await else {
                continue;
            };
            let video = item.path.as_deref().and_then(|p| state.resolve_media_file(p).ok());
            if let Some(video) = video.filter(|v| v.is_file()) {
                if jf_media::extract_thumbnail_jpeg_in_background(&video, &path).await {
                    redone += 1;
                }
            }
        }
    }
    let _ = state.db.set_config(VERSION_KEY, VERSION).await;
    if redone > 0 {
        info!(redone, "took video thumbnails again, at 10 % of the runtime");
    }
    Some(redone)
}
