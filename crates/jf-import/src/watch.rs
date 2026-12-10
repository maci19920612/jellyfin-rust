//! Upstream watch state (played, play count, position, favourite, last played).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use jf_db::{Db, UserItemDataRow};

use crate::items::PathIndex;
use crate::paths::{convert_date, normalize_guid};
use crate::report::ImportReport;
use crate::upstream::Upstream;
use crate::users::Users;

/// Upstream's item for user data that lost its item.
const PLACEHOLDER_ITEM: &str = "00000000000000000000000000000001";

/// `UserData` columns: UserId, ItemId, Played, PlayCount, PlaybackPositionTicks, IsFavorite,
/// LastPlayedDate.
type UserDataColumns = (String, String, i64, i64, i64, i64, Option<String>);

fn parse(date: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(date?).ok().map(|d| d.with_timezone(&Utc))
}

/// Imports each user's data for matched items when jellyfin-rust has none for it, or when
/// upstream played it more recently. Of several upstream rows for one item, the most
/// recently played wins.
pub(crate) async fn import_watch_state(
    db: &Db,
    up: &Upstream,
    users: &Users,
    index: &PathIndex,
    report: &mut ImportReport,
) -> anyhow::Result<()> {
    let rows: Vec<UserDataColumns> = sqlx::query_as(
        "SELECT UserId, ItemId, Played, PlayCount, PlaybackPositionTicks, IsFavorite,
                LastPlayedDate
         FROM UserData",
    )
    .fetch_all(&up.pool)
    .await?;

    let mut latest: HashMap<(String, String), UserItemDataRow> = HashMap::new();
    for (uid, iid, played, count, position, favorite, last) in rows {
        if normalize_guid(&iid) == PLACEHOLDER_ITEM {
            continue;
        }
        let Some(user_id) = users.local_id(&uid) else {
            continue;
        };
        let Some(item_id) = index.local_id(&iid) else {
            if let Some(path) = index.upstream_path(&iid) {
                report.unmatched.entry(path.to_string()).or_default().insert("watch state");
            }
            continue;
        };
        let row = UserItemDataRow {
            user_id: user_id.to_string(),
            item_id: item_id.to_string(),
            played: played != 0,
            play_count: count,
            is_favorite: favorite != 0,
            playback_position_ticks: position,
            last_played_date: last.as_deref().and_then(convert_date),
        };
        let key = (row.user_id.clone(), row.item_id.clone());
        match latest.get(&key) {
            Some(kept)
                if parse(kept.last_played_date.as_deref())
                    >= parse(row.last_played_date.as_deref()) => {}
            _ => {
                latest.insert(key, row);
            }
        }
    }

    for row in latest.into_values() {
        let local = db.find_user_item_data(&row.user_id, &row.item_id).await?;
        let newer = match &local {
            None => true,
            Some(l) => parse(row.last_played_date.as_deref()) > parse(l.last_played_date.as_deref()),
        };
        if newer {
            db.upsert_user_item_data(&row).await?;
            report.watch_imported += 1;
        } else {
            report.watch_kept_local += 1;
        }
    }
    Ok(())
}
