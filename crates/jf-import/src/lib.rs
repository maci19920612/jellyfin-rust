//! One-shot import from an upstream Jellyfin 10.11 (or newer) data folder.

mod items;
mod libraries;
mod lists;
pub mod paths;
pub mod report;
mod segments;
mod upstream;
mod users;
mod watch;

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
    let src = upstream::Source {
        mapper: PathMapper::new(&opts.from.join("data"), &metadata_dir, opts.path_maps.clone()),
        upstream_dirs: [&opts.from, &metadata_dir]
            .iter()
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .collect(),
        media_root: std::fs::canonicalize(&opts.media_dir).unwrap_or_else(|_| opts.media_dir.clone()),
        up,
    };
    let mut report = ImportReport {
        dry_run: opts.dry_run,
        ..Default::default()
    };

    let users = users::import_users(db, &src.up, opts.dry_run, &mut report).await?;
    let libraries = libraries::import_libraries(db, opts, &src.mapper, &mut report).await?;

    if opts.dry_run {
        // Nothing was created, so nothing can be scanned or matched: report which upstream
        // paths exist here after mapping instead.
        for item in items::read_items(&src.up, &src.mapper).await? {
            if std::path::Path::new(&item.path).exists() {
                report.paths_found_on_disk += 1;
            } else {
                report.paths_missing_on_disk += 1;
            }
        }
        return Ok(report);
    }

    for id in &libraries.changed {
        if let Some(lib) = db.get_library_by_id(id).await? {
            tracing::info!(library = %lib.name, "scanning");
            jf_library::scan_library(db, &lib, &opts.media_dir, jf_library::ScanKind::Manual).await?;
        }
    }
    let items = items::read_items(&src.up, &src.mapper).await?;
    let index = items::build_index(db, &items).await?;
    report.items_matched = items.iter().filter(|i| index.local_id(&i.id).is_some()).count();

    if !opts.no_metadata {
        items::import_metadata(db, &src, &items, &index, &opts.data_dir, &mut report).await?;
    }
    watch::import_watch_state(db, &src.up, &users, &index, &mut report).await?;
    segments::import_segments(db, &src.up, &index, &mut report).await?;
    lists::import_lists(db, &src, &users, &index, &mut report).await?;
    users::apply_access(db, &src, &users, &libraries, &mut report).await?;

    // The wizard would otherwise ask for an administrator it can no longer create.
    if users.admin_created && !db.is_startup_wizard_completed().await? {
        db.set_config("startup_wizard_completed", "true").await?;
        report.wizard_completed = true;
    }
    report.write_file(&opts.data_dir)?;
    Ok(report)
}
