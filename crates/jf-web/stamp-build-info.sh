#!/bin/sh
# Writes the commit this web client was built from into the <meta name="jf-build-commit"> tag
# of the built index.html, where the dashboard reads it. It is not compiled into the WASM, so
# that a new commit doesn't rebuild it.
#
# JF_BUILD_COMMIT and JF_BUILD_DIRTY win over the git checkout. Without either the tag stays
# empty, which means unknown.
set -eu

INDEX="${1:?usage: stamp-build-info.sh <index.html>}"
SOURCE_DIR="$(cd "$(dirname "$0")" && pwd)"
TAG='<meta name="jf-build-commit" content="'

COMMIT="${JF_BUILD_COMMIT:-}"
DIRTY="${JF_BUILD_DIRTY:-}"
if [ -z "$COMMIT" ]; then
    COMMIT="$(git -C "$SOURCE_DIR" rev-parse --short HEAD 2>/dev/null || true)"
    if [ -z "$DIRTY" ] && [ -n "$COMMIT" ] \
        && [ -n "$(git -C "$SOURCE_DIR" --no-optional-locks status --porcelain 2>/dev/null)" ]; then
        DIRTY="true"
    fi
fi

# Only characters that a hash or a version name uses reach the page.
LC_ALL=C
case "$COMMIT" in
    unknown | *[!A-Za-z0-9._-]*) COMMIT="" ;;
esac
if [ "${#COMMIT}" -gt 64 ]; then
    COMMIT=""
fi
if [ -n "$COMMIT" ]; then
    case "$DIRTY" in
        1 | [Tt][Rr][Uu][Ee] | [Yy][Ee][Ss]) COMMIT="${COMMIT}-dirty" ;;
    esac
fi

if ! grep -q "$TAG" "$INDEX"; then
    echo "stamp-build-info.sh: no jf-build-commit meta tag in $INDEX" >&2
    exit 1
fi
sed "s|${TAG}[^\"]*\"|${TAG}${COMMIT}\"|" "$INDEX" > "${INDEX}.stamp"
mv "${INDEX}.stamp" "$INDEX"
