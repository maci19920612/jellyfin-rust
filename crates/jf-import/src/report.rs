//! What an import did, for the summary and the report file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Counts of what was imported, and the upstream paths that matched nothing.
#[derive(Debug, Default)]
pub struct ImportReport {
    pub dry_run: bool,
    /// Upstream path → what referred to it (`"metadata"`, `"watch state"`, `"playlist"`,
    /// `"collection"`).
    pub unmatched: BTreeMap<String, BTreeSet<&'static str>>,
    pub report_file: Option<PathBuf>,
}
