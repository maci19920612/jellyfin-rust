#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HOST="${JF_HOST:-0.0.0.0}"
PORT="${JF_PORT:-8096}"
APP_DATA_DIR="${JF_APP_DATA_DIR:-${JF_DATA_DIR:-$ROOT_DIR/app_data}}"
MEDIA_DIR="${JF_MEDIA_DIR:-$HOME/Downloads}"
HWACCEL="${JF_HWACCEL:-videotoolbox}"
ENABLE_DLNA="${JF_ENABLE_DLNA:-0}"
PROFILE="release"

usage() {
  cat <<EOF
Usage: $(basename "$0") [options]

Options:
  --app-data, --data-dir <path>   Writable appData volume (DB, cache, transcodes, metadata)
                                  [default: \$JF_APP_DATA_DIR or \$ROOT_DIR/app_data]
  --media, --media-dir <path>     Media volume exposed to the library folder chooser (only
                                  read, except that deleting an item deletes its files)
                                  [default: \$JF_MEDIA_DIR or \$HOME/Downloads]
  --host <addr>                   Bind host address [default: \$JF_HOST or 0.0.0.0]
  --port <port>                   HTTP listen port [default: \$JF_PORT or 8096]
  --hwaccel <mode>                Hardware accel (videotoolbox|vaapi|nvenc|qsv|none)
                                  [default: \$JF_HWACCEL or videotoolbox]
  --debug                         Build and run a debug jf-server, which also serves the
                                  OpenAPI spec (/api-docs/openapi.json) and Swagger UI (/swagger)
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
    --host)
      HOST="$2"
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
    --debug)
      PROFILE="debug"
      shift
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

# Guard against placing writable appData inside the media volume
if [ "$APP_DATA_DIR" = "$MEDIA_DIR" ] || [[ "$APP_DATA_DIR" == "$MEDIA_DIR"/* ]]; then
  echo "Error: appData volume ($APP_DATA_DIR) must be separate from media volume ($MEDIA_DIR)." >&2
  exit 1
fi

cd "$ROOT_DIR"

echo "==> Volumes:"
echo "    appData (rw): ${APP_DATA_DIR}"
echo "    media   (ro): ${MEDIA_DIR}"

# Resolve build commit unless explicitly provided, so uncommitted edits are reflected even
# when Cargo skips re-running jf-server's build.rs because HEAD did not move.
EXPLICIT_COMMIT="${JF_BUILD_COMMIT:-}"
if [ -z "$EXPLICIT_COMMIT" ]; then
  if command -v git >/dev/null 2>&1 && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    JF_BUILD_COMMIT="$(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
  else
    JF_BUILD_COMMIT="unknown"
  fi
fi
if [ -z "${JF_BUILD_DIRTY:-}" ]; then
  if [ -z "$EXPLICIT_COMMIT" ] && [ "$JF_BUILD_COMMIT" != "unknown" ] \
    && command -v git >/dev/null 2>&1 && git rev-parse --is-inside-work-tree >/dev/null 2>&1 \
    && [ -n "$(git status --porcelain 2>/dev/null)" ]; then
    JF_BUILD_DIRTY="true"
  else
    JF_BUILD_DIRTY="false"
  fi
fi
export JF_BUILD_COMMIT JF_BUILD_DIRTY

echo "==> Building Rust WASM frontend (crates/jf-web)..."
(cd "$ROOT_DIR/crates/jf-web" && trunk build --release)

echo "==> Building jf-server (${PROFILE})..."
if [ "$PROFILE" = "release" ]; then
  cargo build --release --bin jf-server
else
  cargo build --bin jf-server
fi

echo "==> Starting Jellyfin Rust server on http://${HOST}:${PORT} ..."
DLNA_ARGS=()
if [ "$ENABLE_DLNA" = "1" ]; then
  DLNA_ARGS+=(--enable-dlna)
fi
"$ROOT_DIR/target/${PROFILE}/jf-server" \
  --host "$HOST" \
  --port "$PORT" \
  --data-dir "$APP_DATA_DIR" \
  --media-dir "$MEDIA_DIR" \
  --web-dir "$ROOT_DIR/crates/jf-web/dist" \
  --hwaccel "$HWACCEL" \
  ${DLNA_ARGS[@]+"${DLNA_ARGS[@]}"} &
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

if [ "$HOST" = "0.0.0.0" ]; then
  LAN_IP="$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || true)"
  echo "==> Jellyfin Rust is ready at:"
  echo "    Local:   http://127.0.0.1:${PORT}/web/index.html"
  if [ -n "$LAN_IP" ]; then
    echo "    Network: http://${LAN_IP}:${PORT}/web/index.html"
  fi
else
  echo "==> Jellyfin Rust is ready at http://${HOST}:${PORT}/web/index.html"
fi
if [ "$PROFILE" = "debug" ]; then
  echo "    Swagger UI: http://127.0.0.1:${PORT}/swagger/"
fi
wait "$SERVER_PID"
