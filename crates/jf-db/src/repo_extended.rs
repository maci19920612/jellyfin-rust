use chrono::Utc;
use jf_model::MediaSegmentDto;
use sqlx::{QueryBuilder, Sqlite};

use crate::models::{
    ActivityLogRow, ApiKeyRow, CollectionRow, EpgProviderRow, ItemAccess, LiveTvChannelRow,
    LiveTvProgramRow, LiveTvRecordingRow, LiveTvTimerRow, PlaylistRow, PluginRow, TunerHostRow,
};
use crate::repo::push_access_filter;
use crate::{new_id, normalize_id, Db};

impl Db {
    // ---- API Keys ----

    /// Stores an API key by its hash; `display` is the masked value listed to admins.
    pub async fn create_api_key(
        &self,
        app_name: &str,
        token_hash: &str,
        display: &str,
    ) -> Result<ApiKeyRow, sqlx::Error> {
        let now = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "INSERT INTO api_keys (access_token, token_hash, app_name, date_created)
             VALUES (?, ?, ?, ?)",
        )
        .bind(display)
        .bind(token_hash)
        .bind(app_name)
        .bind(&now)
        .execute(self.pool())
        .await?;
        Ok(ApiKeyRow {
            id: res.last_insert_rowid(),
            access_token: display.to_string(),
            app_name: app_name.to_string(),
            date_created: now,
        })
    }

    pub async fn list_api_keys(&self) -> Result<Vec<ApiKeyRow>, sqlx::Error> {
        sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, access_token, app_name, date_created FROM api_keys
             ORDER BY date_created DESC",
        )
        .fetch_all(self.pool())
        .await
    }

    pub async fn get_api_key_by_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<ApiKeyRow>, sqlx::Error> {
        sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, access_token, app_name, date_created FROM api_keys WHERE token_hash = ?",
        )
        .bind(token_hash)
        .fetch_optional(self.pool())
        .await
    }

    /// Rows not hashed yet; their `access_token` still holds the full key.
    pub async fn list_unhashed_api_keys(&self) -> Result<Vec<ApiKeyRow>, sqlx::Error> {
        sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, access_token, app_name, date_created FROM api_keys
             WHERE token_hash IS NULL",
        )
        .fetch_all(self.pool())
        .await
    }

    /// Sets the hash and masked display value of a row that is not hashed yet.
    pub async fn set_api_key_hash(
        &self,
        id: i64,
        token_hash: &str,
        display: &str,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            "UPDATE api_keys SET token_hash = ?, access_token = ?
             WHERE id = ? AND token_hash IS NULL",
        )
        .bind(token_hash)
        .bind(display)
        .bind(id)
        .execute(self.pool())
        .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_api_key_by_hash(&self, token_hash: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM api_keys WHERE token_hash = ?")
            .bind(token_hash)
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_api_key_by_id(&self, id: i64) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM api_keys WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Deletes the key with this masked display value if exactly one key has it. Returns how
    /// many keys have it; with more than one, nothing is deleted. Rows not hashed yet are
    /// skipped: their display column still holds the full key.
    pub async fn delete_api_key_by_display(&self, display: &str) -> Result<usize, sqlx::Error> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM api_keys WHERE access_token = ? AND token_hash IS NOT NULL",
        )
        .bind(display)
        .fetch_all(self.pool())
        .await?;
        if let [id] = ids.as_slice() {
            self.delete_api_key_by_id(*id).await?;
        }
        Ok(ids.len())
    }

    // ---- Activity Log ----

    pub async fn add_activity_log(
        &self,
        name: &str,
        log_type: &str,
        user_id: Option<&str>,
        item_id: Option<&str>,
        overview: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO activity_log (name, overview, short_overview, log_type, item_id, user_id, date_created, severity)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'Information')",
        )
        .bind(name)
        .bind(overview)
        .bind(overview)
        .bind(log_type)
        .bind(item_id.map(normalize_id))
        .bind(user_id.map(normalize_id))
        .bind(&now)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn list_activity_log(
        &self,
        start_index: i64,
        limit: i64,
    ) -> Result<(Vec<ActivityLogRow>, i64), sqlx::Error> {
        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM activity_log")
            .fetch_one(self.pool())
            .await?;
        let rows = sqlx::query_as::<_, ActivityLogRow>(
            "SELECT * FROM activity_log ORDER BY id DESC LIMIT ? OFFSET ?",
        )
        .bind(limit)
        .bind(start_index)
        .fetch_all(self.pool())
        .await?;
        Ok((rows, total.0))
    }

    // ---- Display Preferences ----

    pub async fn get_display_preferences(
        &self,
        id: &str,
        user_id: &str,
        client: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT prefs_json FROM display_preferences WHERE id = ? AND user_id = ? AND client = ?",
        )
        .bind(id)
        .bind(normalize_id(user_id))
        .bind(client)
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|r| r.0))
    }

    pub async fn set_display_preferences(
        &self,
        id: &str,
        user_id: &str,
        client: &str,
        prefs_json: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO display_preferences (id, user_id, client, prefs_json) VALUES (?, ?, ?, ?)
             ON CONFLICT(id, user_id, client) DO UPDATE SET prefs_json = excluded.prefs_json",
        )
        .bind(id)
        .bind(normalize_id(user_id))
        .bind(client)
        .bind(prefs_json)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    // ---- Playlists & Collections ----

    pub async fn create_playlist(
        &self,
        name: &str,
        owner_user_id: &str,
        media_type: &str,
        item_ids: &[String],
    ) -> Result<PlaylistRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        let json = serde_json::to_string(item_ids).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO playlists (id, name, owner_user_id, media_type, item_ids_json, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(normalize_id(owner_user_id))
        .bind(media_type)
        .bind(&json)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_playlist(&id).await?.ok_or(sqlx::Error::RowNotFound)
    }

    pub async fn get_playlist(&self, id: &str) -> Result<Option<PlaylistRow>, sqlx::Error> {
        sqlx::query_as::<_, PlaylistRow>("SELECT * FROM playlists WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(self.pool())
            .await
    }

    /// The playlist with this name and owner, if any.
    pub async fn find_playlist(
        &self,
        name: &str,
        owner_user_id: &str,
    ) -> Result<Option<PlaylistRow>, sqlx::Error> {
        sqlx::query_as::<_, PlaylistRow>(
            "SELECT * FROM playlists WHERE name = ? AND owner_user_id = ? ORDER BY created_at LIMIT 1",
        )
        .bind(name)
        .bind(normalize_id(owner_user_id))
        .fetch_optional(self.pool())
        .await
    }

    pub async fn update_playlist_items(
        &self,
        id: &str,
        item_ids: &[String],
    ) -> Result<(), sqlx::Error> {
        let json = serde_json::to_string(item_ids).unwrap_or_else(|_| "[]".into());
        sqlx::query("UPDATE playlists SET item_ids_json = ? WHERE id = ?")
            .bind(json)
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    pub async fn create_collection(
        &self,
        name: &str,
        item_ids: &[String],
    ) -> Result<CollectionRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        let json = serde_json::to_string(item_ids).unwrap_or_else(|_| "[]".into());
        sqlx::query(
            "INSERT INTO collections (id, name, item_ids_json, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(&json)
        .bind(&now)
        .execute(self.pool())
        .await?;
        self.get_collection(&id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    pub async fn get_collection(&self, id: &str) -> Result<Option<CollectionRow>, sqlx::Error> {
        sqlx::query_as::<_, CollectionRow>("SELECT * FROM collections WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(self.pool())
            .await
    }

    /// The collection with this name, if any.
    pub async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> Result<Option<CollectionRow>, sqlx::Error> {
        sqlx::query_as::<_, CollectionRow>(
            "SELECT * FROM collections WHERE name = ? ORDER BY created_at LIMIT 1",
        )
        .bind(name)
        .fetch_optional(self.pool())
        .await
    }

    pub async fn update_collection_items(
        &self,
        id: &str,
        item_ids: &[String],
    ) -> Result<(), sqlx::Error> {
        let json = serde_json::to_string(item_ids).unwrap_or_else(|_| "[]".into());
        sqlx::query("UPDATE collections SET item_ids_json = ? WHERE id = ?")
            .bind(json)
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    // ---- Media Segments ----

    pub async fn list_media_segments(&self, item_id: &str) -> Result<Vec<MediaSegmentDto>, sqlx::Error> {
        let rows: Vec<(String, String, String, i64, i64)> = sqlx::query_as(
            "SELECT id, item_id, segment_type, start_ticks, end_ticks FROM media_segments WHERE item_id = ? ORDER BY start_ticks ASC",
        )
        .bind(normalize_id(item_id))
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, item_id, segment_type, start_ticks, end_ticks)| MediaSegmentDto {
                id,
                item_id,
                segment_type,
                start_ticks,
                end_ticks,
            })
            .collect())
    }

    pub async fn replace_media_segments(
        &self,
        item_id: &str,
        segments: &[MediaSegmentDto],
    ) -> Result<(), sqlx::Error> {
        let norm_item = normalize_id(item_id);
        sqlx::query("DELETE FROM media_segments WHERE item_id = ?")
            .bind(&norm_item)
            .execute(self.pool())
            .await?;
        for seg in segments {
            let seg_id = if seg.id.is_empty() {
                new_id()
            } else {
                seg.id.clone()
            };
            sqlx::query(
                "INSERT INTO media_segments (id, item_id, segment_type, start_ticks, end_ticks) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&seg_id)
            .bind(&norm_item)
            .bind(&seg.segment_type)
            .bind(seg.start_ticks)
            .bind(seg.end_ticks)
            .execute(self.pool())
            .await?;
        }
        Ok(())
    }

    // ---- Distinct Facets (Genres / Studios / Years / People) ----

    /// Distinct values of a JSON list column over the items `access` allows.
    pub async fn list_distinct_json_field(
        &self,
        column: &str,
        access: Option<&ItemAccess>,
    ) -> Result<Vec<String>, sqlx::Error> {
        let sql = match column {
            "genres_json" => {
                "SELECT DISTINCT TRIM(j.value) AS v \
                 FROM items i, json_each(i.genres_json) AS j \
                 WHERE i.genres_json != '[]' AND json_valid(i.genres_json) \
                   AND j.type = 'text' AND TRIM(j.value) != ''"
            }
            "studios_json" => {
                "SELECT DISTINCT TRIM(j.value) AS v \
                 FROM items i, json_each(i.studios_json) AS j \
                 WHERE i.studios_json != '[]' AND json_valid(i.studios_json) \
                   AND j.type = 'text' AND TRIM(j.value) != ''"
            }
            "people_json" => {
                "SELECT DISTINCT TRIM(CASE WHEN j.type = 'text' THEN j.value ELSE json_extract(j.value, '$.Name') END) AS v \
                 FROM items i, json_each(i.people_json) AS j \
                 WHERE i.people_json != '[]' AND json_valid(i.people_json) \
                   AND v IS NOT NULL AND v != ''"
            }
            _ => return Ok(vec![]),
        };
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(sql);
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.push(" ORDER BY v");
        let rows: Vec<(String,)> = qb.build_query_as().fetch_all(self.pool()).await?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    pub async fn count_items_by_type(
        &self,
        access: Option<&ItemAccess>,
    ) -> Result<std::collections::HashMap<String, i64>, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> =
            QueryBuilder::new("SELECT i.item_type, COUNT(*) FROM items i WHERE 1=1");
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.push(" GROUP BY i.item_type");
        let rows: Vec<(String, i64)> = qb.build_query_as().fetch_all(self.pool()).await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn list_distinct_years(
        &self,
        access: Option<&ItemAccess>,
    ) -> Result<Vec<i32>, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT DISTINCT i.production_year FROM items i WHERE i.production_year IS NOT NULL",
        );
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.push(" ORDER BY i.production_year DESC");
        let rows: Vec<(i32,)> = qb.build_query_as().fetch_all(self.pool()).await?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    // ---- Live TV ----

    pub async fn create_tuner_host(
        &self,
        tuner_type: &str,
        url: &str,
        friendly_name: Option<&str>,
    ) -> Result<TunerHostRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO tuner_hosts (id, tuner_type, url, friendly_name, created_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(tuner_type)
        .bind(url)
        .bind(friendly_name)
        .bind(&now)
        .execute(self.pool())
        .await?;
        sqlx::query_as::<_, TunerHostRow>("SELECT * FROM tuner_hosts WHERE id = ?")
            .bind(&id)
            .fetch_one(self.pool())
            .await
    }

    pub async fn list_tuner_hosts(&self) -> Result<Vec<TunerHostRow>, sqlx::Error> {
        sqlx::query_as::<_, TunerHostRow>("SELECT * FROM tuner_hosts ORDER BY created_at ASC")
            .fetch_all(self.pool())
            .await
    }

    pub async fn delete_tuner_host(&self, id: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM tuner_hosts WHERE id = ?")
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn create_epg_provider(
        &self,
        provider_type: &str,
        path_or_url: &str,
    ) -> Result<EpgProviderRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO epg_providers (id, provider_type, path_or_url, created_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(provider_type)
        .bind(path_or_url)
        .bind(&now)
        .execute(self.pool())
        .await?;
        sqlx::query_as::<_, EpgProviderRow>("SELECT * FROM epg_providers WHERE id = ?")
            .bind(&id)
            .fetch_one(self.pool())
            .await
    }

    pub async fn replace_channels_for_tuner(
        &self,
        tuner_host_id: &str,
        channels: &[LiveTvChannelRow],
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM live_tv_channels WHERE tuner_host_id = ?")
            .bind(tuner_host_id)
            .execute(self.pool())
            .await?;
        for ch in channels {
            sqlx::query(
                "INSERT INTO live_tv_channels (id, tuner_host_id, name, channel_number, stream_url, logo_url, group_title, tvg_id)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&ch.id)
            .bind(tuner_host_id)
            .bind(&ch.name)
            .bind(&ch.channel_number)
            .bind(&ch.stream_url)
            .bind(&ch.logo_url)
            .bind(&ch.group_title)
            .bind(&ch.tvg_id)
            .execute(self.pool())
            .await?;
        }
        Ok(())
    }

    pub async fn list_live_tv_channels(&self) -> Result<Vec<LiveTvChannelRow>, sqlx::Error> {
        sqlx::query_as::<_, LiveTvChannelRow>(
            "SELECT * FROM live_tv_channels ORDER BY COALESCE(channel_number, name) ASC",
        )
        .fetch_all(self.pool())
        .await
    }

    pub async fn get_live_tv_channel(&self, id: &str) -> Result<Option<LiveTvChannelRow>, sqlx::Error> {
        sqlx::query_as::<_, LiveTvChannelRow>("SELECT * FROM live_tv_channels WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(self.pool())
            .await
    }

    pub async fn list_live_tv_programs(
        &self,
        channel_id: Option<&str>,
    ) -> Result<Vec<LiveTvProgramRow>, sqlx::Error> {
        match channel_id {
            Some(cid) => {
                sqlx::query_as::<_, LiveTvProgramRow>(
                    "SELECT * FROM live_tv_programs WHERE channel_id = ? ORDER BY start_date ASC",
                )
                .bind(normalize_id(cid))
                .fetch_all(self.pool())
                .await
            }
            None => {
                sqlx::query_as::<_, LiveTvProgramRow>(
                    "SELECT * FROM live_tv_programs ORDER BY start_date ASC LIMIT 500",
                )
                .fetch_all(self.pool())
                .await
            }
        }
    }

    pub async fn create_live_tv_timer(
        &self,
        channel_id: &str,
        program_id: Option<&str>,
        name: &str,
        start_date: &str,
        end_date: &str,
    ) -> Result<LiveTvTimerRow, sqlx::Error> {
        let id = new_id();
        sqlx::query(
            "INSERT INTO live_tv_timers (id, channel_id, program_id, name, start_date, end_date, status)
             VALUES (?, ?, ?, ?, ?, ?, 'New')",
        )
        .bind(&id)
        .bind(normalize_id(channel_id))
        .bind(program_id.map(normalize_id))
        .bind(name)
        .bind(start_date)
        .bind(end_date)
        .execute(self.pool())
        .await?;
        sqlx::query_as::<_, LiveTvTimerRow>("SELECT * FROM live_tv_timers WHERE id = ?")
            .bind(&id)
            .fetch_one(self.pool())
            .await
    }

    pub async fn list_live_tv_timers(&self) -> Result<Vec<LiveTvTimerRow>, sqlx::Error> {
        sqlx::query_as::<_, LiveTvTimerRow>("SELECT * FROM live_tv_timers ORDER BY start_date ASC")
            .fetch_all(self.pool())
            .await
    }

    pub async fn delete_live_tv_timer(&self, id: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM live_tv_timers WHERE id = ?")
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn list_live_tv_recordings(&self) -> Result<Vec<LiveTvRecordingRow>, sqlx::Error> {
        sqlx::query_as::<_, LiveTvRecordingRow>(
            "SELECT * FROM live_tv_recordings ORDER BY start_date DESC",
        )
        .fetch_all(self.pool())
        .await
    }

    // ---- Plugins ----

    pub async fn upsert_plugin(&self, plugin: &PluginRow) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO plugins (id, name, version, description, status, entry_path, config_json)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                version = excluded.version,
                description = excluded.description,
                status = excluded.status,
                entry_path = excluded.entry_path,
                config_json = excluded.config_json",
        )
        .bind(&plugin.id)
        .bind(&plugin.name)
        .bind(&plugin.version)
        .bind(&plugin.description)
        .bind(&plugin.status)
        .bind(&plugin.entry_path)
        .bind(&plugin.config_json)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Records a plugin found on disk. Updates what the manifest says but never the status or
    /// the settings an admin chose; a plugin that was `NotFound` gets `plugin.status` again, as
    /// on its first discovery.
    pub async fn upsert_discovered_plugin(&self, plugin: &PluginRow) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO plugins (id, name, version, description, status, entry_path, config_json,
                                  manifest_json, source, dir_path, last_error)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                version = excluded.version,
                description = excluded.description,
                entry_path = excluded.entry_path,
                manifest_json = excluded.manifest_json,
                source = excluded.source,
                dir_path = excluded.dir_path,
                last_error = excluded.last_error,
                status = CASE WHEN plugins.status = 'NotFound' THEN excluded.status ELSE plugins.status END",
        )
        .bind(normalize_id(&plugin.id))
        .bind(&plugin.name)
        .bind(&plugin.version)
        .bind(&plugin.description)
        .bind(&plugin.status)
        .bind(&plugin.entry_path)
        .bind(&plugin.config_json)
        .bind(&plugin.manifest_json)
        .bind(&plugin.source)
        .bind(&plugin.dir_path)
        .bind(&plugin.last_error)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn get_plugin(&self, id: &str) -> Result<Option<PluginRow>, sqlx::Error> {
        sqlx::query_as::<_, PluginRow>("SELECT * FROM plugins WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(self.pool())
            .await
    }

    pub async fn set_plugin_error(
        &self,
        id: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("UPDATE plugins SET status = ?, last_error = ? WHERE id = ?")
            .bind(status)
            .bind(error)
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn set_plugin_config(&self, id: &str, config_json: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("UPDATE plugins SET config_json = ? WHERE id = ?")
            .bind(config_json)
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Marks every plugin not in `present_ids` as `NotFound`, keeping its row and settings so a
    /// reinstall picks them up again. Returns how many rows changed.
    pub async fn mark_plugins_not_found(&self, present_ids: &[String]) -> Result<u64, sqlx::Error> {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "UPDATE plugins SET status = 'NotFound' WHERE status != 'NotFound'",
        );
        if !present_ids.is_empty() {
            qb.push(" AND id NOT IN (");
            let mut sep = qb.separated(", ");
            for id in present_ids {
                sep.push_bind(normalize_id(id));
            }
            qb.push(")");
        }
        Ok(qb.build().execute(self.pool()).await?.rows_affected())
    }

    pub async fn list_plugins(&self) -> Result<Vec<PluginRow>, sqlx::Error> {
        sqlx::query_as::<_, PluginRow>("SELECT * FROM plugins ORDER BY name ASC")
            .fetch_all(self.pool())
            .await
    }

    pub async fn set_plugin_status(&self, id: &str, status: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("UPDATE plugins SET status = ? WHERE id = ?")
            .bind(status)
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_plugin(&self, id: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM plugins WHERE id = ?")
            .bind(normalize_id(id))
            .execute(self.pool())
            .await?;
        Ok(res.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use crate::connect_in_memory;

    fn discovered(id: &str, version: &str) -> crate::PluginRow {
        crate::PluginRow {
            id: id.into(),
            name: "Example".into(),
            version: version.into(),
            description: "A plugin".into(),
            status: "Active".into(),
            entry_path: Some("/plugins/example/run".into()),
            config_json: "{}".into(),
            manifest_json: r#"{"name":"Example"}"#.into(),
            source: "user".into(),
            dir_path: Some("/plugins/example".into()),
            last_error: None,
        }
    }

    #[tokio::test]
    async fn provider_ids_round_trip_and_lookup() {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &[]).await.unwrap();
        let mut series = crate::ItemRow {
            id: "series1".into(),
            library_id: lib.id.clone(),
            item_type: "Series".into(),
            name: "Example Show".into(),
            sort_name: "example show".into(),
            status: Some("Ended".into()),
            display_order: Some("dvd".into()),
            ..Default::default()
        };
        series.set_provider_ids(&[("Tvdb".to_string(), "81189".to_string())].into());
        db.upsert_item(&series).await.unwrap();
        let mut other = series.clone();
        other.id = "series2".into();
        other.set_provider_ids(&[("Tvdb".to_string(), "1".to_string())].into());
        db.upsert_item(&other).await.unwrap();

        let found = db.find_items_by_provider_id("Series", "Tvdb", "81189").await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "series1");
        assert_eq!(found[0].provider_ids().get("Tvdb").map(String::as_str), Some("81189"));
        assert_eq!(found[0].status.as_deref(), Some("Ended"));
        assert_eq!(found[0].display_order.as_deref(), Some("dvd"));
        assert!(!found[0].is_virtual);
        assert!(db.find_items_by_provider_id("Movie", "Tvdb", "81189").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_bad_provider_key() {
        let db = connect_in_memory().await.unwrap();
        for key in ["a'b", "", "Tvdb.x", "a b"] {
            assert!(db.find_items_by_provider_id("Series", key, "1").await.is_err(), "{key:?}");
        }
    }

    #[tokio::test]
    async fn sync_keeps_status_and_config() {
        let db = connect_in_memory().await.unwrap();
        let id = "445e4c3f6d7f4a46a6456ccc653077bc";
        db.upsert_discovered_plugin(&discovered(id, "1.0.0")).await.unwrap();
        assert!(db.set_plugin_status(id, "Disabled").await.unwrap());
        assert!(db.set_plugin_config(id, r#"{"a":1}"#).await.unwrap());
        db.upsert_discovered_plugin(&discovered(id, "1.1.0")).await.unwrap();
        let row = db.get_plugin(id).await.unwrap().unwrap();
        assert_eq!(row.status, "Disabled");
        assert_eq!(row.config_json, r#"{"a":1}"#);
        assert_eq!(row.version, "1.1.0");
        assert_eq!(row.manifest_json, r#"{"name":"Example"}"#);
    }

    #[tokio::test]
    async fn missing_plugins_are_marked_not_found_and_come_back() {
        let db = connect_in_memory().await.unwrap();
        let (a, b) = ("aaaaaaaa000040008000000000000001", "bbbbbbbb000040008000000000000002");
        db.upsert_discovered_plugin(&discovered(a, "1")).await.unwrap();
        db.upsert_discovered_plugin(&discovered(b, "1")).await.unwrap();
        assert_eq!(db.mark_plugins_not_found(&[a.to_string()]).await.unwrap(), 1);
        assert_eq!(db.get_plugin(b).await.unwrap().unwrap().status, "NotFound");
        assert_eq!(db.get_plugin(a).await.unwrap().unwrap().status, "Active");
        db.upsert_discovered_plugin(&discovered(b, "1")).await.unwrap();
        assert_eq!(db.get_plugin(b).await.unwrap().unwrap().status, "Active");
    }

    #[tokio::test]
    async fn plugin_errors_are_recorded_with_a_status() {
        let db = connect_in_memory().await.unwrap();
        let id = "cccccccc000040008000000000000003";
        db.upsert_discovered_plugin(&discovered(id, "1")).await.unwrap();
        assert!(db.set_plugin_error(id, "Malfunctioned", Some("crashed")).await.unwrap());
        let row = db.get_plugin(id).await.unwrap().unwrap();
        assert_eq!((row.status.as_str(), row.last_error.as_deref()), ("Malfunctioned", Some("crashed")));
        assert!(db.set_plugin_error(id, "Active", None).await.unwrap());
        assert_eq!(db.get_plugin(id).await.unwrap().unwrap().last_error, None);
    }

    #[tokio::test]
    async fn api_keys_activity_log_and_playlists_crud() {
        let db = connect_in_memory().await.unwrap();
        let key = db.create_api_key("Sonarr", "hash_sonarr_1", "tok_…").await.unwrap();
        assert_eq!(key.app_name, "Sonarr");
        assert_eq!(key.id, 1);
        let found = db.get_api_key_by_hash("hash_sonarr_1").await.unwrap().unwrap();
        assert_eq!((found.id, found.access_token.as_str()), (key.id, "tok_…"));
        assert!(!db.delete_api_key_by_hash("no_such_hash").await.unwrap());
        assert!(db.delete_api_key_by_id(key.id).await.unwrap());
        assert!(db.get_api_key_by_hash("hash_sonarr_1").await.unwrap().is_none());

        db.add_activity_log("User login", "AuthenticationSucceeded", None, None, Some("admin"))
            .await
            .unwrap();
        let (logs, total) = db.list_activity_log(0, 10).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(logs[0].name, "User login");

        let pl = db
            .create_playlist("Favorites Mix", "user1", "Video", &["item1".into()])
            .await
            .unwrap();
        assert_eq!(pl.item_ids(), vec!["item1"]);
        db.update_playlist_items(&pl.id, &["item1".into(), "item2".into()])
            .await
            .unwrap();
        assert_eq!(db.get_playlist(&pl.id).await.unwrap().unwrap().item_ids().len(), 2);
    }
}
