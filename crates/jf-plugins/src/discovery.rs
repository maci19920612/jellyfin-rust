//! Finding plugins on disk and recording them in the database.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jf_db::{normalize_id, Db, PluginRow};
use jf_plugin_sdk::manifest::{is_guid, Manifest};
use tracing::warn;

/// Where a plugin was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginSource {
    /// Shipped with the server (read-only, cannot be uninstalled).
    Bundled,
    /// Copied into `appData/plugins` by an admin.
    User,
}

impl PluginSource {
    pub fn as_str(self) -> &'static str {
        match self {
            PluginSource::Bundled => "bundled",
            PluginSource::User => "user",
        }
    }

    /// The status a plugin gets when the server first finds it, or finds it again after it was
    /// missing: a plugin an admin installed runs, one shipped with the server waits for an admin
    /// to enable it.
    pub fn initial_status(self) -> &'static str {
        match self {
            PluginSource::Bundled => "Disabled",
            PluginSource::User => "Active",
        }
    }
}

/// A plugin folder with a readable manifest.
#[derive(Debug, Clone)]
pub struct DiscoveredPlugin {
    pub manifest: Manifest,
    /// The plugin's folder, canonicalized.
    pub dir: PathBuf,
    pub source: PluginSource,
    /// Why the plugin cannot run; empty when it can.
    pub problems: Vec<String>,
}

impl DiscoveredPlugin {
    /// The executable to start.
    pub fn entry_path(&self) -> PathBuf {
        self.dir.join(&self.manifest.entry)
    }
}

/// Finds the plugins in `bundled` (if any) and `user`: each subfolder holding a `plugin.json`.
/// A manifest that is not JSON or has no GUID id is skipped with a warning; other problems are
/// kept in [`DiscoveredPlugin::problems`]. When both folders hold the same plugin id, the user's
/// copy wins.
pub fn discover(bundled: Option<&Path>, user: &Path) -> Vec<DiscoveredPlugin> {
    let mut by_id: BTreeMap<String, DiscoveredPlugin> = BTreeMap::new();
    let roots = bundled
        .map(|b| (b, PluginSource::Bundled))
        .into_iter()
        .chain(std::iter::once((user, PluginSource::User)));
    for (root, source) in roots {
        for plugin in scan(root, source) {
            by_id.insert(normalize_id(&plugin.manifest.id), plugin);
        }
    }
    let mut found: Vec<DiscoveredPlugin> = by_id.into_values().collect();
    found.sort_by_key(|p| p.manifest.name.to_lowercase());
    found
}

fn scan(root: &Path, source: PluginSource) -> Vec<DiscoveredPlugin> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join("plugin.json").is_file())
        .collect();
    dirs.sort();
    dirs.into_iter().filter_map(|dir| load(&dir, source)).collect()
}

fn load(dir: &Path, source: PluginSource) -> Option<DiscoveredPlugin> {
    let manifest_path = dir.join("plugin.json");
    let raw = match std::fs::read_to_string(&manifest_path) {
        Ok(raw) => raw,
        Err(e) => {
            warn!(path = %manifest_path.display(), error = %e, "cannot read plugin manifest");
            return None;
        }
    };
    let manifest = match Manifest::parse(&raw) {
        Ok(m) => m,
        Err(e) => {
            warn!(path = %manifest_path.display(), error = %e, "skipping plugin with an unreadable manifest");
            return None;
        }
    };
    if !is_guid(&manifest.id) {
        warn!(path = %manifest_path.display(), id = %manifest.id, "skipping plugin whose id is not a GUID");
        return None;
    }
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut problems = manifest.validate();
    if problems.iter().all(|p| !p.starts_with("entry")) {
        problems.extend(check_entry(&dir, &manifest.entry));
    }
    Some(DiscoveredPlugin { manifest, dir, source, problems })
}

fn check_entry(dir: &Path, entry: &str) -> Option<String> {
    let path = dir.join(entry);
    let Ok(canon) = std::fs::canonicalize(&path) else {
        return Some(format!("entry {entry:?} does not exist"));
    };
    if !canon.starts_with(dir) {
        return Some(format!("entry {entry:?} resolves outside the plugin folder"));
    }
    if !canon.is_file() {
        return Some(format!("entry {entry:?} is not a file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&canon).map(|m| m.permissions().mode()).unwrap_or(0);
        if mode & 0o111 == 0 {
            return Some(format!("entry {entry:?} is not executable"));
        }
    }
    None
}

/// Records `found` in the database: new plugins start `Active`, known ones keep their status
/// and settings, plugins with problems become `Malfunctioned` with the problems as their error,
/// a `Malfunctioned` plugin without problems is given another try, and plugins no longer on
/// disk become `NotFound`.
pub async fn sync_registry(db: &Db, found: &[DiscoveredPlugin]) -> anyhow::Result<()> {
    for plugin in found {
        let m = &plugin.manifest;
        let error = (!plugin.problems.is_empty()).then(|| plugin.problems.join("; "));
        db.upsert_discovered_plugin(&PluginRow {
            id: normalize_id(&m.id),
            name: m.name.clone(),
            version: m.version.clone(),
            description: m.description.clone(),
            status: plugin.source.initial_status().into(),
            entry_path: Some(plugin.entry_path().to_string_lossy().into_owned()),
            config_json: "{}".into(),
            manifest_json: serde_json::to_string(m)?,
            source: plugin.source.as_str().into(),
            dir_path: Some(plugin.dir.to_string_lossy().into_owned()),
            last_error: error.clone(),
        })
        .await?;
        match &error {
            Some(e) => {
                db.set_plugin_error(&m.id, "Malfunctioned", Some(e)).await?;
            }
            None => {
                let row = db.get_plugin(&m.id).await?;
                if row.is_some_and(|r| r.status == "Malfunctioned") {
                    db.set_plugin_error(&m.id, "Active", None).await?;
                }
            }
        }
    }
    let ids: Vec<String> = found.iter().map(|p| normalize_id(&p.manifest.id)).collect();
    db.mark_plugins_not_found(&ids).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const ID: &str = "445e4c3f-6d7f-4a46-a645-6ccc653077bc";

    fn temp_dir(name: &str) -> PathBuf {
        // The clock can repeat between parallel tests, so a counter keeps names apart.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "jf-plugins-{name}-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_plugin(root: &std::path::Path, folder: &str, manifest: &str) -> PathBuf {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plugin.json"), manifest).unwrap();
        std::fs::write(dir.join("run"), "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        dir
    }

    fn manifest(id: &str, protocol: u32) -> String {
        format!(
            r#"{{"id":"{id}","name":"Example","version":"1.0.0","entry":"run","protocol":{protocol}}}"#
        )
    }

    #[test]
    fn user_copy_wins_over_bundled() {
        let (bundled, user) = (temp_dir("bundled"), temp_dir("user"));
        write_plugin(&bundled, "example", &manifest(ID, 1));
        let user_dir = write_plugin(&user, "my-example", &manifest(ID, 1));
        let found = discover(Some(&bundled), &user);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, PluginSource::User);
        assert_eq!(found[0].dir, user_dir.canonicalize().unwrap());
        assert!(found[0].problems.is_empty(), "{:?}", found[0].problems);
    }

    #[test]
    fn invalid_manifest_is_reported_not_dropped() {
        let user = temp_dir("invalid");
        write_plugin(&user, "example", &manifest(ID, 2));
        let found = discover(None, &user);
        assert_eq!(found.len(), 1);
        assert!(found[0].problems.iter().any(|p| p.contains("protocol")), "{:?}", found[0].problems);
    }

    #[cfg(unix)]
    #[test]
    fn entry_outside_folder_is_a_problem() {
        let user = temp_dir("outside");
        let dir = write_plugin(&user, "example", &manifest(ID, 1));
        std::fs::remove_file(dir.join("run")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", dir.join("run")).unwrap();
        let found = discover(None, &user);
        assert!(found[0].problems.iter().any(|p| p.contains("entry")), "{:?}", found[0].problems);
    }

    #[cfg(unix)]
    #[test]
    fn entry_must_be_executable() {
        use std::os::unix::fs::PermissionsExt;
        let user = temp_dir("noexec");
        let dir = write_plugin(&user, "example", &manifest(ID, 1));
        std::fs::set_permissions(dir.join("run"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let found = discover(None, &user);
        assert!(found[0].problems.iter().any(|p| p.contains("executable")), "{:?}", found[0].problems);
    }

    #[test]
    fn missing_entry_is_a_problem() {
        let user = temp_dir("missing");
        let dir = write_plugin(&user, "example", &manifest(ID, 1));
        std::fs::remove_file(dir.join("run")).unwrap();
        let found = discover(None, &user);
        assert!(found[0].problems.iter().any(|p| p.contains("entry")), "{:?}", found[0].problems);
    }

    #[test]
    fn garbage_json_and_bad_ids_are_skipped() {
        let user = temp_dir("garbage");
        write_plugin(&user, "garbage", "{ not json");
        write_plugin(&user, "noid", &manifest("not-a-guid", 1));
        std::fs::create_dir_all(user.join("empty")).unwrap();
        assert!(discover(None, &user).is_empty());
    }

    #[test]
    fn a_missing_user_folder_finds_nothing() {
        assert!(discover(None, &temp_dir("none").join("absent")).is_empty());
    }

    #[tokio::test]
    async fn sync_marks_problems_malfunctioned() {
        let db = jf_db::connect_in_memory().await.unwrap();
        let user = temp_dir("sync");
        write_plugin(&user, "broken", &manifest(ID, 2));
        let found = discover(None, &user);
        sync_registry(&db, &found).await.unwrap();
        let row = db.get_plugin(ID).await.unwrap().unwrap();
        assert_eq!(row.status, "Malfunctioned");
        assert!(row.last_error.unwrap().contains("protocol"));
        assert_eq!(row.source, "user");

        // Fixed on disk: the next start clears the error.
        write_plugin(&user, "broken", &manifest(ID, 1));
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        let row = db.get_plugin(ID).await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.last_error), ("Active", None));
    }

    #[tokio::test]
    async fn bundled_plugins_start_disabled_and_installed_ones_active() {
        const USER_ID: &str = "0f7c1e52-3b4a-4c55-9a6e-2d8b7f1e0a93";
        let db = jf_db::connect_in_memory().await.unwrap();
        let (bundled, user) = (temp_dir("default-bundled"), temp_dir("default-user"));
        write_plugin(&bundled, "shipped", &manifest(ID, 1));
        write_plugin(&user, "installed", &manifest(USER_ID, 1));
        sync_registry(&db, &discover(Some(&bundled), &user)).await.unwrap();
        let shipped = db.get_plugin(ID).await.unwrap().unwrap();
        assert_eq!((shipped.source.as_str(), shipped.status.as_str()), ("bundled", "Disabled"));
        let installed = db.get_plugin(USER_ID).await.unwrap().unwrap();
        assert_eq!((installed.source.as_str(), installed.status.as_str()), ("user", "Active"));
    }

    #[tokio::test]
    async fn an_enabled_bundled_plugin_stays_enabled() {
        let db = jf_db::connect_in_memory().await.unwrap();
        let (bundled, user) = (temp_dir("kept-bundled"), temp_dir("kept-user"));
        write_plugin(&bundled, "shipped", &manifest(ID, 1));
        sync_registry(&db, &discover(Some(&bundled), &user)).await.unwrap();
        assert!(db.set_plugin_status(ID, "Active").await.unwrap());
        sync_registry(&db, &discover(Some(&bundled), &user)).await.unwrap();
        assert_eq!(db.get_plugin(ID).await.unwrap().unwrap().status, "Active");
    }

    #[tokio::test]
    async fn a_returning_bundled_plugin_does_not_start_by_itself() {
        let db = jf_db::connect_in_memory().await.unwrap();
        let (bundled, user) = (temp_dir("back-bundled"), temp_dir("back-user"));
        write_plugin(&bundled, "shipped", &manifest(ID, 1));
        sync_registry(&db, &discover(Some(&bundled), &user)).await.unwrap();
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        assert_eq!(db.get_plugin(ID).await.unwrap().unwrap().status, "NotFound");
        sync_registry(&db, &discover(Some(&bundled), &user)).await.unwrap();
        assert_eq!(db.get_plugin(ID).await.unwrap().unwrap().status, "Disabled");
    }

    #[tokio::test]
    async fn a_returning_installed_plugin_is_active_again() {
        let db = jf_db::connect_in_memory().await.unwrap();
        let user = temp_dir("back-installed");
        let dir = write_plugin(&user, "example", &manifest(ID, 1));
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        assert_eq!(db.get_plugin(ID).await.unwrap().unwrap().status, "NotFound");
        write_plugin(&user, "example", &manifest(ID, 1));
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        assert_eq!(db.get_plugin(ID).await.unwrap().unwrap().status, "Active");
    }

    #[tokio::test]
    async fn sync_marks_vanished_plugins_not_found() {
        let db = jf_db::connect_in_memory().await.unwrap();
        let user = temp_dir("vanish");
        let dir = write_plugin(&user, "example", &manifest(ID, 1));
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        sync_registry(&db, &discover(None, &user)).await.unwrap();
        assert_eq!(db.get_plugin(ID).await.unwrap().unwrap().status, "NotFound");
    }
}
