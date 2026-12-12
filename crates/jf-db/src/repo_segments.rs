//! Media segments (Intro, Outro, Recap, Preview, Commercial, Unknown) stored per item, each with
//! the provider that found it, and when each provider last ran for an item.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use sqlx::{QueryBuilder, Sqlite};

use crate::{new_id, normalize_id, Db, ItemRow, MediaSegmentDto};

/// Item types whose files can have segments.
const SEGMENT_ITEM_TYPES: &str = "('Movie', 'Episode', 'Video', 'MusicVideo')";

/// A stored segment and the provider that stored it (`chapters`, `plugin:<id>`, `api`,
/// `import:<upstream provider id>`).
#[derive(Debug, Clone, PartialEq)]
pub struct MediaSegmentRow {
    pub segment: MediaSegmentDto,
    pub provider_id: String,
}

type SegmentColumns = (String, String, String, i64, i64, String);

fn to_row((id, item_id, segment_type, start_ticks, end_ticks, provider_id): SegmentColumns) -> MediaSegmentRow {
    MediaSegmentRow {
        segment: MediaSegmentDto { id, item_id, segment_type, start_ticks, end_ticks },
        provider_id,
    }
}

/// `(type, start, end)` of each segment, sorted: what makes two lists the same.
fn spans<'a>(segments: impl Iterator<Item = &'a MediaSegmentDto>) -> Vec<(String, i64, i64)> {
    let mut out: Vec<_> = segments.map(|s| (s.segment_type.clone(), s.start_ticks, s.end_ticks)).collect();
    out.sort();
    out
}

impl Db {
    /// The item's stored segments from every provider, by start.
    pub async fn list_media_segment_rows(&self, item_id: &str) -> Result<Vec<MediaSegmentRow>, sqlx::Error> {
        let rows: Vec<SegmentColumns> = sqlx::query_as(
            "SELECT id, item_id, segment_type, start_ticks, end_ticks, provider_id FROM media_segments
             WHERE item_id = ? ORDER BY start_ticks, end_ticks, id",
        )
        .bind(normalize_id(item_id))
        .fetch_all(self.pool())
        .await?;
        Ok(rows.into_iter().map(to_row).collect())
    }

    /// Replaces what `provider_id` stored for the item with `segments` (an empty id gets a new
    /// one). Returns false, writing nothing, when the provider's segments are already these.
    pub async fn replace_provider_segments(
        &self,
        item_id: &str,
        provider_id: &str,
        segments: &[MediaSegmentDto],
    ) -> Result<bool, sqlx::Error> {
        let item_id = normalize_id(item_id);
        // Read outside the transaction: a transaction that reads and then writes can fail with
        // SQLITE_BUSY in WAL mode when another connection wrote in between; one that starts
        // with a write waits for the lock instead (busy_timeout).
        let existing: Vec<SegmentColumns> = sqlx::query_as(
            "SELECT id, item_id, segment_type, start_ticks, end_ticks, provider_id FROM media_segments
             WHERE item_id = ? AND provider_id = ?",
        )
        .bind(&item_id)
        .bind(provider_id)
        .fetch_all(self.pool())
        .await?;
        let existing: Vec<MediaSegmentRow> = existing.into_iter().map(to_row).collect();
        if spans(existing.iter().map(|r| &r.segment)) == spans(segments.iter()) {
            return Ok(false);
        }
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM media_segments WHERE item_id = ? AND provider_id = ?")
            .bind(&item_id)
            .bind(provider_id)
            .execute(&mut *tx)
            .await?;
        for seg in segments {
            let id = if seg.id.is_empty() { new_id() } else { normalize_id(&seg.id) };
            sqlx::query(
                "INSERT OR REPLACE INTO media_segments
                 (id, item_id, segment_type, start_ticks, end_ticks, provider_id) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(&item_id)
            .bind(&seg.segment_type)
            .bind(seg.start_ticks)
            .bind(seg.end_ticks)
            .bind(provider_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Replaces the imported segments (providers `import:…`, from `import-jellyfin`) of
    /// `item_ids` with `segments`, in one transaction: importing again drops what upstream no
    /// longer has. Segments keep upstream's ids. Returns how many were stored.
    pub async fn replace_imported_segments(
        &self,
        item_ids: &[String],
        segments: &[MediaSegmentRow],
    ) -> Result<usize, sqlx::Error> {
        // The transaction starts with a write, so it never has to upgrade a read lock.
        let mut tx = self.pool().begin().await?;
        for item in item_ids {
            sqlx::query("DELETE FROM media_segments WHERE item_id = ? AND provider_id LIKE 'import:%'")
                .bind(normalize_id(item))
                .execute(&mut *tx)
                .await?;
        }
        for MediaSegmentRow { segment: seg, provider_id } in segments {
            sqlx::query(
                "INSERT OR REPLACE INTO media_segments
                 (id, item_id, segment_type, start_ticks, end_ticks, provider_id) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(normalize_id(&seg.id))
            .bind(normalize_id(&seg.item_id))
            .bind(&seg.segment_type)
            .bind(seg.start_ticks)
            .bind(seg.end_ticks)
            .bind(provider_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(segments.len())
    }

    /// Whether any imported segments (providers `import:…`) are stored.
    pub async fn has_imported_segments(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM media_segments WHERE provider_id LIKE 'import:%')")
            .fetch_one(self.pool())
            .await
    }

    /// For each of `item_ids` that has stored segments, the providers that stored them.
    pub async fn segment_providers_for_items(
        &self,
        item_ids: &[String],
    ) -> Result<HashMap<String, Vec<String>>, sqlx::Error> {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for chunk in item_ids.chunks(500) {
            let mut qb: QueryBuilder<Sqlite> =
                QueryBuilder::new("SELECT DISTINCT item_id, provider_id FROM media_segments WHERE item_id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(normalize_id(id));
            }
            qb.push(")");
            let rows: Vec<(String, String)> = qb.build_query_as().fetch_all(self.pool()).await?;
            for (item, provider) in rows {
                map.entry(item).or_default().push(provider);
            }
        }
        Ok(map)
    }

    /// Remembers that `provider_id` answered for the item now.
    pub async fn record_segment_run(&self, item_id: &str, provider_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO media_segment_runs (item_id, provider_id, ran_at) VALUES (?, ?, ?)
             ON CONFLICT(item_id, provider_id) DO UPDATE SET ran_at = excluded.ran_at",
        )
        .bind(normalize_id(item_id))
        .bind(provider_id)
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The items `provider_id` has answered for.
    pub async fn segment_runs_for_provider(&self, provider_id: &str) -> Result<HashSet<String>, sqlx::Error> {
        let rows: Vec<(String,)> = sqlx::query_as("SELECT item_id FROM media_segment_runs WHERE provider_id = ?")
            .bind(provider_id)
            .fetch_all(self.pool())
            .await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    /// A page of the items segment providers work on (video files that exist in a library), by
    /// id, after the item with id `after` (from the start for `None`). Paging by the last id
    /// seen, not by position, skips nothing when items are added or deleted between pages.
    pub async fn list_segment_items(&self, after: Option<&str>, limit: i64) -> Result<Vec<ItemRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemRow>(&format!(
            "SELECT * FROM items WHERE item_type IN {SEGMENT_ITEM_TYPES} AND path IS NOT NULL
             AND is_virtual = 0 AND id > ? ORDER BY id LIMIT ?"
        ))
        .bind(after.map(normalize_id).unwrap_or_default())
        .bind(limit)
        .fetch_all(self.pool())
        .await
    }

    /// How many items [`Db::list_segment_items`] pages through.
    pub async fn count_segment_items(&self) -> Result<i64, sqlx::Error> {
        let (n,): (i64,) = sqlx::query_as(&format!(
            "SELECT COUNT(*) FROM items WHERE item_type IN {SEGMENT_ITEM_TYPES} AND path IS NOT NULL
             AND is_virtual = 0"
        ))
        .fetch_one(self.pool())
        .await?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use crate::{connect_in_memory, Db, ItemRow, MediaSegmentDto, MediaSegmentRow};

    async fn db_with_item() -> (Db, String) {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &[]).await.unwrap();
        let item = ItemRow {
            id: "0123456789abcdef0123456789abcdef".into(),
            library_id: lib.id.clone(),
            item_type: "Episode".into(),
            name: "Episode".into(),
            sort_name: "episode".into(),
            path: Some("/media/Show/Season 01/Show - S01E01.mkv".into()),
            ..Default::default()
        };
        db.upsert_item(&item).await.unwrap();
        (db, item.id)
    }

    fn seg(id: &str, item: &str, t: &str, start: i64, end: i64) -> MediaSegmentDto {
        MediaSegmentDto {
            id: id.into(),
            item_id: item.into(),
            segment_type: t.into(),
            start_ticks: start,
            end_ticks: end,
        }
    }

    #[tokio::test]
    async fn a_providers_segments_replace_only_its_own() {
        let (db, item) = db_with_item().await;
        let chapters = vec![seg("a1", &item, "Intro", 10, 20), seg("a2", &item, "Outro", 80, 90)];
        assert!(db.replace_provider_segments(&item, "chapters", &chapters).await.unwrap());
        let plugin = vec![seg("b1", &item, "Recap", 0, 5)];
        assert!(db.replace_provider_segments(&item, "plugin:x", &plugin).await.unwrap());

        let rows = db.list_media_segment_rows(&item).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].segment.segment_type, "Recap", "ordered by start");
        assert_eq!(rows[0].provider_id, "plugin:x");

        // The same segments again change nothing.
        assert!(!db.replace_provider_segments(&item, "chapters", &chapters).await.unwrap());
        // New ones replace the provider's old ones and keep the other provider's.
        let fewer = vec![seg("a3", &item, "Intro", 12, 22)];
        assert!(db.replace_provider_segments(&item, "chapters", &fewer).await.unwrap());
        let rows = db.list_media_segment_rows(&item).await.unwrap();
        let ids: Vec<&str> = rows.iter().map(|r| r.segment.id.as_str()).collect();
        assert_eq!(ids, ["b1", "a3"]);
        // None at all removes the provider's rows.
        assert!(db.replace_provider_segments(&item, "chapters", &[]).await.unwrap());
        assert_eq!(db.list_media_segment_rows(&item).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn segment_providers_by_item() {
        let (db, item) = db_with_item().await;
        db.replace_provider_segments(&item, "chapters", &[seg("a1", &item, "Intro", 10, 20)]).await.unwrap();
        db.replace_provider_segments(&item, "api", &[seg("c1", &item, "Unknown", 30, 40)]).await.unwrap();
        let other = "fedcba9876543210fedcba9876543210".to_string();
        let map = db.segment_providers_for_items(&[item.clone(), other.clone()]).await.unwrap();
        let mut providers = map.get(&item).cloned().unwrap_or_default();
        providers.sort();
        assert_eq!(providers, ["api", "chapters"]);
        assert!(!map.contains_key(&other));
    }

    #[tokio::test]
    async fn imported_segments_keep_their_ids() {
        let (db, item) = db_with_item().await;
        let rows = vec![seg("d1", &item, "Intro", 1, 2)];
        let imported: Vec<MediaSegmentRow> =
            rows.iter().map(|s| MediaSegmentRow { segment: s.clone(), provider_id: "import:abc".into() }).collect();
        let items = [item.clone()];
        assert_eq!(db.replace_imported_segments(&items, &imported).await.unwrap(), 1);
        // Importing the same rows again replaces them instead of adding copies.
        assert_eq!(db.replace_imported_segments(&items, &imported).await.unwrap(), 1);
        let stored = db.list_media_segment_rows(&item).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].provider_id, "import:abc");
        assert!(db.has_imported_segments().await.unwrap());

        // Importing again drops what upstream no longer has, and only imported segments.
        let api = MediaSegmentDto { id: "a".repeat(32), ..rows[0].clone() };
        db.replace_provider_segments(&item, "api", &[api]).await.unwrap();
        assert_eq!(db.replace_imported_segments(&items, &[]).await.unwrap(), 0);
        let stored = db.list_media_segment_rows(&item).await.unwrap();
        assert_eq!(stored.iter().map(|r| r.provider_id.as_str()).collect::<Vec<_>>(), ["api"]);
        assert!(!db.has_imported_segments().await.unwrap());
    }

    #[tokio::test]
    async fn provider_runs_are_remembered_per_item() {
        let (db, item) = db_with_item().await;
        assert!(db.segment_runs_for_provider("plugin:x").await.unwrap().is_empty());
        db.record_segment_run(&item, "plugin:x").await.unwrap();
        db.record_segment_run(&item, "plugin:x").await.unwrap();
        let runs = db.segment_runs_for_provider("plugin:x").await.unwrap();
        assert!(runs.contains(&item));
        assert!(db.segment_runs_for_provider("plugin:y").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn segment_items_are_files_with_media() {
        let (db, item) = db_with_item().await;
        let page = db.list_segment_items(None, 100).await.unwrap();
        assert_eq!(page.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), [item.as_str()]);
        assert!(db.list_segment_items(Some(&item), 100).await.unwrap().is_empty());
        assert_eq!(db.count_segment_items().await.unwrap(), 1);
    }

    /// Pages continue after the last item seen, so items deleted meanwhile skip nothing.
    #[tokio::test]
    async fn segment_item_pages_survive_deletions() {
        let (db, first) = db_with_item().await;
        let lib = db.list_libraries().await.unwrap().remove(0);
        for id in ["1123456789abcdef0123456789abcdef", "2123456789abcdef0123456789abcdef"] {
            let item = ItemRow {
                id: id.into(),
                library_id: lib.id.clone(),
                item_type: "Movie".into(),
                path: Some(format!("/media/{id}.mkv")),
                ..Default::default()
            };
            db.upsert_item(&item).await.unwrap();
        }
        let page = db.list_segment_items(None, 1).await.unwrap();
        assert_eq!(page[0].id, first);
        sqlx::query("DELETE FROM items WHERE id = ?").bind(&first).execute(db.pool()).await.unwrap();
        let next = db.list_segment_items(Some(&first), 1).await.unwrap();
        assert_eq!(next[0].id, "1123456789abcdef0123456789abcdef");
    }

    /// Writers on other connections between a replacement's read and its write must not make
    /// it fail (a read transaction upgraded to a write gets SQLITE_BUSY in WAL mode).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_replacements_do_not_fail() {
        let dir = std::env::temp_dir().join(format!("jf-segments-{}", uuid::Uuid::new_v4().simple()));
        let db = crate::connect(&dir.join("jellyfin.db")).await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &[]).await.unwrap();
        let item = ItemRow {
            id: "0123456789abcdef0123456789abcdef".into(),
            library_id: lib.id.clone(),
            item_type: "Episode".into(),
            path: Some("/media/e.mkv".into()),
            ..Default::default()
        };
        db.upsert_item(&item).await.unwrap();
        let mut writers = Vec::new();
        for t in 0..8i64 {
            let (db, item) = (db.clone(), item.id.clone());
            writers.push(tokio::spawn(async move {
                for i in 0..40i64 {
                    let segs = vec![seg("", &item, "Intro", t * 1000 + i, t * 1000 + i + 10)];
                    db.replace_provider_segments(&item, &format!("plugin:{}", t % 2), &segs).await?;
                    db.record_segment_run(&item, &format!("plugin:{t}")).await?;
                }
                Ok::<_, sqlx::Error>(())
            }));
        }
        for w in writers {
            w.await.unwrap().expect("no writer fails");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
