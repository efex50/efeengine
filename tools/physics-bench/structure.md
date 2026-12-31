# `tools/physics-bench`

Determinism and step-cost benchmark crate (package C5) for `efeengine-physics2d`,
`efeengine-physics3d`, and `efeengine-net-physics`. Runs natively (CLI binary) and on
`wasm32-unknown-unknown` in Node.js (via `wasm-bindgen`).

## Layout

| Path | Role |
|---|---|
| `Cargo.toml` | Crate manifest (`cdylib` + `rlib` lib and `physics-bench` binary); defines the `enhanced-determinism` feature forwarding to both physics crates. |
| `src/lib.rs` | Public re-exports, `wasm-bindgen` entry points (`run_bench_json`, `list_fixtures_csv`), and unit tests (in-process repeatability and diff detection). |
| `src/main.rs` | Native CLI: `list`, `run`, and `compare <reference.json> <candidate.json> [--out PATH]`. |
| `src/runner.rs` | Fixture selection, suite execution, build metadata assembly, and `cargo tree -e features` text parser. |
| `src/schema.rs` | Canonical FNV-1a 64-bit state hasher (`-0.0 -> +0.0`, non-finite bit tracking), SplitMix64 RNG, JSON report/diff schema, percentile stats (`p50`/`p95`/`p99`), and `compare_fixture`/`compare_reports`. |
| `src/fixtures_2d.rs` | 10 deterministic 2D fixtures (`length_unit = 32.0`), including `one_way_platforms_2d` and `predicted_character_2d`. |
| `src/fixtures_3d.rs` | 9 deterministic 3D fixtures (`length_unit = 1.0`), including `predicted_character_3d`. |
| `run_wasm.mjs` | Node.js harness loading a `wasm-bindgen --target nodejs` package and writing the JSON report. |
| `README.md` | Build, run, compare, wasm32, and unmeasured-platform commands. |

## Dependency direction

```text
main.rs / run_wasm.mjs
  └── lib.rs
        └── runner.rs
              ├── fixtures_2d.rs ──► schema.rs
              └── fixtures_3d.rs ──► schema.rs
```

No circular module imports. All source files stay below 700 lines.
