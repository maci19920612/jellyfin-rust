//! The integration tests of jf-api, linked as one binary. Each module is one area; run one with
//! `cargo test -p jf-api --test integration <module>::<test>`. A new file has to be listed here.

mod common;

mod artwork_providers;
mod bitrate_test;
mod build_commit;
mod delete_media;
mod e2e_controllers;
mod identify;
mod item_locks;
mod library_options;
mod library_scan;
mod media_segments;
mod missing;
mod people;
mod playback_info_profile;
mod playback_transfer;
mod plugin_tasks;
mod plugins_api;
mod refresh;
mod remote_images;
mod scheduler;
mod screen_grab;
mod security_access;
mod security_auth;
mod security_headers;
mod security_paths;
mod security_setup;
mod security_tokens;
mod security_transcode;
mod security_users;
mod security_ws;
mod segment_providers;
mod stream_progress;
mod subtitle_formats;
mod swagger;
mod trickplay;
mod trickplay_settings;
