//! Deleting an item's files from disk, for `DELETE /Items/{id}`.

use std::path::{Path, PathBuf};

use jf_naming::{is_audio_file, is_extra_or_sample_path, is_video_file};
use walkdir::WalkDir;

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
