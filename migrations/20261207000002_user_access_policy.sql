ALTER TABLE users ADD COLUMN enable_all_folders INTEGER NOT NULL DEFAULT 1;
ALTER TABLE users ADD COLUMN enabled_folders TEXT NOT NULL DEFAULT '[]';
ALTER TABLE users ADD COLUMN max_parental_rating INTEGER NULL;
ALTER TABLE items ADD COLUMN parental_rating_value INTEGER NULL;
