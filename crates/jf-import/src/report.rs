//! What an import did, for the summary and the report file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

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
    /// Upstream media segments (intros, credits…) stored for matched items.
    pub segments_imported: usize,
    /// Upstream media segments of unmatched items, or with an unknown type or empty span.
    pub segments_skipped: usize,
    pub playlists_created: usize,
    pub playlists_updated: usize,
    /// Playlists whose owner is not an imported user.
    pub playlists_skipped_no_owner: usize,
    pub collections_created: usize,
    pub collections_updated: usize,
    /// Playlist and collection members that matched no jellyfin-rust item.
    pub list_members_dropped: usize,
    /// Library access entries naming an upstream library that was not imported.
    pub folders_dropped: usize,
    /// Dry run: upstream paths (items, watch state, list members) that exist after mapping.
    pub paths_found_on_disk: usize,
    /// Dry run: upstream paths that do not exist after mapping.
    pub paths_missing_on_disk: usize,
    pub wizard_completed: bool,
    /// Names of enabled administrators this import created, who have no password yet.
    pub admins_without_password: Vec<String>,
    /// Upstream path → what referred to it (`"metadata"`, `"watch state"`, `"media segments"`,
    /// `"playlist"`, `"collection"`).
    pub unmatched: BTreeMap<String, BTreeSet<&'static str>>,
    pub report_file: Option<PathBuf>,
}

impl ImportReport {
    /// A few lines for the terminal.
    pub fn summary(&self) -> String {
        let mut s = String::new();
        if self.dry_run {
            let _ = writeln!(s, "Dry run: nothing was written. What the import would do:");
            let _ = writeln!(
                s,
                "Users: {} created, {} merged with existing users of the same name",
                self.users_created, self.users_merged
            );
            let _ = writeln!(
                s,
                "Libraries: {} created, {} reused; {} paths skipped (outside the media folder)",
                self.libraries_created,
                self.libraries_reused,
                self.library_paths_skipped.len()
            );
            let _ = writeln!(
                s,
                "Items, watch state and list members: {} upstream paths exist here after mapping, {} do not",
                self.paths_found_on_disk, self.paths_missing_on_disk
            );
            return s;
        }
        let _ = writeln!(
            s,
            "Users: {} created, {} merged with existing users of the same name",
            self.users_created, self.users_merged
        );
        let _ = writeln!(
            s,
            "Libraries: {} created, {} reused; {} paths skipped (outside the media folder)",
            self.libraries_created,
            self.libraries_reused,
            self.library_paths_skipped.len()
        );
        let _ = writeln!(s, "Items matched by path: {}", self.items_matched);
        let _ = writeln!(s, "Artwork: {} images", self.artwork_imported);
        let _ = writeln!(
            s,
            "Watch state: {} imported, {} kept because jellyfin-rust's was newer",
            self.watch_imported, self.watch_kept_local
        );
        let _ = writeln!(
            s,
            "Media segments: {} imported, {} skipped (item not matched, or not a valid segment)",
            self.segments_imported, self.segments_skipped
        );
        let _ = writeln!(
            s,
            "Playlists: {} created, {} updated, {} skipped (owner not imported)",
            self.playlists_created, self.playlists_updated, self.playlists_skipped_no_owner
        );
        let _ = writeln!(
            s,
            "Collections: {} created, {} updated",
            self.collections_created, self.collections_updated
        );
        let _ = writeln!(
            s,
            "Dropped: {} playlist or collection members, {} library access entries",
            self.list_members_dropped, self.folders_dropped
        );
        if self.wizard_completed {
            let _ = writeln!(s, "Startup wizard marked complete (an administrator was imported)");
        }
        if !self.admins_without_password.is_empty() {
            let _ = writeln!(
                s,
                "Warning: administrator(s) {} have no password and can sign in only from this \
                 machine (for example http://127.0.0.1:8096) until one is set in their profile; \
                 see \"Migrating from Jellyfin\" in the README for Docker",
                self.admins_without_password.join(", ")
            );
        }
        let _ = write!(s, "Unmatched upstream paths: {}", self.unmatched.len());
        if let Some(f) = &self.report_file {
            let _ = write!(s, " (listed in {})", f.display());
        }
        s.push('\n');
        s
    }

    /// Writes the summary and every unmatched path to
    /// `<data_dir>/import-jellyfin-<UTC timestamp>.txt` and remembers the file.
    pub fn write_file(&mut self, data_dir: &Path) -> std::io::Result<()> {
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        let file = data_dir.join(format!("import-jellyfin-{stamp}.txt"));
        self.report_file = Some(file.clone());
        let mut text = format!("Import from Jellyfin\n\n{}\n", self.summary());
        let _ = writeln!(
            text,
            "Upstream paths with no jellyfin-rust item, and what referred to them:"
        );
        for (path, what) in &self.unmatched {
            let what: Vec<&str> = what.iter().copied().collect();
            let _ = writeln!(text, "{path}\t({})", what.join(", "));
        }
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(&file, text)
    }
}
