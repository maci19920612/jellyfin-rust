-- Plugin registry: the manifest as discovered, where it came from, and the last error.
ALTER TABLE plugins ADD COLUMN manifest_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE plugins ADD COLUMN source TEXT NOT NULL DEFAULT 'user';
ALTER TABLE plugins ADD COLUMN dir_path TEXT;
ALTER TABLE plugins ADD COLUMN last_error TEXT;

-- Item metadata from providers: provider ids, series and episode details, missing (virtual) items.
ALTER TABLE items ADD COLUMN provider_ids_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE items ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE items ADD COLUMN production_locations_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE items ADD COLUMN status TEXT;
ALTER TABLE items ADD COLUMN air_days_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE items ADD COLUMN air_time TEXT;
ALTER TABLE items ADD COLUMN end_date TEXT;
ALTER TABLE items ADD COLUMN display_order TEXT;
ALTER TABLE items ADD COLUMN is_virtual INTEGER NOT NULL DEFAULT 0;
ALTER TABLE items ADD COLUMN airs_before_season_number INTEGER;
ALTER TABLE items ADD COLUMN airs_before_episode_number INTEGER;
ALTER TABLE items ADD COLUMN airs_after_season_number INTEGER;
ALTER TABLE items ADD COLUMN tagline TEXT;
ALTER TABLE collections ADD COLUMN provider_ids_json TEXT NOT NULL DEFAULT '{}';
CREATE INDEX IF NOT EXISTS idx_items_is_virtual ON items(series_id, is_virtual);

-- Per-library options: the order of metadata and image providers, and the disabled ones.
ALTER TABLE libraries ADD COLUMN options_json TEXT NOT NULL DEFAULT '{}';

-- Per-user: show missing-episode placeholders within seasons (off by default, as upstream).
ALTER TABLE users ADD COLUMN display_missing_episodes INTEGER NOT NULL DEFAULT 0;
