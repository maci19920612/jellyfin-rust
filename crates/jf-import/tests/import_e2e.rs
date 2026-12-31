//! The importer against a synthetic upstream data folder.

mod fixture;

use fixture::{build, LinkedChildrenIn};
use jf_import::run_import;

#[tokio::test]
async fn rejects_database_without_upstream_tables() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db_path = fx.from.join("data/jellyfin.db");
    std::fs::remove_file(&db_path).unwrap();
    {
        use sqlx::{ConnectOptions, Connection};
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        sqlx::raw_sql("CREATE TABLE TypedBaseItems (guid BLOB);")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
    }
    let db = jf_db::connect_in_memory().await.unwrap();
    let err = run_import(&db, &fx.options()).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("needs Jellyfin 10.11 or newer"),
        "{err:#}"
    );
    assert!(db.list_users().await.unwrap().is_empty());
    assert!(db.list_libraries().await.unwrap().is_empty());
}

#[tokio::test]
async fn rejects_missing_database() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    std::fs::remove_file(fx.from.join("data/jellyfin.db")).unwrap();
    let db = jf_db::connect_in_memory().await.unwrap();
    let err = run_import(&db, &fx.options()).await.unwrap_err();
    assert!(format!("{err:#}").contains("jellyfin.db"), "{err:#}");
}

fn s(p: &std::path::Path) -> String {
    p.to_string_lossy().to_string()
}

#[tokio::test]
async fn imports_users_with_empty_password_and_flags() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.users_created, 2);
    assert_eq!(report.users_merged, 0);

    let alice = db.get_user_by_name("alice").await.unwrap().unwrap();
    assert_eq!(alice.id, jf_import::normalize_guid(fixture::ALICE));
    assert_eq!(alice.password_hash, "");
    assert!(alice.is_admin);
    assert!(!alice.is_hidden);
    assert!(!alice.is_disabled);
    assert!(alice.enable_all_folders);
    assert_eq!(alice.last_login_date.as_deref(), Some("2024-07-01T08:00:00+00:00"));
    assert_eq!(alice.last_activity_date.as_deref(), Some("2024-07-02T09:00:00+00:00"));

    let bob = db.get_user_by_name("bob").await.unwrap().unwrap();
    assert_eq!(bob.password_hash, "");
    assert!(!bob.is_admin);
    assert!(bob.is_hidden);
    assert!(!bob.enable_all_folders);
}

#[tokio::test]
async fn merges_existing_user_by_name_without_changing_it() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let local = db.create_user("Alice", "x", false).await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.users_created, 1);
    assert_eq!(report.users_merged, 1);

    let users = db.list_users().await.unwrap();
    assert_eq!(users.len(), 2);
    let alice = db.get_user_by_id(&local.id).await.unwrap().unwrap();
    assert_eq!(alice.name, "Alice");
    assert_eq!(alice.password_hash, "x");
    assert!(!alice.is_admin);
}

#[tokio::test]
async fn creates_libraries_inside_media_dir_only() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.libraries_created, 2);

    let libs = db.list_libraries().await.unwrap();
    assert_eq!(libs.len(), 2);
    let movies = db.get_library_by_name("Movies").await.unwrap().unwrap();
    assert_eq!(movies.collection_type, "movies");
    assert_eq!(movies.paths(), vec![s(&fx.media.join("movies"))]);
    let shows = db.get_library_by_name("Shows").await.unwrap().unwrap();
    assert_eq!(shows.collection_type, "tvshows");
    assert_eq!(shows.paths(), vec![s(&fx.media.join("shows"))]);
    assert!(db.get_library_by_name("Outside").await.unwrap().is_none());
    assert_eq!(report.library_paths_skipped, vec![s(&fx.elsewhere)]);
}

#[tokio::test]
async fn reuses_library_with_same_name_and_adds_paths() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let other = fx.media.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let db = jf_db::connect_in_memory().await.unwrap();
    let existing = db.create_library("movies", "mixed", &[s(&other)]).await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.libraries_reused, 1);
    assert_eq!(report.libraries_created, 1);

    let libs = db.list_libraries().await.unwrap();
    assert_eq!(libs.len(), 2);
    let movies = db.get_library_by_id(&existing.id).await.unwrap().unwrap();
    assert_eq!(movies.collection_type, "mixed");
    assert_eq!(movies.paths(), vec![s(&other), s(&fx.media.join("movies"))]);
}

async fn item_at(db: &jf_db::Db, path: &std::path::Path) -> jf_db::ItemRow {
    db.get_item_by_path(&s(path))
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("no item at {}", path.display()))
}

#[tokio::test]
async fn imports_metadata_and_date_added() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.items_matched, 5);

    let alpha = item_at(&db, &fx.alpha_file()).await;
    assert_eq!(alpha.name, "Alpha Edited");
    assert_eq!(alpha.sort_name, jf_model::make_sort_name("Alpha Sort"));
    assert_eq!(alpha.original_title.as_deref(), Some("Alpha Original"));
    assert_eq!(alpha.overview.as_deref(), Some("Alpha overview from upstream"));
    assert_eq!(alpha.production_year, Some(2001));
    assert_eq!(alpha.premiere_date.as_deref(), Some("2001-05-06T00:00:00+00:00"));
    assert_eq!(alpha.community_rating, Some(7.5));
    assert_eq!(alpha.official_rating.as_deref(), Some("PG-13"));
    assert_eq!(alpha.genres(), vec!["Drama", "Sci-Fi"]);
    assert_eq!(alpha.studios(), vec!["Studio One"]);
    assert_eq!(alpha.date_created, "2020-01-02T03:04:05.123456700+00:00");

    let beta = item_at(&db, &fx.beta_file()).await;
    assert_eq!(beta.overview.as_deref(), Some("Beta overview from upstream"));
    let gamma = item_at(&db, &fx.gamma_dir()).await;
    assert_eq!(gamma.item_type, "Series");
    assert_eq!(gamma.overview.as_deref(), Some("Gamma series overview"));
    assert_eq!(item_at(&db, &fx.e01_file()).await.name, "Pilot");
    let e02 = item_at(&db, &fx.e02_file()).await;
    assert!(!e02.name.is_empty(), "a null upstream name keeps the scanned one");

    let ghost = s(&fx.media.join("movies/Ghost/Ghost.mkv"));
    assert!(report.unmatched[&ghost].contains("metadata"));
}

#[tokio::test]
async fn imports_cast_in_order() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    run_import(&db, &fx.options()).await.unwrap();
    let alpha = item_at(&db, &fx.alpha_file()).await;
    let people: serde_json::Value = serde_json::from_str(&alpha.people_json).unwrap();
    assert_eq!(
        people,
        serde_json::json!([
            { "Name": "Actor One", "Role": "Hero", "Type": "Actor" },
            { "Name": "Director One", "Type": "Director" }
        ])
    );
}

#[tokio::test]
async fn imports_item_and_field_locks() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    run_import(&db, &fx.options()).await.unwrap();
    let alpha = item_at(&db, &fx.alpha_file()).await;
    let locks = db.get_item_locks(&alpha.id).await.unwrap();
    assert!(locks.is_locked);
    assert!(locks.locked_fields.is_empty());
    let beta = item_at(&db, &fx.beta_file()).await;
    let locks = db.get_item_locks(&beta.id).await.unwrap();
    assert!(!locks.is_locked);
    assert_eq!(locks.locked_fields, vec!["Tags", "Name", "Overview"]);
}

#[tokio::test]
async fn copies_upstream_artwork_and_references_media_artwork() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let cache = fx.data.join("cache/images");
    std::fs::create_dir_all(&cache).unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.artwork_imported, 2);

    let alpha = item_at(&db, &fx.alpha_file()).await;
    let images = db.get_item_images(&alpha.id).await.unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].image_type, "Primary");
    let copied = fx.data.join(format!("posters/{}_primary.jpg", alpha.id));
    assert_eq!(images[0].path, s(&copied));
    assert_eq!(std::fs::read(&copied).unwrap(), b"alpha-poster");

    let beta = item_at(&db, &fx.beta_file()).await;
    let backdrop = db.get_item_image(&beta.id, "Backdrop").await.unwrap().unwrap();
    assert_eq!(backdrop.path, s(&fx.beta_art()));
    // Images outside the media folder and upstream's folders are never referenced: the
    // image endpoint serves stored paths as they are.
    assert!(db.get_item_image(&beta.id, "Logo").await.unwrap().is_none());
}

#[tokio::test]
async fn no_metadata_flag_skips_metadata_and_artwork() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let mut opts = fx.options();
    opts.no_metadata = true;
    let report = run_import(&db, &opts).await.unwrap();
    assert_eq!(report.artwork_imported, 0);
    let alpha = item_at(&db, &fx.alpha_file()).await;
    assert_eq!(alpha.name, "Alpha");
    assert_eq!(alpha.overview, None);
    assert_eq!(db.get_item_locks(&alpha.id).await.unwrap(), jf_db::ItemLocks::default());
    assert!(db.get_item_images(&alpha.id).await.unwrap().is_empty());
    assert!(report.unmatched.is_empty() || !report.unmatched.values().any(|r| r.contains("metadata")));
}

async fn watch(db: &jf_db::Db, user: &str, item: &jf_db::ItemRow) -> jf_db::UserItemDataRow {
    let user = db.get_user_by_name(user).await.unwrap().unwrap();
    db.get_user_item_data(&user.id, &item.id).await.unwrap()
}

#[tokio::test]
async fn imports_watch_state() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.watch_imported, 4);

    let alpha = item_at(&db, &fx.alpha_file()).await;
    let d = watch(&db, "alice", &alpha).await;
    assert!(d.played);
    assert_eq!(d.play_count, 2);
    assert_eq!(d.playback_position_ticks, 0);
    assert_eq!(d.last_played_date.as_deref(), Some("2024-05-01T10:00:00+00:00"));

    let e01 = item_at(&db, &fx.e01_file()).await;
    let d = watch(&db, "alice", &e01).await;
    assert!(!d.played);
    assert_eq!(d.playback_position_ticks, 6_000_000_000);

    let gamma = item_at(&db, &fx.gamma_dir()).await;
    assert!(watch(&db, "alice", &gamma).await.is_favorite);
    let beta = item_at(&db, &fx.beta_file()).await;
    assert!(watch(&db, "bob", &beta).await.is_favorite);

    let ghost = s(&fx.media.join("movies/Ghost/Ghost.mkv"));
    assert!(report.unmatched[&ghost].contains("watch state"));
}

#[tokio::test]
async fn skips_placeholder_rows() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    let alice = db.get_user_by_name("alice").await.unwrap().unwrap();
    let rows: Vec<(String,)> = sqlx::query_as("SELECT item_id FROM user_item_data WHERE user_id = ?")
        .bind(&alice.id)
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(report.unmatched.keys().all(|k| k.contains("Ghost")));
}

#[tokio::test]
async fn keeps_newer_local_watch_state() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    run_import(&db, &fx.options()).await.unwrap();

    let alpha = item_at(&db, &fx.alpha_file()).await;
    let e01 = item_at(&db, &fx.e01_file()).await;
    let mut a = watch(&db, "alice", &alpha).await;
    a.playback_position_ticks = 123;
    a.last_played_date = Some("2025-01-01T00:00:00+00:00".into());
    db.upsert_user_item_data(&a).await.unwrap();
    let mut e = watch(&db, "alice", &e01).await;
    e.playback_position_ticks = 1;
    e.last_played_date = Some("2020-01-01T00:00:00+00:00".into());
    db.upsert_user_item_data(&e).await.unwrap();

    let report = run_import(&db, &fx.options()).await.unwrap();
    assert!(report.watch_kept_local >= 1);
    assert_eq!(watch(&db, "alice", &alpha).await.playback_position_ticks, 123);
    assert_eq!(watch(&db, "alice", &e01).await.playback_position_ticks, 6_000_000_000);
}

async fn check_lists(fx: &fixture::Fixture, db: &jf_db::Db) {
    let alice = db.get_user_by_name("alice").await.unwrap().unwrap();
    let alpha = item_at(db, &fx.alpha_file()).await;
    let beta = item_at(db, &fx.beta_file()).await;
    let e02 = item_at(db, &fx.e02_file()).await;
    let pl = db.find_playlist("Road Trip", &alice.id).await.unwrap().unwrap();
    assert_eq!(pl.media_type, "Video");
    assert_eq!(pl.item_ids(), vec![e02.id.clone(), alpha.id.clone()]);
    let saga = db.find_collection_by_name("Saga").await.unwrap().unwrap();
    assert_eq!(saga.item_ids(), vec![alpha.id, beta.id]);
}

#[tokio::test]
async fn imports_playlists_and_collections_from_data_json() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    check_lists(&fx, &db).await;
    assert_eq!(report.playlists_created, 1);
    assert_eq!(report.collections_created, 1);
    assert_eq!(report.playlists_skipped_no_owner, 1);
    assert_eq!(report.list_members_dropped, 1);
    let ghost = s(&fx.media.join("movies/Ghost/Ghost.mkv"));
    assert!(report.unmatched[&ghost].contains("playlist"));
}

#[tokio::test]
async fn imports_playlists_from_linked_children_table() {
    let fx = build(LinkedChildrenIn::Table).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    check_lists(&fx, &db).await;
    assert_eq!(report.list_members_dropped, 1);
}

#[tokio::test]
async fn applies_library_access_and_parental_limit() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.folders_dropped, 1);
    let movies = db.get_library_by_name("Movies").await.unwrap().unwrap();
    let bob = db.get_user_by_name("bob").await.unwrap().unwrap();
    assert!(!bob.enable_all_folders);
    assert_eq!(bob.enabled_folder_ids(), vec![movies.id]);
    assert_eq!(bob.max_parental_rating, Some(13));
    let alice = db.get_user_by_name("alice").await.unwrap().unwrap();
    assert!(alice.enable_all_folders);
    assert_eq!(alice.max_parental_rating, None);
}

#[tokio::test]
async fn completes_wizard_when_admin_imported() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    assert!(!db.is_startup_wizard_completed().await.unwrap());
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert!(report.wizard_completed);
    assert!(db.is_startup_wizard_completed().await.unwrap());
}

#[tokio::test]
async fn leaves_wizard_alone_without_imported_admin() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    db.create_user("ALICE", "x", false).await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert!(!report.wizard_completed);
    assert!(!db.is_startup_wizard_completed().await.unwrap());
}

#[tokio::test]
async fn writes_report_with_unmatched_paths() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    let file = report.report_file.clone().expect("report file");
    assert_eq!(file.parent().unwrap(), fx.data);
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with("import-jellyfin-") && name.ends_with(".txt"), "{name}");
    let text = std::fs::read_to_string(&file).unwrap();
    let ghost = s(&fx.media.join("movies/Ghost/Ghost.mkv"));
    let line = text.lines().find(|l| l.contains(&ghost)).expect("ghost listed");
    assert!(line.contains("watch state") && line.contains("playlist"), "{line}");
    assert!(report.summary().contains("Users: 2 created"), "{}", report.summary());
}

async fn count(db: &jf_db::Db, table: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) FROM {table}"))
        .fetch_one(db.pool())
        .await
        .unwrap();
    n
}

#[tokio::test]
async fn second_run_duplicates_nothing() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    run_import(&db, &fx.options()).await.unwrap();
    let before = (
        count(&db, "users").await,
        count(&db, "libraries").await,
        count(&db, "items").await,
        count(&db, "playlists").await,
        count(&db, "collections").await,
    );
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.users_created, 0);
    assert_eq!(report.users_merged, 2);
    assert_eq!(report.libraries_created, 0);
    assert_eq!(report.playlists_updated, 1);
    assert_eq!(report.collections_updated, 1);
    let after = (
        count(&db, "users").await,
        count(&db, "libraries").await,
        count(&db, "items").await,
        count(&db, "playlists").await,
        count(&db, "collections").await,
    );
    assert_eq!(before, after);
    check_lists(&fx, &db).await;
}

#[tokio::test]
async fn rescan_after_import_keeps_imported_metadata() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    run_import(&db, &fx.options()).await.unwrap();
    for lib in db.list_libraries().await.unwrap() {
        jf_library::scan_library(&db, &lib, &fx.options().media_dir, jf_library::ScanKind::Manual).await.unwrap();
    }
    let alpha = item_at(&db, &fx.alpha_file()).await;
    assert_eq!(alpha.name, "Alpha Edited");
    assert_eq!(alpha.overview.as_deref(), Some("Alpha overview from upstream"));
    assert_eq!(alpha.genres(), vec!["Drama", "Sci-Fi"]);
    assert_eq!(alpha.date_created, "2020-01-02T03:04:05.123456700+00:00");
    let beta = item_at(&db, &fx.beta_file()).await;
    assert_eq!(beta.overview.as_deref(), Some("Beta overview from upstream"));
    assert_eq!(item_at(&db, &fx.e01_file()).await.name, "Pilot");
    let alpha_images = db.get_item_images(&alpha.id).await.unwrap();
    assert_eq!(alpha_images.len(), 1);
}

#[tokio::test]
async fn dry_run_writes_nothing() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let mut opts = fx.options();
    opts.dry_run = true;
    let report = run_import(&db, &opts).await.unwrap();
    assert!(report.dry_run);
    assert_eq!(report.users_created, 2);
    assert_eq!(report.libraries_created, 2);
    assert_eq!(report.paths_found_on_disk, 5);
    assert_eq!(report.paths_missing_on_disk, 1);
    assert!(report.report_file.is_none());
    assert!(report.summary().starts_with("Dry run"));
    assert_eq!(count(&db, "users").await, 0);
    assert_eq!(count(&db, "libraries").await, 0);
    assert_eq!(count(&db, "items").await, 0);
    assert!(!db.is_startup_wizard_completed().await.unwrap());
    assert_eq!(std::fs::read_dir(&fx.data).unwrap().count(), 0);
}

#[tokio::test]
async fn summary_warns_about_administrators_without_password() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.admins_without_password, vec!["alice"]);
    let summary = report.summary();
    let line = summary
        .lines()
        .find(|l| l.contains("alice"))
        .unwrap_or_else(|| panic!("no warning in:\n{summary}"));
    assert!(line.contains("no password"), "{line}");
    assert!(summary.contains("127.0.0.1"), "{summary}");

    // An existing administrator with the same name keeps its password: no warning.
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    db.create_user("alice", "x", true).await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert!(report.admins_without_password.is_empty());
    assert!(!report.summary().contains("no password"));
}

#[cfg(unix)]
#[tokio::test]
async fn opens_wal_database_in_read_only_folder() {
    use std::os::unix::fs::PermissionsExt;
    let fx = build(LinkedChildrenIn::DataJson).await;
    let data_dir = fx.from.join("data");
    {
        use sqlx::{ConnectOptions, Connection};
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(data_dir.join("jellyfin.db"))
            .connect()
            .await
            .unwrap();
        sqlx::query("PRAGMA journal_mode=WAL").execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    }
    assert!(!data_dir.join("jellyfin.db-wal").exists());
    std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let db = jf_db::connect_in_memory().await.unwrap();
    let result = run_import(&db, &fx.options()).await;
    std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let report = result.unwrap();
    assert_eq!(report.users_created, 2);
    assert!(!data_dir.join("jellyfin.db-shm").exists());
}

#[tokio::test]
async fn imports_media_segments_of_matched_items() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.segments_imported, 3);
    assert_eq!(report.segments_skipped, 3, "Ghost's, the unknown type and the empty span");

    let e01 = item_at(&db, &fx.e01_file()).await;
    let rows = db.list_media_segment_rows(&e01.id).await.unwrap();
    let got: Vec<(&str, i64, i64, &str)> = rows
        .iter()
        .map(|r| (r.segment.segment_type.as_str(), r.segment.start_ticks, r.segment.end_ticks, r.provider_id.as_str()))
        .collect();
    let provider = format!("import:{}", fixture::SEGMENTS_PLUGIN);
    assert_eq!(
        got,
        [("Intro", 200_000_000, 500_000_000, provider.as_str()), ("Outro", 15_000_000_000, 17_000_000_000, provider.as_str())]
    );
    assert_eq!(rows[0].segment.id, jf_import::normalize_guid(fixture::E01_INTRO), "upstream's id");
    let alpha = item_at(&db, &fx.alpha_file()).await;
    assert_eq!(db.list_media_segment_rows(&alpha.id).await.unwrap()[0].segment.segment_type, "Recap");
    let ghost = s(&fx.media.join("movies/Ghost/Ghost.mkv"));
    assert!(report.unmatched[&ghost].contains("media segments"));
    assert!(report.summary().contains("Media segments: 3 imported"), "{}", report.summary());

    // Importing again replaces them instead of adding copies.
    run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(db.list_media_segment_rows(&e01.id).await.unwrap().len(), 2);

    // A segment upstream no longer has (here E01's Intro) goes at the next import.
    {
        use sqlx::{ConnectOptions, Connection};
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(fx.from.join("data/jellyfin.db"))
            .connect()
            .await
            .unwrap();
        sqlx::query("DELETE FROM MediaSegments WHERE Type = 5").execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    }
    run_import(&db, &fx.options()).await.unwrap();
    let rows = db.list_media_segment_rows(&e01.id).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.segment.segment_type.as_str()).collect::<Vec<_>>(), ["Outro"]);
}

#[tokio::test]
async fn imports_from_upstream_without_media_segments() {
    let fx = build(LinkedChildrenIn::DataJson).await;
    {
        use sqlx::{ConnectOptions, Connection};
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(fx.from.join("data/jellyfin.db"))
            .connect()
            .await
            .unwrap();
        sqlx::raw_sql("DROP TABLE MediaSegments;").execute(&mut conn).await.unwrap();
        conn.close().await.unwrap();
    }
    let db = jf_db::connect_in_memory().await.unwrap();
    let report = run_import(&db, &fx.options()).await.unwrap();
    assert_eq!(report.segments_imported, 0);
    assert_eq!(report.items_matched, 5);
}
