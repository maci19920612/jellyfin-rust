-- Trickplay sheets made for a video, one row per frame width (upstream TrickplayInfos). No
-- foreign key to items: a row outlives its item until its sheets are deleted from disk.
CREATE TABLE IF NOT EXISTS trickplay_info (
    item_id TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    tile_width INTEGER NOT NULL,
    tile_height INTEGER NOT NULL,
    thumbnail_count INTEGER NOT NULL,
    interval_ms INTEGER NOT NULL,
    bandwidth INTEGER NOT NULL,
    -- The width of the video's decoded frames, which caps the frame width.
    video_width INTEGER NOT NULL DEFAULT 0,
    -- The video file's size and modification time (Unix milliseconds) the sheets were made from.
    source_size INTEGER NOT NULL,
    source_mtime INTEGER NOT NULL,
    -- The "<file name>.trickplay" folder next to the video the sheets are in; NULL when they are
    -- in the server's data folder.
    media_dir TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (item_id, width)
);
