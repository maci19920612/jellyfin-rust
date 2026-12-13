//! `DELETE /Items/{id}` deletes the item's files, then its rows.

mod common;

use std::path::{Path, PathBuf};

use common::{mk_item_row, TestHarness};
use http::{Method, StatusCode};
use serde_json::{json, Value};

struct Env {
    h: TestHarness,
    token: String,
    /// The media folder, canonical.
    media: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.media);
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jf-delmedia-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(d).unwrap()
}

async fn env(name: &str) -> Env {
    let media = temp_dir(name);
    let h = TestHarness::new_with_media(name, media.clone()).await;
    let (token, _) = h.complete_setup_and_login().await;
    Env { h, token, media }
}

fn touch(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"x").unwrap();
}

fn s(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

impl Env {
    async fn library(&self, name: &str, kind: &str, folder: &str) -> String {
        let dir = self.media.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        self.h
            .state
            .db
            .create_library(name, kind, &[s(&dir)])
            .await
            .unwrap()
            .id
    }

    async fn item(
        &self,
        id: &str,
        lib: &str,
        kind: &str,
        path: Option<&Path>,
        parent: Option<&str>,
    ) {
        let mut row = mk_item_row(id, lib, kind, id);
        row.path = path.map(s);
        row.parent_id = parent.map(str::to_string);
        self.h.state.db.upsert_item(&row).await.unwrap();
    }

    async fn delete(&self, id: &str) -> (StatusCode, Value) {
        self.h
            .json_req(Method::DELETE, &format!("/Items/{id}"), Some(&self.token), None)
            .await
    }

    /// `DELETE /Items/{id}?keepFiles=true`: out of the library, files kept.
    async fn remove_keeping_files(&self, id: &str) -> (StatusCode, Value) {
        self.h
            .json_req(Method::DELETE, &format!("/Items/{id}?keepFiles=true"), Some(&self.token), None)
            .await
    }

    async fn exists(&self, id: &str) -> bool {
        self.h.state.db.get_item_by_id(id).await.unwrap().is_some()
    }
}

#[tokio::test]
async fn deletes_movie_and_its_folder() {
    let e = env("movie").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let folder = e.media.join("movies/Alpha (2001)");
    let file = folder.join("Alpha (2001).mkv");
    for f in [&file, &folder.join("Alpha (2001).nfo"), &folder.join("poster.jpg"), &folder.join("Extras/Making of.mkv")] {
        touch(f);
    }
    e.item("m1", &lib, "Movie", Some(&file), None).await;

    let (st, body) = e.delete("m1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!folder.exists());
    assert!(e.media.join("movies").is_dir());
    assert!(!e.exists("m1").await);
}

#[tokio::test]
async fn movie_in_library_root_keeps_root_and_other_files() {
    let e = env("rootmovie").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let root = e.media.join("movies");
    let file = root.join("Root Movie.mkv");
    for f in ["Root Movie.mkv", "Root Movie.nfo", "notes.txt", "Other Movie.mkv"] {
        touch(&root.join(f));
    }
    e.item("m1", &lib, "Movie", Some(&file), None).await;

    let (st, body) = e.delete("m1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!file.exists());
    assert!(!root.join("Root Movie.nfo").exists());
    assert!(root.join("notes.txt").exists());
    assert!(root.join("Other Movie.mkv").exists());
}

#[tokio::test]
async fn keeps_folder_with_other_movie() {
    let e = env("shared").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let folder = e.media.join("movies/Shared");
    touch(&folder.join("One.mkv"));
    touch(&folder.join("Two.mkv"));
    e.item("m1", &lib, "Movie", Some(&folder.join("One.mkv")), None).await;

    let (st, _) = e.delete("m1").await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!folder.join("One.mkv").exists());
    assert!(folder.join("Two.mkv").exists());
}

/// A series `Gamma` with seasons 1 and 2 (two episodes each) and a second series `Delta`.
async fn shows(e: &Env) -> PathBuf {
    let lib = e.library("Shows", "tvshows", "shows").await;
    let gamma = e.media.join("shows/Gamma");
    touch(&gamma.join("tvshow.nfo"));
    e.item("gamma", &lib, "Series", Some(&gamma), None).await;
    for season in [1, 2] {
        let sid = format!("gammas{season}");
        e.item(&sid, &lib, "Season", None, Some("gamma")).await;
        for ep in [1, 10] {
            let file = gamma.join(format!("Season 0{season}/Gamma S0{season}E{ep:02}.mkv"));
            touch(&file);
            touch(&file.with_extension("srt"));
            e.item(&format!("gammas{season}e{ep}"), &lib, "Episode", Some(&file), Some(&sid))
                .await;
        }
    }
    let delta = e.media.join("shows/Delta");
    touch(&delta.join("Delta S01E01.mkv"));
    e.item("delta", &lib, "Series", Some(&delta), None).await;
    e.item("deltae1", &lib, "Episode", Some(&delta.join("Delta S01E01.mkv")), Some("delta"))
        .await;
    gamma
}

#[tokio::test]
async fn deletes_episode_with_sidecars_only() {
    let e = env("episode").await;
    let gamma = shows(&e).await;
    let (st, body) = e.delete("gammas1e1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!gamma.join("Season 01/Gamma S01E01.mkv").exists());
    assert!(!gamma.join("Season 01/Gamma S01E01.srt").exists());
    assert!(gamma.join("Season 01/Gamma S01E10.mkv").exists());
    assert!(gamma.join("Season 01/Gamma S01E10.srt").exists());
    assert!(!e.exists("gammas1e1").await);
    assert!(e.exists("gammas1e10").await);
    assert!(e.exists("gammas1").await);
}

#[tokio::test]
async fn deletes_season_episodes_and_season_folder() {
    let e = env("season").await;
    let gamma = shows(&e).await;
    let (st, body) = e.delete("gammas1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!gamma.join("Season 01").exists());
    assert!(gamma.join("Season 02/Gamma S02E01.mkv").exists());
    assert!(gamma.join("tvshow.nfo").exists());
    for id in ["gammas1", "gammas1e1", "gammas1e10"] {
        assert!(!e.exists(id).await, "{id}");
    }
    assert!(e.exists("gamma").await);
    assert!(e.exists("gammas2e1").await);
}

#[tokio::test]
async fn deletes_series_folder_and_rows() {
    let e = env("series").await;
    let gamma = shows(&e).await;
    let (st, body) = e.delete("gamma").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!gamma.exists());
    assert!(e.media.join("shows/Delta/Delta S01E01.mkv").exists());
    for id in ["gamma", "gammas1", "gammas2", "gammas1e1", "gammas2e10"] {
        assert!(!e.exists(id).await, "{id}");
    }
    assert!(e.exists("delta").await);
    assert!(e.exists("deltae1").await);
}

#[tokio::test]
async fn keep_files_removes_the_rows_and_leaves_every_file() {
    let e = env("keep_series").await;
    let gamma = shows(&e).await;
    // Trickplay sheets saved next to an episode are left too; only their row goes.
    let sheets = gamma.join("Season 01/Gamma S01E01.trickplay");
    touch(&sheets.join("320 - 10x10/0.jpg"));
    let row = jf_db::TrickplayInfoRow {
        item_id: "gammas1e1".into(),
        width: 320,
        height: 180,
        tile_width: 10,
        tile_height: 10,
        thumbnail_count: 1,
        interval_ms: 10_000,
        bandwidth: 1,
        video_width: 1920,
        source_size: 1,
        source_mtime: 1,
        media_dir: Some(s(&sheets)),
        created_at: "2026-12-13T00:00:00Z".into(),
    };
    e.h.state.db.upsert_trickplay_info(&row).await.unwrap();

    let (st, body) = e.remove_keeping_files("gamma").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    for id in ["gamma", "gammas1", "gammas2", "gammas1e1", "gammas2e10"] {
        assert!(!e.exists(id).await, "{id}");
    }
    assert!(e.exists("delta").await);
    for file in [
        "tvshow.nfo",
        "Season 01/Gamma S01E01.mkv",
        "Season 01/Gamma S01E01.srt",
        "Season 02/Gamma S02E10.mkv",
        "Season 01/Gamma S01E01.trickplay/320 - 10x10/0.jpg",
    ] {
        assert!(gamma.join(file).exists(), "{file}");
    }
    assert!(e.h.state.db.get_trickplay_infos("gammas1e1").await.unwrap().is_empty());
}

#[tokio::test]
async fn keep_files_removes_an_item_whose_file_is_outside_the_media_folder() {
    let e = env("keep_outside").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let outside = temp_dir("keep-outside-target");
    let file = outside.join("Elsewhere.mkv");
    touch(&file);
    e.item("m1", &lib, "Movie", Some(&file), None).await;
    let (st, body) = e.remove_keeping_files("m1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!e.exists("m1").await);
    assert!(file.exists());
    let _ = std::fs::remove_dir_all(&outside);
}

#[tokio::test]
async fn deletes_album_tracks_and_folder() {
    let e = env("album").await;
    let lib = e.library("Music", "music", "music").await;
    let album = e.media.join("music/Artist/Album");
    touch(&album.join("cover.jpg"));
    touch(&album.join("01 Song.flac"));
    touch(&e.media.join("music/Artist/Other/01 Other.flac"));
    e.item("artist", &lib, "MusicArtist", None, None).await;
    e.item("album", &lib, "MusicAlbum", None, Some("artist")).await;
    e.item("track", &lib, "Audio", Some(&album.join("01 Song.flac")), Some("album")).await;

    let (st, body) = e.delete("album").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!album.exists());
    assert!(e.media.join("music/Artist/Other/01 Other.flac").exists());
    assert!(!e.exists("album").await);
    assert!(!e.exists("track").await);
    assert!(e.exists("artist").await);
}

#[tokio::test]
async fn missing_file_still_deletes_row() {
    let e = env("missing").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let file = e.media.join("movies/Ghost/Ghost.mkv");
    e.item("m1", &lib, "Movie", Some(&file), None).await;
    let (st, body) = e.delete("m1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(!e.exists("m1").await);
}

#[tokio::test]
async fn path_outside_media_folder_is_refused() {
    let e = env("outside").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let outside = temp_dir("outside-target");
    let file = outside.join("Elsewhere.mkv");
    touch(&file);
    e.item("m1", &lib, "Movie", Some(&file), None).await;
    let (st, body) = e.delete("m1").await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(body["error"].as_str().unwrap().contains("outside the media folder"), "{body}");
    assert!(file.exists());
    assert!(e.exists("m1").await);
    let _ = std::fs::remove_dir_all(&outside);
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_outside_media_removes_only_link() {
    let e = env("symlink").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let outside = temp_dir("link-target");
    let target = outside.join("target.mkv");
    touch(&target);
    let link = e.media.join("movies/Linked/Linked.mkv");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    e.item("m1", &lib, "Movie", Some(&link), None).await;

    let (st, body) = e.delete("m1").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    assert!(std::fs::symlink_metadata(&link).is_err());
    assert!(target.exists());
    let _ = std::fs::remove_dir_all(&outside);
}

#[cfg(unix)]
#[tokio::test]
async fn read_only_folder_returns_500_and_keeps_rows() {
    use std::os::unix::fs::PermissionsExt;
    let e = env("readonly").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let folder = e.media.join("movies/Locked");
    let file = folder.join("Locked.mkv");
    touch(&file);
    e.item("m1", &lib, "Movie", Some(&file), None).await;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root ignores folder permissions; nothing to check then.
    let probe = folder.join(".probe");
    if std::fs::write(&probe, b"").is_ok() {
        let _ = std::fs::remove_file(&probe);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let (st, body) = e.delete("m1").await;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let msg = body["error"].as_str().unwrap();
    assert!(msg.contains("m1") && msg.contains("writable"), "{msg}");
    assert!(file.exists());
    assert!(e.exists("m1").await);
}

/// Creates the non-admin user `bob` and returns his access token.
async fn bob_token(e: &Env) -> String {
    let (st, _) = e
        .h
        .json_req(
            Method::POST,
            "/Users/New",
            Some(&e.token),
            Some(json!({ "Name": "bob", "Password": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, auth) = e
        .h
        .json_req(
            Method::POST,
            "/Users/AuthenticateByName",
            None,
            Some(json!({ "Username": "bob", "Pw": "good-pw" })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    auth["AccessToken"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn non_admin_gets_403() {
    let e = env("nonadmin").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let file = e.media.join("movies/A/A.mkv");
    touch(&file);
    e.item("m1", &lib, "Movie", Some(&file), None).await;
    let bob = bob_token(&e).await;
    let (st, _) = e.h.json_req(Method::DELETE, "/Items/m1", Some(&bob), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = e.h.json_req(Method::DELETE, "/Items/m1?keepFiles=true", Some(&bob), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(file.exists());
    assert!(e.exists("m1").await);
}

#[tokio::test]
async fn unknown_item_gets_404() {
    let e = env("unknown").await;
    let (st, _) = e.delete("ffffffffffffffffffffffffffffffff").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn can_delete_for_admins_only() {
    let e = env("candelete").await;
    let lib = e.library("Movies", "movies", "movies").await;
    let file = e.media.join("movies/A/A.mkv");
    touch(&file);
    e.item("m1", &lib, "Movie", Some(&file), None).await;

    let (st, item) = e.h.json_req(Method::GET, "/Items/m1", Some(&e.token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(item["CanDelete"], json!(true));
    let (_, list) = e
        .h
        .json_req(Method::GET, &format!("/Items?ParentId={lib}&Recursive=true"), Some(&e.token), None)
        .await;
    assert_eq!(list["Items"][0]["CanDelete"], json!(true), "{list}");
    let (_, view) = e.h.json_req(Method::GET, &format!("/Items/{lib}"), Some(&e.token), None).await;
    assert_eq!(view["CanDelete"], json!(false), "{view}");

    let bob = bob_token(&e).await;
    let (st, item) = e.h.json_req(Method::GET, "/Items/m1", Some(&bob), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(item["CanDelete"], json!(false));
}
