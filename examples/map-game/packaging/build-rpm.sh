#!/usr/bin/env bash
# Builds the Fedora package in a Fedora 44 container (it also runs on newer releases).
# usage: build-rpm.sh <release number>      result: target/map-game-rpm/out/*.rpm
set -euo pipefail
rel=${1:?release number, e.g. the commit count}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
image=localhost/efeengine-rpm-f44
work=$repo/target/map-game-rpm
podman image exists "$image" || podman build -t "$image" -f "$here/Containerfile.f44" "$here"
mkdir -p "$work/cargo-target" "$work/out"
rm -rf "$work/src" && mkdir "$work/src"
podman run --rm --security-opt label=disable \
  -v "$repo:/w:ro" -v "$work/cargo-target:/t" \
  -v "${CARGO_HOME:-$HOME/.cargo}:/cargo" -v "${RUSTUP_HOME:-$HOME/.rustup}:/rustup:ro" \
  -e CARGO_HOME=/cargo -e RUSTUP_HOME=/rustup -e CARGO_TARGET_DIR=/t -w /w "$image" \
  taskset -c "${CPUS:-0-7}" nice -n 15 /cargo/bin/cargo build --release --locked -p map_game --bin map_game -j "${JOBS:-8}"
cp "$work/cargo-target/release/map_game" "$here/map-game" "$here/map-game.desktop" "$repo/LICENSE" "$work/src/"
cp "$repo/examples/map-game/icon.png" "$repo/examples/map-game/maps/SOURCES.md" "$work/src/"
cp -r "$repo/examples/map-game/assets" "$repo/examples/map-game/scenes" "$work/src/"
[ -s "$work/src/assets/world.map" ] || { echo "assets/world.map is missing: run bake_map first" >&2; exit 1; }
podman run --rm --network none --security-opt label=disable -v "$work:/r" -v "$here/map-game.spec:/map-game.spec:ro" "$image" \
  rpmbuild -bb --define "rel $rel" --define '_sourcedir /r/src' --define '_rpmdir /r/out' --define '_topdir /tmp/rpm' /map-game.spec
find "$work/out" -name '*.rpm' -newer "$work/src/assets/world.map"
