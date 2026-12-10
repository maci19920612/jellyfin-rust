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
