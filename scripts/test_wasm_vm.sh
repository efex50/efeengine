#!/bin/sh
# Runs the tests of the VM crates on wasm32-unknown-unknown in node (roadmap E1.8).
# Needs the wasm32 target and `wasm-bindgen-test-runner` of the same version as the
# `wasm-bindgen` in Cargo.lock (cargo install wasm-bindgen-cli --version <v>).
#
#   scripts/test_wasm_vm.sh [crate ...]     default: efevm efemod buke buke-rt
set -eu
cd "$(dirname "$0")/.."

command -v wasm-bindgen-test-runner >/dev/null || { echo "wasm-bindgen-test-runner is not on PATH" >&2; exit 1; }

# The flags of .cargo/config.toml are for the threaded web build and need a rebuilt std;
# the VM tests need neither threads nor shared memory.
# A debug build of the Büke parser needs more than the default 1 MiB stack at its nesting limit
# (`deep_nesting_is_an_error_not_a_crash`); a release build passes with the default.
export RUSTFLAGS="${WASM_TEST_RUSTFLAGS:--C link-arg=-zstack-size=4194304}"
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}/wasm-tests"

[ $# -gt 0 ] || set -- efevm efemod buke buke-rt
for crate in "$@"; do
    cargo test --target wasm32-unknown-unknown -p "$crate" --lib --tests
done
