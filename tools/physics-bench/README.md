# `physics-bench` (Package C5)

Determinism and step-cost benchmark suite for `efeengine-physics2d`, `efeengine-physics3d`, and
`efeengine-net-physics` (design report `docs/reports/2026-12-31-net-physics-mods.md`, section 3.9).

## Fixtures (19 total)

Every fixture uses fixed seed (`0x5EED00C520270101`), fixed entity insertion order, fixed `dt = 1/60 s`,
and 10,000 ticks by default (except snapshot restore, which belongs to C6).

- 2D (`length_unit = 32.0`): `resting_stack_2d`, `collapsing_stack_2d`, `dynamic_pile_2d`,
  `joint_chain_2d`, `character_slopes_stairs_2d`, `one_way_platforms_2d`, `character_dynamic_2d`,
  `events_ordering_2d`, `impulse_explosion_2d`, `predicted_character_2d`.
- 3D (`length_unit = 1.0`): `resting_stack_3d`, `collapsing_stack_3d`, `dynamic_pile_3d`,
  `joint_chain_3d`, `character_slopes_stairs_3d`, `character_dynamic_3d`, `events_ordering_3d`,
  `impulse_explosion_3d`, `predicted_character_3d`.

## Native build and run (separate feature graphs)

Always build `default` and `enhanced-determinism` separately so Cargo does not unify features:

```sh
# Default configuration (release, no debuginfo)
cargo tree -p physics-bench --no-default-features -e features -i rapier2d > target/physics-bench-results/tree-default-r2.txt
# Also record glam@0.33.12 (used by Rapier/Parry via glamx, separate from efeengine-core's glam@0.34.3):
cargo tree -p physics-bench --no-default-features -e features -i glam@0.33.12 > target/physics-bench-results/tree-default-glam033.txt
CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench
target/release/physics-bench run --label native-release-default --repeat-in-process --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-default-native.txt \
  --out target/physics-bench-results/native-release-default.json

# enhanced-determinism configuration (separate CARGO_TARGET_DIR avoids feature unification / clobbering)
CARGO_TARGET_DIR=target/native-enhanced CARGO_PROFILE_RELEASE_DEBUG=0 \
  cargo build --release -j 2 -p physics-bench --features enhanced-determinism --bin physics-bench
target/native-enhanced/release/physics-bench run --label native-release-enhanced --repeat-in-process --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-enhanced-native.txt \
  --out target/physics-bench-results/native-release-enhanced.json

# Compare any two runs
target/release/physics-bench compare \
  target/physics-bench-results/native-release-default.json \
  target/physics-bench-results/native-release-enhanced.json
```

Pass `--all-ticks` to emit per-tick hashes for exact `first_diff_tick` granularity instead of the
default 100-tick checkpoint granularity.

## wasm32 in Node.js (without a browser)

Overrides `.cargo/config.toml` (which adds `+atomics` and `--shared-memory` for the threaded web
build), matching `scripts/test_wasm_vm.sh` (for the single-threaded web build, `xtask/src/web.rs`
uses `CARGO_ENCODED_RUSTFLAGS="-Ctarget-feature=-atomics,+bulk-memory"`).

```sh
# default (without simd128)
RUSTFLAGS="-C link-arg=-zstack-size=4194304" \
CARGO_TARGET_DIR=target/wasm-bench \
CARGO_PROFILE_RELEASE_DEBUG=0 \
cargo build --release -j 2 --target wasm32-unknown-unknown --lib -p physics-bench --no-default-features

wasm-bindgen --target nodejs --out-dir target/wasm-bench/pkg-default \
  target/wasm-bench/wasm32-unknown-unknown/release/physics_bench.wasm

node tools/physics-bench/run_wasm.mjs \
  --pkg target/wasm-bench/pkg-default \
  --label wasm32-default --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-default-wasm32.txt \
  --out target/physics-bench-results/wasm32-default.json

# enhanced-determinism (separate target dir)
RUSTFLAGS="-C link-arg=-zstack-size=4194304" \
CARGO_TARGET_DIR=target/wasm-bench-enhanced \
CARGO_PROFILE_RELEASE_DEBUG=0 \
cargo build --release -j 2 --target wasm32-unknown-unknown --lib -p physics-bench --features enhanced-determinism
```

For wasm32 with SIMD128, add `-C target-feature=+simd128` to `RUSTFLAGS` (using separate
`CARGO_TARGET_DIR` directories such as `target/wasm-bench-def-simd` and `target/wasm-bench-enh-simd`).

## Short test

```sh
cargo test -j 2 -p physics-bench --no-default-features
cargo test -j 2 -p physics-bench --features enhanced-determinism
```

## Unmeasured platforms (run on those hosts and compare JSON)

- Windows x86-64:
  `cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench`
  `target\release\physics-bench.exe run --label win-x86_64-default --out win-default.json`
  (repeat with `--features enhanced-determinism`)
- macOS ARM64 / x86-64:
  `CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench`
  `target/release/physics-bench run --label macos-default --out macos-default.json`
  (repeat with `--features enhanced-determinism`)
- Linux ARM64:
  `CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench`
  `target/release/physics-bench run --label linux-arm64-default --out linux-arm64-default.json`
  (repeat with `--features enhanced-determinism`)
