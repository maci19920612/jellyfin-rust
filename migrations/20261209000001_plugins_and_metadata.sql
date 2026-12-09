-- Plugin registry: the manifest as discovered, where it came from, and the last error.
ALTER TABLE plugins ADD COLUMN manifest_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE plugins ADD COLUMN source TEXT NOT NULL DEFAULT 'user';
ALTER TABLE plugins ADD COLUMN dir_path TEXT;
ALTER TABLE plugins ADD COLUMN last_error TEXT;
