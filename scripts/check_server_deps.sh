#!/usr/bin/env bash
# The server build of the engine must not depend on SDL, the GPU stack or audio (docs/MULTIPLAYER.md M0.3).
# Each server package is resolved and built on its own: in a workspace build, feature unification
# with the client examples would turn `client` on and hide a leak.
set -euo pipefail
cd "$(dirname "$0")/.."

forbidden='^(sdl3|sdl3-sys|sdl3-src|wgpu|wgpu-[a-z-]+|naga|raw-window-handle|pollster|efeengine-audio|opus|lewton|cpal|rodio|symphonia|alsa) '

# $1: package, the rest: the feature selection
check() {
    local package=$1
    shift
    local tree leaked
    tree=$(cargo tree -p "$package" "$@" -e normal --target all --prefix none)
    if leaked=$(grep -E "$forbidden" <<<"$tree" | sort -u); then
        echo "$package depends on client crates:" >&2
        echo "$leaked" >&2
        exit 1
    fi
}

check efeengine-core --no-default-features --features server,efa,buke

check server_demo
cargo build -p server_demo
cargo run -q -p server_demo -- 1 | grep -q '^t=1s tick=60: ball0 '

net_game=(--no-default-features --features server)
check net_game "${net_game[@]}"
cargo build -p net_game "${net_game[@]}" --bin net_game_server
cargo run -q -p net_game "${net_game[@]}" --bin net_game_server -- --listen 127.0.0.1:0 --seconds 1 | grep -q '^listening 127.0.0.1:'
# no client systems in the server binary's system list (M1.4), and the hostile-client tests
cargo test -q -p net_game "${net_game[@]}"

# Default navigation and navigation+scripts must stay headless without physics or rendering crates.
nav_forbidden='^(rapier[23]d|parry[23]d|sdl3|sdl3-sys|sdl3-src|wgpu|wgpu-[a-z-]+|naga|raw-window-handle|pollster|efeengine-render3d|efeengine-physics2d|efeengine-physics3d|efeengine-audio|bevy|bevy_[a-z-]+) '
check_nav() {
    local tree leaked
    tree=$(cargo tree -p efeengine-navigation "$@" -e normal --target all --prefix none)
    if leaked=$(grep -E "$nav_forbidden" <<<"$tree" | sort -u); then
        echo "efeengine-navigation $* depends on forbidden crates:" >&2
        echo "$leaked" >&2
        exit 1
    fi
}
check_nav --no-default-features
check_nav --no-default-features --features scripts
echo "server dependency check passed"
