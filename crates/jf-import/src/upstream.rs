//! Read-only access to upstream's `jellyfin.db`.

use std::path::Path;

use anyhow::{bail, Context};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

pub struct Upstream {
    pub(crate) pool: SqlitePool,
    pub(crate) has_linked_children_table: bool,
    /// Upstream versions before 10.10 have no media segments.
    pub(crate) has_media_segments_table: bool,
}

/// Everything read from upstream's side: its database, how its paths map, and its own
/// folders (data and metadata, canonical), whose files are copied rather than referenced.
pub(crate) struct Source {
    pub up: Upstream,
    pub mapper: crate::paths::PathMapper,
    pub upstream_dirs: Vec<std::path::PathBuf>,
    /// jellyfin-rust's media folder, canonical.
    pub media_root: std::path::PathBuf,
}

/// Tables every supported upstream version has.
const REQUIRED_TABLES: [&str; 3] = ["Users", "UserData", "BaseItems"];

impl Upstream {
    /// Opens upstream's database read-only and checks it has the tables of Jellyfin 10.11.
    pub async fn open(db_path: &Path) -> anyhow::Result<Self> {
        if !db_path.is_file() {
            bail!(
                "{} not found: --from must be upstream's data folder (the one with data/ and root/)",
                db_path.display()
            );
        }
        // Without a -wal file (upstream stopped cleanly) the database is complete and, with
        // upstream stopped, unchanging: open it immutable, which needs no lock or -shm file and
        // so also works on a read-only mount. With a -wal file its pages must be read through
        // SQLite's shared memory, which needs a writable folder or an existing -shm file.
        let mut wal = db_path.as_os_str().to_owned();
        wal.push("-wal");
        let immutable = !Path::new(&wal).exists();
        let options = SqliteConnectOptions::new()
            .filename(db_path)
            .read_only(true)
            .immutable(immutable);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .with_context(|| {
                format!(
                    "could not open {} read-only; stop upstream Jellyfin or copy its data folder first",
                    db_path.display()
                )
            })?;
        let tables: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table'")
                .fetch_all(&pool)
                .await
                .with_context(|| {
                    format!(
                        "could not read {}; stop upstream Jellyfin so it closes its database, or \
                         copy its data folder somewhere writable",
                        db_path.display()
                    )
                })?;
        let has = |t: &str| tables.iter().any(|(n,)| n == t);
        if let Some(missing) = REQUIRED_TABLES.iter().find(|t| !has(t)) {
            bail!(
                "{} has no {missing} table: the importer needs Jellyfin 10.11 or newer \
                 (upgrade upstream first, then import)",
                db_path.display()
            );
        }
        Ok(Self {
            has_linked_children_table: has("LinkedChildren"),
            has_media_segments_table: has("MediaSegments"),
            pool,
        })
    }
}
