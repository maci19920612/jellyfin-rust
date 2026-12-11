//! Upstream library folders (`root/default/<name>/`) inside jellyfin-rust's media folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jf_db::Db;
use tracing::warn;

use crate::paths::PathMapper;
use crate::report::ImportReport;
use crate::ImportOptions;

/// One upstream library folder.
#[derive(Debug, Clone)]
pub(crate) struct UpstreamLibrary {
    pub name: String,
    pub collection_type: String,
    /// Paths after mapping.
    pub paths: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Libraries {
    /// Library name (lowercase) → jellyfin-rust library ID.
    pub id_by_name: HashMap<String, String>,
    /// IDs of libraries created or given new paths, which need a scan.
    pub changed: Vec<String>,
}

/// Reads `<from>/root/default/*/`: each folder is a library, its `*.mblink` files hold its
/// paths and an empty `<type>.collection` file names its type (none means mixed).
pub(crate) fn read_libraries(from: &Path, mapper: &PathMapper) -> Vec<UpstreamLibrary> {
    let root = from.join("root").join("default");
    let Ok(entries) = std::fs::read_dir(&root) else {
        warn!(path = %root.display(), "no upstream library folders found");
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .map(|dir| {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).collect())
                .unwrap_or_default();
            files.sort();
            let ext_is = |p: &Path, ext: &str| {
                p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
            };
            let collection_type = files
                .iter()
                .find(|p| ext_is(p, "collection"))
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_else(|| "mixed".to_string());
            let paths = files
                .iter()
                .filter(|p| ext_is(p, "mblink"))
                .filter_map(|p| std::fs::read_to_string(p).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(|s| mapper.map(&s))
                .collect();
            UpstreamLibrary {
                name: dir.file_name().unwrap_or_default().to_string_lossy().to_string(),
                collection_type,
                paths,
            }
        })
        .collect()
}

/// The canonical form of `path` if it exists inside `media_root` (already canonical).
fn inside(path: &str, media_root: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path)
        .ok()
        .filter(|c| c.starts_with(media_root))
}

/// Creates a library per upstream library folder, or adds missing paths to the jellyfin-rust
/// library with the same name (ignoring case). Paths outside the media folder are skipped.
pub(crate) async fn import_libraries(
    db: &Db,
    opts: &ImportOptions,
    mapper: &PathMapper,
    report: &mut ImportReport,
) -> anyhow::Result<Libraries> {
    let media_root =
        std::fs::canonicalize(&opts.media_dir).unwrap_or_else(|_| opts.media_dir.clone());
    let existing = db.list_libraries().await?;
    let mut out = Libraries::default();
    for lib in read_libraries(&opts.from, mapper) {
        let mut kept: Vec<(String, PathBuf)> = Vec::new();
        for p in &lib.paths {
            match inside(p, &media_root) {
                Some(canon) => kept.push((p.clone(), canon)),
                None => {
                    warn!(library = %lib.name, path = %p, "skipping library path outside the media folder");
                    report.library_paths_skipped.push(p.clone());
                }
            }
        }
        if kept.is_empty() {
            continue;
        }
        if let Some(local) = existing.iter().find(|l| l.name.eq_ignore_ascii_case(&lib.name)) {
            report.libraries_reused += 1;
            let mut paths = local.paths();
            let have: Vec<PathBuf> = paths.iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect();
            let mut added = false;
            for (p, canon) in kept {
                if !have.contains(&canon) && !paths.contains(&p) {
                    paths.push(p);
                    added = true;
                }
            }
            if added {
                if !opts.dry_run {
                    db.update_library_paths(&local.id, &paths).await?;
                }
                out.changed.push(local.id.clone());
            }
            out.id_by_name.insert(lib.name.to_lowercase(), local.id.clone());
        } else {
            report.libraries_created += 1;
            let paths: Vec<String> = kept.into_iter().map(|(p, _)| p).collect();
            if !opts.dry_run {
                let created = db.create_library(&lib.name, &lib.collection_type, &paths).await?;
                out.changed.push(created.id.clone());
                out.id_by_name.insert(lib.name.to_lowercase(), created.id);
            }
        }
    }
    Ok(out)
}
