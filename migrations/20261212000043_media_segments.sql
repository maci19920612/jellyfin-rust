-- Media segments: which provider stored each one, so a provider's run replaces only its own:
-- `chapters` (chapter names), `plugin:<plugin id>`, `api` (POST /MediaSegments) or
-- `import:<upstream SegmentProviderId>`. Rows from before this migration came from the API.
ALTER TABLE media_segments ADD COLUMN provider_id TEXT NOT NULL DEFAULT 'api';
CREATE INDEX IF NOT EXISTS idx_media_segments_item ON media_segments(item_id, provider_id);

-- When a segment provider last answered for an item, so library scans ask plugins only about
-- items they have not seen (a refresh or the Media Segment Scan task asks again).
CREATE TABLE IF NOT EXISTS media_segment_runs (
    item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    ran_at TEXT NOT NULL,
    PRIMARY KEY (item_id, provider_id)
);
CREATE INDEX IF NOT EXISTS idx_media_segment_runs_provider ON media_segment_runs(provider_id);
