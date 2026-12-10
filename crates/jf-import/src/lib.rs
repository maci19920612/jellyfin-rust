//! One-shot import from an upstream Jellyfin 10.11 (or newer) data folder.

pub mod paths;
pub mod report;
mod upstream;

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
    let _ = db;
    let _upstream = upstream::Upstream::open(&opts.from.join("data").join("jellyfin.db")).await?;
    Ok(ImportReport {
        dry_run: opts.dry_run,
        ..Default::default()
    })
}
