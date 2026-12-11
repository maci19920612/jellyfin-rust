#!/usr/bin/env bash
# Shipped in the release bundle that build-release.sh writes; @VERSION@ and @IMAGE@ are filled in
# there. Loads the bundled Docker image and starts it with the bundled docker-compose.yml.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
VERSION="@VERSION@"
IMAGE="@IMAGE@"
IMAGE_ARCHIVE="${SCRIPT_DIR}/jellyfin-rust-v${VERSION}.tar.gz"
COMPOSE_FILE="${SCRIPT_DIR}/docker-compose.yml"

PORT="${JF_PORT:-8096}"
APP_DATA_DIR="${JF_APP_DATA_DIR:-${SCRIPT_DIR}/app_data}"
MEDIA_DIR="${JF_MEDIA_DIR:-$HOME/Downloads}"
HWACCEL="${JF_HWACCEL:-none}"

usage() {
  cat <<EOF
Usage: $(basename "$0") [options]

Imports the exported Jellyfin Rust v${VERSION} Docker image and starts docker compose.

Options:
  --app-data <path>   Writable appData volume [default: \$JF_APP_DATA_DIR or ./app_data]
  --media <path>      Media volume            [default: \$JF_MEDIA_DIR or \$HOME/Downloads]
  --port <port>       Host port to expose     [default: \$JF_PORT or 8096]
  --hwaccel <mode>    Hardware accel mode     [default: \$JF_HWACCEL or none]
  -h, --help          Show this help message

The media volume is mounted read-write: deleting an item in Jellyfin Rust deletes its files.
Add :ro to the media volume in docker-compose.yml if you never delete items.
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

if [ ! -f "$IMAGE_ARCHIVE" ]; then
  echo "Error: exported image archive not found: $IMAGE_ARCHIVE" >&2
  exit 1
fi
if [ ! -f "$COMPOSE_FILE" ]; then
  echo "Error: docker-compose.yml not found: $COMPOSE_FILE" >&2
  exit 1
fi

mkdir -p "$APP_DATA_DIR"
APP_DATA_DIR="$(cd "$APP_DATA_DIR" && pwd)"

if [ ! -d "$MEDIA_DIR" ]; then
  echo "Error: media volume directory does not exist: $MEDIA_DIR" >&2
  echo "Pass --media <path> or set JF_MEDIA_DIR to an existing media directory." >&2
  exit 1
fi
MEDIA_DIR="$(cd "$MEDIA_DIR" && pwd)"

if [ "$APP_DATA_DIR" = "$MEDIA_DIR" ] || [[ "$APP_DATA_DIR" == "$MEDIA_DIR"/* ]]; then
  echo "Error: appData volume ($APP_DATA_DIR) must be separate from media volume ($MEDIA_DIR)." >&2
  exit 1
fi

echo "==> Importing Docker image from ${IMAGE_ARCHIVE} ..."
docker load -i "$IMAGE_ARCHIVE"

if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "Error: ${IMAGE_ARCHIVE} did not contain ${IMAGE}, the image docker-compose.yml runs." >&2
  exit 1
fi

echo "==> Volumes:"
echo "    appData (rw): ${APP_DATA_DIR}"
echo "    media   (rw): ${MEDIA_DIR}"

echo "==> Starting Jellyfin Rust v${VERSION} via Docker Compose on port ${PORT} ..."
JF_PORT="$PORT" \
JF_APP_DATA_DIR="$APP_DATA_DIR" \
JF_MEDIA_DIR="$MEDIA_DIR" \
JF_HWACCEL="$HWACCEL" \
docker compose -f "$COMPOSE_FILE" up -d

echo "==> Waiting for health check..."
for _ in $(seq 1 40); do
  if curl -sf "http://127.0.0.1:${PORT}/health" >/dev/null 2>&1; then
    echo "==> Jellyfin Rust v${VERSION} is healthy and ready at http://127.0.0.1:${PORT}/web/index.html"
    exit 0
  fi
  sleep 0.5
done

echo "Warning: container started, but /health did not respond within 20s. Check 'docker logs jellyfin-rust'." >&2
exit 1
