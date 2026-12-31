# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Working rules

- **Test every change manually through `./start.sh`.** Unit tests, or a `jf-server` you started by hand, are not enough. Run `./start.sh` after the change and check the behaviour through the server it starts: the API, and Chrome for anything in the web client.
  - Use your own port, data and media folders so you never touch a running instance: `./start.sh --host 127.0.0.1 --port 8150 --data-dir <scratch>/data --media <scratch>/media`.
  - `start.sh` runs `$ROOT_DIR/target/release/jf-server` from a fixed path. If you build with `CARGO_TARGET_DIR` set, it starts an old binary or none. Let it build into `./target` (a symlink to a scratch build folder is fine).
- **Bug reports:**
  - Investigate first, and reproduce the bug: through `start.sh`, the database or the logs.
  - If you can confirm it, write a test that fails because of it, and run it to see it fail for that reason.
  - Then fix the bug and rerun the test and the gates.
- **Before every commit, run the compile gate and the test gate** on the exact tree you commit, from the repository root:
  1. `cargo build --workspace --all-targets --locked` (no new warnings)
  2. `cargo test --workspace --locked --no-fail-fast`
  3. If anything under `crates/jf-web` changed: `cargo test --locked` and `trunk build --release` inside `crates/jf-web`.

  CI runs the same commands (`.github/workflows/ci.yml`); a PR to `main` can only merge when both checks pass.
- **Before every push, start a review agent to find sensitive information in the outgoing commits.** The repository is public.
  - It reviews every commit that will leave the machine (`git log <remote>..HEAD`): author and committer, message, and every added line of the diff.
  - It looks for emails, LAN or public IPs, hostnames, device names, home-directory paths, user names, passwords, tokens or keys, and real media or library names.
  - If it finds any, fix the commits locally (amend or rebase), rerun the gates, and review again before pushing; never fix it after the push.

## Commands

```bash
./start.sh                                    # trunk build + release jf-server, serves on :8096 (see --help)
./start.sh --debug                            # debug jf-server, which also serves Swagger UI at /swagger
cargo test -p jf-library --lib rescans_        # unit tests of one crate, filtered by name
cargo test -p jf-api --test integration delete_media::   # one area of the integration tests (crates/jf-api/tests/integration/)
cargo clippy --workspace --all-targets -- -D warnings
cd crates/jf-web && cargo test --locked && trunk build --release   # web client: tests, then dist/
./build-release.sh [--plugin tvdb]            # Docker image bundle in release-v<version>/
```

- **Prerequisites:** FFmpeg 7 development libraries, `pkg-config` and `clang`; on a Mac, `brew install ffmpeg pkg-config`.
- **macOS-only cargo config:** `.cargo/config.toml` points `FFMPEG_DIR` and `SDKROOT` at Homebrew and Xcode. CI deletes it.
- **Web client:** `crates/jf-web` is excluded from the workspace. It has its own `Cargo.lock` and `crates/jf-web/target`, and is built with trunk for `wasm32-unknown-unknown`.

## Architecture

A Jellyfin-compatible server: the REST and WebSocket API follows upstream Jellyfin's names and shapes so that upstream clients work. Its own web client is a Yew/WASM single-page app.

- **`jf-server`** is the only binary. `main` parses the CLI, environment and `config.toml`, builds `jf_api::state::AppState` and serves `jf_api::build_router`, with the web client's `dist/` at `/web`. The same binary has two hidden modes, checked before anything else starts:
  - `jf-server __media-worker` runs one FFmpeg job: probe, thumbnail, transcode or trickplay.
  - `jf-server __plugin-launch` sandboxes itself and becomes a plugin.
  
  With `media_isolation = "process"` (the default) every job that opens untrusted media runs in such a worker. On Linux the worker is sandboxed with Landlock; the rlimits apply everywhere. The jobs and their sandbox policies are in `crates/jf-media/src/worker.rs`.
- **HLS transcodes** come in two kinds (`crates/jf-media/src/transcode`):
  - The whole item: `master.m3u8` without `startTimeTicks`, or with `wholeItem=true`, for an item whose length is known. The playlist is written at once and never changes (`src/hls_timeline.rs`): a segment starts every 4 s, or at the keyframes the container lists if the video is copied. `on_demand.rs` keeps the session: a request for a segment its job isn't about to make starts the job again there, with the same slot. An idle session gives up its job, slot and files but stays, and goes on when its player does; `DELETE /Videos/ActiveEncodings` or a failed job ends it, and one that stays idle is forgotten after 6 h, or earlier if more than 200 are. `whole.rs` is the job: every job must cut at the same places and keep the item's own times, or a player that goes from one job's segments to another's stops.
  - A stream that starts at `startTimeTicks`, with its time 0 there: FFmpeg's `hls` muxer writes a growing `EVENT` playlist. Apple's player ends playback, without an `error` event, once it has read such a playlist about 14 times without a change, as happens while the transcode is held back for the player. Use the first kind for it. The web client does (`plays_whole_item` in `src/player.rs`), and seeks inside the stream as in direct play.
- **`jf-api`:**
  - Routes live in `src/routes/*`, and `AppState` in `src/state.rs`.
  - Library scans, metadata refreshes and scheduled tasks start from `AppState`. After a scan, `state.rs` starts the media-segment step and pre-generates thumbnails, broadcasts `LibraryChanged`, then calls `trickplay::after_scan`.
  - Every route handler has a `#[utoipa::path]` attribute, and `src/openapi.rs` lists them in `ApiDoc`. Debug builds serve the spec at `/api-docs/openapi.json` and Swagger UI at `/swagger`; release builds serve neither. A new route needs both, or the `openapi_covers_router` test fails. Request and response types derive `utoipa::ToSchema`, query structs `utoipa::IntoParams`.
  - Playback reports go through `record_report` in `src/routes/sessions.rs`, which decides whether a report sets the user's position: the latest playback's does, so a device that was left paused or gave its playback away doesn't put it back. `POST /Sessions/{id}/Playing/{command}` reaches one session's WebSockets through `WsHub::send_playstate` (`src/ws.rs`). A session is listed as playing for 5 minutes after its last report (15 if paused), but only 15 s after its last player's WebSocket closed if it hasn't reported since (`now_playing_id`).
  - `SessionsStart` on the WebSocket subscribes to the list of `GET /Sessions` (`push_sessions` in `src/ws.rs`): whatever changes that list must call `WsHub::sessions_changed` once it is stored. A socket that subscribes within 5 s of its opening only watches: it says nothing about its session's player (`Role`), so a home page neither keeps a dead playback listed nor makes its session one that takes commands.
  - Feature modules sit next to the routes: `refresh.rs` (metadata providers), `media_delete.rs`, `segments/`, `trickplay/`, `screen_grab.rs`, `missing.rs`.
- **`jf-library`** walks the library folders and upserts rows into `items`.
  - A scan removes only what it can see is gone: the items of a root that is missing, empty or outside the media dir, and of a folder the walk cannot read, are kept (`delete_missing_paths`). A scan that runs by itself (`ScanKind::Automatic`) also keeps the items of an empty folder below a root; one a person starts removes them.
  - Item identity is the file `path`. Series and seasons are container rows; a series has a folder path, or none when its episodes are loose files.
  - The metadata refresh (`jf-api/src/refresh.rs`, `apply_name`) renames items after the first provider that knows them, so lookups by name break after a refresh. The scanner therefore finds an existing series again by its folder path, or by the name its episodes were scanned under (`items.series_name`).
  - A series without a folder is removed when its last file is gone.
  - Edited and locked fields survive rescans through `merge.rs` and the item locks.
- **`jf-db`:**
  - `sqlx` on SQLite. Migrations in `migrations/` (`YYYYMMDDNNNNNN_name.sql`) run on start, through `sqlx::migrate!`, which applies any it hasn't applied yet.
  - `ItemRow` is read with `SELECT *`.
  - A library's options live as JSON in `libraries.options_json`: provider order and disabled providers, the trickplay switches (`ProviderOptions` in `jf-api/src/providers.rs`) and the segment options (`SegmentOptions` in `jf-api/src/segments`). `POST /Library/VirtualFolders/LibraryOptions` merges the options a body names into the stored ones; a body that leaves some out keeps them.
- **Plugins** (`jf-plugins`, `jf-plugin-sdk`, `plugins/*`) are separate programs that talk a JSON protocol. Nothing is bundled by default, and a newly found plugin starts `Disabled` until an admin enables it.
- **`jf-web`:**
  - Pages and components in `src/*.rs`; the player is `src/player.rs` with submodules.
  - A playback moves between devices with `src/playback_transfer.rs` (the home page's offer, and the takeover: `Pause`, wait for the report it brings, `Stop`), `src/remote_commands.rs` (the player's WebSocket, open while it plays and for 15 minutes of a pause) and `src/playback_reports.rs` with `src/player/reporter.rs` (the player's reports, also as the page is left). All browsers have the same device id, and the tabs of one browser share a session: tell sessions apart by their id, the own one by the `X-Own-Session-Id` header of `GET /Sessions`, or the `OwnSessionId` of a `Sessions` message. The home page gets the sessions pushed on a socket of its own (`src/server_socket.rs`) while it can be seen, and polls only while nothing comes on it (`Source`). A takeover stops the other player with `Stop?takenOver=true`; a player that is stopped so shows who took over (`src/taken_over.rs`, over the page it returns to).
  - Logic is kept in pure helper functions with `#[test]`s next to them, since the WASM UI itself has no test harness. Styles are in `styles.css`.
- **Tests:**
  - `crates/jf-api/tests/integration/common` provides `TestHarness`: a full `AppState` and router on a temporary data folder, with `complete_setup_and_login()` and `json_req()`. Integration tests drive the HTTP API through it. They are modules of one binary: a new file goes into `tests/integration/` and is listed in its `main.rs` (likewise in `jf-plugins` and the TheTVDB plugin). A test that changes process-wide state, such as the environment, has to run itself in a process of its own (`artwork_providers.rs`).
  - Scanner tests in `jf-library` use `connect_in_memory()` and temporary folders.

## Known gaps

- Scheduled task triggers run through the unified scheduler (`jf-api/src/scheduler.rs`), but editing triggers in the dashboard is not implemented yet.
