#!/usr/bin/env bash
set -euo pipefail

# Downloads Natural Earth 1:10m Admin 1 (States, Provinces) at a pinned commit
# and the pinned geoBoundaries gbOpen ADM2 files listed in maps/adm2.toml
# into <repo_root>/target/map-src/, verifying every SHA-256 checksum.

URL="https://raw.githubusercontent.com/nvkelso/natural-earth-vector/ca96624a56bd078437bca8184e78163e5039ad19/geojson/ne_10m_admin_1_states_provinces.geojson"
SHA256="22d0e3ad85eb3e27f17cabf8ba2d50e554fbc27a87796ff891d958185da62fb5"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
OUT_DIR="$REPO_ROOT/target/map-src"
ADM2_DIR="$OUT_DIR/adm2"
ADM2_TOML="$SCRIPT_DIR/adm2.toml"
OUT_FILE="$OUT_DIR/ne_10m_admin_1_states_provinces.geojson"

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

fetch_verified() {
    local url="$1"
    local sha="$2"
    local dest="$3"
    local label="$4"

    if [[ -f "$dest" ]]; then
        local got
        got="$(sha256_of "$dest")"
        if [[ "$got" == "$sha" ]]; then
            echo "OK (already present): $label"
            return 0
        fi
        echo "Existing file has unexpected sha256 for $label ($got), re-downloading..." >&2
    fi

    local tmp
    tmp="$(mktemp "$dest.XXXXXX")"
    if ! curl --fail --location --silent --show-error "$url" -o "$tmp"; then
        rm -f "$tmp"
        echo "ERROR: download failed for $label" >&2
        return 1
    fi
    local got
    got="$(sha256_of "$tmp")"
    if [[ "$got" != "$sha" ]]; then
        rm -f "$tmp"
        echo "ERROR: sha256 mismatch for $label" >&2
        echo "  expected: $sha" >&2
        echo "  got:      $got" >&2
        return 1
    fi
    mv "$tmp" "$dest"
    echo "Downloaded and verified: $label"
}

mkdir -p "$OUT_DIR" "$ADM2_DIR"
fetch_verified "$URL" "$SHA256" "$OUT_FILE" "ne_10m_admin_1_states_provinces.geojson"

# Parse maps/adm2.toml and fetch at most 2 files in parallel.
if [[ -f "$ADM2_TOML" ]]; then
    mapfile -t ADM2_ENTRIES < <(python3 - "$ADM2_TOML" <<'PY'
import sys, tomllib
with open(sys.argv[1], "rb") as f:
    data = tomllib.load(f)
for entry in data.get("adm2", []):
    print(f"{entry['iso3']}\t{entry['url']}\t{entry['sha256']}")
PY
    )
    pids=()
    for line in "${ADM2_ENTRIES[@]}"; do
        IFS=$'\t' read -r iso3 url sha <<< "$line"
        fetch_verified "$url" "$sha" "$ADM2_DIR/${iso3}.geojson" "adm2/${iso3}.geojson" &
        pids+=("$!")
        if [[ ${#pids[@]} -ge 2 ]]; then
            wait "${pids[0]}"
            pids=("${pids[@]:1}")
        fi
    done
    for pid in "${pids[@]}"; do
        wait "$pid"
    done
fi
