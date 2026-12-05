#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PORT="${JF_PORT:-8096}"
DATA_DIR="${JF_DATA_DIR:-$ROOT_DIR/app_data}"
MEDIA_DIR="${JF_MEDIA_DIR:-$HOME/Downloads}"
HWACCEL="${JF_HWACCEL:-videotoolbox}"

cd "$ROOT_DIR"

echo "==> Building Rust WASM frontend (crates/jf-web)..."
(cd "$ROOT_DIR/crates/jf-web" && trunk build --release)

echo "==> Building jf-server (release)..."
cargo build --release --bin jf-server

echo "==> Starting Jellyfin Rust server on http://127.0.0.1:${PORT} ..."
"$ROOT_DIR/target/release/jf-server" \
  --host 0.0.0.0 \
  --port "$PORT" \
  --data-dir "$DATA_DIR" \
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

# Auto-complete first-run wizard and register MEDIA_DIR if not yet configured
PUBLIC_INFO="$(curl -sf "http://127.0.0.1:${PORT}/System/Info/Public" || echo '{}')"
if echo "$PUBLIC_INFO" | grep -q '"StartupWizardCompleted":false'; then
  echo "==> Completing first-run setup (admin / admin) and registering ${MEDIA_DIR}..."
  curl -sf -X POST "http://127.0.0.1:${PORT}/Startup/User" \
    -H "Content-Type: application/json" \
    -d '{"Name":"admin","Password":"admin"}' >/dev/null
  curl -sf -X POST "http://127.0.0.1:${PORT}/Startup/Complete" >/dev/null

  TOKEN="$(curl -sf -X POST "http://127.0.0.1:${PORT}/Users/AuthenticateByName" \
    -H "Content-Type: application/json" \
    -H 'X-Emby-Authorization: MediaBrowser Client="start.sh", Device="CLI", DeviceId="bootstrap", Version="1.0.0"' \
    -d '{"Username":"admin","Pw":"admin"}' \
    | sed -n 's/.*"AccessToken":"\([^"]*\)".*/\1/p')"

  if [ -n "$TOKEN" ] && [ -d "$MEDIA_DIR" ]; then
    curl -sf -X POST "http://127.0.0.1:${PORT}/Library/VirtualFolders?name=Downloads&collectionType=mixed&refreshLibrary=true" \
      -H "Content-Type: application/json" \
      -H "X-Emby-Token: $TOKEN" \
      -d "{\"LibraryOptions\":{\"PathInfos\":[{\"Path\":\"$MEDIA_DIR\"}]}}" >/dev/null
  fi
fi

echo "==> Jellyfin Rust is ready at http://127.0.0.1:${PORT}/web/index.html"
wait "$SERVER_PID"
