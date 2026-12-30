#!/usr/bin/env bash
# Builds the Docker image and writes a release bundle that can be copied to a Docker host:
#   release-v<version>/jellyfin-rust-v<version>.tar.gz  the saved image
#   release-v<version>/import-and-start.sh              loads the image and starts docker compose
#   release-v<version>/docker-compose.yml               this checkout's compose file, without build:
#   release-v<version>/plugins/<name>/                  only with --plugin <name>: the plugin, built
#                                                       for the image, to copy into app_data/plugins
# The image itself ships no plugins. The image name and version come from the image: line in
# docker-compose.yml.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

PLATFORM="linux/amd64"
OUT_DIR=""
# Plugins --plugin can build: each has a plugin-<name> stage in the Dockerfile.
KNOWN_PLUGINS=(tvdb)
PLUGINS=()

usage() {
  cat <<EOF
Usage: $(basename "$0") [options]

Builds the Jellyfin Rust Docker image and writes a release bundle with the saved image,
import-and-start.sh and docker-compose.yml.

Options:
  --platform <platform>  Platform to build the image for [default: linux/amd64]
  --out <dir>            Bundle folder [default: release-v<version>]
  --plugin <name>        Also build this plugin for the same platform into plugins/<name>, to
                         copy into app_data/plugins on the host. Can be repeated.
                         Plugins: ${KNOWN_PLUGINS[*]} [default: none; the image has no plugins]
  -h, --help             Show this help message

Only the three bundle files, and plugins/<name> for each --plugin, are replaced; anything
else in the folder (such as the app_data a running bundle keeps there) is left alone.
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --platform)
      PLATFORM="$2"
      shift 2
      ;;
    --out)
      OUT_DIR="$2"
      shift 2
      ;;
    --plugin)
      case " ${KNOWN_PLUGINS[*]} " in
        *" $2 "*) ;;
        *)
          echo "Error: unknown plugin '$2'. Plugins: ${KNOWN_PLUGINS[*]}." >&2
          exit 1
          ;;
      esac
      case " ${PLUGINS[*]-} " in
        *" $2 "*) ;;
        *) PLUGINS+=("$2") ;;
      esac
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

COMPOSE_FILE="${ROOT_DIR}/docker-compose.yml"
IMPORT_TEMPLATE="${ROOT_DIR}/packaging/import-and-start.sh"

IMAGE="$(sed -n 's/^[[:space:]]*image:[[:space:]]*//p' "$COMPOSE_FILE" | head -n 1 | sed 's/[[:space:]]*#.*$//; s/["'\'']//g; s/[[:space:]]*$//')"
case "$IMAGE" in
  *:*) ;;
  *)
    echo "Error: docker-compose.yml must name a tagged image (image: name:tag), found '${IMAGE}'." >&2
    exit 1
    ;;
esac
TAG="${IMAGE##*:}"
VERSION="${TAG#v}"
OUT_DIR="${OUT_DIR:-${ROOT_DIR}/release-v${VERSION}}"
ARCHIVE_NAME="jellyfin-rust-v${VERSION}.tar.gz"

TMP_FILES=()
PLUGINS_TMP=""
cleanup() {
  if [ ${#TMP_FILES[@]} -gt 0 ]; then
    rm -f "${TMP_FILES[@]}"
  fi
  if [ -n "$PLUGINS_TMP" ]; then
    rm -rf "$PLUGINS_TMP"
  fi
}
trap cleanup EXIT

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

echo "==> Building ${IMAGE} for ${PLATFORM} (commit ${JF_BUILD_COMMIT}, dirty=${JF_BUILD_DIRTY}) ..."
docker build --platform "$PLATFORM" \
  --build-arg "JF_BUILD_COMMIT=${JF_BUILD_COMMIT}" \
  --build-arg "JF_BUILD_DIRTY=${JF_BUILD_DIRTY}" \
  -t "$IMAGE" "$ROOT_DIR"

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

# Each file is written next to its final name and moved into place, so a failed run leaves the
# previous bundle's files whole.
ARCHIVE_TMP="${OUT_DIR}/.${ARCHIVE_NAME}.tmp"
IMPORT_TMP="${OUT_DIR}/.import-and-start.sh.tmp"
COMPOSE_TMP="${OUT_DIR}/.docker-compose.yml.tmp"
TMP_FILES=("$ARCHIVE_TMP" "$IMPORT_TMP" "$COMPOSE_TMP")

if [ ${#PLUGINS[@]} -gt 0 ]; then
  PLUGINS_TMP="${OUT_DIR}/.plugins.tmp"
  rm -rf "$PLUGINS_TMP"
  for name in "${PLUGINS[@]}"; do
    echo "==> Building the ${name} plugin for ${PLATFORM} ..."
    docker build --platform "$PLATFORM" --target "plugin-${name}" \
      --output "type=local,dest=${PLUGINS_TMP}" "$ROOT_DIR"
    if [ ! -f "${PLUGINS_TMP}/${name}/plugin.json" ]; then
      echo "Error: the plugin-${name} stage did not produce ${name}/plugin.json." >&2
      exit 1
    fi
  done
fi

echo "==> Saving ${IMAGE} to ${OUT_DIR}/${ARCHIVE_NAME} ..."
docker save "$IMAGE" | gzip > "$ARCHIVE_TMP"

echo "==> Copying import-and-start.sh ..."
sed -e "s|@VERSION@|${VERSION}|g" -e "s|@IMAGE@|${IMAGE}|g" "$IMPORT_TEMPLATE" > "$IMPORT_TMP"
chmod +x "$IMPORT_TMP"

# The bundle carries no source to build from, so drop the service's build: section and let
# compose run the loaded image.
echo "==> Copying docker-compose.yml without its build: section ..."
awk '
  /^[[:space:]]*build:([[:space:]]|$)/ { match($0, /^[[:space:]]*/); indent = RLENGTH; skip = 1; next }
  skip {
    match($0, /^[[:space:]]*/)
    if (RLENGTH > indent && $0 !~ /^[[:space:]]*$/) next
    skip = 0
  }
  { print }
' "$COMPOSE_FILE" > "$COMPOSE_TMP"
if grep -q '^[[:space:]]*build:' "$COMPOSE_TMP"; then
  echo "Error: could not remove the build: section from docker-compose.yml." >&2
  exit 1
fi
docker compose -f "$COMPOSE_TMP" config --quiet

mv -f "$ARCHIVE_TMP" "${OUT_DIR}/${ARCHIVE_NAME}"
mv -f "$IMPORT_TMP" "${OUT_DIR}/import-and-start.sh"
mv -f "$COMPOSE_TMP" "${OUT_DIR}/docker-compose.yml"
TMP_FILES=()
for name in ${PLUGINS[@]+"${PLUGINS[@]}"}; do
  mkdir -p "${OUT_DIR}/plugins"
  rm -rf "${OUT_DIR}/plugins/${name}"
  mv "${PLUGINS_TMP}/${name}" "${OUT_DIR}/plugins/${name}"
done

echo "==> Release bundle ready in ${OUT_DIR}:"
ls -lh "${OUT_DIR}/${ARCHIVE_NAME}" "${OUT_DIR}/import-and-start.sh" "${OUT_DIR}/docker-compose.yml"
for name in ${PLUGINS[@]+"${PLUGINS[@]}"}; do
  ls -lh "${OUT_DIR}/plugins/${name}"
done
echo "Copy the folder to the Docker host and run ./import-and-start.sh --media <path> there."
if [ ${#PLUGINS[@]} -gt 0 ]; then
  echo "To install a plugin there, copy plugins/<name> into app_data/plugins/ and restart the"
  echo "container (docker compose restart). It starts disabled: press Enable on its card in"
  echo "Dashboard -> Plugins."
fi
