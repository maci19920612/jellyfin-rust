-- Complete Jellyfin Rust SQLite schema

CREATE TABLE IF NOT EXISTS server_config (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    is_admin INTEGER NOT NULL DEFAULT 0,
    is_disabled INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    last_login_date TEXT,
    last_activity_date TEXT
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL,
    token TEXT NOT NULL UNIQUE,
    user_id TEXT NOT NULL,
    client TEXT NOT NULL DEFAULT '',
    device_name TEXT NOT NULL DEFAULT '',
    device_id TEXT NOT NULL DEFAULT '',
    app_version TEXT NOT NULL DEFAULT '',
    last_activity_date TEXT NOT NULL,
    now_playing_item_id TEXT,
    position_ticks INTEGER NOT NULL DEFAULT 0,
    is_paused INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_sessions_token ON sessions(token);
CREATE INDEX IF NOT EXISTS idx_sessions_user_id ON sessions(user_id);

CREATE TABLE IF NOT EXISTS api_keys (
    access_token TEXT PRIMARY KEY NOT NULL,
    app_name TEXT NOT NULL,
    date_created TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS activity_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    overview TEXT,
    short_overview TEXT,
    log_type TEXT NOT NULL,
    item_id TEXT,
    user_id TEXT,
    date_created TEXT NOT NULL,
    severity TEXT NOT NULL DEFAULT 'Information'
);

CREATE TABLE IF NOT EXISTS display_preferences (
    id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    client TEXT NOT NULL,
    prefs_json TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (id, user_id, client)
);

CREATE TABLE IF NOT EXISTS libraries (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    collection_type TEXT NOT NULL DEFAULT 'mixed',
    paths_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS items (
    id TEXT PRIMARY KEY NOT NULL,
    parent_id TEXT,
    library_id TEXT NOT NULL,
    item_type TEXT NOT NULL,
    name TEXT NOT NULL,
    sort_name TEXT NOT NULL,
    original_title TEXT,
    overview TEXT,
    path TEXT UNIQUE,
    container TEXT,
    production_year INTEGER,
    premiere_date TEXT,
    index_number INTEGER,
    parent_index_number INTEGER,
    series_id TEXT,
    series_name TEXT,
    season_id TEXT,
    album_id TEXT,
    album_name TEXT,
    artist_names_json TEXT NOT NULL DEFAULT '[]',
    genres_json TEXT NOT NULL DEFAULT '[]',
    studios_json TEXT NOT NULL DEFAULT '[]',
    people_json TEXT NOT NULL DEFAULT '[]',
    chapters_json TEXT NOT NULL DEFAULT '[]',
    community_rating REAL,
    official_rating TEXT,
    runtime_ticks INTEGER,
    media_streams_json TEXT NOT NULL DEFAULT '[]',
    size_bytes INTEGER,
    date_created TEXT NOT NULL,
    date_modified TEXT NOT NULL,
    FOREIGN KEY (library_id) REFERENCES libraries(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_items_library_id ON items(library_id);
CREATE INDEX IF NOT EXISTS idx_items_parent_id ON items(parent_id);
CREATE INDEX IF NOT EXISTS idx_items_item_type ON items(item_type);
CREATE INDEX IF NOT EXISTS idx_items_series_id ON items(series_id);
CREATE INDEX IF NOT EXISTS idx_items_season_id ON items(season_id);
CREATE INDEX IF NOT EXISTS idx_items_album_id ON items(album_id);
CREATE INDEX IF NOT EXISTS idx_items_sort_name ON items(sort_name);

CREATE TABLE IF NOT EXISTS item_images (
    item_id TEXT NOT NULL,
    image_type TEXT NOT NULL,
    path TEXT NOT NULL,
    PRIMARY KEY (item_id, image_type),
    FOREIGN KEY (item_id) REFERENCES items(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS media_segments (
    id TEXT PRIMARY KEY NOT NULL,
    item_id TEXT NOT NULL,
    segment_type TEXT NOT NULL,
    start_ticks INTEGER NOT NULL,
    end_ticks INTEGER NOT NULL,
    FOREIGN KEY (item_id) REFERENCES items(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS user_item_data (
    user_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    played INTEGER NOT NULL DEFAULT 0,
    play_count INTEGER NOT NULL DEFAULT 0,
    is_favorite INTEGER NOT NULL DEFAULT 0,
    playback_position_ticks INTEGER NOT NULL DEFAULT 0,
    last_played_date TEXT,
    PRIMARY KEY (user_id, item_id),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (item_id) REFERENCES items(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS playlists (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    owner_user_id TEXT NOT NULL,
    media_type TEXT NOT NULL DEFAULT 'Video',
    item_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS collections (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    item_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tuner_hosts (
    id TEXT PRIMARY KEY NOT NULL,
    tuner_type TEXT NOT NULL DEFAULT 'm3u',
    url TEXT NOT NULL,
    friendly_name TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS epg_providers (
    id TEXT PRIMARY KEY NOT NULL,
    provider_type TEXT NOT NULL DEFAULT 'xmltv',
    path_or_url TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS live_tv_channels (
    id TEXT PRIMARY KEY NOT NULL,
    tuner_host_id TEXT NOT NULL,
    name TEXT NOT NULL,
    channel_number TEXT,
    stream_url TEXT NOT NULL,
    logo_url TEXT,
    group_title TEXT,
    tvg_id TEXT,
    FOREIGN KEY (tuner_host_id) REFERENCES tuner_hosts(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS live_tv_programs (
    id TEXT PRIMARY KEY NOT NULL,
    channel_id TEXT NOT NULL,
    name TEXT NOT NULL,
    overview TEXT,
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    FOREIGN KEY (channel_id) REFERENCES live_tv_channels(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS live_tv_timers (
    id TEXT PRIMARY KEY NOT NULL,
    channel_id TEXT NOT NULL,
    program_id TEXT,
    name TEXT NOT NULL,
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'New',
    recording_path TEXT,
    FOREIGN KEY (channel_id) REFERENCES live_tv_channels(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS live_tv_recordings (
    id TEXT PRIMARY KEY NOT NULL,
    channel_id TEXT,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    start_date TEXT NOT NULL,
    end_date TEXT,
    status TEXT NOT NULL DEFAULT 'Completed'
);

CREATE TABLE IF NOT EXISTS plugins (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'Active',
    entry_path TEXT,
    config_json TEXT NOT NULL DEFAULT '{}'
);
