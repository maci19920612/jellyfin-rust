-- API keys are stored as SHA-256 hashes. access_token was the primary key and held the key in
-- plain text, so the table is rebuilt with a numeric row id (upstream's AuthenticationInfo.Id
-- is an int64). access_token becomes a display value (the first 4 characters + '…'); rows
-- copied here keep their plain text and a NULL token_hash until
-- jf_auth::ensure_api_keys_hashed runs at startup.
CREATE TABLE api_keys_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    access_token TEXT NOT NULL,
    token_hash TEXT UNIQUE,
    app_name TEXT NOT NULL,
    date_created TEXT NOT NULL
);

-- Existing keys are numbered from 1 in the order they were created.
INSERT INTO api_keys_new (access_token, token_hash, app_name, date_created)
SELECT access_token, NULL, app_name, date_created FROM api_keys ORDER BY date_created;

DROP TABLE api_keys;
ALTER TABLE api_keys_new RENAME TO api_keys;
