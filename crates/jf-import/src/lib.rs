//! One-shot import from an upstream Jellyfin 10.11 (or newer) data folder.

mod libraries;
pub mod paths;
pub mod report;
mod upstream;
mod users;

use std::path::PathBuf;

use jf_db::Db;

pub use paths::{convert_date, normalize_guid, PathMap, PathMapper};
pub use report::ImportReport;

/// What to import from where.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Upstream's data folder: holds `data/jellyfin.db`, `root/default/` and usually `metadata/`.
    pub from: PathBuf,
    /// Upstream's metadata folder, when it is not `<from>/metadata`.
    pub metadata_dir: Option<PathBuf>,
    pub path_maps: Vec<PathMap>,
    /// jellyfin-rust's media folder: libraries outside it are skipped.
    pub media_dir: PathBuf,
    /// jellyfin-rust's data folder: copied artwork and the report file go here.
    pub data_dir: PathBuf,
    /// Skip metadata, locks and artwork.
    pub no_metadata: bool,
    /// Report what would happen without writing anything.
    pub dry_run: bool,
}

/// Runs the import into `db`. Upstream is only read.
pub async fn run_import(db: &Db, opts: &ImportOptions) -> anyhow::Result<ImportReport> {
    let up = upstream::Upstream::open(&opts.from.join("data").join("jellyfin.db")).await?;
    let metadata_dir = opts
        .metadata_dir
        .clone()
        .unwrap_or_else(|| opts.from.join("metadata"));
    let mapper = PathMapper::new(&opts.from.join("data"), &metadata_dir, opts.path_maps.clone());
    let mut report = ImportReport {
        dry_run: opts.dry_run,
        ..Default::default()
    };

    let _users = users::import_users(db, &up, opts.dry_run, &mut report).await?;
    let _libraries = libraries::import_libraries(db, opts, &mapper, &mut report).await?;
    Ok(report)
}
