//! Trickplay sheets made for videos: `trickplay_info` (upstream `TrickplayInfos`), one row per
//! item and frame width.

use std::collections::HashMap;

use sqlx::{FromRow, QueryBuilder, Sqlite};

use crate::{normalize_id, Db};

/// The sheets of one width of an item's video.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct TrickplayInfoRow {
    pub item_id: String,
    /// Width of a frame, in pixels.
    pub width: i64,
    /// Height of a frame, in pixels.
    pub height: i64,
    pub tile_width: i64,
    pub tile_height: i64,
    pub thumbnail_count: i64,
    pub interval_ms: i64,
    pub bandwidth: i64,
    /// The width of the video's decoded frames, which caps the frame width; 0 when unknown.
    pub video_width: i64,
    /// The video file's size when the sheets were made.
    pub source_size: i64,
    /// The video file's modification time (Unix milliseconds) when the sheets were made.
    pub source_mtime: i64,
    /// The `<file name>.trickplay` folder next to the video the sheets are in; `None` when they
    /// are in the server's data folder.
    pub media_dir: Option<String>,
    pub created_at: String,
}

impl Db {
    /// Stores the row, replacing the item's row of the same width.
    pub async fn upsert_trickplay_info(&self, row: &TrickplayInfoRow) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO trickplay_info (item_id, width, height, tile_width, tile_height,
                thumbnail_count, interval_ms, bandwidth, video_width, source_size, source_mtime,
                media_dir, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(item_id, width) DO UPDATE SET
                height = excluded.height, tile_width = excluded.tile_width,
                tile_height = excluded.tile_height, thumbnail_count = excluded.thumbnail_count,
                interval_ms = excluded.interval_ms, bandwidth = excluded.bandwidth,
                video_width = excluded.video_width, source_size = excluded.source_size, source_mtime = excluded.source_mtime,
                media_dir = excluded.media_dir, created_at = excluded.created_at",
        )
        .bind(normalize_id(&row.item_id))
        .bind(row.width)
        .bind(row.height)
        .bind(row.tile_width)
        .bind(row.tile_height)
        .bind(row.thumbnail_count)
        .bind(row.interval_ms)
        .bind(row.bandwidth)
        .bind(row.video_width)
        .bind(row.source_size)
        .bind(row.source_mtime)
        .bind(&row.media_dir)
        .bind(&row.created_at)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The item's rows, narrowest first.
    pub async fn get_trickplay_infos(&self, item_id: &str) -> Result<Vec<TrickplayInfoRow>, sqlx::Error> {
        sqlx::query_as::<_, TrickplayInfoRow>("SELECT * FROM trickplay_info WHERE item_id = ? ORDER BY width")
            .bind(normalize_id(item_id))
            .fetch_all(self.pool())
            .await
    }

    /// The item's row of frame width `width`.
    pub async fn get_trickplay_info(&self, item_id: &str, width: i64) -> Result<Option<TrickplayInfoRow>, sqlx::Error> {
        sqlx::query_as::<_, TrickplayInfoRow>("SELECT * FROM trickplay_info WHERE item_id = ? AND width = ?")
            .bind(normalize_id(item_id))
            .bind(width)
            .fetch_optional(self.pool())
            .await
    }

    /// The rows of the items `item_ids`, by item, narrowest first.
    pub async fn get_trickplay_infos_for_items(
        &self,
        item_ids: &[String],
    ) -> Result<HashMap<String, Vec<TrickplayInfoRow>>, sqlx::Error> {
        let mut map: HashMap<String, Vec<TrickplayInfoRow>> = HashMap::new();
        for chunk in item_ids.chunks(500) {
            let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT * FROM trickplay_info WHERE item_id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(normalize_id(id));
            }
            qb.push(") ORDER BY item_id, width");
            for row in qb.build_query_as::<TrickplayInfoRow>().fetch_all(self.pool()).await? {
                map.entry(row.item_id.clone()).or_default().push(row);
            }
        }
        Ok(map)
    }

    /// Deletes the item's row of width `width`, or all of its rows; returns how many.
    pub async fn delete_trickplay_infos(&self, item_id: &str, width: Option<i64>) -> Result<u64, sqlx::Error> {
        let res = match width {
            Some(width) => {
                sqlx::query("DELETE FROM trickplay_info WHERE item_id = ? AND width = ?")
                    .bind(normalize_id(item_id))
                    .bind(width)
                    .execute(self.pool())
                    .await?
            }
            None => {
                sqlx::query("DELETE FROM trickplay_info WHERE item_id = ?")
                    .bind(normalize_id(item_id))
                    .execute(self.pool())
                    .await?
            }
        };
        Ok(res.rows_affected())
    }

    /// The items whose sheets are in the folder `media_dir` next to their video.
    pub async fn trickplay_media_dir_items(&self, media_dir: &str) -> Result<Vec<String>, sqlx::Error> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT DISTINCT item_id FROM trickplay_info WHERE media_dir = ? ORDER BY item_id")
                .bind(media_dir)
                .fetch_all(self.pool())
                .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// The rows of items that no longer exist.
    pub async fn orphaned_trickplay_infos(&self) -> Result<Vec<TrickplayInfoRow>, sqlx::Error> {
        sqlx::query_as::<_, TrickplayInfoRow>(
            "SELECT * FROM trickplay_info WHERE item_id NOT IN (SELECT id FROM items) ORDER BY item_id, width",
        )
        .fetch_all(self.pool())
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect_in_memory, ItemRow};

    fn row(item_id: &str, width: i64) -> TrickplayInfoRow {
        TrickplayInfoRow {
            item_id: item_id.into(),
            width,
            height: width * 9 / 16,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: 132,
            interval_ms: 10_000,
            bandwidth: 1_000,
            video_width: 1920,
            source_size: 5,
            source_mtime: 7,
            media_dir: None,
            created_at: "2026-12-12T00:00:00Z".into(),
        }
    }

    async fn item(db: &Db, library_id: &str, id: &str) {
        db.upsert_item(&ItemRow {
            id: id.into(),
            library_id: library_id.into(),
            item_type: "Episode".into(),
            name: id.into(),
            sort_name: id.into(),
            artist_names_json: "[]".into(),
            genres_json: "[]".into(),
            studios_json: "[]".into(),
            people_json: "[]".into(),
            chapters_json: "[]".into(),
            media_streams_json: "[]".into(),
            date_created: "2026-01-01T00:00:00Z".into(),
            date_modified: "2026-01-01T00:00:00Z".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn rows_are_stored_listed_and_deleted() {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &[]).await.unwrap();
        let (a, b) = ("aaaa0000000000000000000000000000", "bbbb0000000000000000000000000000");
        item(&db, &lib.id, a).await;
        item(&db, &lib.id, b).await;
        db.upsert_trickplay_info(&row(a, 480)).await.unwrap();
        db.upsert_trickplay_info(&row(a, 320)).await.unwrap();
        db.upsert_trickplay_info(&row(b, 320)).await.unwrap();
        let mut changed = row(a, 320);
        changed.thumbnail_count = 140;
        changed.media_dir = Some("/media/Show/S01E01.trickplay".into());
        db.upsert_trickplay_info(&changed).await.unwrap();

        let rows = db.get_trickplay_infos(&a.to_uppercase()).await.unwrap();
        assert_eq!(rows, [changed.clone(), row(a, 480)]);
        assert_eq!(db.get_trickplay_info(a, 320).await.unwrap(), Some(changed));
        assert_eq!(db.get_trickplay_info(a, 640).await.unwrap(), None);

        assert_eq!(db.trickplay_media_dir_items("/media/Show/S01E01.trickplay").await.unwrap(), [a]);
        assert!(db.trickplay_media_dir_items("/media/other.trickplay").await.unwrap().is_empty());
        let map = db.get_trickplay_infos_for_items(&[a.into(), b.into(), "cccc".into()]).await.unwrap();
        assert_eq!(map[a].len(), 2);
        assert_eq!(map[b], [row(b, 320)]);
        assert!(!map.contains_key("cccc"));

        assert_eq!(db.delete_trickplay_infos(a, Some(480)).await.unwrap(), 1);
        assert_eq!(db.get_trickplay_infos(a).await.unwrap().len(), 1);
        assert_eq!(db.delete_trickplay_infos(a, None).await.unwrap(), 1);
        assert!(db.get_trickplay_infos(a).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn rows_outlive_their_item_until_deleted() {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &[]).await.unwrap();
        let (a, b) = ("aaaa0000000000000000000000000000", "bbbb0000000000000000000000000000");
        item(&db, &lib.id, a).await;
        item(&db, &lib.id, b).await;
        db.upsert_trickplay_info(&row(a, 320)).await.unwrap();
        db.upsert_trickplay_info(&row(b, 320)).await.unwrap();
        assert!(db.orphaned_trickplay_infos().await.unwrap().is_empty());

        db.delete_item(a).await.unwrap();
        assert_eq!(db.orphaned_trickplay_infos().await.unwrap(), [row(a, 320)]);
        // The library going takes its items, not their rows.
        db.delete_library_by_name("Shows").await.unwrap();
        assert_eq!(db.orphaned_trickplay_infos().await.unwrap().len(), 2);
    }
}
