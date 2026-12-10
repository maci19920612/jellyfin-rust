-- Item locks: a locked item keeps its metadata and artwork on rescans and refreshes; a locked
-- field (upstream MetadataField names such as "Name" or "Overview") keeps its value.
ALTER TABLE items ADD COLUMN is_locked INTEGER NOT NULL DEFAULT 0;
ALTER TABLE items ADD COLUMN locked_fields_json TEXT NOT NULL DEFAULT '[]';
