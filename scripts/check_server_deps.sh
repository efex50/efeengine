#!/usr/bin/env bash
# The server build of the engine must not depend on SDL or the GPU stack (docs/MULTIPLAYER.md M0.3).
# `server_demo` is resolved and built on its own: in a workspace build, feature unification with
# the client examples would turn `client` on and hide a leak.
set -euo pipefail
cd "$(dirname "$0")/.."

forbidden='^(sdl3|sdl3-sys|sdl3-src|wgpu|wgpu-[a-z-]+|naga|raw-window-handle|pollster) '
tree=$(cargo tree -p server_demo -e normal --target all --prefix none)
if leaked=$(grep -E "$forbidden" <<<"$tree" | sort -u); then
    echo "server_demo depends on client crates:" >&2
    echo "$leaked" >&2
    exit 1
fi
cargo build -p server_demo
cargo run -q -p server_demo -- 1 | grep -q '^t=1s tick=60: ball0 '
echo "server dependency check passed"
