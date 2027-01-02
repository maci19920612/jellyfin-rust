use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::models::{
    ItemAccess, ItemImageRow, ItemLocks, ItemQuery, ItemRow, LibraryRow, SessionPlayback, SessionRow,
    UserItemDataRow, UserRow, VirtualItems,
};
use crate::{new_id, normalize_id};

#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
}

impl Db {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Rewrites the database file without free pages and empties the WAL, so replaced or
    /// dropped content (such as plain-text API keys) does not linger on disk.
    pub async fn vacuum(&self) -> Result<(), sqlx::Error> {
        sqlx::query("VACUUM").execute(&self.pool).await?;
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn ensure_defaults(&self) -> Result<(), sqlx::Error> {
        let defaults = [
            ("server_id", new_id()),
            ("server_name", "Jellyfin Rust".to_string()),
            ("startup_wizard_completed", "false".to_string()),
            ("ui_culture", "en-US".to_string()),
            ("metadata_country", "US".to_string()),
            ("metadata_language", "en".to_string()),
            ("quick_connect_enabled", "true".to_string()),
        ];
        for (k, v) in defaults {
            if self.get_config(k).await?.is_none() {
                self.set_config(k, &v).await?;
            }
        }
        Ok(())
    }

    // ---- Server Config ----

    pub async fn get_config(&self, key: &str) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT value FROM server_config WHERE key = ?")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|r| r.0))
    }

    pub async fn set_config(&self, key: &str, value: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO server_config (key, value) VALUES (?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn is_startup_wizard_completed(&self) -> Result<bool, sqlx::Error> {
        Ok(self.get_config("startup_wizard_completed").await?.as_deref() == Some("true"))
    }

    // ---- Users ----

    pub async fn create_user(
        &self,
        name: &str,
        password_hash: &str,
        is_admin: bool,
    ) -> Result<UserRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO users (id, name, password_hash, is_admin, is_disabled, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(password_hash)
        .bind(is_admin)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        self.get_user_by_id(&id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    /// Inserts `user` with all its fields, unless its id or name is taken. Returns true if a
    /// row was inserted.
    pub async fn insert_user(&self, user: &UserRow) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            "INSERT OR IGNORE INTO users (id, name, password_hash, is_admin, is_disabled,
                is_hidden, enable_all_folders, enabled_folders, max_parental_rating, created_at,
                last_login_date, last_activity_date, display_missing_episodes)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(normalize_id(&user.id))
        .bind(&user.name)
        .bind(&user.password_hash)
        .bind(user.is_admin)
        .bind(user.is_disabled)
        .bind(user.is_hidden)
        .bind(user.enable_all_folders)
        .bind(&user.enabled_folders)
        .bind(user.max_parental_rating)
        .bind(&user.created_at)
        .bind(&user.last_login_date)
        .bind(&user.last_activity_date)
        .bind(user.display_missing_episodes)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Inserts `user` only if no admin exists yet, in a single statement so
    /// concurrent callers cannot both succeed. Returns true if a row was inserted.
    pub async fn create_first_admin(&self, user: &UserRow) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            "INSERT INTO users (id, name, password_hash, is_admin, is_disabled, created_at)
             SELECT ?, ?, ?, 1, 0, ?
             WHERE NOT EXISTS (SELECT 1 FROM users WHERE is_admin = 1)",
        )
        .bind(&user.id)
        .bind(&user.name)
        .bind(&user.password_hash)
        .bind(&user.created_at)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn get_user_by_id(&self, id: &str) -> Result<Option<UserRow>, sqlx::Error> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn get_user_by_name(&self, name: &str) -> Result<Option<UserRow>, sqlx::Error> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE name = ? COLLATE NOCASE")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn list_users(&self) -> Result<Vec<UserRow>, sqlx::Error> {
        sqlx::query_as::<_, UserRow>("SELECT * FROM users ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await
    }

    /// Number of accounts whose stored password is empty (legacy accounts).
    pub async fn count_users_without_password(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE password_hash = ''")
            .fetch_one(&self.pool)
            .await
    }

    pub async fn update_user_password(
        &self,
        user_id: &str,
        password_hash: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(password_hash)
            .bind(normalize_id(user_id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Writes the user's policy. Writes nothing and returns false if the user does not exist
    /// or the change would leave no enabled administrator; the check and the write are one
    /// statement, so concurrent updates cannot both remove the last one.
    pub async fn update_user_policy(
        &self,
        user_id: &str,
        is_admin: bool,
        is_disabled: bool,
        is_hidden: bool,
        enable_all_folders: bool,
        enabled_folders: &[String],
        max_parental_rating: Option<i32>,
    ) -> Result<bool, sqlx::Error> {
        let folders_json = serde_json::to_string(enabled_folders).unwrap_or_else(|_| "[]".into());
        let res = sqlx::query(
            "UPDATE users SET is_admin = ?, is_disabled = ?, is_hidden = ?,
                enable_all_folders = ?, enabled_folders = ?, max_parental_rating = ?
             WHERE id = ?
               AND (? OR is_admin = 0 OR is_disabled = 1
                    OR EXISTS (SELECT 1 FROM users AS other WHERE other.id <> users.id
                               AND other.is_admin = 1 AND other.is_disabled = 0))",
        )
        .bind(is_admin)
        .bind(is_disabled)
        .bind(is_hidden)
        .bind(enable_all_folders)
        .bind(folders_json)
        .bind(max_parental_rating)
        .bind(normalize_id(user_id))
        .bind(is_admin && !is_disabled)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn update_user_login(&self, user_id: &str) -> Result<(), sqlx::Error> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE users SET last_login_date = ?, last_activity_date = ? WHERE id = ?")
            .bind(&now)
            .bind(&now)
            .bind(normalize_id(user_id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Deletes the user. Deletes nothing and returns false if the user does not exist or is the
    /// last enabled administrator; the check and the delete are one statement, like in
    /// `update_user_policy`.
    pub async fn delete_user(&self, user_id: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            "DELETE FROM users WHERE id = ?
               AND (is_admin = 0 OR is_disabled = 1
                    OR EXISTS (SELECT 1 FROM users AS other WHERE other.id <> users.id
                               AND other.is_admin = 1 AND other.is_disabled = 0))",
        )
        .bind(normalize_id(user_id))
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    // ---- Sessions ----

    pub async fn create_session(
        &self,
        user_id: &str,
        token: &str,
        client: &str,
        device_name: &str,
        device_id: &str,
        app_version: &str,
    ) -> Result<SessionRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO sessions (id, token, user_id, client, device_name, device_id, app_version, last_activity_date)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(token)
        .bind(normalize_id(user_id))
        .bind(client)
        .bind(device_name)
        .bind(device_id)
        .bind(app_version)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        self.get_session_by_token(token)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    pub async fn get_session_by_token(&self, token: &str) -> Result<Option<SessionRow>, sqlx::Error> {
        sqlx::query_as::<_, SessionRow>("SELECT * FROM sessions WHERE token = ?")
            .bind(token)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn get_session_by_id(&self, id: &str) -> Result<Option<SessionRow>, sqlx::Error> {
        sqlx::query_as::<_, SessionRow>("SELECT * FROM sessions WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionRow>, sqlx::Error> {
        sqlx::query_as::<_, SessionRow>(
            "SELECT * FROM sessions ORDER BY last_activity_date DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn touch_session(&self, session_id: &str) -> Result<(), sqlx::Error> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE sessions SET last_activity_date = ? WHERE id = ?")
            .bind(&now)
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Records a session's playback report, made at `now`.
    pub async fn update_session_playback(
        &self,
        session_id: &str,
        playback: &SessionPlayback,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let now = now.to_rfc3339();
        sqlx::query(
            "UPDATE sessions
             SET now_playing_item_id = ?, position_ticks = ?, is_paused = ?,
                 audio_stream_index = ?, subtitle_stream_index = ?, media_source_id = ?,
                 play_method = ?, playback_item_id = ?, playback_started_at = ?,
                 stop_requested_at = ?,
                 stop_taken_over_by = CASE WHEN ? THEN stop_taken_over_by END,
                 last_playback_check_in = ?, last_activity_date = ?
             WHERE id = ?",
        )
        .bind(playback.item_id.as_deref().map(normalize_id))
        .bind(playback.position_ticks)
        .bind(playback.is_paused)
        .bind(playback.audio_stream_index)
        .bind(playback.subtitle_stream_index)
        .bind(&playback.media_source_id)
        .bind(&playback.play_method)
        .bind(playback.playback_item_id.as_deref().map(normalize_id))
        .bind(&playback.playback_started_at)
        .bind(&playback.stop_requested_at)
        .bind(playback.stop_requested_at.is_some())
        .bind(&now)
        .bind(&now)
        .bind(session_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Notes that the session was asked to stop, if it plays something, and who took its playback
    /// over, if that is why.
    pub async fn request_session_stop(
        &self,
        session_id: &str,
        taken_over_by: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE sessions SET stop_requested_at = ?, stop_taken_over_by = ?
             WHERE id = ? AND now_playing_item_id IS NOT NULL",
        )
        .bind(Utc::now().to_rfc3339())
        .bind(taken_over_by)
        .bind(session_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Stores a new name of the session's device.
    pub async fn rename_session_device(
        &self,
        session_id: &str,
        device_name: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE sessions SET device_name = ? WHERE id = ?")
            .bind(device_name)
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Notes that the session opened a WebSocket.
    pub async fn mark_session_uses_socket(&self, session_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE sessions SET uses_socket = 1 WHERE id = ? AND uses_socket = 0")
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_session_by_token(&self, token: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM sessions WHERE token = ?")
            .bind(token)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_sessions_for_user(
        &self,
        user_id: &str,
        keep_token: Option<&str>,
    ) -> Result<u64, sqlx::Error> {
        let norm_uid = normalize_id(user_id);
        let res = if let Some(tok) = keep_token {
            sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token != ?")
                .bind(&norm_uid)
                .bind(tok)
                .execute(&self.pool)
                .await?
        } else {
            sqlx::query("DELETE FROM sessions WHERE user_id = ?")
                .bind(&norm_uid)
                .execute(&self.pool)
                .await?
        };
        Ok(res.rows_affected())
    }

    pub async fn delete_device_sessions(&self, device_id: &str) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM sessions WHERE device_id = ?")
            .bind(device_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    // ---- Libraries ----

    pub async fn create_library(
        &self,
        name: &str,
        collection_type: &str,
        paths: &[String],
    ) -> Result<LibraryRow, sqlx::Error> {
        let id = new_id();
        let now = Utc::now().to_rfc3339();
        let paths_json = serde_json::to_string(paths).unwrap_or_else(|_| "[]".to_string());
        sqlx::query(
            "INSERT INTO libraries (id, name, collection_type, paths_json, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(name)
        .bind(collection_type)
        .bind(&paths_json)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        self.get_library_by_id(&id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    pub async fn get_library(&self, id: &str) -> Result<Option<LibraryRow>, sqlx::Error> {
        sqlx::query_as::<_, LibraryRow>("SELECT * FROM libraries WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Replaces the library's options JSON. False when there is no such library.
    pub async fn set_library_options(&self, id: &str, options_json: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("UPDATE libraries SET options_json = ? WHERE id = ?")
            .bind(options_json)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn list_libraries(&self) -> Result<Vec<LibraryRow>, sqlx::Error> {
        sqlx::query_as::<_, LibraryRow>("SELECT * FROM libraries ORDER BY name ASC")
            .fetch_all(&self.pool)
            .await
    }

    pub async fn get_library_by_id(&self, id: &str) -> Result<Option<LibraryRow>, sqlx::Error> {
        sqlx::query_as::<_, LibraryRow>("SELECT * FROM libraries WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn get_library_by_name(&self, name: &str) -> Result<Option<LibraryRow>, sqlx::Error> {
        sqlx::query_as::<_, LibraryRow>("SELECT * FROM libraries WHERE name = ? COLLATE NOCASE")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn update_library_paths(
        &self,
        id: &str,
        paths: &[String],
    ) -> Result<(), sqlx::Error> {
        let paths_json = serde_json::to_string(paths).unwrap_or_else(|_| "[]".to_string());
        sqlx::query("UPDATE libraries SET paths_json = ? WHERE id = ?")
            .bind(paths_json)
            .bind(normalize_id(id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn rename_library(&self, id: &str, new_name: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE libraries SET name = ? WHERE id = ?")
            .bind(new_name)
            .bind(normalize_id(id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_library_by_name(&self, name: &str) -> Result<bool, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let id: Option<(String,)> =
            sqlx::query_as("SELECT id FROM libraries WHERE name = ? COLLATE NOCASE")
                .bind(name)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((id,)) = id else {
            return Ok(false);
        };
        sqlx::query("DELETE FROM libraries WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        // Drop the deleted library from every user's allowed-library list.
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, enabled_folders FROM users")
            .fetch_all(&mut *tx)
            .await?;
        for (uid, json) in rows {
            let mut ids: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
            let before = ids.len();
            ids.retain(|f| crate::normalize_id(f) != id);
            if ids.len() != before {
                sqlx::query("UPDATE users SET enabled_folders = ? WHERE id = ?")
                    .bind(serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()))
                    .bind(uid)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    // ---- Items ----

    pub async fn upsert_item(&self, item: &ItemRow) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO items (
                id, parent_id, library_id, item_type, name, sort_name, original_title,
                overview, path, container, production_year, premiere_date, index_number,
                parent_index_number, series_id, series_name, season_id, album_id, album_name,
                artist_names_json, genres_json, studios_json, people_json, chapters_json,
                community_rating, official_rating, parental_rating_value, runtime_ticks,
                media_streams_json, size_bytes, date_created, date_modified,
                provider_ids_json, tags_json, production_locations_json, status, air_days_json,
                air_time, end_date, display_order, is_virtual, airs_before_season_number,
                airs_before_episode_number, airs_after_season_number, tagline
             ) VALUES (
                ?, ?, ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?,
                ?, ?, ?,
                ?, ?, ?, ?, ?,
                ?, ?, ?, ?, ?,
                ?, ?, ?
             )
             ON CONFLICT(id) DO UPDATE SET
                parent_id = excluded.parent_id,
                library_id = excluded.library_id,
                item_type = excluded.item_type,
                name = excluded.name,
                sort_name = excluded.sort_name,
                original_title = excluded.original_title,
                overview = excluded.overview,
                path = excluded.path,
                container = excluded.container,
                production_year = excluded.production_year,
                premiere_date = excluded.premiere_date,
                index_number = excluded.index_number,
                parent_index_number = excluded.parent_index_number,
                series_id = excluded.series_id,
                series_name = excluded.series_name,
                season_id = excluded.season_id,
                album_id = excluded.album_id,
                album_name = excluded.album_name,
                artist_names_json = excluded.artist_names_json,
                genres_json = excluded.genres_json,
                studios_json = excluded.studios_json,
                people_json = excluded.people_json,
                chapters_json = excluded.chapters_json,
                community_rating = excluded.community_rating,
                official_rating = excluded.official_rating,
                parental_rating_value = excluded.parental_rating_value,
                runtime_ticks = excluded.runtime_ticks,
                media_streams_json = excluded.media_streams_json,
                size_bytes = excluded.size_bytes,
                date_modified = excluded.date_modified,
                provider_ids_json = excluded.provider_ids_json,
                tags_json = excluded.tags_json,
                production_locations_json = excluded.production_locations_json,
                status = excluded.status,
                air_days_json = excluded.air_days_json,
                air_time = excluded.air_time,
                end_date = excluded.end_date,
                display_order = excluded.display_order,
                is_virtual = excluded.is_virtual,
                airs_before_season_number = excluded.airs_before_season_number,
                airs_before_episode_number = excluded.airs_before_episode_number,
                airs_after_season_number = excluded.airs_after_season_number,
                tagline = excluded.tagline",
        )
        .bind(&item.id)
        .bind(&item.parent_id)
        .bind(&item.library_id)
        .bind(&item.item_type)
        .bind(&item.name)
        .bind(&item.sort_name)
        .bind(&item.original_title)
        .bind(&item.overview)
        .bind(&item.path)
        .bind(&item.container)
        .bind(item.production_year)
        .bind(&item.premiere_date)
        .bind(item.index_number)
        .bind(item.parent_index_number)
        .bind(&item.series_id)
        .bind(&item.series_name)
        .bind(&item.season_id)
        .bind(&item.album_id)
        .bind(&item.album_name)
        .bind(&item.artist_names_json)
        .bind(&item.genres_json)
        .bind(&item.studios_json)
        .bind(&item.people_json)
        .bind(&item.chapters_json)
        .bind(item.community_rating)
        .bind(&item.official_rating)
        .bind(
            item.official_rating
                .as_deref()
                .and_then(jf_model::parental_rating_value),
        )
        .bind(item.runtime_ticks)
        .bind(&item.media_streams_json)
        .bind(item.size_bytes)
        .bind(&item.date_created)
        .bind(&item.date_modified)
        .bind(&item.provider_ids_json)
        .bind(&item.tags_json)
        .bind(&item.production_locations_json)
        .bind(&item.status)
        .bind(&item.air_days_json)
        .bind(&item.air_time)
        .bind(&item.end_date)
        .bind(&item.display_order)
        .bind(item.is_virtual)
        .bind(item.airs_before_season_number)
        .bind(item.airs_before_episode_number)
        .bind(item.airs_after_season_number)
        .bind(&item.tagline)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Items of `kind` whose provider id `key` is `value`. `key` must be letters and digits only
    /// (it becomes part of a JSON path).
    pub async fn find_items_by_provider_id(
        &self,
        kind: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<ItemRow>, sqlx::Error> {
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(sqlx::Error::Protocol(format!("invalid provider id key {key:?}")));
        }
        sqlx::query_as::<_, ItemRow>(
            "SELECT * FROM items
             WHERE item_type = ? AND json_extract(provider_ids_json, '$.' || ?) = ?",
        )
        .bind(kind)
        .bind(key)
        .bind(value)
        .fetch_all(&self.pool)
        .await
    }

    /// Fill `parental_rating_value` for rows that have a rating but no value yet
    /// (items scanned before the column existed). Returns the number of rows updated.
    pub async fn backfill_parental_rating_values(&self) -> Result<u64, sqlx::Error> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, official_rating FROM items
             WHERE official_rating IS NOT NULL AND parental_rating_value IS NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut updated = 0;
        for (id, rating) in rows {
            if let Some(v) = jf_model::parental_rating_value(&rating) {
                sqlx::query("UPDATE items SET parental_rating_value = ? WHERE id = ?")
                    .bind(v)
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
                updated += 1;
            }
        }
        Ok(updated)
    }

    pub async fn get_item_by_id(&self, id: &str) -> Result<Option<ItemRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemRow>("SELECT * FROM items WHERE id = ?")
            .bind(normalize_id(id))
            .fetch_optional(&self.pool)
            .await
    }

    /// Like `get_item_by_id`, but `None` when `access` hides the item.
    pub async fn get_item_with_access(
        &self,
        id: &str,
        access: Option<&ItemAccess>,
    ) -> Result<Option<ItemRow>, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> =
            QueryBuilder::new("SELECT i.* FROM items i WHERE i.id = ");
        qb.push_bind(normalize_id(id));
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.build_query_as().fetch_optional(&self.pool).await
    }

    /// Items with the given ids, in the given order; unknown ids are skipped.
    pub async fn get_items_by_ids(&self, ids: &[String]) -> Result<Vec<ItemRow>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let norm: Vec<String> = ids.iter().map(|id| normalize_id(id)).collect();
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT * FROM items WHERE id IN (");
        let mut sep = qb.separated(", ");
        for id in &norm {
            sep.push_bind(id.clone());
        }
        qb.push(")");
        let rows: Vec<ItemRow> = qb.build_query_as().fetch_all(&self.pool).await?;
        let by_id: HashMap<String, ItemRow> =
            rows.into_iter().map(|r| (r.id.clone(), r)).collect();
        Ok(norm.iter().filter_map(|id| by_id.get(id).cloned()).collect())
    }

    /// The subset of `ids` that `access` allows, in one query.
    pub async fn accessible_item_ids(
        &self,
        ids: &[String],
        access: &ItemAccess,
    ) -> Result<HashSet<String>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let mut qb: QueryBuilder<Sqlite> =
            QueryBuilder::new("SELECT i.id FROM items i WHERE i.id IN (");
        let mut sep = qb.separated(", ");
        for id in ids {
            sep.push_bind(id.clone());
        }
        qb.push(")");
        push_access_filter(&mut qb, access);
        let rows: Vec<(String,)> = qb.build_query_as().fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    pub async fn get_item_by_path(&self, path: &str) -> Result<Option<ItemRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemRow>("SELECT * FROM items WHERE path = ?")
            .bind(path)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn delete_item(&self, id: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM items WHERE id = ?")
            .bind(normalize_id(id))
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Every item below `id` through `parent_id` (seasons and episodes of a series, albums and
    /// tracks of an artist), not including `id` itself.
    pub async fn item_descendants(&self, id: &str) -> Result<Vec<ItemRow>, sqlx::Error> {
        let mut out = Vec::new();
        let mut queue = vec![normalize_id(id)];
        while let Some(parent) = queue.pop() {
            let children = sqlx::query_as::<_, ItemRow>("SELECT * FROM items WHERE parent_id = ?")
                .bind(&parent)
                .fetch_all(&self.pool)
                .await?;
            for child in children {
                if child.id != parent && !out.iter().any(|o: &ItemRow| o.id == child.id) {
                    queue.push(child.id.clone());
                    out.push(child);
                }
            }
        }
        Ok(out)
    }

    /// Sets the date the item was added (which `upsert_item` never changes).
    pub async fn set_item_date_created(&self, id: &str, date: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE items SET date_created = ? WHERE id = ?")
            .bind(date)
            .bind(normalize_id(id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The item's locks; no locks for an unknown item.
    pub async fn get_item_locks(&self, id: &str) -> Result<ItemLocks, sqlx::Error> {
        let row: Option<(bool, String)> =
            sqlx::query_as("SELECT is_locked, locked_fields_json FROM items WHERE id = ?")
                .bind(normalize_id(id))
                .fetch_optional(&self.pool)
                .await?;
        Ok(row
            .map(|(is_locked, fields)| ItemLocks {
                is_locked,
                locked_fields: serde_json::from_str(&fields).unwrap_or_default(),
            })
            .unwrap_or_default())
    }

    /// Replaces the item's locks. Returns false if the item does not exist.
    pub async fn set_item_locks(&self, id: &str, locks: &ItemLocks) -> Result<bool, sqlx::Error> {
        let fields = serde_json::to_string(&locks.locked_fields).unwrap_or_else(|_| "[]".into());
        let res = sqlx::query("UPDATE items SET is_locked = ?, locked_fields_json = ? WHERE id = ?")
            .bind(locks.is_locked)
            .bind(fields)
            .bind(normalize_id(id))
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() == 1)
    }

    /// The library's series stored with this folder.
    pub async fn find_series_by_path(&self, library_id: &str, path: &str) -> Result<Option<ItemRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemRow>(
            "SELECT * FROM items WHERE library_id = ? AND item_type = 'Series' AND path = ? LIMIT 1",
        )
        .bind(library_id)
        .bind(path)
        .fetch_optional(&self.pool)
        .await
    }

    /// The library's series whose files were scanned under this series name. The scanner keeps
    /// that name in its episodes' `series_name`, while the series' own name may be a provider's.
    pub async fn find_series_by_scanned_name(
        &self,
        library_id: &str,
        scanned_name: &str,
    ) -> Result<Option<ItemRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemRow>(
            "SELECT * FROM items s
             WHERE s.library_id = ? AND s.item_type = 'Series' AND s.parent_id IS NULL
               AND EXISTS (SELECT 1 FROM items e
                           WHERE e.series_id = s.id AND e.item_type = 'Episode' AND e.is_virtual = 0
                             AND e.series_name = ? COLLATE NOCASE)
             ORDER BY s.date_created LIMIT 1",
        )
        .bind(library_id)
        .bind(scanned_name)
        .fetch_optional(&self.pool)
        .await
    }

    /// Deletes the library's series without a folder whose episodes' files are all gone, with
    /// their seasons and missing-episode placeholders; returns how many series. (A series in a
    /// folder goes with its folder, see [`Self::delete_missing_paths`].)
    pub async fn delete_series_without_files(&self, library_id: &str) -> Result<u64, sqlx::Error> {
        let ids: Vec<(String,)> = sqlx::query_as(
            "SELECT id FROM items s
             WHERE s.library_id = ? AND s.item_type = 'Series' AND s.path IS NULL
               AND NOT EXISTS (SELECT 1 FROM items e
                               WHERE e.series_id = s.id AND e.item_type = 'Episode' AND e.is_virtual = 0)",
        )
        .bind(library_id)
        .fetch_all(&self.pool)
        .await?;
        for (id,) in &ids {
            sqlx::query("DELETE FROM items WHERE series_id = ?").bind(id).execute(&self.pool).await?;
            sqlx::query("DELETE FROM items WHERE id = ?").bind(id).execute(&self.pool).await?;
        }
        Ok(ids.len() as u64)
    }

    pub async fn find_container_item(
        &self,
        library_id: &str,
        item_type: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<ItemRow>, sqlx::Error> {
        match parent_id {
            Some(pid) => {
                sqlx::query_as::<_, ItemRow>(
                    "SELECT * FROM items
                     WHERE library_id = ? AND item_type = ? AND parent_id = ? AND name = ? COLLATE NOCASE",
                )
                .bind(library_id)
                .bind(item_type)
                .bind(pid)
                .bind(name)
                .fetch_optional(&self.pool)
                .await
            }
            None => {
                sqlx::query_as::<_, ItemRow>(
                    "SELECT * FROM items
                     WHERE library_id = ? AND item_type = ? AND parent_id IS NULL AND name = ? COLLATE NOCASE",
                )
                .bind(library_id)
                .bind(item_type)
                .bind(name)
                .fetch_optional(&self.pool)
                .await
            }
        }
    }

    pub async fn query_items(&self, q: &ItemQuery) -> Result<(Vec<ItemRow>, i64), sqlx::Error> {
        let mut count_qb: QueryBuilder<Sqlite> =
            QueryBuilder::new("SELECT COUNT(*) FROM items i ");
        let mut select_qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT i.* FROM items i ");

        let needs_user_join = q.is_favorite.is_some() || q.is_played.is_some();
        if needs_user_join && let Some(ref uid) = q.user_id {
            let norm_uid = normalize_id(uid);
            count_qb
                .push("LEFT JOIN user_item_data u ON u.item_id = i.id AND u.user_id = ")
                .push_bind(norm_uid.clone())
                .push(" ");
            select_qb
                .push("LEFT JOIN user_item_data u ON u.item_id = i.id AND u.user_id = ")
                .push_bind(norm_uid)
                .push(" ");
        }

        count_qb.push("WHERE 1=1");
        select_qb.push("WHERE 1=1");

        apply_filters(&mut count_qb, q);
        apply_filters(&mut select_qb, q);

        let sort_dir = match q.sort_order.as_deref().map(|s| s.to_lowercase()).as_deref() {
            Some("descending") | Some("desc") => "DESC",
            _ => "ASC",
        };
        let order_clause = match q.sort_by.as_deref().unwrap_or("SortName") {
            "DateCreated" => format!("i.date_created {sort_dir}, i.sort_name ASC"),
            "PremiereDate" | "ProductionYear" => {
                format!("COALESCE(i.production_year, 0) {sort_dir}, i.sort_name ASC")
            }
            "IndexNumber" | "ParentIndexNumber" => {
                format!("COALESCE(i.parent_index_number, 0) {sort_dir}, COALESCE(i.index_number, 0) {sort_dir}, i.sort_name ASC")
            }
            "CommunityRating" => {
                format!("COALESCE(i.community_rating, 0) {sort_dir}, i.sort_name ASC")
            }
            "Runtime" => format!("COALESCE(i.runtime_ticks, 0) {sort_dir}, i.sort_name ASC"),
            "Random" => "RANDOM()".to_string(),
            _ => format!("i.sort_name {sort_dir}"),
        };
        select_qb.push(" ORDER BY ").push(order_clause);

        if let Some(limit) = q.limit {
            select_qb.push(" LIMIT ").push_bind(limit);
            if let Some(start) = q.start_index {
                select_qb.push(" OFFSET ").push_bind(start);
            }
        } else if let Some(start) = q.start_index {
            select_qb.push(" LIMIT -1 OFFSET ").push_bind(start);
        }

        let total: (i64,) = count_qb.build_query_as().fetch_one(&self.pool).await?;
        let items: Vec<ItemRow> = select_qb.build_query_as().fetch_all(&self.pool).await?;
        Ok((items, total.0))
    }

    pub async fn get_latest_items(
        &self,
        parent_id: Option<&str>,
        include_types: &[String],
        limit: i64,
        access: Option<&ItemAccess>,
    ) -> Result<Vec<ItemRow>, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT i.* FROM items i WHERE i.is_virtual = 0");
        if let Some(pid) = parent_id {
            let norm = normalize_id(pid);
            qb.push(" AND (i.library_id = ")
                .push_bind(norm.clone())
                .push(" OR i.parent_id = ")
                .push_bind(norm)
                .push(")");
        }
        if !include_types.is_empty() {
            qb.push(" AND i.item_type IN (");
            let mut sep = qb.separated(", ");
            for t in include_types {
                sep.push_bind(t.clone());
            }
            qb.push(")");
        } else {
            qb.push(" AND i.item_type IN ('Movie', 'Series', 'MusicAlbum', 'Audio', 'Episode')");
        }
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.push(" ORDER BY i.date_created DESC LIMIT ").push_bind(limit);
        qb.build_query_as().fetch_all(&self.pool).await
    }

    /// Whether the library has an item with a file or folder somewhere below `folder`.
    pub async fn has_items_below(
        &self,
        library_id: &str,
        folder: &str,
    ) -> Result<bool, sqlx::Error> {
        let prefix = format!("{folder}{}", std::path::MAIN_SEPARATOR);
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM items
             WHERE library_id = ? AND is_virtual = 0 AND substr(path, 1, length(?)) = ?)",
        )
        .bind(library_id)
        .bind(&prefix)
        .bind(&prefix)
        .fetch_one(&self.pool)
        .await
    }

    /// Deletes the library's items whose path is not in `present_paths`, except those at, under
    /// or above one of `kept_paths`: what a scan could not look at. Above, so that a series
    /// stays when the only folder with its episodes cannot be read.
    pub async fn delete_missing_paths(
        &self,
        library_id: &str,
        present_paths: &[String],
        kept_paths: &[String],
    ) -> Result<u64, sqlx::Error> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, path FROM items WHERE library_id = ? AND path IS NOT NULL AND is_virtual = 0")
                .bind(library_id)
                .fetch_all(&self.pool)
                .await?;
        let present: std::collections::HashSet<&str> =
            present_paths.iter().map(|s| s.as_str()).collect();
        let mut removed = 0u64;
        for (id, path) in rows {
            let item = std::path::Path::new(&path);
            let kept = kept_paths.iter().any(|kept| {
                let kept = std::path::Path::new(kept);
                item.starts_with(kept) || kept.starts_with(item)
            });
            if !present.contains(path.as_str()) && !kept {
                sqlx::query("DELETE FROM items WHERE id = ?")
                    .bind(&id)
                    .execute(&self.pool)
                    .await?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    // ---- Missing-episode placeholders ----

    /// Deletes a series' virtual seasons and episodes; returns how many.
    pub async fn delete_virtual_children(&self, series_id: &str) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM items WHERE series_id = ? AND is_virtual = 1")
            .bind(normalize_id(series_id))
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Deletes the virtual episodes at a series' season and episode number (a file now has it).
    pub async fn delete_virtual_episode_at(&self, series_id: &str, season: i32, episode: i32) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            "DELETE FROM items WHERE series_id = ? AND item_type = 'Episode' AND is_virtual = 1
             AND parent_index_number = ? AND index_number = ?",
        )
        .bind(normalize_id(series_id))
        .bind(season)
        .bind(episode)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Deletes a series' virtual seasons that no longer hold any episode; returns how many.
    pub async fn delete_empty_virtual_seasons(&self, series_id: &str) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            "DELETE FROM items WHERE series_id = ? AND item_type = 'Season' AND is_virtual = 1
             AND NOT EXISTS (SELECT 1 FROM items e WHERE e.parent_id = items.id)",
        )
        .bind(normalize_id(series_id))
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// A series' season by number, a real one before a virtual one.
    pub async fn find_season_by_number(&self, series_id: &str, number: i32) -> Result<Option<ItemRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemRow>(
            "SELECT * FROM items WHERE series_id = ? AND item_type = 'Season' AND index_number = ?
             ORDER BY is_virtual ASC LIMIT 1",
        )
        .bind(normalize_id(series_id))
        .bind(number)
        .fetch_optional(&self.pool)
        .await
    }

    /// Makes a placeholder a real item (a file arrived for it).
    pub async fn clear_virtual(&self, item_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE items SET is_virtual = 0 WHERE id = ?")
            .bind(normalize_id(item_id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_user_display_missing_episodes(&self, user_id: &str, on: bool) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET display_missing_episodes = ? WHERE id = ?")
            .bind(on)
            .bind(normalize_id(user_id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ---- Images ----

    pub async fn upsert_item_image(
        &self,
        item_id: &str,
        image_type: &str,
        path: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO item_images (item_id, image_type, path) VALUES (?, ?, ?)
             ON CONFLICT(item_id, image_type) DO UPDATE SET path = excluded.path",
        )
        .bind(item_id)
        .bind(image_type)
        .bind(path)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_item_image(
        &self,
        item_id: &str,
        image_type: &str,
    ) -> Result<Option<ItemImageRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemImageRow>(
            "SELECT * FROM item_images WHERE item_id = ? AND image_type = ? COLLATE NOCASE",
        )
        .bind(normalize_id(item_id))
        .bind(image_type)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn get_item_images(&self, item_id: &str) -> Result<Vec<ItemImageRow>, sqlx::Error> {
        sqlx::query_as::<_, ItemImageRow>("SELECT * FROM item_images WHERE item_id = ?")
            .bind(normalize_id(item_id))
            .fetch_all(&self.pool)
            .await
    }

    pub async fn delete_item_images(
        &self,
        item_id: &str,
        image_type: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let norm = normalize_id(item_id);
        if let Some(kind) = image_type {
            sqlx::query("DELETE FROM item_images WHERE item_id = ? AND image_type = ? COLLATE NOCASE")
                .bind(norm)
                .bind(kind)
                .execute(&self.pool)
                .await?;
        } else {
            sqlx::query("DELETE FROM item_images WHERE item_id = ?")
                .bind(norm)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn get_images_for_items(
        &self,
        item_ids: &[String],
    ) -> Result<HashMap<String, Vec<ItemImageRow>>, sqlx::Error> {
        if item_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut qb: QueryBuilder<Sqlite> =
            QueryBuilder::new("SELECT * FROM item_images WHERE item_id IN (");
        let mut sep = qb.separated(", ");
        for id in item_ids {
            sep.push_bind(id.clone());
        }
        qb.push(")");
        let rows: Vec<ItemImageRow> = qb.build_query_as().fetch_all(&self.pool).await?;
        let mut map: HashMap<String, Vec<ItemImageRow>> = HashMap::new();
        for row in rows {
            map.entry(row.item_id.clone()).or_default().push(row);
        }
        Ok(map)
    }

    // ---- User Item Data ----

    pub async fn get_user_item_data(
        &self,
        user_id: &str,
        item_id: &str,
    ) -> Result<UserItemDataRow, sqlx::Error> {
        let uid = normalize_id(user_id);
        let iid = normalize_id(item_id);
        let row = sqlx::query_as::<_, UserItemDataRow>(
            "SELECT * FROM user_item_data WHERE user_id = ? AND item_id = ?",
        )
        .bind(&uid)
        .bind(&iid)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.unwrap_or_else(|| UserItemDataRow::empty(uid, iid)))
    }

    /// The user's stored data for the item, or `None` when there is no row.
    pub async fn find_user_item_data(
        &self,
        user_id: &str,
        item_id: &str,
    ) -> Result<Option<UserItemDataRow>, sqlx::Error> {
        sqlx::query_as::<_, UserItemDataRow>(
            "SELECT * FROM user_item_data WHERE user_id = ? AND item_id = ?",
        )
        .bind(normalize_id(user_id))
        .bind(normalize_id(item_id))
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn get_user_data_for_items(
        &self,
        user_id: &str,
        item_ids: &[String],
    ) -> Result<HashMap<String, UserItemDataRow>, sqlx::Error> {
        if item_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let uid = normalize_id(user_id);
        let mut qb: QueryBuilder<Sqlite> =
            QueryBuilder::new("SELECT * FROM user_item_data WHERE user_id = ");
        qb.push_bind(uid);
        qb.push(" AND item_id IN (");
        let mut sep = qb.separated(", ");
        for id in item_ids {
            sep.push_bind(id.clone());
        }
        qb.push(")");
        let rows: Vec<UserItemDataRow> = qb.build_query_as().fetch_all(&self.pool).await?;
        Ok(rows.into_iter().map(|r| (r.item_id.clone(), r)).collect())
    }

    pub async fn upsert_user_item_data(
        &self,
        data: &UserItemDataRow,
    ) -> Result<UserItemDataRow, sqlx::Error> {
        sqlx::query(
            "INSERT INTO user_item_data (user_id, item_id, played, play_count, is_favorite, playback_position_ticks, last_played_date)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(user_id, item_id) DO UPDATE SET
                played = excluded.played,
                play_count = excluded.play_count,
                is_favorite = excluded.is_favorite,
                playback_position_ticks = excluded.playback_position_ticks,
                last_played_date = excluded.last_played_date",
        )
        .bind(&data.user_id)
        .bind(&data.item_id)
        .bind(data.played)
        .bind(data.play_count)
        .bind(data.is_favorite)
        .bind(data.playback_position_ticks)
        .bind(&data.last_played_date)
        .execute(&self.pool)
        .await?;
        self.get_user_item_data(&data.user_id, &data.item_id).await
    }

    pub async fn set_item_played(
        &self,
        user_id: &str,
        item_id: &str,
        played: bool,
    ) -> Result<UserItemDataRow, sqlx::Error> {
        let mut data = self.get_user_item_data(user_id, item_id).await?;
        data.played = played;
        if played {
            data.play_count = (data.play_count + 1).max(1);
            data.playback_position_ticks = 0;
            data.last_played_date = Some(Utc::now().to_rfc3339());
        }
        self.upsert_user_item_data(&data).await
    }

    pub async fn set_item_favorite(
        &self,
        user_id: &str,
        item_id: &str,
        is_favorite: bool,
    ) -> Result<UserItemDataRow, sqlx::Error> {
        let mut data = self.get_user_item_data(user_id, item_id).await?;
        data.is_favorite = is_favorite;
        self.upsert_user_item_data(&data).await
    }

    pub async fn update_playback_position(
        &self,
        user_id: &str,
        item_id: &str,
        position_ticks: i64,
        runtime_ticks: Option<i64>,
    ) -> Result<UserItemDataRow, sqlx::Error> {
        let mut data = self.get_user_item_data(user_id, item_id).await?;
        data.last_played_date = Some(Utc::now().to_rfc3339());
        if let Some(rt) = runtime_ticks
            && rt > 0
            && position_ticks * 100 >= rt * 90
        {
            // Once per watching: the reports after this one find the position at 0.
            if !data.played || data.playback_position_ticks > 0 {
                data.play_count = (data.play_count + 1).max(1);
            }
            data.played = true;
            data.playback_position_ticks = 0;
            return self.upsert_user_item_data(&data).await;
        }
        data.playback_position_ticks = position_ticks;
        self.upsert_user_item_data(&data).await
    }

    /// When the playback started that last set the user's position of the item; none if no
    /// playback report ever did.
    pub async fn position_playback_started_at(
        &self,
        user_id: &str,
        item_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let started_at: Option<Option<String>> = sqlx::query_scalar(
            "SELECT position_playback_started_at FROM user_item_data
             WHERE user_id = ? AND item_id = ?",
        )
        .bind(normalize_id(user_id))
        .bind(normalize_id(item_id))
        .fetch_optional(&self.pool)
        .await?;
        Ok(started_at.flatten())
    }

    pub async fn set_position_playback_started_at(
        &self,
        user_id: &str,
        item_id: &str,
        started_at: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE user_item_data SET position_playback_started_at = ?
             WHERE user_id = ? AND item_id = ?",
        )
        .bind(started_at)
        .bind(normalize_id(user_id))
        .bind(normalize_id(item_id))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_resume_items(
        &self,
        user_id: &str,
        limit: i64,
        access: Option<&ItemAccess>,
    ) -> Result<Vec<ItemRow>, sqlx::Error> {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
            "SELECT i.* FROM items i
             INNER JOIN user_item_data u ON u.item_id = i.id AND u.user_id = ",
        );
        qb.push_bind(normalize_id(user_id))
            .push(" WHERE u.playback_position_ticks > 0 AND u.played = 0");
        if let Some(access) = access {
            push_access_filter(&mut qb, access);
        }
        qb.push(" ORDER BY u.last_played_date DESC LIMIT ").push_bind(limit);
        qb.build_query_as().fetch_all(&self.pool).await
    }
}

/// SQL for an item's rating value, falling back to its series' value (seasons and episodes).
const EFFECTIVE_RATING_SQL: &str = "COALESCE(i.parental_rating_value, \
     (SELECT s.parental_rating_value FROM items s WHERE s.id = i.series_id))";

/// Appends `access` restrictions for a query over `items i`. All values are bound.
pub(crate) fn push_access_filter(qb: &mut QueryBuilder<'_, Sqlite>, access: &ItemAccess) {
    if let Some(ref library_ids) = access.library_ids {
        if library_ids.is_empty() {
            qb.push(" AND 0");
        } else {
            qb.push(" AND i.library_id IN (");
            let mut sep = qb.separated(", ");
            for id in library_ids {
                sep.push_bind(id.clone());
            }
            qb.push(")");
        }
    }
    if let Some(max) = access.max_parental_rating {
        qb.push(format!(
            " AND ({EFFECTIVE_RATING_SQL} IS NULL OR {EFFECTIVE_RATING_SQL} <= "
        ))
        .push_bind(max)
        .push(")");
    }
}

fn apply_filters(qb: &mut QueryBuilder<'_, Sqlite>, q: &ItemQuery) {
    if !q.person_ids.is_empty() {
        qb.push(" AND i.id IN (SELECT ip.item_id FROM item_people ip WHERE ip.person_id IN (");
        let mut sep = qb.separated(", ");
        for id in &q.person_ids {
            sep.push_bind(normalize_id(id));
        }
        qb.push("))");
    }
    match q.virtual_items {
        VirtualItems::Hide => {
            qb.push(" AND i.is_virtual = 0");
        }
        VirtualItems::Only => {
            qb.push(" AND i.is_virtual = 1");
        }
        VirtualItems::Show => {}
    }
    if let Some(ref lib_id) = q.library_id {
        qb.push(" AND i.library_id = ")
            .push_bind(normalize_id(lib_id));
    }
    if let Some(ref parent_id) = q.parent_id {
        let norm = normalize_id(parent_id);
        if q.recursive {
            qb.push(" AND (i.library_id = ")
                .push_bind(norm.clone())
                .push(" OR i.parent_id = ")
                .push_bind(norm.clone())
                .push(" OR i.series_id = ")
                .push_bind(norm.clone())
                .push(" OR i.season_id = ")
                .push_bind(norm.clone())
                .push(" OR i.album_id = ")
                .push_bind(norm)
                .push(")");
        } else {
            qb.push(" AND (i.parent_id = ")
                .push_bind(norm.clone())
                .push(" OR (i.parent_id IS NULL AND i.library_id = ")
                .push_bind(norm)
                .push("))");
        }
    }
    if !q.include_item_types.is_empty() {
        qb.push(" AND i.item_type IN (");
        let mut sep = qb.separated(", ");
        for t in &q.include_item_types {
            sep.push_bind(t.clone());
        }
        qb.push(")");
    }
    if !q.exclude_item_types.is_empty() {
        qb.push(" AND i.item_type NOT IN (");
        let mut sep = qb.separated(", ");
        for t in &q.exclude_item_types {
            sep.push_bind(t.clone());
        }
        qb.push(")");
    }
    if let Some(ref term) = q.search_term
        && !term.is_empty()
    {
        let pattern = format!("%{}%", term);
        qb.push(" AND (i.name LIKE ")
            .push_bind(pattern.clone())
            .push(" COLLATE NOCASE OR i.original_title LIKE ")
            .push_bind(pattern)
            .push(" COLLATE NOCASE)");
    }
    if let Some(ref sid) = q.series_id {
        qb.push(" AND i.series_id = ").push_bind(normalize_id(sid));
    }
    if let Some(ref sid) = q.season_id {
        qb.push(" AND i.season_id = ").push_bind(normalize_id(sid));
    }
    if let Some(ref aid) = q.album_id {
        qb.push(" AND i.album_id = ").push_bind(normalize_id(aid));
    }
    if let Some(fav) = q.is_favorite {
        if fav {
            qb.push(" AND COALESCE(u.is_favorite, 0) = 1");
        } else {
            qb.push(" AND COALESCE(u.is_favorite, 0) = 0");
        }
    }
    if let Some(played) = q.is_played {
        if played {
            qb.push(" AND COALESCE(u.played, 0) = 1");
        } else {
            qb.push(" AND COALESCE(u.played, 0) = 0");
        }
    }
    for genre in &q.genres {
        let pattern = format!("%\"{}\"%", genre);
        qb.push(" AND i.genres_json LIKE ")
            .push_bind(pattern)
            .push(" COLLATE NOCASE");
    }
    if !q.years.is_empty() {
        qb.push(" AND i.production_year IN (");
        let mut sep = qb.separated(", ");
        for y in &q.years {
            sep.push_bind(*y);
        }
        qb.push(")");
    }
    if let Some(ref access) = q.access {
        push_access_filter(qb, access);
    }
}

#[cfg(test)]
mod tests {
    use crate::connect_in_memory;
    use crate::models::{ItemLocks, ItemRow};

    /// Runs everywhere, unlike a scan of an unreadable folder, which root can read.
    #[tokio::test]
    async fn kept_paths_keep_what_is_at_under_and_above_them() {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &["/shows".into()]).await.unwrap();
        for (n, path) in [
            "/shows/A",
            "/shows/A/Season 01/e1.mkv",
            "/shows/A/Season 02/e2.mkv",
            "/shows/AB",
            "/shows/B/e3.mkv",
        ]
        .iter()
        .enumerate()
        {
            let mut row = item(&format!("item{n}"), &lib.id, "Episode", None);
            row.path = Some(path.to_string());
            db.upsert_item(&row).await.unwrap();
        }

        let kept = ["/shows/A/Season 01".to_string()];
        assert_eq!(db.delete_missing_paths(&lib.id, &[], &kept).await.unwrap(), 3);

        let mut left: Vec<String> = sqlx::query_scalar("SELECT path FROM items")
            .fetch_all(db.pool())
            .await
            .unwrap();
        left.sort();
        assert_eq!(left, ["/shows/A", "/shows/A/Season 01/e1.mkv"]);
    }

    fn item(id: &str, library_id: &str, item_type: &str, parent: Option<&str>) -> ItemRow {
        ItemRow {
            id: id.into(),
            parent_id: parent.map(Into::into),
            library_id: library_id.into(),
            item_type: item_type.into(),
            name: id.into(),
            sort_name: id.into(),
            date_created: "2026-01-01T00:00:00Z".into(),
            date_modified: "2026-01-01T00:00:00Z".into(),
            ..ItemRow::default()
        }
    }

    #[tokio::test]
    async fn item_descendants_walks_parent_links() {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Shows", "tvshows", &[]).await.unwrap();
        for row in [
            item("s1", &lib.id, "Series", None),
            item("s1a", &lib.id, "Season", Some("s1")),
            item("s1b", &lib.id, "Season", Some("s1")),
            item("e1", &lib.id, "Episode", Some("s1a")),
            item("e2", &lib.id, "Episode", Some("s1b")),
            item("s2", &lib.id, "Series", None),
            item("s2a", &lib.id, "Season", Some("s2")),
        ] {
            db.upsert_item(&row).await.unwrap();
        }
        let mut ids: Vec<String> = db
            .item_descendants("s1")
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["e1", "e2", "s1a", "s1b"]);
        assert!(db.item_descendants("e1").await.unwrap().is_empty());
    }

    pub(crate) fn sample_item(id: &str, library_id: &str) -> ItemRow {
        ItemRow {
            id: id.into(),
            parent_id: None,
            library_id: library_id.into(),
            item_type: "Movie".into(),
            name: "Original".into(),
            sort_name: "original".into(),
            original_title: Some("Original Title".into()),
            overview: Some("Original overview".into()),
            path: Some(format!("/media/{id}.mkv")),
            container: Some("mkv".into()),
            production_year: Some(2001),
            premiere_date: Some("2001-01-01".into()),
            index_number: None,
            parent_index_number: None,
            series_id: None,
            series_name: None,
            season_id: None,
            album_id: None,
            album_name: None,
            artist_names_json: "[]".into(),
            genres_json: r#"["Drama"]"#.into(),
            studios_json: r#"["Studio"]"#.into(),
            people_json: "[]".into(),
            chapters_json: "[]".into(),
            community_rating: Some(7.0),
            official_rating: Some("PG".into()),
            runtime_ticks: Some(100),
            media_streams_json: "[]".into(),
            size_bytes: Some(10),
            date_created: "2020-01-01T00:00:00+00:00".into(),
            date_modified: "2020-01-01T00:00:00+00:00".into(),
            ..ItemRow::default()
        }
    }

    fn changed(original: &ItemRow) -> ItemRow {
        let mut t = original.clone();
        t.name = "Changed".into();
        t.sort_name = "changed".into();
        t.original_title = Some("Changed Title".into());
        t.overview = Some("Changed overview".into());
        t.production_year = Some(2002);
        t.premiere_date = Some("2002-02-02".into());
        t.genres_json = r#"["Comedy"]"#.into();
        t.studios_json = r#"["Other"]"#.into();
        t.people_json = r#"[{"Name":"Someone"}]"#.into();
        t.community_rating = Some(9.0);
        t.official_rating = Some("R".into());
        t.runtime_ticks = Some(200);
        t
    }

    #[tokio::test]
    async fn item_locks_round_trip_and_survive_upsert() {
        let db = connect_in_memory().await.unwrap();
        let lib = db.create_library("Movies", "movies", &[]).await.unwrap();
        let item = sample_item("a1", &lib.id);
        db.upsert_item(&item).await.unwrap();
        assert_eq!(db.get_item_locks("a1").await.unwrap(), ItemLocks::default());

        let locks = ItemLocks {
            is_locked: true,
            locked_fields: vec!["Name".into(), "Overview".into()],
        };
        assert!(db.set_item_locks("a1", &locks).await.unwrap());
        db.upsert_item(&item).await.unwrap();
        assert_eq!(db.get_item_locks("a1").await.unwrap(), locks);
        assert!(!db.set_item_locks("missing", &locks).await.unwrap());
    }

    #[tokio::test]
    async fn insert_user_keeps_id_and_ignores_taken_id() {
        let db = connect_in_memory().await.unwrap();
        let mut user = crate::models::UserRow {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "imported".into(),
            password_hash: String::new(),
            is_admin: true,
            is_disabled: false,
            is_hidden: true,
            enable_all_folders: false,
            enabled_folders: r#"["lib1"]"#.into(),
            max_parental_rating: Some(13),
            created_at: "2024-01-01T00:00:00+00:00".into(),
            last_login_date: Some("2024-02-01T00:00:00+00:00".into()),
            last_activity_date: None,
            display_missing_episodes: true,
        };
        assert!(db.insert_user(&user).await.unwrap());
        let stored = db.get_user_by_id(&user.id).await.unwrap().unwrap();
        assert_eq!(stored.name, "imported");
        assert!(stored.is_admin && stored.is_hidden && !stored.enable_all_folders);
        assert_eq!(stored.enabled_folder_ids(), vec!["lib1"]);
        assert_eq!(stored.max_parental_rating, Some(13));
        assert_eq!(stored.last_login_date, user.last_login_date);
        assert!(stored.display_missing_episodes);

        user.name = "other".into();
        assert!(!db.insert_user(&user).await.unwrap());
    }

    #[test]
    fn restore_locked_copies_field_locked_values() {
        let original = sample_item("a1", "lib");
        let mut target = changed(&original);
        let locks = ItemLocks {
            is_locked: false,
            locked_fields: vec!["name".into(), "Cast".into(), "Runtime".into()],
        };
        assert!(locks.is_field_locked("Name"));
        assert!(!locks.is_field_locked("Overview"));
        locks.restore_locked(&mut target, &original);
        assert_eq!(target.name, "Original");
        assert_eq!(target.sort_name, "original");
        assert_eq!(target.people_json, "[]");
        assert_eq!(target.runtime_ticks, Some(100));
        assert_eq!(target.overview.as_deref(), Some("Changed overview"));
        assert_eq!(target.genres_json, r#"["Comedy"]"#);
    }

    #[test]
    fn restore_locked_covers_provider_fields() {
        let mut original = sample_item("a1", "lib");
        original.tags_json = r#"["Mine"]"#.into();
        original.production_locations_json = r#"["Here"]"#.into();
        original.tagline = Some("Own tagline".into());
        original.status = Some("Ended".into());
        original.air_days_json = r#"["Monday"]"#.into();
        original.air_time = Some("20:00".into());
        original.end_date = Some("2010-01-01".into());
        original.airs_before_season_number = Some(2);
        original.airs_before_episode_number = Some(3);
        original.airs_after_season_number = Some(1);
        let changed = |o: &ItemRow| ItemRow {
            tags_json: r#"["Theirs"]"#.into(),
            production_locations_json: r#"["There"]"#.into(),
            tagline: Some("Their tagline".into()),
            status: Some("Continuing".into()),
            air_days_json: r#"["Friday"]"#.into(),
            air_time: Some("21:00".into()),
            end_date: None,
            airs_before_season_number: None,
            airs_before_episode_number: None,
            airs_after_season_number: None,
            ..o.clone()
        };

        let fields = ItemLocks { is_locked: false, locked_fields: vec!["Tags".into(), "ProductionLocations".into()] };
        let mut target = changed(&original);
        fields.restore_locked(&mut target, &original);
        assert_eq!(target.tags_json, original.tags_json);
        assert_eq!(target.production_locations_json, original.production_locations_json);
        assert_eq!(target.tagline.as_deref(), Some("Their tagline"));

        let item = ItemLocks { is_locked: true, locked_fields: vec![] };
        let mut target = changed(&original);
        item.restore_locked(&mut target, &original);
        assert_eq!(target.tags_json, original.tags_json);
        assert_eq!(target.production_locations_json, original.production_locations_json);
        assert_eq!(target.tagline, original.tagline);
        assert_eq!(target.status, original.status);
        assert_eq!(target.air_days_json, original.air_days_json);
        assert_eq!(target.air_time, original.air_time);
        assert_eq!(target.end_date, original.end_date);
        assert_eq!(target.airs_before_season_number, Some(2));
        assert_eq!(target.airs_before_episode_number, Some(3));
        assert_eq!(target.airs_after_season_number, Some(1));
    }

    #[test]
    fn restore_locked_item_lock_keeps_runtime_unlocked() {
        let original = sample_item("a1", "lib");
        let mut target = changed(&original);
        let locks = ItemLocks {
            is_locked: true,
            locked_fields: vec![],
        };
        assert!(locks.is_field_locked("Overview"));
        locks.restore_locked(&mut target, &original);
        assert_eq!(target.name, "Original");
        assert_eq!(target.original_title.as_deref(), Some("Original Title"));
        assert_eq!(target.overview.as_deref(), Some("Original overview"));
        assert_eq!(target.production_year, Some(2001));
        assert_eq!(target.premiere_date.as_deref(), Some("2001-01-01"));
        assert_eq!(target.genres_json, r#"["Drama"]"#);
        assert_eq!(target.studios_json, r#"["Studio"]"#);
        assert_eq!(target.community_rating, Some(7.0));
        assert_eq!(target.official_rating.as_deref(), Some("PG"));
        assert_eq!(target.runtime_ticks, Some(200));
    }
}
