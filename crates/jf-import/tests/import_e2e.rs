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
