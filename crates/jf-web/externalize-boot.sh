#!/bin/sh
set -eu

STAGING="${TRUNK_STAGING_DIR:?TRUNK_STAGING_DIR not set}"
PUBLIC_URL="${TRUNK_PUBLIC_URL:-/web/}"
INDEX="${STAGING}/index.html"
TMP_BOOT="${STAGING}/.boot.tmp.js"
TMP_HTML="${STAGING}/.index.tmp.html"

# Extract Trunk's inline <script type="module">...</script> into a content-hashed
# external module file so strict CSP (script-src 'self' 'wasm-unsafe-eval') works
# without allowing 'unsafe-inline'.
awk -v boot_out="$TMP_BOOT" '
BEGIN { in_script = 0; found = 0 }
{
    if (!in_script && index($0, "<script type=\"module\">") > 0) {
        pos = index($0, "<script type=\"module\">")
        before = substr($0, 1, pos - 1)
        after = substr($0, pos + length("<script type=\"module\">"))
        if (length(before) > 0) printf "%s", before
        printf "__TRUNK_BOOT_SCRIPT_PLACEHOLDER__"
        in_script = 1
        found = 1
        endpos = index(after, "</script>")
        if (endpos > 0) {
            print substr(after, 1, endpos - 1) > boot_out
            print substr(after, endpos + length("</script>"))
            in_script = 0
        } else if (length(after) > 0) {
            print after > boot_out
        }
        next
    }
    if (in_script) {
        endpos = index($0, "</script>")
        if (endpos > 0) {
            before_end = substr($0, 1, endpos - 1)
            if (length(before_end) > 0) print before_end > boot_out
            print substr($0, endpos + length("</script>"))
            in_script = 0
        } else {
            print $0 > boot_out
        }
        next
    }
    print $0
}
END {
    if (!found) {
        print "externalize-boot.sh: no inline <script type=\"module\"> found in index.html" > "/dev/stderr"
        exit 1
    }
}
' "$INDEX" > "$TMP_HTML"

if command -v sha256sum >/dev/null 2>&1; then
    HASH="$(sha256sum "$TMP_BOOT" | awk '{print substr($1, 1, 16)}')"
else
    HASH="$(shasum -a 256 "$TMP_BOOT" | awk '{print substr($1, 1, 16)}')"
fi

BOOT_FILE="boot-${HASH}.js"
mv "$TMP_BOOT" "${STAGING}/${BOOT_FILE}"

case "$PUBLIC_URL" in
    */) ;;
    *) PUBLIC_URL="${PUBLIC_URL}/" ;;
esac

SCRIPT_TAG="<script type=\"module\" src=\"${PUBLIC_URL}${BOOT_FILE}\"></script>"
awk -v tag="$SCRIPT_TAG" '{
    idx = index($0, "__TRUNK_BOOT_SCRIPT_PLACEHOLDER__")
    if (idx > 0) {
        print substr($0, 1, idx - 1) tag substr($0, idx + length("__TRUNK_BOOT_SCRIPT_PLACEHOLDER__"))
    } else {
        print $0
    }
}' "$TMP_HTML" > "$INDEX"
rm -f "$TMP_HTML"

sh "$(dirname "$0")/stamp-build-info.sh" "$INDEX"
