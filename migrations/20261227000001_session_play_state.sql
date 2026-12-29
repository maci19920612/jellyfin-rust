-- What a session's last playback report said beyond the item and position, as upstream's PlayState.
ALTER TABLE sessions ADD COLUMN audio_stream_index INTEGER;
ALTER TABLE sessions ADD COLUMN subtitle_stream_index INTEGER;
ALTER TABLE sessions ADD COLUMN media_source_id TEXT;
ALTER TABLE sessions ADD COLUMN play_method TEXT;
-- When the session last sent a playback report.
ALTER TABLE sessions ADD COLUMN last_playback_check_in TEXT;
-- The session's playback, also after it stopped: its item and when it started.
ALTER TABLE sessions ADD COLUMN playback_item_id TEXT;
ALTER TABLE sessions ADD COLUMN playback_started_at TEXT;
-- When the session was asked to stop; null once it stopped or started another playback.
ALTER TABLE sessions ADD COLUMN stop_requested_at TEXT;
-- Whether the session ever opened a WebSocket, on which it gets playback commands.
ALTER TABLE sessions ADD COLUMN uses_socket INTEGER NOT NULL DEFAULT 0;
-- When the playback started that last set the user's position of the item.
ALTER TABLE user_item_data ADD COLUMN position_playback_started_at TEXT;
