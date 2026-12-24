# Web build variants: with and without wasm threads

A web build of a game comes in two variants, so that it also runs on a page that is not cross-origin
isolated (a plain cross-site `<iframe>`). Why, and what the page does with them:
`docs/reports/2026-12-24-web-embedding.md`.

| | `mt` (`pkg/mt/`) | `st` (`pkg/st/`) |
|---|---|---|
| Flags | `.cargo/config.toml` (atomics, shared memory) | `CARGO_ENCODED_RUSTFLAGS=-Ctarget-feature=-atomics,+bulk-memory` |
| Standard library | nightly `-Z build-std=panic_abort,std` | the precompiled one |
| Cargo target directory | the usual one | `<target>/web-st` |
| Needs | a cross-origin isolated page | any page |

## Building

Both frontends (`cargo xtask build|run|dist` and `scripts/web.py build|serve|dist`) do the same:

- release builds and `dist` make both variants, at the same time; the output of the `st` build is
  shown when it is done,
- debug builds make only `mt`,
- `--single-threaded` makes only `st`, `--threads-only` only `mt`.

The `st` module is then checked (`xtask/src/wasm_check.rs`): the build fails if its memory is shared
or it has any atomic instruction. `cargo xtask check` also checks the examples without threads.

`asset-manifest.json` keeps the flat `files` map and one `build_hash` over everything, and adds
`"variants": {"mt": [paths], "st": [paths]}` with the files that belong to one variant (`pkg/mt/`,
`pkg/st/`). Only built variants are listed; every other file is common to both. A page needs the
common files and one variant.

## What the engine does without threads

Rust code can test `cfg(target_feature = "atomics")` (wasm only) or
`efeengine_platform::thread::BUILT_WITH_THREADS`; `thread::can_spawn()` also covers isolation.

- `available_parallelism()` is 1, the pool has 0 workers, `init_pool`, `resize_pool`,
  `spawn_event_worker` return `Unsupported` and `spawn` returns `NotReady`. No worker is started and
  the module and its memory are never posted to JavaScript.
- Every `Threads` value behaves as `Single`: parallel systems run inline on the main thread.
- Audio mixes on the main thread once per frame and posts the samples to the AudioWorklet (`post`
  mode): a hidden tab is silent.
- Storage and fetch jobs run on the main thread's event loop, not on an I/O worker.

A game that starts its own workers must handle the error, or it only works in `mt`.
