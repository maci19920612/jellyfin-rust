//! What an import did, for the summary and the report file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Counts of what was imported, and the upstream paths that matched nothing.
#[derive(Debug, Default)]
pub struct ImportReport {
    pub dry_run: bool,
    pub users_created: usize,
    pub users_merged: usize,
    pub libraries_created: usize,
    pub libraries_reused: usize,
    /// Upstream library paths (after mapping) outside the media folder or missing.
    pub library_paths_skipped: Vec<String>,
    /// Importable upstream items whose path matched a jellyfin-rust item.
    pub items_matched: usize,
    pub artwork_imported: usize,
    pub watch_imported: usize,
    /// Upstream watch state not imported because jellyfin-rust's was as recent or newer.
    pub watch_kept_local: usize,
    /// Upstream path → what referred to it (`"metadata"`, `"watch state"`, `"playlist"`,
    /// `"collection"`).
    pub unmatched: BTreeMap<String, BTreeSet<&'static str>>,
    pub report_file: Option<PathBuf>,
}
