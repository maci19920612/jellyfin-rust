//! Matching upstream items to jellyfin-rust items by path, and their metadata, locks and
//! artwork.

use std::collections::HashMap;
use std::path::Path;

use chrono::Utc;
use jf_db::{Db, ItemLocks};
use serde_json::json;
use sqlx::Row;

use crate::paths::{convert_date, normalize_guid, PathMapper};
use crate::report::ImportReport;
use crate::upstream::{Source, Upstream};

/// Upstream item types that are files or folders jellyfin-rust scans.
pub(crate) const IMPORTABLE_TYPES: [&str; 6] = [
    "MediaBrowser.Controller.Entities.Movies.Movie",
    "MediaBrowser.Controller.Entities.TV.Episode",
    "MediaBrowser.Controller.Entities.TV.Series",
    "MediaBrowser.Controller.Entities.Audio.Audio",
    "MediaBrowser.Controller.Entities.Video",
    "MediaBrowser.Controller.Entities.MusicVideo",
];

/// Upstream `MetadataField` enum values, by number.
const METADATA_FIELDS: [(i64, &str); 9] = [
    (0, "Cast"),
    (1, "Genres"),
    (2, "ProductionLocations"),
    (3, "Studios"),
    (4, "Tags"),
    (5, "Name"),
    (6, "Overview"),
    (7, "Runtime"),
    (8, "OfficialRating"),
];

/// Upstream `ImageType` values jellyfin-rust has a place for.
const IMAGE_TYPES: [(i64, &str); 5] = [
    (0, "Primary"),
    (2, "Backdrop"),
    (3, "Banner"),
    (4, "Logo"),
    (5, "Thumb"),
];

/// An importable upstream item.
#[derive(Debug, Clone)]
pub(crate) struct UpstreamItem {
    pub id: String,
    /// Path after mapping.
    pub path: String,
    pub name: Option<String>,
    pub forced_sort_name: Option<String>,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub production_year: Option<i64>,
    pub premiere_date: Option<String>,
    pub community_rating: Option<f64>,
    pub official_rating: Option<String>,
    pub genres: Option<String>,
    pub studios: Option<String>,
    pub date_created: Option<String>,
    pub is_locked: bool,
}

/// Upstream item ID → mapped path and, when matched, the jellyfin-rust item ID.
#[derive(Debug, Default)]
pub(crate) struct PathIndex {
    entries: HashMap<String, (String, Option<String>)>,
}

impl PathIndex {
    pub fn local_id(&self, upstream_id: &str) -> Option<&str> {
        self.entries
            .get(&normalize_guid(upstream_id))
            .and_then(|(_, local)| local.as_deref())
    }

    /// The jellyfin-rust items that upstream items were matched to.
    pub fn local_ids(&self) -> impl Iterator<Item = &str> {
        self.entries.values().filter_map(|(_, local)| local.as_deref())
    }

    pub fn upstream_path(&self, upstream_id: &str) -> Option<&str> {
        self.entries
            .get(&normalize_guid(upstream_id))
            .map(|(p, _)| p.as_str())
    }
}

/// The jellyfin-rust item at `mapped`, also trying the canonical form of the path.
pub(crate) async fn local_item_id(db: &Db, mapped: &str) -> anyhow::Result<Option<String>> {
    if let Some(item) = db.get_item_by_path(mapped).await? {
        return Ok(Some(item.id));
    }
    if let Ok(canon) = std::fs::canonicalize(mapped) {
        let canon = canon.to_string_lossy();
        if canon != mapped
            && let Some(item) = db.get_item_by_path(&canon).await?
        {
            return Ok(Some(item.id));
        }
    }
    Ok(None)
}

fn text(row: &sqlx::sqlite::SqliteRow, col: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(col)
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
}

pub(crate) async fn read_items(
    up: &Upstream,
    mapper: &PathMapper,
) -> anyhow::Result<Vec<UpstreamItem>> {
    let placeholders = vec!["?"; IMPORTABLE_TYPES.len()].join(", ");
    let sql = format!(
        "SELECT Id, Path, Name, ForcedSortName, OriginalTitle, Overview, ProductionYear,
                PremiereDate, CommunityRating, OfficialRating, Genres, Studios, DateCreated,
                IsLocked
         FROM BaseItems WHERE Path IS NOT NULL AND Type IN ({placeholders})"
    );
    let mut q = sqlx::query(&sql);
    for t in IMPORTABLE_TYPES {
        q = q.bind(t);
    }
    let rows = q.fetch_all(&up.pool).await?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let path = text(r, "Path")?;
            Some(UpstreamItem {
                id: normalize_guid(&r.try_get::<String, _>("Id").ok()?),
                path: mapper.map(&path),
                name: text(r, "Name"),
                forced_sort_name: text(r, "ForcedSortName"),
                original_title: text(r, "OriginalTitle"),
                overview: text(r, "Overview"),
                production_year: r.try_get::<Option<i64>, _>("ProductionYear").ok().flatten(),
                premiere_date: text(r, "PremiereDate"),
                community_rating: r.try_get::<Option<f64>, _>("CommunityRating").ok().flatten(),
                official_rating: text(r, "OfficialRating"),
                genres: text(r, "Genres"),
                studios: text(r, "Studios"),
                date_created: text(r, "DateCreated"),
                is_locked: r.try_get::<Option<i64>, _>("IsLocked").ok().flatten().unwrap_or(0) != 0,
            })
        })
        .collect())
}

/// Finds the jellyfin-rust item for every importable upstream item.
pub(crate) async fn build_index(db: &Db, items: &[UpstreamItem]) -> anyhow::Result<PathIndex> {
    let mut index = PathIndex::default();
    for item in items {
        let local = local_item_id(db, &item.path).await?;
        index.entries.insert(item.id.clone(), (item.path.clone(), local));
    }
    Ok(index)
}

fn split_list(raw: &Option<String>) -> Vec<String> {
    raw.as_deref()
        .unwrap_or_default()
        .split('|')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Upstream values that are set replace jellyfin-rust's; unset ones change nothing.
async fn apply_metadata(
    db: &Db,
    item: &UpstreamItem,
    people: &[serde_json::Value],
    local_id: &str,
) -> anyhow::Result<()> {
    let Some(mut row) = db.get_item_by_id(local_id).await? else {
        return Ok(());
    };
    if let Some(name) = &item.name {
        row.name = name.clone();
    }
    row.sort_name = jf_model::make_sort_name(item.forced_sort_name.as_deref().unwrap_or(&row.name));
    if let Some(v) = &item.original_title {
        row.original_title = Some(v.clone());
    }
    if let Some(v) = &item.overview {
        row.overview = Some(v.clone());
    }
    if let Some(y) = item.production_year.and_then(|y| i32::try_from(y).ok()) {
        row.production_year = Some(y);
    }
    if let Some(d) = &item.premiere_date {
        row.premiere_date = Some(convert_date(d).unwrap_or_else(|| d.clone()));
    }
    if let Some(r) = item.community_rating {
        row.community_rating = Some(r);
    }
    if let Some(r) = &item.official_rating {
        row.official_rating = Some(r.clone());
    }
    let genres = split_list(&item.genres);
    if !genres.is_empty() {
        row.genres_json = serde_json::to_string(&genres)?;
    }
    let studios = split_list(&item.studios);
    if !studios.is_empty() {
        row.studios_json = serde_json::to_string(&studios)?;
    }
    if !people.is_empty() {
        row.people_json = serde_json::to_string(people)?;
    }
    row.date_modified = Utc::now().to_rfc3339();
    db.upsert_item(&row).await?;
    if let Some(d) = item.date_created.as_deref().and_then(convert_date) {
        db.set_item_date_created(local_id, &d).await?;
    }
    Ok(())
}

/// Each item's cast and crew in upstream's order, as jellyfin-rust stores people.
async fn read_people(up: &Upstream) -> anyhow::Result<HashMap<String, Vec<serde_json::Value>>> {
    let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT m.ItemId, p.Name, p.PersonType, m.Role
         FROM PeopleBaseItemMap m JOIN Peoples p ON p.Id = m.PeopleId
         ORDER BY m.SortOrder, m.ListOrder",
    )
    .fetch_all(&up.pool)
    .await?;
    let mut by_item: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    for (iid, name, kind, role) in rows {
        let mut person = json!({
            "Name": name,
            "Type": kind.filter(|k| !k.is_empty()).unwrap_or_else(|| "Actor".to_string()),
        });
        if let Some(role) = role.filter(|r| !r.trim().is_empty()) {
            person["Role"] = json!(role);
        }
        by_item.entry(normalize_guid(&iid)).or_default().push(person);
    }
    Ok(by_item)
}

/// Upstream's item lock and field locks. A lock set in jellyfin-rust is kept.
async fn apply_locks(
    db: &Db,
    item: &UpstreamItem,
    fields: &[i64],
    local_id: &str,
) -> anyhow::Result<()> {
    let mut locks = db.get_item_locks(local_id).await?;
    locks.is_locked |= item.is_locked;
    let mut numbers = fields.to_vec();
    numbers.sort_unstable();
    for n in numbers {
        if let Some((_, name)) = METADATA_FIELDS.iter().find(|(v, _)| *v == n)
            && !locks.locked_fields.iter().any(|f| f.eq_ignore_ascii_case(name))
        {
            locks.locked_fields.push((*name).to_string());
        }
    }
    if locks != ItemLocks::default() {
        db.set_item_locks(local_id, &locks).await?;
    }
    Ok(())
}

/// Upstream images per item, in order: (mapped path, image type number).
async fn read_images(
    up: &Upstream,
    mapper: &PathMapper,
) -> anyhow::Result<HashMap<String, Vec<(String, i64)>>> {
    let rows: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT ItemId, Path, ImageType FROM BaseItemImageInfos ORDER BY rowid")
            .fetch_all(&up.pool)
            .await?;
    let mut by_item: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for (iid, path, t) in rows {
        by_item
            .entry(normalize_guid(&iid))
            .or_default()
            .push((mapper.map(&path), t));
    }
    Ok(by_item)
}

/// Where an upstream image may come from.
enum ImageSource {
    /// Inside upstream's data or metadata folder: copied, as the old install may go away.
    Upstream,
    /// Inside jellyfin-rust's media folder: used where it is.
    Media,
}

/// Sets each supported image type from the first upstream image whose file exists inside
/// upstream's folders (copied into `<data_dir>/posters`) or the media folder (used where it
/// is). Images anywhere else are ignored, because stored image paths are served as they are.
async fn apply_artwork(
    db: &Db,
    images: &[(String, i64)],
    local_id: &str,
    src: &Source,
    data_dir: &Path,
) -> anyhow::Result<usize> {
    let allowed = |p: &str| -> Option<ImageSource> {
        let canon = std::fs::canonicalize(p).ok().filter(|c| c.is_file())?;
        if src.upstream_dirs.iter().any(|d| canon.starts_with(d)) {
            Some(ImageSource::Upstream)
        } else if canon.starts_with(&src.media_root) {
            Some(ImageSource::Media)
        } else {
            None
        }
    };
    let mut imported = 0;
    for (number, type_name) in IMAGE_TYPES {
        let Some((path, origin)) = images
            .iter()
            .filter(|(_, t)| *t == number)
            .find_map(|(p, _)| allowed(p).map(|o| (p, o)))
        else {
            continue;
        };
        let source = Path::new(path);
        let stored = if matches!(origin, ImageSource::Upstream) {
            let ext = source
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_else(|| "jpg".to_string());
            let dir = data_dir.join("posters");
            std::fs::create_dir_all(&dir)?;
            let dest = dir.join(format!("{local_id}_{}.{ext}", type_name.to_ascii_lowercase()));
            std::fs::copy(source, &dest)?;
            dest.to_string_lossy().to_string()
        } else {
            path.clone()
        };
        db.upsert_item_image(local_id, type_name, &stored).await?;
        imported += 1;
    }
    if imported > 0 {
        clear_resized_images(data_dir, local_id);
    }
    Ok(imported)
}

/// Removes cached resized variants of the item's images.
fn clear_resized_images(data_dir: &Path, local_id: &str) {
    let prefix = format!("{local_id}_");
    if let Ok(rd) = std::fs::read_dir(data_dir.join("cache").join("images")) {
        for entry in rd.filter_map(Result::ok) {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Metadata, locks and artwork for every matched item; unmatched items go in the report.
pub(crate) async fn import_metadata(
    db: &Db,
    src: &Source,
    items: &[UpstreamItem],
    index: &PathIndex,
    data_dir: &Path,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    let up = &src.up;
    let mut fields: HashMap<String, Vec<i64>> = HashMap::new();
    for (iid, n) in
        sqlx::query_as::<_, (String, i64)>("SELECT ItemId, Id FROM BaseItemMetadataFields")
            .fetch_all(&up.pool)
            .await?
    {
        fields.entry(normalize_guid(&iid)).or_default().push(n);
    }
    let images = read_images(up, &src.mapper).await?;
    let people = read_people(up).await?;
    for item in items {
        let Some(local_id) = index.local_id(&item.id) else {
            report.unmatched.entry(item.path.clone()).or_default().insert("metadata");
            continue;
        };
        let none = Vec::new();
        apply_metadata(db, item, people.get(&item.id).unwrap_or(&none), local_id).await?;
        let item_fields = fields.get(&item.id).map(Vec::as_slice).unwrap_or_default();
        apply_locks(db, item, item_fields, local_id).await?;
        let item_images = images.get(&item.id).map(Vec::as_slice).unwrap_or_default();
        report.artwork_imported +=
            apply_artwork(db, item_images, local_id, src, data_dir).await?;
    }
    Ok(())
}
