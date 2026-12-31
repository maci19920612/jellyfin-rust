<p align="center">
  <img src="assets/logo-banner.svg" alt="Jellyfin Rust" width="420" />
</p>

# Jellyfin Rust

> **Note:** This project was implemented using an AI Agent as a Rust port of the original [Jellyfin](https://github.com/jellyfin/jellyfin) server and [Jellyfin Web](https://github.com/jellyfin/jellyfin-web) client.

A full Rust port of the [Jellyfin Media Server](https://github.com/jellyfin/jellyfin) featuring:

- **Native FFmpeg integration** (`libavformat`, `libavcodec`, `libavutil`, `libswscale`, `libswresample`, `libavfilter`, `libavdevice` via `ffmpeg-next`) — zero `ffmpeg` / `ffprobe` CLI subprocess calls in production code.
- **Pure-Rust WebAssembly frontend** (`crates/jf-web` built with `yew` + `trunk`) implementing the Jellyfin layout, Home shelves, dynamic title-bar libraries, Directory Chooser, Series/Season/Episode views, Settings, Admin Dashboard, and full-screen OSD video player.
- **Separate `appData` and `media` volumes** — the server never creates or changes files inside the media directory; SQLite, resized image caches, thumbnails, metadata, plugins, and transcodes live exclusively in `appData`. The exceptions are deleting an item, which deletes its files (see [Deleting media](#deleting-media)), and trickplay images in libraries with "Save trickplay images next to media" on (off by default, see [Trickplay](#trickplay-seek-bar-previews)); with a read-only `media` volume everything else works and those fail with an error.
- **Jellyfin REST & WebSocket API compatibility**: Startup wizard, Argon2id auth, SHA-256-hashed session tokens & API keys, Libraries & `.ignore` scanner, Movies/Shows/Seasons/Episodes/Music, NFO/Lyrics/TMDB/TVMaze/MusicBrainz metadata, native fMP4 & HLS transcoding, trickplay seek-bar previews, video frame thumbnails, cached `libswscale` downscaled images with ETags, on-demand embedded & external WebVTT subtitles, SyncPlay, playback commands to a session (`Playstate`), Live TV (M3U + XMLTV + DVR timers), opt-in DLNA/UPnP, Scheduled Tasks, Playlists, Collections, and Activity Log.
- **jellyfin-rust plugins** (separate programs in any language; Jellyfin's .NET plugins are not supported) — metadata, images, episode orders, media segments and scheduled tasks, managed in Dashboard → Plugins. See [Plugins](#plugins).
- **Skip Intro / Skip Credits** from chapter names (editable per library), plugins and imported Jellyfin segments, with upstream's `/MediaSegments` API. See [Skip Intro and media segments](#skip-intro-and-media-segments).

---

## Prerequisites

### Native Build
- **Rust** `1.85+` (Rust 2024 edition) with the WebAssembly target:
  ```bash
  rustup target add wasm32-unknown-unknown
  ```
- **Trunk** (`v0.21+`) for bundling the WASM frontend:
  ```bash
  cargo install --locked trunk
  ```
- **FFmpeg 7 development libraries** + `pkg-config` + `clang`:
  - **macOS (Homebrew):**
    ```bash
    brew install ffmpeg pkg-config
    ```
  - **Debian Trixie / Ubuntu 25+:**
    ```bash
    sudo apt-get install -y pkg-config clang libclang-dev \
      libavformat-dev libavcodec-dev libavutil-dev \
      libswscale-dev libswresample-dev libavfilter-dev libavdevice-dev
    ```

### Docker Build
- **Docker** `24+` and **Docker Compose** `v2+` (no local Rust or FFmpeg installation required).

---

## Building & Starting the Server

### Option 1: Docker Compose (Recommended)

```bash
# Build and start in the background
docker compose up -d --build
```

Docker keeps the downloaded crates and the compiled dependencies in BuildKit cache mounts, so a build after a source change compiles only the workspace's own crates again. Docker's default cleanup drops cache mounts that weren't used for about two days, once they outgrow a small size limit; the next build then compiles everything. `docker builder prune` frees the space at once. BuildKit is the default since Docker 23.

The image has no `.git`, so to see the commit in the dashboard give it to the build: `JF_BUILD_COMMIT=$(git rev-parse --short HEAD) docker compose up -d --build` (add `JF_BUILD_DIRTY=true` for uncommitted changes).

Customize host ports and volume paths via environment variables:

```bash
JF_PORT=8096 \
JF_APP_DATA_DIR=./app_data \
JF_MEDIA_DIR=/path/to/your/media \
JF_HWACCEL=none \
docker compose up -d
```

- `/config` is mounted read-write (`${JF_APP_DATA_DIR:-./app_data}`).
- `/media` is mounted writable (`${JF_MEDIA_DIR:-~/Downloads}:/media`) so that deleting an item can delete its files. The server writes nothing else there; add `:ro` to keep it read-only if you never delete from jellyfin-rust (deletes then fail with an error). For deletes to work, the container's user (`uid=1000`) needs write access to the media files and their folders.
- The container runs as non-root user `jellyfin` (`uid=1000`, `gid=1000`) with a built-in `/health` healthcheck.
- The image ships no plugins. To add TheTVDB, run `docker build --target plugin-tvdb --output type=local,dest=./app_data/plugins .` (it writes `app_data/plugins/tvdb`) and `docker compose restart`. A new plugin starts **disabled** and contacts nothing until you turn it on: open **Dashboard → Plugins**, press **Enable** on its card, then open **Settings** and enter your own TheTVDB API key (see [plugins/tvdb](plugins/tvdb/README.md)).
- For Linux Intel/AMD hardware transcoding, set `JF_HWACCEL=vaapi` (or `qsv` for Intel Quick Sync), uncomment the `/dev/dri:/dev/dri` device mapping and the `group_add` entry in `docker-compose.yml`, and set `JF_RENDER_GID` to the id of the host group that owns `/dev/dri/renderD*` (`getent group render | cut -d: -f3`). On a machine with more than one GPU, pick one with `JF_HWACCEL_DEVICE`. See *Hardware transcoding* below.

To stop the container:
```bash
docker compose down
```

#### Release bundle for another Docker host

`build-release.sh` builds the image (for `linux/amd64` by default; `--platform linux/arm64` for ARM hosts) and writes a folder you can copy to a Docker host that has no source checkout:

```bash
./build-release.sh
# release-v12.4/jellyfin-rust-v12.4.tar.gz   the saved image
# release-v12.4/import-and-start.sh          loads the image and runs docker compose up -d
# release-v12.4/docker-compose.yml           this docker-compose.yml without its build: section
```

The version and image name come from the `image:` line in `docker-compose.yml`. Rebuilding replaces only those three files (and `plugins/<name>` for each `--plugin`). On the host, run `./import-and-start.sh --media /path/to/your/media` from the copied folder; `--help` lists the options. It keeps `app_data` next to itself unless you pass `--app-data`. Building for another platform runs under emulation and takes noticeably longer.

The image has no plugins. `./build-release.sh --plugin tvdb` also builds the TheTVDB plugin for the same platform into `release-v12.4/plugins/tvdb`. To install it on the host, copy that folder into `app_data/plugins/`, run `docker compose restart`, and press **Enable** on its card in **Dashboard → Plugins**.

### Option 2: `start.sh` Helper Script (Local Native)

`start.sh` builds the WASM frontend and the release `jf-server` binary (no plugins; [plugins/tvdb](plugins/tvdb/README.md#installing) shows how to add TheTVDB), validates that `appData` and `media` do not overlap, and starts the server on port `8096` by default:

```bash
./start.sh
```

With custom paths or options:

```bash
./start.sh \
  --app-data ./app_data \
  --media /path/to/your/media \
  --port 8096 \
  --hwaccel videotoolbox
```

Run `./start.sh --help` to view all options. To expose `start.sh` on your LAN, set `JF_HOST=0.0.0.0`.

### Option 3: Manual Native Build & Run

```bash
# 1. Build the Rust WASM frontend (outputs to crates/jf-web/dist)
(cd crates/jf-web && trunk build --release)

# 2. Build the server binary
cargo build --release --bin jf-server

# 3. Start the server
./target/release/jf-server \
  --host 127.0.0.1 \
  --port 8096 \
  --data-dir ./app_data \
  --media-dir /path/to/your/media \
  --web-dir ./crates/jf-web/dist \
  --hwaccel none
```

### First-Run Setup

Open **http://127.0.0.1:8096/web/index.html** in your browser:

1. Complete the **Startup Wizard** to create your initial administrator account (username + non-empty password).
2. Sign in and open **Dashboard → Libraries → Add Media Library**.
3. Choose a content type (`Movies`, `Shows`, `Music`, `Books`, `Home Videos and Photos`, `Music Videos`, or `Mixed Movies and Shows`) and pick any subfolder inside your configured `media` volume using the **Directory Chooser**.
4. Optionally, in **Dashboard → Users**, limit a user to some libraries (**Access** tab) or set a maximum parental rating (**Parental Control** tab); administrators always see everything. Ratings come from `<mpaa>` in NFO files. Items without a rating stay visible under any rating limit, so use library access to keep content strictly apart.

### Migrating from Jellyfin

`jf-server import-jellyfin` copies what you have in an upstream Jellyfin 10.11 (or newer) server into jellyfin-rust, matching items by file path:

- **Users**, with their administrator, hidden and disabled flags, library access and parental rating limit. Passwords are not imported: an imported user has no password and can sign in only from the server machine until an administrator sets one (the server warns about such accounts at startup). A jellyfin-rust user with the same name (ignoring case) is kept as it is and receives the watch state and playlists.
- **Watch state** per user and item: played, play count, resume position, favourite and last played date.
- **Libraries**: each upstream library becomes a library with its folders that lie inside the `media` volume; folders outside it are skipped. A library with the same name gets the missing folders added.
- **Playlists** (with their owner) and **collections**, in order.
- **Metadata and artwork**: name, sort name, original title, overview, year, premiere date, ratings, genres, studios, cast, date added, and the Primary, Backdrop, Banner, Logo and Thumb images. Images stored inside upstream's own folders are copied into `appData/posters`, so the old install can be removed afterwards.
- **Media segments**: the intros, credits, recaps, previews and commercials upstream's segment providers (Intro Skipper, the chapter segments plugin…) found, with their types and times, so **Skip Intro** keeps working. Importing again replaces each matched item's imported segments with upstream's current ones (no copies, and segments upstream no longer has are dropped).
- **Locks**: upstream's "lock this item" and locked fields. jellyfin-rust honours them: rescans and metadata refreshes leave a locked item alone and keep locked fields. Rescans also no longer clear values the file or NFO has none for, so imported and hand-edited metadata survive. The metadata editor has a **Lock this item** checkbox, and `POST /Items/{id}` accepts `LockData` and `LockedFields`.

Not imported: passwords, tags, taglines, provider IDs, per-user ratings, remembered audio and subtitle tracks, collection, playlist and person images, display preferences, devices, API keys, Live TV, plugins and their settings. Jellyfin 10.10 and older keep their library in a different database; upgrade upstream to 10.11 first.

Stop jellyfin-rust, and stop upstream Jellyfin (or copy its data folder) so its database is not changing. Then point `--from` at upstream's data folder, the one holding `data/jellyfin.db` and `root/default/`:

```bash
./target/release/jf-server import-jellyfin \
  --from /var/lib/jellyfin \
  --data-dir ./app_data \
  --media-dir /path/to/your/media \
  --map-path /data/media=/path/to/your/media \
  --dry-run
```

- `--map-path FROM=TO` rewrites the start of upstream's paths into the paths jellyfin-rust sees, for example when upstream ran in Docker with the media mounted at `/data/media`, or on Windows (`--map-path 'D:\Media=/path/to/your/media'`). Repeat it for several prefixes; the longest matching one wins.
- `--metadata-dir <dir>` names upstream's metadata folder when it is not `<from>/metadata`.
- `--dry-run` shows what would be created and how many upstream paths exist on this machine after mapping, without writing anything. Run it first to check your `--map-path` values.
- `--no-metadata` imports everything except metadata, locks and artwork.

The import scans the libraries it creates, prints a summary and writes `appData/import-jellyfin-<time>.txt` listing every upstream path it could not match. If it creates the first administrator, the startup wizard is marked complete. Running it again is safe: users, libraries, playlists and collections are matched by name and updated, metadata is applied again, and watch state is only replaced where upstream's is more recent than jellyfin-rust's.

With Docker Compose, mount upstream's data folder into a one-off container (the image's entrypoint is `jf-server`):

```bash
docker compose stop jellyfin-rust
docker compose run --rm -v /path/to/upstream/config:/upstream:ro jellyfin-rust \
  import-jellyfin --from /upstream --map-path /data/media=/media
docker compose start jellyfin-rust
```

An imported administrator has no password, and from the host a container never counts as "this machine", so set the password from inside the container. The first command prints the user's `Id` and an `AccessToken`; put them into the second:

```bash
docker exec jellyfin-rust curl -s http://127.0.0.1:8096/Users/AuthenticateByName \
  -H 'Content-Type: application/json' \
  -H 'X-Emby-Authorization: MediaBrowser Client="cli", Device="cli", DeviceId="cli", Version="1"' \
  -d '{"Username":"<name>","Pw":""}'
docker exec jellyfin-rust curl -s http://127.0.0.1:8096/Users/<Id>/Password \
  -H 'Content-Type: application/json' -H 'X-Emby-Token: <AccessToken>' \
  -d '{"CurrentPw":"","NewPw":"<new password>"}'
```

---

## Server Configuration Reference

Configuration values are loaded in the following precedence order (highest priority first):

1. **CLI flags**
2. **Environment variables**
3. **TOML config file** (`--config <path>`)
4. **Built-in defaults**

### Options Table

| CLI Flag | Environment Variable | TOML Key | Default | Description |
| --- | --- | --- | --- | --- |
| `--config <path>` | `JF_CONFIG` | — | *(none)* | Path to an optional TOML configuration file |
| `--host <addr>` | `JF_HOST` | `host` | `0.0.0.0` (`127.0.0.1` in `start.sh`) | Bind IP address |
| `--port <port>` | `JF_PORT` | `port` | `8096` | HTTP listen port |
| `--data-dir <path>` | `JF_DATA_DIR` | `data_dir` | `./app_data` (`/config` in Docker) | Writable `appData` directory for SQLite DB, image resize cache, thumbnails, metadata, plugins, and transcodes |
| `--media-dir <path>` | `JF_MEDIA_DIR` | `media_dir` | `~/Downloads` (fallback `./media`, `/media` in Docker) | Root directory exposed to the library Directory Chooser; all library paths are strictly confined inside this directory. The server only reads it, except that deleting an item deletes its files. Must be a different directory from `--data-dir` (startup aborts if both resolve to the same directory); either may lie inside the other. Media files are checked again when opened: one that resolves outside the media dir, or into the data dir, is refused with `404` and logged at WARN |
| `--web-dir <path>` | `JF_WEB_DIR` | `web_dir` | Auto-detected `crates/jf-web/dist` | Directory containing the compiled Trunk WASM frontend |
| `--bundled-plugins-dir <path>` | `JF_BUNDLED_PLUGINS_DIR` | `bundled_plugins_dir` | `<exe dir>/plugins` when it exists | Optional read-only directory of plugins packaged with the server; the Docker image and `start.sh` ship none. A plugin in `appData/plugins` with the same id takes precedence |
| `--hwaccel <mode>` | `JF_HWACCEL` | `hwaccel` | `none` (`videotoolbox` in `start.sh`) | Hardware transcoding backend: `none` (`libx264`), `videotoolbox` (macOS), `vaapi` (Linux Intel/AMD), `nvenc` (NVIDIA), `qsv` (Intel Quick Sync). Checked at startup, see *Hardware transcoding* below. An unknown value is logged at ERROR and means `none` |
| `--hwaccel-device <device>` | `JF_HWACCEL_DEVICE` | `hwaccel_device` | *(the backend's first device)* | GPU for hardware transcoding: a DRM render node for `vaapi` and `qsv` (`/dev/dri/renderD129`, or a stable name such as `/dev/dri/by-path/pci-0000:00:02.0-render`), a CUDA device index for `nvenc` (`1`). Ignored, with a WARN, for `videotoolbox` and `none` |
| `--tmdb-api-key <key>` | `JF_TMDB_API_KEY` | `tmdb_api_key` | *(none)* | Optional TMDB API key for online movie/show metadata lookups |
| `--enable-dlna` | `JF_ENABLE_DLNA` | `enable_dlna` | `false` | Enable DLNA/UPnP SSDP responder (UDP `1900`) and `/dlna/*` HTTP endpoints. SSDP replies only to sources on the local network (private, link-local, loopback) and is rate-limited (1 reply/s per source, 20/s overall); `LOCATION` is the server address reachable from the asking client. DLNA browse (`/dlna/*`) is unauthenticated, as in upstream Jellyfin, so enable it only on networks you trust |
| `--trusted-proxies <list>` | `JF_TRUSTED_PROXIES` | `trusted_proxies` | *(empty; loopback is always trusted)* | Comma-separated IPs or CIDRs (IPv4/IPv6) of reverse proxies whose `X-Forwarded-For` header is trusted for client-IP detection. Invalid entries abort startup |
| `--max-transcodes-per-user <n>` | `JF_MAX_TRANSCODES_PER_USER` | `max_transcodes_per_user` | `3` | Most video transcodes one user may run at once: HLS sessions, and fMP4 streams (`transcode.mp4`) that encode the video again. Remuxes don't count (see `max_remuxes_per_user`). At the limit, a new transcode takes over the slot of the user's least recently used HLS session that has had no segment request for 30 s, which is stopped; a session in use is never stopped for a new one. If there is no such session, the new transcode waits up to 10 s for one of the user's transcodes to end or one of their HLS sessions to become idle, then gets `503` naming the limit. `0` aborts startup |
| `--max-transcodes <n>` | `JF_MAX_TRANSCODES` | `max_transcodes` | `4` | Most video transcodes the server runs at once. A new transcode waits up to 10 s for a free slot, then gets `503 Service Unavailable` with `Retry-After: 10` and a message naming the limit. Direct play is not limited. `0` aborts startup |
| `--max-remuxes-per-user <n>` | `JF_MAX_REMUXES_PER_USER` | `max_remuxes_per_user` | `6` | Most remuxes one user may run at once. A remux is an fMP4 stream that copies the video and converts only the audio, as the web player gets for an H.264 MKV in Chrome (or HEVC where the browser plays it); it costs a fraction of a transcode, so remuxes have slots of their own and never take a transcode slot. At the limit, a new remux waits up to 10 s for one of the user's remuxes to end, then gets `503` naming the limit. `0` aborts startup |
| `--max-remuxes <n>` | `JF_MAX_REMUXES` | `max_remuxes` | `16` | Most remuxes the server runs at once. A new remux waits up to 10 s for a free slot, then gets `503` naming the limit. `0` aborts startup |
| `--transcode-idle-secs <n>` | `JF_TRANSCODE_IDLE_SECS` | `transcode_idle_secs` | `300` | Seconds an HLS session may go without a segment request before it is stopped and its segments are deleted (checked every 30 s). Playlist requests don't count as use, so a paused player that keeps polling the playlist loses its session all the same, but its next playlist request starts the session again (from the position the stream was first started at), which takes a transcode slot again until it is stopped once more; a user's sessions never hold more than `max_transcodes_per_user` slots. `0` aborts startup |
| `--max-transcode-dir-gb <n>` | `JF_MAX_TRANSCODE_DIR_GB` | `max_transcode_dir_gb` | `20` | Most GiB the `transcodes/` directory may hold (checked every 30 s). Over the cap, directories that belong to no running session are deleted first, then the segments of each HLS session that are more than 15 segments (about 60 s) behind the last one its player requested (the playlist still lists them, so a player that seeks back into them gets `404` and has to start the stream again), then whole HLS sessions that have had no segment request for twice the check interval (60 s), least recently used first. Sessions in use are never stopped for the cap: if the directory is still over it, it stays over it and every check logs a WARN. `0` aborts startup |
| `--media-isolation <mode>` | `JF_MEDIA_ISOLATION` | `media_isolation` | `process` | Where FFmpeg decoding runs: `process` (a fresh worker process per job, see *Media worker* below) or `in-process` (inside the server process). Other values abort startup |
| — | `RUST_LOG` | — | `info,tower_http=info,sqlx=warn` | Tracing log filter (query strings such as `?api_key=` and the key in `/Auth/Keys/{key}` paths are automatically redacted) |
| — | `MALLOC_ARENA_MAX` | — | `2` (in Docker) | Limits glibc malloc arenas inside Linux containers to reduce steady-state RSS |

### Example `config.toml`

```toml
host = "127.0.0.1"
port = 8096
data_dir = "./app_data"
media_dir = "/mnt/media"
web_dir = "./crates/jf-web/dist"
hwaccel = "none"
# hwaccel_device = "/dev/dri/by-path/pci-0000:00:02.0-render"
enable_dlna = false
# tmdb_api_key = "your-tmdb-api-key"
# List each proxy's exact address, not a range: any host inside a listed range can claim
# a made-up client address (X-Forwarded-For) and so get around the per-IP login limits.
# trusted_proxies = "192.0.2.7, 2001:db8::7"
```

**Setup token.** While the setup wizard has not been completed, the server generates a random setup token at startup and logs it once at WARN level (`Setup token (needed to run the setup wizard from another device): ...`). Running the wizard from the same machine needs no token. From any other device, including through a reverse proxy, the wizard asks for the token (sent as the `X-Jellyfin-Setup-Token` header). A new token is generated on each start until setup is completed, and completing setup requires that the administrator account exists. In Docker, read it with `docker compose logs`. "The same machine" means a loopback connection without an `X-Forwarded-For`, `X-Real-IP` or `Forwarded` header. A reverse proxy or tunnel on the same machine that adds none of these (nginx `proxy_pass` without `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`, HAProxy without `option forwardfor`, `ssh -R`, socat, stunnel) makes every client it forwards look local: they can run the wizard without the token, and sign in to any account an earlier version left without a password (such accounts may otherwise sign in only from the same machine). Make such a proxy send `X-Forwarded-For`, or complete setup and give every account a password before exposing the server through it.

**Chromecast.** Casting needs the server on https. On plain http, the Cast SDK's follow-up scripts are blocked by the Content Security Policy (scripts are allowed only from the server itself and `www.gstatic.com`), and Chrome does not allow casting from an insecure LAN origin anyway. Put the server behind an https reverse proxy to cast. The SDK is loaded only when you open the cast menu.

**Reverse proxies and login limits.** Login attempts are rate limited per client IP. Behind a reverse proxy on another host or container, list its address in `trusted_proxies`, otherwise every client appears to come from the proxy and shares one login limit. With Docker Desktop port publishing, all clients can arrive from a single gateway address, so the per-IP login limits then apply to everyone together.

**Loaded bar.** The web player's seek bar shows what is loaded ahead of the playhead. In direct play that is the `<video>` element's own buffered ranges. For a remux or transcode (fMP4), Chrome reports only the couple of seconds it has parsed, though it has downloaded much more. So the player passes its play session on `transcode.mp4` and asks `GET /Videos/{id}/StreamProgress?playSessionId=` every 2 s. The server reads the fMP4 fragments as it sends them and answers with `SentSeconds`, how far the stream has been sent, on the stream's own timeline (0 where it starts). `SentSeconds` is `null` before the first fragment, and the answer is `404` when the caller's session has no such stream. Native HLS (Safari, iPhone) and casting keep the element's ranges.

**Transcode limits.** When `max_transcodes_per_user`, `max_transcodes`, `max_remuxes_per_user` or `max_remuxes` refuses a stream, the `503`'s message names the limit (for example `Transcode limit reached: this user is already running 3 transcodes (max_transcodes_per_user)`), and the server logs a WARN with the user's name and the limit. A `<video>` element cannot read that status, so a player whose stream failed can ask `GET /Videos/TranscodeLimits` (signed in) why: it returns the caller's running `Transcodes` and `Remuxes`, each with `Running`, `MaxPerUser`, `Max` (the server's limit) and `CanStart` (whether one more would get a slot now), and `LastRefusal` with the `Limit`, its `Max`, `PerUser` and `SecondsAgo` if a limit refused the caller in the last 10 minutes. The web player does this when a transcode fails, and then says which limit refused it instead of "Video format or stream not supported".

**Transcode housekeeping.** An HLS transcode runs at most 10 segments (about 40 s of video) ahead of the last segment the player requested, then waits for the player. Every 30 s a background task stops HLS sessions that had no segment request for `transcode_idle_secs` and deletes their segments, then enforces `max_transcode_dir_gb`. When the web player finds its session gone, it restarts the stream at its current position, or, if it is paused, when Play is pressed. A playlist request that waits for the first segment of a session gets `404` as soon as that session is stopped, so its player starts over instead of failing after 20 s. Other HLS clients, such as the Jellyfin mobile and TV apps, have two limitations here. They cannot resume after a pause longer than `transcode_idle_secs`: their next segment request gets `404`, and requesting the playlist again starts the transcode over from the position the stream was first started at, not where the player paused, so playback has to be started again. And within a session they cannot seek forward more than about 10 segments (40 s) past the last segment they requested: those segments are not written yet and get `404` until the transcode, which goes on as soon as they are requested, has caught up.

**API keys.** `POST /Auth/Keys?app=<name>` (admin) returns the new key once, as `200` with `{"AccessToken": "..."}`; the server stores only its hash. `GET /Auth/Keys` lists the keys with masked values. `DELETE /Auth/Keys/{key}` revokes a key by its full value, by its numeric `Id` from the list, or by the masked value shown in the list (answered with `400` if several keys share that masked value).

**Media worker.** Probing, keyframe scans, thumbnail extraction, image resizing, embedded subtitle extraction and fMP4/HLS transcoding open untrusted media with FFmpeg's libraries. By default (`media_isolation = "process"`) each of these jobs runs in a fresh worker process, the server binary started as `jf-server __media-worker`, so a crash or exploit in a demuxer or decoder hits that process instead of the server, which holds the database, the sessions and the API keys. A crashed worker fails only its job and is logged at WARN (`media worker exited abnormally`); the next job gets a new process. An HLS session whose transcode failed (crash or error) is removed at its next playlist or segment request, which gets `404`, so the player restarts with a new session. Probes, keyframe scans and start-position lookups are killed after 30 s, thumbnails and image resizes after 60 s, subtitle extractions, which read through the whole file, after 600 s (their CPU time is still limited to 120 s, see *Worker sandbox*). These limits include the wait for a worker slot: at most one of these jobs per CPU core (at least two) runs at once, the others wait. Trickplay jobs, which decode a whole video, run one at a time in slots of their own, at the trickplay process priority, and are killed after 24 hours. Stopping a stream or an HLS session (stop request, eviction, idle reaper, directory cap, shutdown) kills its worker. Workers inherit the environment without the server's `JF_*` settings, and their log goes to the server log: WARN and ERROR lines at their own level (with the job kind), everything else, and a WARN line repeated within a minute, at debug level. `in-process` runs everything inside the server instead, as before.

**Worker sandbox.** Each worker restricts itself once it has read its job and before it opens any media. On Linux and macOS it gets no core dumps, at most 256 open files, and a CPU time limit for jobs that end on their own (60 s for probes, keyframe scans, start-position lookups, thumbnails and image resizes, 120 s for subtitle extractions; transcodes and trickplay jobs have none). On Linux it also sets `no_new_privs`, limits its address space to 4 GiB (except NVENC transcodes, whose CUDA runtime reserves far more) and applies a Landlock ruleset: it may read only its input file (not the folder around it), the system libraries (`/usr`, `/lib*`) and the loader's cache (`/etc/ld.so*`), use the GPU nodes in `/dev/dri` for hardware acceleration (NVENC workers also get the `/dev/nvidia*` device nodes, and a `hwaccel_device` outside `/dev/dri` is added), read what GPU drivers read to identify the GPU if the job runs on one (VAAPI, QSV or NVENC: the PCI devices in sysfs, `/sys/dev/char`, `/sys/devices/pci*` and `/sys/bus/pci/devices`, udev's entries for DRM devices, `/run/udev/data/c226:*`, and `/proc/driver/nvidia`), and write only into its output directory (the HLS session directory, the thumbnail directory, the image cache or a trickplay job's temporary folder), where it may create regular files and directories but not symlinks, FIFOs, sockets or device nodes. It cannot start other programs, bind or connect TCP sockets, send signals to processes outside the sandbox or connect to abstract unix sockets outside it (the network and scope rules need Linux 6.7 and 6.12, older kernels enforce the rest). UDP and unix sockets bound to a filesystem path are not restricted: Landlock (up to ABI 6, the newest the worker uses) covers only TCP bind and connect and abstract unix sockets, so a worker can still send UDP packets and connect to a unix socket file its user has access to, such as a Docker or database socket; run the server as a user without access to sockets it does not need. A worker that cannot set its resource limits or `no_new_privs`, or that on Linux runs more than one thread at that point (these restrictions cover only the thread that sets them and the threads it starts later), refuses the job. Landlock is best effort: on a kernel without it (before Linux 5.13, or not enabled), or where a seccomp filter blocks its syscalls, the worker runs without it and logs that at debug level. The same goes for a job whose files are on a filesystem where Landlock rules do not work, such as Docker Desktop's bind mounts from a macOS host (the worker first tries its rules on the job's files that it can open at all, and when they fail there, logs a WARN, which the server log shows at most once a minute). Docker volumes and bind mounts on a Linux host keep Landlock. macOS has no Landlock, so there the worker only gets the resource limits. On every platform, the server serves a playlist, segment, thumbnail, trickplay sheet or resized image a worker wrote only if it is a regular file, not a symlink or anything else. seccomp is not used: FFmpeg's libraries and the hardware-acceleration drivers make too many different syscalls for a stable filter, so Landlock, the resource limits and `no_new_privs` cover the filesystem and resource side.

**Hardware transcoding.** With `hwaccel` set, a transcode opens the GPU (`hwaccel_device`, or the backend's first device: for VAAPI that is `/dev/dri/renderD128`, which on a machine with an integrated and a discrete GPU may not be the one you want), decodes the source on it when the GPU can decode that codec and profile (otherwise on the CPU), scales each frame on the CPU, copies it into a frame pool on the GPU and encodes H.264 there with `h264_vaapi`, `h264_qsv`, `h264_nvenc` or `h264_videotoolbox`. QSV runs on a VAAPI device of the same GPU, as in Jellyfin; VAAPI retries the encoder with `low_power=1` when the regular entry point is missing, as on recent Intel GPUs. At startup the server checks the backend: a media worker (sandboxed like a transcode) opens the GPU and encodes a few frames. The outcome is logged once: at INFO (`hardware transcoding works: h264_vaapi on /dev/dri/renderD128`) or, when it fails, at ERROR (`hardware transcoding does not work here: every transcode will encode with libx264 on the CPU`, with the reason), and then every transcode uses `libx264` without trying the GPU again. With workers, a WARN suggests trying `media_isolation = "in-process"` to tell whether the worker sandbox blocks the GPU driver. A transcode whose GPU or encoder fails later on falls back to `libx264` and logs a WARN. The Docker image includes the VA-API drivers for AMD (Mesa) and Intel (amd64), and the oneVPL runtime for QSV on Intel 11th generation and newer (amd64); for NVENC, run the container with the NVIDIA Container Toolkit. VideoToolbox is tested on macOS; VAAPI, QSV and NVENC are not yet tested on real hardware, so please report what works and what does not.

**Stream tokens.** Media, playlist, subtitle and image URLs that a player fetches without headers carry a `stream_token` query parameter instead of the session token: item tokens (`POST /Items/{id}/StreamToken`) are valid for 6 hours and cover one item, image tokens for 24 hours. Tokens the server puts into HLS playlists never outlive the token that fetched the playlist. Tokens are not revoked by logout, a password change or revoking an API key; they simply expire. A served HLS media playlist is rebuilt from a fixed set of tags and bare segment names, so nothing else a transcode worker wrote reaches the player.

Run with:
```bash
./target/release/jf-server --config ./config.toml
```

### Trickplay (seek-bar previews)

Trickplay images are frames of a video, one every interval (10 s by default), scaled to each configured width (320 px by default) and laid out in sheets of 10×10 frames, one JPEG per sheet, as upstream Jellyfin makes them. While you hover over or drag the web player's seek bar, a bubble above it shows the frame of that position (on touch screens only while dragging); Jellyfin's own clients (jellyfin-web, Android TV, Android, Swiftfin, Findroid) show them too.

- **Turning it on.** Trickplay is off by default. Turn on *Enable trickplay image extraction* in a library's settings (Dashboard → Libraries → the library's menu → Manage library); *Extract trickplay images during the library scan* also makes them right after each scan, and *Save trickplay images next to media* keeps them in a `<file name>.trickplay` folder next to each video instead of the data folder (the media folder must be writable; when two videos share a name, such as `Movie.mkv` and `Movie.mp4`, the second keeps its images in the data folder). These are upstream's `LibraryOptions` (`EnableTrickplayImageExtraction`, `ExtractTrickplayImagesDuringLibraryScan`, `SaveTrickplayWithMedia`).
- **When they are made.** The *Generate Trickplay Images* task (`RefreshTrickplayImages`) makes them for every movie and episode of those libraries, daily at 03:00 server time and when you start it in Dashboard → Scheduled Tasks; `DELETE /ScheduledTasks/Running/RefreshTrickplayImages` stops it. One video is processed at a time, in a sandboxed media worker that decodes the file once for all widths, at the configured process priority (Below Normal by default, a nice value of 10; raising it above Normal needs the right to). A video is made again when its file changes (size or modification time) or the interval, tile size or storage place change; sheets of other widths, of libraries with trickplay turned off and of removed items are deleted, but a video whose file cannot be reached (a share that is not mounted) keeps them. After a scan, the videos it found and those whose file changed get theirs (others wait for the task); with `ScanBehavior` *Blocking* the scan waits for them, otherwise they are made in the background. HDR10 and HLG frames are tone-mapped to SDR. Disc images, files without video and videos shorter than one interval are skipped. On the test machine (Apple Silicon), a 20-minute 1080p H.264 episode (2.9 Mbit/s) took 68 s with one decoding thread, as long as the `ffmpeg` command line takes to decode it with `fps=1/10`.
- **Settings.** Dashboard → Playback → Trickplay edits `TrickplayOptions` in `/System/Configuration`, with upstream's names and defaults: `Interval` (ms, at least 1000), `WidthResolutions` (even widths from 32 to 1920), `TileWidth`/`TileHeight` (1–20; a sheet may have at most 64 Mi pixels), `JpegQuality` (1–100), `ProcessThreads` (0 lets the decoder choose), `ProcessPriority`, `ScanBehavior` and `EnableKeyFrameOnlyExtraction` (much faster: the keyframe at or after each interval). `EnableHwAcceleration`, `EnableHwEncoding` and `Qscale` are kept for upstream clients but change nothing: frames are decoded in software and go straight into the sheets. Values saved by earlier versions of the dashboard are moved into these settings on the first start.
- **API.** `BaseItemDto.Trickplay` is `{mediaSourceId: {width: {Width, Height, TileWidth, TileHeight, ThumbnailCount, Interval, Bandwidth}}}`, in single-item responses and in lists with `Fields=Trickplay`. `GET /Videos/{id}/Trickplay/{width}/tiles.m3u8` returns an HLS image playlist and `GET /Videos/{id}/Trickplay/{width}/{n}.jpg` one sheet (also as `/TrickPlay/`, upstream's spelling). They are checked like images: the user must see the item (library access and parental rating), with a session or a stream token for images. The playlist's sheet URLs carry a short-lived images token (a token for the item when that is what the playlist was fetched with), never the session token, and a version of their layout, so sheets made with other settings get new URLs; sheets are cached for a day, by the browser only (`private`).

### Video thumbnails

A movie or episode without artwork gets a frame of its video as thumbnail, as upstream's *Screen Grabber* image provider takes it: at 10 % of the runtime (10 s when it is unknown), the most representative of the 24 frames from there, deinterlaced and, for HDR10 and HLG videos, tone-mapped to SDR. An episode's frame is its Primary image and listed in `ImageTags`, so Jellyfin clients show it in episode lists, while the library uses the Screen Grabber (Manage library → Image fetchers) and the episode has no other Primary image; local artwork and image providers ranked before the Screen Grabber replace it. A movie's frame is used only while it has no poster. Frames are grabbed after each scan for new videos; those taken by earlier versions (at most 15 s in, often an intro or a black frame) are taken again in the background after the first start, the old one shown until then. A series or season without artwork shows the frame of its first episode in the web client, but lists no image, as upstream's screen grabber makes frames for videos only.

### Runtime Directory Layout (`appData`)

Everything written by the server stays inside `--data-dir`:

```text
app_data/
├── jellyfin.db          # SQLite database (WAL mode)
├── cache/
│   └── images/          # Downscaled JPEG cache (256 MiB auto-evicting quota)
├── posters/             # Downloaded/uploaded item posters & backdrops
├── thumbs/              # Video frames grabbed for thumbnails ({item id}.jpg)
├── trickplay/           # Trickplay sheets: {id[0..2]}/{id}/{width} - {cols}x{rows}/{n}.jpg
├── transcodes/          # HLS segment directories (idle sessions stopped, size capped)
├── plugins/             # Installed plugins, one folder each (plugin.json + program)
└── plugin-data/         # Each plugin's private cache and state
```

### Deleting media

`DELETE /Items/{id}` (the web UI's **Delete**, Jellyfin clients' "Delete media", and cleanup tools such as Maintainerr) deletes the item's files from disk, then the item and everything under it from the database. Only administrators can delete, and the web UI asks first.

| Item | Files deleted | Folders removed |
| --- | --- | --- |
| Movie | the video and its sidecar files | the movie's folder |
| Episode, track | the file and its sidecar files | none |
| Season | every episode and its sidecar files | the season's folders (not the series folder) |
| Series | every episode and its sidecar files | the season folders and the series folder |
| Album | every track and its sidecar files | the album's folders |
| Artist | every track and its sidecar files | the album folders and the folders above them |

Sidecar files are the files next to a media file named `<name>.<anything>` or `<name>-<anything>`, such as `Movie.nfo`, `Movie.en.srt` or `Movie-poster.jpg`, and a `<name>.trickplay` folder of trickplay images (the server's own trickplay images in its data folder go too). A folder is removed, with everything left in it (artwork, NFO files, extras), only when it is inside the media folder, is not a library folder or a folder above one, and holds no other video or audio file except extras and samples; otherwise it stays. A symlinked file loses only the link. If a file lies outside the media folder the request is refused (403) and nothing is deleted; if the disk refuses, for example on a read-only mount, the request fails (500) with the reason, and the items whose files are still there stay in the library.

### Skip Intro and media segments

Media segments mark the intro, credits (`Outro`), recap, preview and commercials of an episode or
movie, so the web player shows **Skip Intro** (or skips them by itself, as chosen in Settings →
Playback → Media Segment Actions) and other Jellyfin clients get them from
`GET /MediaSegments/{itemId}`. They come from:

- **Chapter names.** Each library matches its files' chapter names against one regular
  expression per segment type, ignoring case. The defaults, based on upstream's chapter segments
  plugin, find names such as `Intro`, `Opening`, `OP`, `Credits`, `Ending`, `ED`, `Recap`,
  `Previously on`, `Last time on`, `Preview`, `Next time`, `Next on` and `Next episode`; an intro
  must start in the first half of the file and credits in the second. Change the patterns, or turn
  chapter names off, in **Dashboard → Libraries → (library) → Media segments**, or with
  `ChapterSegmentPatterns` and `DisabledMediaSegmentProviders: ["Chapter Names"]` in
  `POST /Library/VirtualFolders/LibraryOptions` (a save that leaves either out keeps it).
  `/Libraries/AvailableOptions` lists the segment providers as `MediaSegmentProviders`.
- **Plugins** with the `segments` capability (see [Plugins](#plugins) and
  [`plugins/example-segments`](plugins/example-segments)), for files without usable chapters. A
  library can turn a plugin off by listing its provider name in `DisabledMediaSegmentProviders`;
  a plugin that is disabled or uninstalled no longer contributes its segments.
- **`import-jellyfin`**, which copies the segments upstream's providers (such as Intro Skipper)
  found. A library turns them off with `DisabledMediaSegmentProviders: ["Jellyfin Import"]`.
- `POST /MediaSegments/{itemId}` (administrators; not an upstream endpoint), which replaces the
  segments set through it. Other providers' segments stay; turn a provider off for the library
  to hide its segments.

Segments are stored after each library scan, in the background as a run of the **Media Segment
Scan** task (plugins are asked only about files they have not answered for), when an item is
refreshed, and when you run that task in Dashboard → Scheduled Tasks, which asks every provider
about every episode and movie again.
Chapter segments always follow the library's current patterns. jellyfin-rust does not analyse
audio or video itself, so files without chapters get segments only from plugins or an import.

---

## Plugins

jellyfin-rust plugins are separate programs that the server starts, sandboxes and talks to over
stdin/stdout (JSON-RPC, one message per line), so they can be written in any language. A
`plugin.json` next to the program describes the plugin and its settings; Dashboard → Plugins
lists the plugins and shows their settings forms.

**Jellyfin's .NET plugins do not load** — TheTVDB, Jellyfin Enhanced, Intro Skipper, Trakt and the
rest are .NET assemblies for Jellyfin's own server. TheTVDB has been rewritten as a jellyfin-rust
plugin, not installed by default ([plugins/tvdb](plugins/tvdb/README.md): build and install it,
enable it and enter your own TheTVDB API key); the others are not available. For intros and
credits without Intro Skipper, see [Skip Intro and media segments](#skip-intro-and-media-segments).

- Install a plugin: copy its folder to `appData/plugins/<name>/` and restart the server. The Docker
  image and `start.sh` ship no plugins.
- A new plugin starts disabled: press **Enable** on its card in **Dashboard → Plugins**. The server
  remembers the choice across restarts and updates.
- [docs/plugins/README.md](docs/plugins/README.md): what plugins can do, installing, managing,
  the sandbox, troubleshooting.
- [docs/plugins/writing-a-plugin.md](docs/plugins/writing-a-plugin.md): build a plugin in Python or
  Rust; [docs/plugins/protocol.md](docs/plugins/protocol.md): the protocol and manifest reference.

---

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/jf-model` | Shared DTOs, GUID normalization, sort names, FNV-1a tags |
| `crates/jf-naming` | Port of `Emby.Naming` (TV episodes, 3D formats, movies, external tracks, music) |
| `crates/jf-db` | SQLite persistence via `sqlx` + migrations |
| `crates/jf-auth` | Async Argon2id password hashing, SHA-256-hashed session tokens and API keys, login rate limiting, `MediaBrowser`/`Emby` auth header parser |
| `crates/jf-media` | Native `libav*` probing, keyframes, JPEG thumbnails, `libswscale` image resizing, WebVTT subtitles, range streaming, fMP4 & HLS transcoding |
| `crates/jf-metadata` | XBMC NFO parser, `.lrc` lyrics, local artwork discovery, TMDB, TVMaze & MusicBrainz clients |
| `crates/jf-library` | Symlink-safe media library scanner respecting `.ignore` rules and item locks |
| `crates/jf-import` | One-shot importer from an upstream Jellyfin 10.11+ data folder (`jf-server import-jellyfin`) |
| `crates/jf-api` | Axum REST + WebSocket routers, RBAC & security headers, SyncPlay, Scheduled Tasks, DLNA, Plugins |
| `crates/jf-plugin-sdk` | Plugin protocol types, serve loop and test harness for writing plugins in Rust (MIT OR Apache-2.0) |
| `crates/jf-plugins` | Plugin discovery, sandboxed launcher and supervising host |
| `plugins/example-rust`, `plugins/example-python` | Example plugins used by the tutorial |
| `crates/jf-server` | CLI server binary serving API + Rust WASM frontend |
| `crates/jf-web` | Pure-Rust Yew WASM SPA frontend |

---

## Testing

```bash
# Run all backend unit, naming, scanner, security, and native FFmpeg E2E tests
cargo test --workspace

# Run Rust WASM frontend unit tests
cargo test --manifest-path crates/jf-web/Cargo.toml

# Lint backend workspace & WASM frontend
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --manifest-path crates/jf-web/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
```

Every pull request to `main` runs the server build and tests and the web build and tests in GitHub Actions (`.github/workflows/ci.yml`). Both checks must pass before the pull request can be merged.
