pub mod models;
pub mod repo;
pub mod repo_extended;
pub mod repo_people;
pub mod repo_segments;
pub mod repo_tasks;
pub mod repo_trickplay;

use std::path::Path;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{ConnectOptions, SqlitePool};

pub use jf_model::{new_id, normalize_id, ChapterInfo, MediaSegmentDto, MediaStreamInfo};
pub use models::*;
pub use repo::Db;
pub use repo_segments::MediaSegmentRow;
pub use repo_tasks::ScheduledTaskRunRow;
pub use repo_trickplay::TrickplayInfoRow;

pub async fn connect(db_path: &Path) -> Result<Db, sqlx::Error> {
    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .statement_cache_capacity(64)
        .pragma("cache_size", "-2000")
        .pragma("mmap_size", "0")
        .pragma("synchronous", "NORMAL")
        .pragma("busy_timeout", "5000")
        .pragma("journal_size_limit", "33554432")
        .disable_statement_logging();

    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .idle_timeout(Duration::from_secs(300))
        .connect_with(options)
        .await?;

    run_migrations(&pool).await?;
    let db = Db::new(pool);
    db.ensure_defaults().await?;
    Ok(db)
}

pub async fn connect_in_memory() -> Result<Db, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(":memory:")
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;

    run_migrations(&pool).await?;
    let db = Db::new(pool);
    db.ensure_defaults().await?;
    Ok(db)
}

async fn run_migrations(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::migrate!("../../migrations").run(pool).await?;
    Ok(())
}
