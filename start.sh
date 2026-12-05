#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PORT="${JF_PORT:-8096}"
APP_DATA_DIR="${JF_APP_DATA_DIR:-${JF_DATA_DIR:-$ROOT_DIR/app_data}}"
MEDIA_DIR="${JF_MEDIA_DIR:-$HOME/Downloads}"
HWACCEL="${JF_HWACCEL:-videotoolbox}"
AUTO_REGISTER_MEDIA="${JF_AUTO_REGISTER_MEDIA:-0}"

usage() {
  cat <<EOF
Usage: $(basename "$0") [options]

Options:
  --app-data, --data-dir <path>   Writable appData volume (DB, cache, transcodes, metadata)
                                  [default: \$JF_APP_DATA_DIR or \$ROOT_DIR/app_data]
  --media, --media-dir <path>     Read-only media volume exposed to the library folder chooser
                                  [default: \$JF_MEDIA_DIR or \$HOME/Downloads]
  --port <port>                   HTTP listen port [default: \$JF_PORT or 8096]
  --hwaccel <mode>                Hardware accel (videotoolbox|vaapi|nvenc|qsv|none)
                                  [default: \$JF_HWACCEL or videotoolbox]
  -h, --help                      Show this help message
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --app-data|--data-dir)
      APP_DATA_DIR="$2"
      shift 2
      ;;
    --media|--media-dir)
      MEDIA_DIR="$2"
      shift 2
      ;;
    --port)
      PORT="$2"
      shift 2
      ;;
    --hwaccel)
      HWACCEL="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

# Ensure writable appData volume exists; never create or write inside the media volume
mkdir -p "$APP_DATA_DIR"
APP_DATA_DIR="$(cd "$APP_DATA_DIR" && pwd)"

if [ ! -d "$MEDIA_DIR" ]; then
  echo "Error: media volume directory does not exist: $MEDIA_DIR" >&2
  echo "Pass --media <path> or set JF_MEDIA_DIR to an existing media directory." >&2
  exit 1
fi
MEDIA_DIR="$(cd "$MEDIA_DIR" && pwd)"

# Guard against placing writable appData inside the read-only media volume
if [ "$APP_DATA_DIR" = "$MEDIA_DIR" ] || [[ "$APP_DATA_DIR" == "$MEDIA_DIR"/* ]]; then
  echo "Error: appData volume ($APP_DATA_DIR) must be separate from media volume ($MEDIA_DIR)." >&2
  exit 1
fi

cd "$ROOT_DIR"

echo "==> Volumes:"
echo "    appData (rw): ${APP_DATA_DIR}"
echo "    media   (ro): ${MEDIA_DIR}"

echo "==> Building Rust WASM frontend (crates/jf-web)..."
(cd "$ROOT_DIR/crates/jf-web" && trunk build --release)

echo "==> Building jf-server (release)..."
cargo build --release --bin jf-server

echo "==> Starting Jellyfin Rust server on http://127.0.0.1:${PORT} ..."
"$ROOT_DIR/target/release/jf-server" \
  --host 0.0.0.0 \
  --port "$PORT" \
  --data-dir "$APP_DATA_DIR" \
  --media-dir "$MEDIA_DIR" \
  --web-dir "$ROOT_DIR/crates/jf-web/dist" \
  --hwaccel "$HWACCEL" \
  --enable-dlna &
SERVER_PID=$!

cleanup() {
  echo ""
  echo "==> Stopping Jellyfin Rust server (PID $SERVER_PID)..."
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
}
trap cleanup INT TERM

# Wait for server health endpoint
for _ in $(seq 1 40); do
  if curl -sf "http://127.0.0.1:${PORT}/health" >/dev/null 2>&1; then
    break
  fi
  sleep 0.25
done

# Auto-complete first-run wizard (admin / admin) on a fresh appData volume
PUBLIC_INFO="$(curl -sf "http://127.0.0.1:${PORT}/System/Info/Public" || echo '{}')"
if echo "$PUBLIC_INFO" | grep -q '"StartupWizardCompleted":false'; then
  echo "==> Completing first-run setup (admin / admin)..."
  curl -sf -X POST "http://127.0.0.1:${PORT}/Startup/User" \
    -H "Content-Type: application/json" \
    -d '{"Name":"admin","Password":"admin"}' >/dev/null
  curl -sf -X POST "http://127.0.0.1:${PORT}/Startup/Complete" >/dev/null

  if [ "$AUTO_REGISTER_MEDIA" = "1" ]; then
    TOKEN="$(curl -sf -X POST "http://127.0.0.1:${PORT}/Users/AuthenticateByName" \
      -H "Content-Type: application/json" \
      -H 'X-Emby-Authorization: MediaBrowser Client="start.sh", Device="CLI", DeviceId="bootstrap", Version="1.0.0"' \
      -d '{"Username":"admin","Pw":"admin"}' \
      | sed -n 's/.*"AccessToken":"\([^"]*\)".*/\1/p')"

    if [ -n "$TOKEN" ]; then
      LIB_NAME="$(basename "$MEDIA_DIR")"
      curl -sf -X POST "http://127.0.0.1:${PORT}/Library/VirtualFolders?name=${LIB_NAME}&collectionType=mixed&refreshLibrary=true" \
        -H "Content-Type: application/json" \
        -H "X-Emby-Token: $TOKEN" \
        -d "{\"LibraryOptions\":{\"PathInfos\":[{\"Path\":\"$MEDIA_DIR\"}]}}" >/dev/null
    fi
  fi
fi

echo "==> Jellyfin Rust is ready at http://127.0.0.1:${PORT}/web/index.html"
wait "$SERVER_PID"
