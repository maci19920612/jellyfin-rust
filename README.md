# Jellyfin Rust

A full Rust port of the Jellyfin Media Server featuring:

- **Native FFmpeg integration** (`libavformat`, `libavcodec`, `libavutil`, `libswscale`, `libswresample` via `ffmpeg-next`) — zero `ffmpeg` / `ffprobe` CLI subprocess calls.
- **Pure-Rust WebAssembly frontend** (`crates/jf-web` built with `yew` + `trunk`) implementing the official Jellyfin single-bar layout, Home shelves, poster grids, Series/Season/Episode detail views, and minimalist full-screen OSD video player.
- **Jellyfin REST & WebSocket API compatibility**: Startup wizard, Argon2id auth & API keys, Libraries & `.ignore` scanner, Movies/Shows/Seasons/Episodes/Music, NFO/Lyrics/TMDB/MusicBrainz metadata, native fMP4 & HLS transcoding, auto-generated JPEG thumbnails, on-demand embedded & external WebVTT subtitles, SyncPlay, Live TV (M3U + XMLTV + DVR timers), DLNA/UPnP, Plugins, Scheduled Tasks, Playlists, Collections, and Activity Log.

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/jf-model` | Shared DTOs, GUID normalization, sort names, FNV-1a tags |
| `crates/jf-naming` | Port of `Emby.Naming` (TV episodes, 3D formats, movies, external tracks, music) |
| `crates/jf-db` | SQLite persistence via `sqlx` + migrations |
| `crates/jf-auth` | Argon2id password hashing, `MediaBrowser`/`Emby` auth header parser, sessions & API keys |
| `crates/jf-media` | Native `libav*` probing, keyframes, JPEG thumbnails, WebVTT subtitles, range streaming, fMP4 & HLS transcoding |
| `crates/jf-metadata` | XBMC NFO parser, `.lrc` lyrics, local artwork discovery, TMDB & MusicBrainz clients |
| `crates/jf-library` | Media library scanner respecting `.ignore` rules |
| `crates/jf-api` | Axum REST + WebSocket routers, SyncPlay, Scheduled Tasks, DLNA, Plugins |
| `crates/jf-server` | CLI server binary serving API + Rust WASM frontend |
| `crates/jf-web` | Pure-Rust Yew WASM SPA frontend |

## Quick Start

```bash
./start.sh
```

Then open <http://127.0.0.1:8096/web/index.html> (default bootstrap credentials: `admin` / `admin`, media library: `~/Downloads`).

## Testing

```bash
# Lint backend workspace
cargo clippy --workspace --all-targets -- -D warnings

# Run all unit, ported Jellyfin naming/scanner/controller tests, and E2E native FFmpeg tests
cargo test --workspace

# Lint Rust WASM frontend
cargo clippy --manifest-path crates/jf-web/Cargo.toml --target wasm32-unknown-unknown -- -D warnings
```
