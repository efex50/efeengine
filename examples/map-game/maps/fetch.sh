#!/usr/bin/env bash
set -euo pipefail

# Downloads Natural Earth 1:10m Admin 1 (States, Provinces) at a pinned commit
# into <repo_root>/target/map-src/ and verifies its SHA-256 checksum.

URL="https://raw.githubusercontent.com/nvkelso/natural-earth-vector/ca96624a56bd078437bca8184e78163e5039ad19/geojson/ne_10m_admin_1_states_provinces.geojson"
SHA256="22d0e3ad85eb3e27f17cabf8ba2d50e554fbc27a87796ff891d958185da62fb5"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
OUT_DIR="$REPO_ROOT/target/map-src"
OUT_FILE="$OUT_DIR/ne_10m_admin_1_states_provinces.geojson"

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

mkdir -p "$OUT_DIR"

if [[ -f "$OUT_FILE" ]]; then
    GOT="$(sha256_of "$OUT_FILE")"
    if [[ "$GOT" == "$SHA256" ]]; then
        echo "OK (already present): $OUT_FILE"
        exit 0
    fi
    echo "Existing file has unexpected sha256 ($GOT), re-downloading..." >&2
fi

TMP_FILE="$(mktemp "$OUT_DIR/.ne_10m_admin1.XXXXXX")"
trap 'rm -f "$TMP_FILE"' EXIT

curl --fail --location --silent --show-error "$URL" -o "$TMP_FILE"
GOT="$(sha256_of "$TMP_FILE")"
if [[ "$GOT" != "$SHA256" ]]; then
    echo "ERROR: sha256 mismatch for downloaded GeoJSON" >&2
    echo "  expected: $SHA256" >&2
    echo "  got:      $GOT" >&2
    exit 1
fi

mv "$TMP_FILE" "$OUT_FILE"
trap - EXIT
echo "Downloaded and verified: $OUT_FILE"
