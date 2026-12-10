//! Upstream playlists and collections (box sets).

use std::collections::HashMap;

use jf_db::Db;
use serde_json::Value;

use crate::items::{local_item_id, PathIndex};
use crate::paths::normalize_guid;
use crate::report::ImportReport;
use crate::upstream::Source;
use crate::users::Users;

const PLAYLIST: &str = "MediaBrowser.Controller.Playlists.Playlist";
const BOX_SET: &str = "MediaBrowser.Controller.Entities.Movies.BoxSet";

/// `BaseItems` columns of a list: Id, Type, Name, MediaType, Data.
type ListColumns = (String, String, Option<String>, Option<String>, Option<String>);

/// A member of an upstream list, as upstream refers to it.
enum Member {
    Id(String),
    Path(String),
}

/// Members from the `LinkedChildren` table (newer upstream), by normalized parent ID.
async fn table_members(src: &Source) -> anyhow::Result<HashMap<String, Vec<Member>>> {
    let mut out: HashMap<String, Vec<Member>> = HashMap::new();
    if !src.up.has_linked_children_table {
        return Ok(out);
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT ParentId, ChildId FROM LinkedChildren ORDER BY ParentId, SortOrder",
    )
    .fetch_all(&src.up.pool)
    .await?;
    for (parent, child) in rows {
        out.entry(normalize_guid(&parent))
            .or_default()
            .push(Member::Id(child));
    }
    Ok(out)
}

/// Members from `Data.LinkedChildren` (10.11): by item ID when set, else by path.
fn data_members(data: &Value) -> Vec<Member> {
    data.get("LinkedChildren")
        .and_then(Value::as_array)
        .map(|children| {
            children
                .iter()
                .filter_map(|c| {
                    let id = ["ItemId", "LibraryItemId"]
                        .iter()
                        .filter_map(|k| c.get(*k).and_then(Value::as_str))
                        .find(|v| !normalize_guid(v).is_empty());
                    match (id, c.get("Path").and_then(Value::as_str)) {
                        (Some(id), _) => Some(Member::Id(id.to_string())),
                        (None, Some(p)) if !p.is_empty() => Some(Member::Path(p.to_string())),
                        _ => None,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The jellyfin-rust item IDs of `members`, in order; members that match nothing are counted
/// and their paths reported.
async fn resolve(
    db: &Db,
    src: &Source,
    index: &PathIndex,
    members: Vec<Member>,
    kind: &'static str,
    report: &mut ImportReport,
) -> anyhow::Result<Vec<String>> {
    let mut ids = Vec::new();
    for m in members {
        let (local, path) = match m {
            Member::Id(id) => (
                index.local_id(&id).map(str::to_string),
                index.upstream_path(&id).map(str::to_string),
            ),
            Member::Path(p) => {
                let mapped = src.mapper.map(&p);
                (local_item_id(db, &mapped).await?, Some(mapped))
            }
        };
        match local {
            Some(id) => ids.push(id),
            None => {
                report.list_members_dropped += 1;
                if let Some(path) = path {
                    report.unmatched.entry(path).or_default().insert(kind);
                }
            }
        }
    }
    Ok(ids)
}

/// Creates or updates (by name, and owner for playlists) each upstream playlist and
/// collection with its matched members.
pub(crate) async fn import_lists(
    db: &Db,
    src: &Source,
    users: &Users,
    index: &PathIndex,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    let rows: Vec<ListColumns> =
        sqlx::query_as(
            "SELECT Id, Type, Name, MediaType, Data FROM BaseItems WHERE Type IN (?, ?) ORDER BY Name",
        )
        .bind(PLAYLIST)
        .bind(BOX_SET)
        .fetch_all(&src.up.pool)
        .await?;
    let mut from_table = table_members(src).await?;

    for (id, kind, name, media_type, data) in rows {
        let Some(name) = name.filter(|n| !n.trim().is_empty()) else {
            continue;
        };
        let data: Value = data
            .as_deref()
            .and_then(|d| serde_json::from_str(d).ok())
            .unwrap_or(Value::Null);
        let members = from_table
            .remove(&normalize_guid(&id))
            .unwrap_or_else(|| data_members(&data));

        if kind == PLAYLIST {
            let owner = data
                .get("OwnerUserId")
                .and_then(Value::as_str)
                .and_then(|o| users.local_id(o))
                .map(str::to_string);
            let Some(owner) = owner else {
                report.playlists_skipped_no_owner += 1;
                continue;
            };
            let ids = resolve(db, src, index, members, "playlist", report).await?;
            match db.find_playlist(&name, &owner).await? {
                Some(existing) => {
                    db.update_playlist_items(&existing.id, &ids).await?;
                    report.playlists_updated += 1;
                }
                None => {
                    let media_type = media_type.unwrap_or_else(|| "Video".to_string());
                    db.create_playlist(&name, &owner, &media_type, &ids).await?;
                    report.playlists_created += 1;
                }
            }
        } else {
            let ids = resolve(db, src, index, members, "collection", report).await?;
            match db.find_collection_by_name(&name).await? {
                Some(existing) => {
                    db.update_collection_items(&existing.id, &ids).await?;
                    report.collections_updated += 1;
                }
                None => {
                    db.create_collection(&name, &ids).await?;
                    report.collections_created += 1;
                }
            }
        }
    }
    Ok(())
}
