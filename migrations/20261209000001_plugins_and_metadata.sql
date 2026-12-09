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

-- People: one row per person (by name, ignoring case), linked to the items they appear in.
-- items.people_json stays the cast list shown in responses; item_people follows its order.
CREATE TABLE IF NOT EXISTS persons (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    sort_name TEXT NOT NULL,
    overview TEXT,
    birth_date TEXT,
    death_date TEXT,
    production_locations_json TEXT NOT NULL DEFAULT '[]',
    provider_ids_json TEXT NOT NULL DEFAULT '{}',
    primary_image_path TEXT,
    date_modified TEXT NOT NULL,
    -- When providers were last asked about the person (NULL: never; a person page then asks).
    last_refreshed TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_persons_name ON persons(name COLLATE NOCASE);

CREATE TABLE IF NOT EXISTS item_people (
    item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    person_id TEXT NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    role TEXT,
    -- The position in the item's cast list.
    sort_order INTEGER NOT NULL,
    PRIMARY KEY (item_id, sort_order)
);
CREATE INDEX IF NOT EXISTS idx_item_people_person ON item_people(person_id);
