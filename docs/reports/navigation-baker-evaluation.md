# WP2: Third-Party 3D Navmesh Baker Evaluation

Evaluation date: 2027-01-01  
Scope: WP2 of [`docs/reports/2026-12-31-navigation.md`](2026-12-31-navigation.md) only. No production code and no files under `crates/` were modified.  
Harness: [`tools/nav-eval/`](../../tools/nav-eval/) (standalone workspace excluded from root `Cargo.toml`, own `Cargo.lock`, offline builds only).  
Candidates evaluated (exact pinned versions already locked in `tools/nav-eval/Cargo.toml`):
- `rerecast = "=1.0.0"` (`default-features = false, features = ["std"]`)
- `landmark = "=0.2.0"` (`default-features = false`)

> Timing caveat: other agents/builds may run concurrently on this 14-core Linux machine (29 GiB RAM, ~18 GiB available when checked). All wall-clock timings are rough single-run measurements, not controlled benchmarks.

## 1. Recommendation

**Write our own** steppable, cancellable, validated `ground3d` baker in `crates/navigation` (`src/bake/ground3d/`), and keep `rerecast 1.0.0` strictly inside the excluded `tools/nav-eval/` harness as a differential reference oracle (never in any production crate).

Why:
- Section 12.1 requires **one** builder implementation across offline `.efnav` baking and runtime/browser baking.
- Section 12.4 / 19.1 require single-threaded `wasm32` baking to run cooperatively on the browser main thread (`<= 1.5 ms` p95 frame advance, `<= 100 µs` native / `<= 250 µs` browser largest indivisible operation) and be cancellable.
- Neither `rerecast` nor `landmark` has any yield, resume, or cancellation API. Only `rasterize_triangle` can be called one triangle at a time, and even **one** 100×100 m triangle took **2.74 ms** (`rerecast`) / **3.04 ms** (`landmark`) natively. One 8×8 m multi-storey tile took **6.10 ms** (`rerecast`) / **6.30 ms** (`landmark`) inside a single indivisible `poly_mesh` call, and `terrain_256m` spent **90.03 ms** inside `build_regions` (`rerecast`) / **147.14 ms** (`landmark`).
- On `rerecast`, bad inputs caused panics (`oob_index`, `neg_cell_size`), potential OOM (`huge_span_1e6`), silent empty success (`nan_vertex`, `width_gt_u16_max`), and **silent loss of the upper floor** (`height_gt_u16_max`).
- Neither crate rejects narrow curbs (`curb_0.05m` passed as walkable against G07) or provides tile-seam portal matching/splitting (G13) or hollow-solid island filtering.

If the owner later drops main-thread single-threaded `wasm32` baking (restricting 3D baking to `efe-nav-bake` and Web Workers), `rerecast 1.0.0` becomes a strong adoptable candidate: it is faster, smaller, `#![no_std]`, zero-`unsafe`, zero-`HashMap`, bit-for-bit identical across native/`wasm32-st`/`wasm32-mt`, well under the 5 s / 128 MiB offline target (`293 ms` / `67.8 MiB` on `256 × 256 m`), and emits polygons already CCW in `efeengine-navigation`'s `(x, -z)` plane with 100% `validate_mesh` acceptance.

### Work left for WP6 under each option

| Option | Work left for WP6 |
|---|---|
| **Adopt `rerecast` wholesale** (only viable if main-thread ST-wasm baking is dropped) | Strict input validator (finite coords, bounds, `width/height/span <= u16::MAX`, index bounds, positive cells, cell/memory caps); `u16`-safe tiling with global origin, border clipping, seam portal matching/splitting (G13); area remapping (`255 -> 0..32`); height recovery from `DetailNavmesh` (polygons span up to `2.03 m` in Y on slopes); hollow interior island filtering; `min_step_width` post-filter or accepting G07 limitation; `libm` feature evaluation + `glam 0.33`/`0.34` boundary conversion; accept inability to yield/cancel inside stages. |
| **Adopt parts** (fork/vendor `rerecast` to insert yield/cancel checkpoints, or reuse only contour/poly-mesh) | Everything above **plus** rewriting loops across `rasterize`, `filter_*`, `into_compact`, `erode`, `distance_field`, `build_regions`, `build_contours`, `into_polygon_mesh`, and `detail_mesh` into resumable state machines (9,103 LOC to maintain/sync with upstream), replacing `u16` height/grid caps if larger levels or finer `cell_height` are needed, and maintaining a forked crate or ported subset. Note: reusing `rerecast` only offline while writing a separate ST-wasm baker would violate section 12.1 (two bakers, drift risk). |
| **Write our own (recommended)** | Full WP6 scope per design doc: input normalization + validation, canonical sort + tile binning, resumable triangle rasterization (including inside large triangles), layered spans + headroom/slope/step/`min_step_width` filtering, radius clearance transform, region flood-fill (keeping small platforms, optional hollow-box filtering), convex polygon decomposition (`<= 8` verts) + detail heights, reciprocal tile-seam portal matching/splitting, resumable state machines across every phase, and differential tests comparing output against `rerecast` in `tools/nav-eval`. |

## 2. Environment and Commands

- Compiler: `rustc 1.99.0-nightly (73dc9167f 2026-08-01)` (`rust-src` and `wasm32-unknown-unknown` installed)
- Node.js: `v22.23.4`
- Host: Linux x86_64, 14 CPUs, 29 GiB RAM

Commands executed:

```bash
# Native release evaluation (no debug info, -j 2, offline)
cargo build --manifest-path tools/nav-eval/Cargo.toml --offline --release -j 2
./tools/nav-eval/target/release/nav-eval > tools/nav-eval/target/native_full.txt 2>&1

# Dependency graph and metadata
cargo tree --manifest-path tools/nav-eval/Cargo.toml --offline -p rerecast -e features
cargo tree --manifest-path tools/nav-eval/Cargo.toml --offline -p landmark -e features
cargo tree --manifest-path tools/nav-eval/Cargo.toml --offline -p rerecast --target wasm32-unknown-unknown
cargo tree --manifest-path tools/nav-eval/Cargo.toml --offline -p landmark --target wasm32-unknown-unknown

# Single-threaded wasm32 build (matching xtask/src/web.rs ST_RUSTFLAGS)
CARGO_ENCODED_RUSTFLAGS="-Ctarget-feature=-atomics,+bulk-memory" \
  cargo +nightly rustc --manifest-path tools/nav-eval/Cargo.toml --offline --release -j 2 \
  --target wasm32-unknown-unknown --target-dir tools/nav-eval/target/web-st --lib --crate-type=cdylib

# Isolated wasm32-st size probes (--cfg passed to nav-eval only)
for cfg in eval_only_none eval_only_rerecast eval_only_landmark; do
  CARGO_ENCODED_RUSTFLAGS="-Ctarget-feature=-atomics,+bulk-memory" \
    cargo +nightly rustc --manifest-path tools/nav-eval/Cargo.toml --offline --release -j 2 \
    --target wasm32-unknown-unknown --target-dir tools/nav-eval/target/web-st --lib --crate-type=cdylib \
    -- --cfg "$cfg"
done

# Verify single-threaded modules have unshared memory and no atomic instructions
./target/debug/xtask wasm-check tools/nav-eval/target/eval_only_rerecast.wasm
./target/debug/xtask wasm-check tools/nav-eval/target/eval_only_landmark.wasm
./target/debug/xtask wasm-check tools/nav-eval/target/web-st/wasm32-unknown-unknown/release/nav_eval.wasm

# Threaded/atomics wasm32 build (matching .cargo/config.toml + xtask build-std)
SEP=$'\x1f'
FLAGS="-Ctarget-feature=+atomics${SEP}-Ctarget-feature=+bulk-memory${SEP}-Clink-arg=--shared-memory${SEP}-Clink-arg=--max-memory=2147483648${SEP}-Clink-arg=--import-memory${SEP}-Clink-arg=--export=__wasm_init_tls${SEP}-Clink-arg=--export=__tls_size${SEP}-Clink-arg=--export=__tls_align${SEP}-Clink-arg=--export=__tls_base${SEP}-Clink-arg=--export=__heap_base${SEP}-Clink-arg=--export=__data_end"
CARGO_ENCODED_RUSTFLAGS="$FLAGS" cargo +nightly rustc --manifest-path tools/nav-eval/Cargo.toml --offline --release -j 2 \
  -Z build-std=panic_abort,std --target wasm32-unknown-unknown --target-dir tools/nav-eval/target/web-mt \
  --lib --crate-type=cdylib

# Isolated wasm32-mt size probes (same FLAGS + -- --cfg "$cfg")
# Executed both ST and MT modules in Node.js v22.23.4 (3 passes; pass 3 reported as warm time)

# Hygiene checks on nav-eval
cargo fmt --manifest-path tools/nav-eval/Cargo.toml
cargo clippy --manifest-path tools/nav-eval/Cargo.toml --offline --release --all-targets -j 2
cargo test --manifest-path tools/nav-eval/Cargo.toml --offline --release -j 2
```

## 3. Metadata, Dependencies, Licences, and Maintenance State

All facts below come solely from the cached crates' own files under `/home/efe/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/` and `cargo tree --offline`.

| Property | `rerecast` 1.0.0 | `landmark` 0.2.0 |
|---|---|---|
| Edition / MSRV | `2024` / not set in `Cargo.toml` | `2024` / `rust-version = "1.98"` |
| License | `MIT OR Apache-2.0` | `MIT OR Apache-2.0` |
| Repository (per `Cargo.toml`) | `https://github.com/janhohenheim/rerecast` | `https://github.com/wowemulation-dev/recast-rs` |
| Author(s) | Jan Hohenheim | Daniel S. Reichenbach |
| `.cargo_vcs_info.json` commit | `beda61552ef64dae88571906af06495047d9c0bc` (`crates/rerecast`) | `478900d66b7d1a5245ed2cc3e453481d59258043` (`crates/landmark`) |
| Changelog / release history in crate | None present; **not checked** (no network) | None present; **not checked** (no network) |
| Upstream issue/commit activity | **Not checked** (no network) | **Not checked** (no network) |
| `build.rs` / C++ code | None (`build = false`, pure Rust) | None (`build = false`, pure Rust) |
| Source size (`src/*.rs` LOC) | 9,103 lines | 15,429 lines |
| `unsafe` occurrences in `src/` | 0 | 0 |
| `unwrap`/`expect`/`panic!`/`todo!`/`unimplemented!`/`unreachable!` hits | 47 | 97 |
| `#[test]` attributes in crate | 30 | 110 |
| `no_std` support | Yes (`#![no_std]` + `alloc`, optional `libm` feature) | No (uses `std::collections::HashMap` in 4 modules) |
| `HashMap` / `HashSet` in `src/` | 0 | `compact_heightfield.rs`, `contour.rs`, `distance_field.rs`, `mesh_merging.rs`, `context.rs` |
| `glam` version required | `0.33.12` (core uses `0.34.3`) | `0.30.10` with `serde` (core uses `0.34.3`) |
| Transitive package count (`cargo tree -p <crate>`) | 14 unique packages (13 normal incl. `version_check` build-dep of `slotmap`) | 12 unique packages (normal) |
| New versions vs root `Cargo.lock` | Only `rerecast` itself (`bitflags 2.13.2`, `slotmap 1.1.1`, `thiserror 2.0.21`, `glam 0.33.12`, `serde_core 1.0.229`, `proc-macro2`, `quote`, `syn`, `unicode-ident`, `version_check` all already present) | Only `landmark` itself (`glam 0.30.10`, `log 0.4.35`, `thiserror 2.0.21`, `serde_core 1.0.229`, `proc-macro2`, `quote`, `syn`, `unicode-ident` all already present) |
| `deny.toml` licence check | Pass (`MIT OR Apache-2.0`, `Zlib` for `slotmap`, `(MIT OR Apache-2.0) AND Unicode-3.0` for `unicode-ident`) | Pass (`MIT OR Apache-2.0`, `(MIT OR Apache-2.0) AND Unicode-3.0` for `unicode-ident`) |
| Note on `serde_core` | Pulled into `bitflags` via feature unification in `nav-eval` (because `landmark` enables `glam/serde`) | Directly pulled via `glam/serde` |
| Note on `landmark-common` | N/A | Only a dev-dependency of `landmark 0.2.0`, not a runtime dep |

## 4. API Architecture: Stepping, Cancellation, and Tiling

| Capability | `rerecast` 1.0.0 | `landmark` 0.2.0 |
|---|---|---|
| Per-triangle rasterize call | Yes (`Heightfield::rasterize_triangle`), but a single large triangle is indivisible | Yes (`landmark::rasterize_triangle`), same caveat |
| Step/yield/resume inside stages | **No** (all `filter_*`, `into_compact`, `erode_walkable_area`, `build_distance_field`, `build_regions`, `build_contours`, `into_polygon_mesh`, `DetailNavmesh::new` run to completion) | **No** (same; `RecastContext` records logs/timers/progress only, no cancel flag) |
| Cancellation token | **No** | **No** |
| Tile border support | `border_size` accepted by `build_regions` and stripped in `build_contours`; no built-in tile seam stitching | `border_size` accepted by `build_regions`/`build_regions_monotone`; includes `MeshMerger` (uses `HashMap`) |
| Alternate region partitioners | Watershed only | Watershed, monotone (`build_regions_monotone`), and layer regions (`build_layer_regions`) |
| Notable API bug / quirk observed | `DetailNavmesh::new` returns `Result<_, DetailNavmeshError>` where `DetailNavmeshError` is an empty enum. `AreaType::DEFAULT_WALKABLE = 255` (must be remapped into `efeengine-navigation`'s `0..32`). `Span::MAX_HEIGHT = u16::MAX`. | `RecastBuilder::build_heightfield` (`src/lib.rs:292`) passes hardcoded `1` instead of `self.config.walkable_climb` as `flag_merge_threshold` to `rasterize_triangle` (staged call in `nav-eval` passes `walkable_climb`). `Config::validate` checks `cs <= 0.0`, which misses `NaN`. |

## 5. Correctness & Semantic Quality (Native, Indoor Profile)

Indoor profile (sections 8.1 / 18.3): `radius = 0.35`, `height = 1.80`, `max_step = 0.35`, `max_slope = 45°`, `cell_size = 0.125`, `cell_height = 0.03125` (`walkable_radius = 3`, `walkable_height = 58`, `walkable_climb = 11`).

Standing clearance check (`tools/nav-eval/src/checks.rs`): samples centroid + 1 point 70% toward each vertex on every polygon, verifies upward-facing support triangle within `±(max_step + 2·ch)`, and clips every triangle to `[support_y + max_step + 0.03, support_y + height - 0.03]` to test exact XZ distance against `radius - (0.5·cs + 0.02)` for wall intrusion and `2·ch + 0.02` for ceiling intrusion.

| Fixture | Baker | Samples | Unsup | Wall Viol | Ceil Viol | Max H Err | Topo (`ccw/cw/non_conv/>8`) | Reciprocal Edges (`ok/bad/end_bad`) | Semantic Checks |
|---|---|---:|---:|---:|---:|---:|---|---|---|
| `flat_obstacles` (G01) | rerecast | 237 | 0 | 0 | 0 | 0.031 m | 48 / 0 / 0 / 0 | 88 / 0 / 0 | All 3 outer corners reachable; 3 hollow boxes produced disconnected interior islands (`box_reachable=false`) |
| `flat_obstacles` (G01) | landmark | 237 | 0 | 0 | 0 | 0.031 m | 48 / 0 / 0 / 0 | 88 / 0 / 0 | Same (identical geometry, `area=1` vs `255`) |
| `slopes` (G05) | rerecast | 90 | 0 | 0 | 0 | 0.251 m | 18 / 0 / 0 / 0 | 18 / 0 / 0 | `30°=true, 40°=true, 44°=true, 46°=false, 50°=false, 55°=false` (`y_spread=2.031 m`) |
| `slopes` (G05) | landmark | 90 | 0 | 0 | 0 | 0.251 m | 18 / 0 / 0 / 0 | 18 / 0 / 0 | Same |
| `stairs` (G06, G07, G09) | rerecast | 80 | 0 | 0 | 0 | 0.406 m | 16 / 0 / 0 / 0 | 22 / 0 / 0 | `stair20=true, step_0.25m=true, step_0.45m=false, curb_0.05m=true` (`y_spread=1.000 m`) |
| `stairs` (G06, G07, G09) | landmark | 80 | 0 | 0 | 0 | 0.406 m | 16 / 0 / 0 / 0 | 22 / 0 / 0 | Same (high-level `RecastBuilder::build_mesh` also gave same result on this fixture) |
| `two_storeys` | rerecast | 131 | 0 | 0 | 0 | 0.306 m | 27 / 0 / 0 / 0 | 52 / 0 / 0 | `storeys_connected=true, connected_without_stairs=false` (`y_spread=1.500 m`) |
| `two_storeys` | landmark | 131 | 0 | 0 | 0 | 0.306 m | 27 / 0 / 0 / 0 | 52 / 0 / 0 | Same |
| `two_storeys_unconnected` (G08) | rerecast | 69 | 0 | 0 | 0 | 0.031 m | 15 / 0 / 0 / 0 | 26 / 0 / 0 | `has_ground=true, has_bridge=true, leaked=false` |
| `two_storeys_unconnected` (G08) | landmark | 69 | 0 | 0 | 0 | 0.031 m | 15 / 0 / 0 / 0 | 26 / 0 / 0 | Same |
| `low_ceiling` (G04) | rerecast | 88 | 0 | 0 | 0 | 0.031 m | 18 / 0 / 0 / 0 | 28 / 0 / 0 | `1.40m=false, 1.60m=false, 1.79m=false, 2.00m=true` |
| `low_ceiling` (G04) | landmark | 88 | 0 | 0 | 0 | 0.031 m | 18 / 0 / 0 / 0 | 28 / 0 / 0 | Same |
| `narrow_doors` (G02, G03) | rerecast | 129 | 0 | 0 | 0 | 0.031 m | 27 / 0 / 0 / 0 | 46 / 0 / 0 | `0.60m=false, 0.70m=false, 0.80m=false, 1.00m=true, 1.20m=true` |
| `narrow_doors` (G02, G03) | landmark | 129 | 0 | 0 | 0 | 0.031 m | 27 / 0 / 0 / 0 | 46 / 0 / 0 | Same |

Key quality observations:
1. **`rerecast` vs `landmark` diff on `flat_obstacles`**: `verts=0, polys=0, nbs=0, regs=0, areas=48` (`rerecast` stores `255`, `landmark` stores `1`).
2. **Narrow curb (`G07`)**: Both bakers stepped over the `0.05 m` wide, `0.25 m` tall curb (`curb_0.05m=true`) because it is narrower than `cell_size = 0.125 m` and Recast has no `min_step_width` check.
3. **Narrow door quantization**: At `cs = 0.125 m`, `walkable_radius = ceil(0.35 / 0.125) = 3` cells (`0.375 m` per side, `0.75 m` total), plus voxel alignment closed `0.80 m` while opening `1.00 m` and `1.20 m`.
4. **Hollow closed boxes**: Boxes built from closed 6-face shells taller than `agent_height` (`2.5 m > 1.8 m`) leave valid disconnected walkable islands inside (`box_reachable=false`).
5. **Non-planar polygons**: On `slopes` (`y_spread = 2.031 m`), `two_storeys` (`1.500 m`), and `stairs` (`1.000 m`), polygon vertices span large Y ranges; `DetailNavmesh` is required for accurate surface height recovery (hence `max_h_err = 0.406 m` on `stairs` polygon plane).
6. **Tiled diagonal seam (`G13`, `rerecast`, `x = 8.0`, `border_size = 6`)**: `left_edges = 5, right_edges = 7, matched = 5`. Every seam edge from the left tile matched the right tile exactly, including the diagonal corridor opening at `z = 6.5..9.125, y = 0.03125` (`3.163 ms` left, `3.275 ms` right, `1.10 MiB` peak each). The 2 extra edges on the right tile (`z = 4.0..5.625, y = 2.53125` and `z = 4.5..5.625, y = 0.03125`) came from `x = 8.0` slicing through a hollow obstacle box (`x = 7.5..16.0, z = 4.0..6.0`).
7. **Monotone region comparison (`landmark` only)**: `flat_obstacles` took `5.861 ms` (`53` polys, `2.10 MiB`, vs watershed `7.955 ms`, `48` polys, `2.34 MiB`); `two_storeys` took `4.605 ms` (`38` polys, `1.58 MiB`, vs watershed `5.926 ms`, `27` polys, `1.73 MiB`). Both kept storeys connected only by stairs.

## 6. Performance, Indivisible Operations, and Peak Memory (Native Release)

Global tracking allocator (`tools/nav-eval/src/alloc_track.rs`) measures per-fixture peak live heap delta and allocation count. Process peak RSS (`VmHWM`) over the full run was **85.12 MiB**.

Terrain uses `BakeSpec::terrain()` (`cs = 0.25`, `ch = 0.125`, matching section 19.1's `256 × 256 m` at `0.25 m` resolution); `pathological_tile_8m` uses `BakeSpec::indoor()` (`8 × 8 m` = `64 × 64` cells, 5 stacked floors, 16 pillars/floor, 4 ramps).

| Fixture (verts / tris) | Baker | Total | Max Stage (indivisible) | Max Single Tri | Peak Heap Delta | Allocs | Output (`p / v / dtri`) |
|---|---|---:|---|---:|---:|---:|---|
| `flat_obstacles` | rerecast | 6.901 ms | 1.843 ms (`rasterize`) | 425 µs | 2.57 MiB | 651 | 48 / 101 / 93 |
| `flat_obstacles` | landmark | 7.955 ms | 1.969 ms (`build_regions`) | 391 µs | 2.34 MiB | 1,459 | 48 / 101 / 93 |
| `slopes` | rerecast | 1.952 ms | 0.708 ms (`rasterize`) | 13 µs | 1.04 MiB | 224 | 18 / 54 / 66 |
| `slopes` | landmark | 2.634 ms | 0.772 ms (`rasterize`) | 14 µs | 1.21 MiB | 647 | 18 / 54 / 66 |
| `stairs` | rerecast | 2.219 ms | 1.256 ms (`rasterize`) | 49 µs | 0.62 MiB | 190 | 16 / 42 / 58 |
| `stairs` | landmark | 1.993 ms | 0.636 ms (`rasterize`) | 24 µs | 0.88 MiB | 526 | 16 / 42 / 58 |
| `two_storeys` | rerecast | 4.530 ms | 1.398 ms (`rasterize`) | 146 µs | 1.27 MiB | 502 | 27 / 52 / 65 |
| `two_storeys` | landmark | 5.926 ms | 1.869 ms (`rasterize`) | 237 µs | 1.73 MiB | 977 | 27 / 52 / 65 |
| `low_ceiling` | rerecast | 1.797 ms | 0.668 ms (`rasterize`) | 107 µs | 0.83 MiB | 237 | 18 / 42 / 34 |
| `low_ceiling` | landmark | 2.595 ms | 0.705 ms (`rasterize`) | 120 µs | 0.90 MiB | 589 | 18 / 42 / 34 |
| `narrow_doors` | rerecast | 2.265 ms | 0.832 ms (`rasterize`) | 134 µs | 1.03 MiB | 271 | 27 / 56 / 48 |
| `narrow_doors` | landmark | 2.850 ms | 0.873 ms (`rasterize`) | 149 µs | 1.03 MiB | 735 | 27 / 56 / 48 |
| `terrain_64m_cs0.25` (4,609 / 8,384) | rerecast | 14.920 ms | 4.821 ms (`rasterize`) | 622 µs | 4.23 MiB | 1,049 | 97 / 185 / 303 |
| `terrain_64m_cs0.25` (4,609 / 8,384) | landmark | 20.130 ms | 5.408 ms (`build_regions`) | 18 µs | 5.49 MiB | 2,585 | 97 / 185 / 303 |
| `terrain_128m_cs0.25` (18,177 / 33,536) | rerecast | 59.827 ms | 17.892 ms (`rasterize`) | 71 µs | 16.94 MiB | 2,722 | 345 / 641 / 1,237 |
| `terrain_128m_cs0.25` (18,177 / 33,536) | landmark | 86.235 ms | 26.619 ms (`build_regions`) | 38 µs | 21.76 MiB | 7,972 | 345 / 641 / 1,237 |
| `terrain_256m_cs0.25` (72,193 / 134,144) | rerecast | **292.948 ms** | **90.027 ms (`build_regions`)** | 269 µs | **67.77 MiB** | 9,114 | 1,321 / 2,417 / 4,995 |
| `terrain_256m_cs0.25` (72,193 / 134,144) | landmark | **406.875 ms** | **147.136 ms (`build_regions`)** | 3,032 µs | **88.15 MiB** | 28,919 | 1,321 / 2,417 / 4,995 |
| `pathological_tile_8m` (2,096 / 1,044) | rerecast | 13.188 ms | **6.104 ms (`poly_mesh`)** | 196 µs | 1.51 MiB | 2,071 | 345 / 610 / 736 |
| `pathological_tile_8m` (2,096 / 1,044) | landmark | 13.003 ms | **6.303 ms (`poly_mesh`)** | 108 µs | 1.50 MiB | 5,512 | 345 / 610 / 736 |
| `huge_single_tri_100m` (3 / 1) | rerecast | 25.503 ms | 5.866 ms (`poly_mesh`) | **2,740 µs** | 6.17 MiB | 1,241 | 82 / 128 / 126 |
| `huge_single_tri_100m` (3 / 1) | landmark | 32.706 ms | 8.776 ms (`build_regions`) | **3,041 µs** | 8.09 MiB | 2,242 | 82 / 128 / 126 |

Per-stage breakdown on `terrain_256m_cs0.25` (ms):

| Stage | `rerecast` 1.0.0 | `landmark` 0.2.0 |
|---|---:|---:|
| `mark_walkable` | 1.344 | 0.463 |
| `hf_alloc` | 3.801 | 0.270 |
| `rasterize` (yielding per tri possible) | 70.657 | 82.993 |
| `filter_low_hang` | 2.713 | 2.585 |
| `filter_ledge` | 18.374 | 15.207 |
| `filter_low_height` | 2.737 | 1.763 |
| `into_compact` | 35.470 | 43.775 |
| `erode` | 16.063 | 26.450 |
| `distance_field` | 25.206 | 37.908 |
| `build_regions` | **90.027** | **147.136** |
| `build_contours` | 9.715 | 23.981 |
| `poly_mesh` | 2.258 | 2.958 |
| `detail_mesh` | 14.583 | 21.386 |

Comparison to section 19.1 targets:
- Offline `256 × 256 m` at `0.25 m` (`5 s`, `128 MiB`): **both pass easily** (`rerecast` 293 ms / 67.8 MiB; `landmark` 407 ms / 88.2 MiB).
- Largest cooperative bake op (`< 100 µs` native, `< 250 µs` browser, `< 1.5 ms` frame budget): **both fail badly** (`huge_single_tri_100m` single `rasterize_triangle` = **2.74–3.04 ms**; `pathological_tile_8m` indivisible `poly_mesh` = **6.10–6.30 ms**; `terrain_256m` indivisible `build_regions` = **90.0–147.1 ms**).

## 7. Wasm32 Builds, Size, Determinism, and Node.js Execution

Both wasm32 variants built cleanly with `--offline --release`:
- Single-threaded (`st`): `-Ctarget-feature=-atomics,+bulk-memory`. All three ST modules (`eval_only_rerecast.wasm`, `eval_only_landmark.wasm`, and full `web-st/nav_eval.wasm`) **passed `./target/debug/xtask wasm-check`** (unshared memory, zero atomic instructions).
- Threaded/atomics (`mt`): `+atomics,+bulk-memory,--shared-memory,--max-memory=2147483648,--import-memory` with `-Z build-std=panic_abort,std`. As expected, `xtask wasm-check` rejected `web-mt/nav_eval.wasm` (`it imports a shared memory`).

### Isolated `.wasm` binary size (zero imports, `std` included)

| Probe (`cdylib`) | ST raw | ST `gzip -9` | ST delta over baseline | MT raw | MT `gzip -9` | MT delta over baseline |
|---|---:|---:|---|---:|---:|---|
| `eval_only_none` | 378 B | 336 B | — | 555 B | 421 B | — |
| `eval_only_rerecast` | 195,486 B | 73,698 B | +195,108 B / +73,362 B gz | 197,903 B | 74,116 B | +197,348 B / +73,695 B gz |
| `eval_only_landmark` | 253,124 B | 91,959 B | +252,746 B / +91,623 B gz | 256,369 B | 92,845 B | +255,814 B / +92,424 B gz |

`eval_only_rerecast` and `eval_only_landmark` both executed `eval_probe(20) == 44` in Node.js v22 with zero imports. Note: these isolated modules include Rust `std` allocator/panic code; incremental cost inside an already-linked game `.wasm` would be smaller (not measured). Full `nav_eval.wasm` (both bakers + fixtures + `efeengine-navigation` linked) was `1,895,617 B` (ST) and `1,902,543 B` (MT).

### Determinism (repeated native runs + native vs `wasm32-st` vs `wasm32-mt`)

FNV-1a 64-bit hash over exact `f32::to_bits()` vertex coordinates, polygon indices, neighbors, areas, and regions. All 6 parity fixtures matched **3/3 repeated native runs** and **12/12 bit-for-bit across native, `wasm32-st`, and `wasm32-mt`**:

| Fixture | `rerecast` hash (native = ST = MT) | `rerecast` warm ST / MT (ms) | `landmark` hash (native = ST = MT) | `landmark` warm ST / MT (ms) |
|---|---|---:|---|---:|
| `flat_obstacles` | `28a56fcbc12b1237` | 8.92 / 9.51 | `bee5f4b88f2be643` | 10.76 / 11.46 |
| `slopes` | `301a4cd916de463a` | 2.80 / 2.82 | `9ec9950c15b0308e` | 3.57 / 3.98 |
| `stairs` | `b83faa0609b908dc` | 2.42 / 2.55 | `e95b1d3cd96aac84` | 2.81 / 3.02 |
| `two_storeys` | `d2aa713d1e179b64` | 7.08 / 7.63 | `bcb28db464cd8fde` | 8.37 / 8.97 |
| `low_ceiling` | `df63867abc23cadb` | 2.85 / 3.27 | `c9058d32c71cbd3f` | 3.25 / 3.47 |
| `narrow_doors` | `1915b1de32f7b590` | 3.53 / 3.74 | `9fa7e428eccd081e` | 4.16 / 4.30 |

Caveat: `rerecast` was built with `features = ["std"]` (without `libm`), and `landmark` uses `f32::cos/sin/sqrt` and `std::collections::HashMap`; cross-OS/browser-engine floating-point parity (e.g. `cos` in glibc vs musl vs MSVC) was **not tested**. Note also: full `nav_eval.wasm` had 90 stubbed imports from unused `efeengine-platform` `wasm-bindgen` bindings; none were invoked by `eval_parity_hash`.

## 8. Bad Input and Panic Probes (Native `catch_unwind`)

| Case | `rerecast` 1.0.0 | `landmark` 0.2.0 |
|---|---|---|
| `empty` | `Err(empty mesh)` | `Err(empty mesh)` |
| `degenerate` | `Ok(polys=0, verts=0)` | `Ok(polys=0, verts=0)` |
| `nan_vertex` | `Ok(polys=0, verts=0)` (silent) | `Ok(polys=0, verts=0)` (silent) |
| `inf_vertex` | `Err(ColumnCountTooLarge ...)` | **PANIC** (`capacity overflow`) |
| `huge_offset_1e6` | `Ok(polys=9, verts=16)` (`bmin=[1000000.0, -0.25, 1000000.0]`, `v0=[1000000.5, 0.03125, 1000000.5]`) | `Ok(polys=9, verts=16)` |
| `extreme_1e30` | `Err(column index out of bounds: x=0, y=0)` | Skipped (unchecked `(width * height) as usize` overflows `i32` / OOM) |
| `huge_span_1e6` | Skipped (`4e6 * 4e6 = 1.6e13` cols fits `usize` -> OOM/abort in `HeightfieldBuilder::build`) | Skipped (unchecked `vec![SPAN_NULL; num_cells]` -> `i32` overflow / OOM) |
| `width_gt_u16_max` (17,500×0.25 m) | `Ok(polys=0, verts=0)` (silent `u16` truncation of `width`) | `Ok(polys=0, verts=0)` |
| `oob_index` (`[0, 1, 99]` + valid tri) | **PANIC** (`index out of bounds: the len is 3 but the index is 99`) | `Err(triangle index out of bounds: (0, 1, 99), max: 2)` (via `RecastBuilder::build_mesh`) |
| `zero_cell_size` | `Err(column index out of bounds: x=0, y=1)` | `Err(cell size or height must be positive)` |
| `neg_cell_size` | **PANIC** (`min > max. min = 0, max = -1`) | `Err(grid dimensions out of range: width=-15, height=-15)` |
| `inverted_aabb` | `Ok(polys=0, verts=0)` (silent) | N/A (`calculate_grid_size` yields negative width -> `Err(InvalidGridSize)`) |
| `height_gt_u16_max` (`y=0` and `y=2500`, `ch=0.03125`) | `Ok(polys=1, verts=4)` (**silently dropped upper floor `y=2500`**) | **PANIC** (`min > max, or either was NaN. min = 8192.0, max = 8191.0`) |

## 9. `efeengine-navigation` `NavMesh` Conversion & `validate_mesh`

[`tools/nav-eval/src/convert.rs`](../../tools/nav-eval/src/convert.rs) converts baked meshes via `NavGraphBuilder::add_polygon` + `connect_both(TransitionSpec::shared_edge())` using `Quantizer::meters()` (`1/1024 m` per quantum), remapping `area == 255` to `0`, and runs `validate_mesh(&nav)`:

| Case | Reverse Winding | Polys (`ok / total`, rej) | Portals (`ok / attempted`, rej) | `build` / `validate_mesh` |
|---|---|---:|---:|---|
| `rerecast/flat_obstacles` (`0.125 / 0.03125`) | `false` | 48 / 48 (0) | 44 / 44 (0) | `true` / `true` |
| `rerecast/flat_obstacles` (`0.125 / 0.03125`) | `true` | 0 / 48 (48, `UnsupportedGeometry`) | 0 / 0 (0) | `true` / `true` |
| `landmark/flat_obstacles` (`0.125 / 0.03125`) | `false` | 48 / 48 (0) | 44 / 44 (0) | `true` / `true` |
| `rerecast/two_storeys` (`0.125 / 0.03125`) | `false` | 27 / 27 (0) | 26 / 26 (0) | `true` / `true` |
| `rerecast/two_storeys` (`0.125 / 0.03125`) | `true` | 0 / 27 (27, `UnsupportedGeometry`) | 0 / 0 (0) | `true` / `true` |
| `landmark/two_storeys` (`0.125 / 0.03125`) | `false` | 27 / 27 (0) | 26 / 26 (0) | `true` / `true` |
| `rerecast/slopes` (`0.125 / 0.03125`) | `false` | 18 / 18 (0) | 9 / 9 (0) | `true` / `true` |
| `rerecast/flat_obstacles` (`0.10 / 0.05`) | `false` | 43 / 43 (0) | 39 / 39 (0) | `true` / `true` |
| `rerecast/two_storeys` (`0.10 / 0.05`) | `false` | 29 / 29 (0) | 28 / 28 (0) | `true` / `true` |
| `rerecast/slopes` (`0.10 / 0.05`) | `false` | 18 / 18 (0) | 9 / 9 (0) | `true` / `true` |
| `rerecast/flat_obstacles` (`0.30 / 0.10`) | `false` | 20 / 20 (0) | 21 / 21 (0) | `true` / `true` |
| `rerecast/two_storeys` (`0.30 / 0.10`) | `false` | 19 / 19 (0) | 17 / 17 (0) | `true` / `true` |
| `rerecast/slopes` (`0.30 / 0.10`) | `false` | 0 / 0 (0; culled by `min_region_area=64`) | 0 / 0 (0) | `true` / `true` |
| `rerecast/terrain_64m` (`0.25 / 0.125`) | `false` | 97 / 97 (0) | 112 / 112 (0) | `true` / `true` |

Both bakers emit convex polygons **already CCW** in `efeengine-navigation`'s `(x, -z)` ground plane with exact reciprocal shared edges. Non-power-of-two cell sizes (`0.10`, `0.30`) also converted cleanly under `Quantizer::meters()`, though rounding near-collinear edges at arbitrary scales remains a theoretical edge case.

## 10. Not Verified

- Browser execution (only Node.js v22.23.4 was run; no real browser, mobile device, or `wasm-bindgen` web bundle).
- Cross-OS / cross-CPU floating-point determinism (Windows MSVC, macOS, ARM64, musl) and `rerecast`'s `libm` feature (not enabled in `tools/nav-eval/Cargo.toml`).
- Incremental wasm size inside a linked efeengine example (only isolated `cdylib` size was measured).
- `terrain_256m_cs0.25` execution inside `wasm32` (only native was measured).
- Multi-tile stitching / portal merging across full multi-tile levels (only a 2-tile seam vertex check along `x = 8.0` for `rerecast` was run).
- `physics3d` character-controller replay against generated meshes (out of scope for WP2; belongs to WP6/WP9).
- Upstream GitHub activity, issue backlog, release cadence, and security advisories (no network).
- `huge_span_1e6` live execution (skipped to avoid aborting/OOMing the shared host; verified by inspecting `HeightfieldBuilder::build` and `Heightfield::new`).

## Our baker

The WP6 implementation (`crates/navigation/src/bake/ground3d/`) uses the regular `BakeJob`
contract. The rerecast measurements above are the WP2 baseline; the ones in this section were
taken again next to ours.

### Review against the navigation design

Paths in the implementation column are relative to `crates/navigation/src/bake/ground3d/` unless
they start with `../`. Tests without a file name are in `tests/ground3d*.rs`. "Judge" is
`ground3d_random`: 72 random scenes (12 kinds, 6 seeds) checked against the source triangles with
an exact capsule test, never against the baker's own grids. It proves that nothing wrong is walkable
and that free floor is covered; that routes exist is checked by the built scenes. 7,200 more scenes (seeds 6 to 605)
are behind `--include-ignored` and `EFE_NAV_SEEDS`.

| Requirement | Implementation | Test or evidence | Status |
|---|---|---|---|
| A. Validate finite vertices, flags, area IDs, quantizer, config and bounds | `validate.rs`, `types.rs` | `bad_inputs_and_limits_fail_cleanly_without_panic`, `unknown_triangle_flags_are_rejected`, `cells_wider_than_their_u16_offsets_are_rejected` | OK |
| A. Index validation for indexed input | `../../../../nav-bake/src/lib.rs` | `ground3d_inline_triangles_and_indexed_mesh_roundtrip` | OK |
| A. Canonical triangle and link order in bounded work | `validate.rs` | `budget_invariance_worker_parity_cancel_permutation_and_efnav_roundtrip`, `canonical_hash_orders_unassigned_links_by_every_field`, judge (shuffled triangles, same bytes) | OK |
| A/G. Consistent tile origin and neighbor context | `grid.rs`, `spans.rs` | `g13_diagonal_corridor_seam_reciprocal_and_tiled_equals_untiled`, `negative_coordinates_tile_seam_connects_cleanly`, judge (tiled and untiled) | OK |
| B. Rasterization yields within a single triangle | `raster.rs` | `huge_single_triangle_yields_step_by_step` | OK |
| B. Fractional intersections round outwards, signed cells, wide products | `raster.rs`, `math.rs` | `quantized_coordinate_corners_and_partial_bounds`, `slope_comparison_uses_wide_products_at_world_corners`, `hostile_11_large_coordinates_near_quantum_limit` | OK |
| B. Bounded column merge keeps the layers or rejects an overfull column | `grid.rs` (`insert_span`) | `height_above_u16_max_preserves_both_storeys`, `cell_span_and_output_caps_reject_before_publication`, `columns_stay_sorted_and_merged_and_reuse_freed_nodes` | OK, at most 64 spans a column |
| B. Normal-based slope and explicit two-sided faces | `validate.rs`, `math.rs` | `g05_ramps_slope_from_real_normal`, `roles_two_sided_areas_links_and_tri_limit`, `hostile_14_roles_and_two_sided_floor_from_below` | OK |
| C. Separate storeys and shared headroom | `spans.rs` | `g08_bridge_over_floor_distinct_layers`, `headroom_at_effective_limit_is_walkable`, `hostile_01_spiral_stairs`, `hostile_02_two_floors_hole_and_ramp` | OK |
| C/D. Thin walls, ledges and cracks off the grid | `raster.rs`, `spans.rs` (`can_step_between`, `has_open_edge`) | `thin_walls_on_and_off_tile_borders_block_in_both_windings`, `hostile_06_floor_cracks_narrow_and_wide`, `hostile_07_quantum_thin_wall_and_zigzag_wall`, `hostile_16_gap_over_a_cell_line_with_coarse_cells` | OK. A crack of at most one radius is crossed. |
| C/D. Slope versus stair rise, tread depth, swept clearance | `footprint.rs`, `spans.rs` | `walkable_stairs_connect_at_any_yaw`, `a_steep_flight_is_not_climbed`, `a_beam_over_a_riser_needs_headroom_from_the_upper_floor`, `ramps_link_only_where_their_surfaces_meet`, `ramps_join_flat_floors_without_a_step_height`, `a_step_hidden_in_one_sloped_cell_is_not_walked`, judge (capsule swept through every portal) | OK |
| D. Conservative full-cell radius clearance | `footprint.rs`: every cell of the disc is checked; the argument why this is enough is its module comment | Judge, `floor_around_a_wall_end_and_a_pillar`, `a_ceiling_parallel_to_a_ramp`, `extreme_radius_to_cell_ratios_end_cleanly` | OK |
| E. Components, small platforms and closed solids | `clearance.rs`, `grid.rs` (`border_matter`), `raster.rs` (`centre_winding`) | `small_platforms_kept_by_default_and_filtered_when_requested`, `real_enclosed_room_is_kept_while_closed_box_is_filtered`, `a_solid_hanging_over_the_floor_edge_has_no_floor_inside`, judge (overlapping solids) | OK for solids with outward faces. With explicit bounds, faces outside them do not count. |
| F. Convex polygons, area and tile borders, incremental growth | `mesh/merge.rs` | `roles_two_sided_areas_links_and_tri_limit`, `hostile_05_coplanar_duplicated_floors` | OK, at most 32 cells a side, at most 2 rows compared per work unit |
| F and 8.6. Slope and stair detail within tolerance | `mesh_ops.rs` (`compute_corner_height`, `HeightCheck`), `spans.rs` (`smooth`) | `stair_polygons_keep_the_tread_heights`, judge (height of dense samples over every polygon) | OK. Corners are no longer averaged over a riser. |
| G. Reciprocal seam intervals and validated topology | `mesh/portals.rs`, `mesh_ops.rs` | Judge (every portal has its reciprocal), `hostile_13_corner_touching_wall_and_four_tile_pillar` | OK |
| 10 and 12. Same output for budgets, workers, raw and normalized input, native and wasm32 | `mod.rs`, `hash.rs`, `reference.rs` | `budget_invariance_worker_parity_cancel_permutation_and_efnav_roundtrip`, judge (budgets 1, 64 and unlimited), `the_reference_scene_has_the_fixed_hashes` | OK. The same input hash and `.efnav` hash came out of a wasm32 build in Node.js. |
| 12.4. Work and deadline accounting | `mod.rs`, every phase | `cancellation_at_each_step_and_work_limit`, step times below | OK |
| 12.4. No long allocation, copy or cleanup in a step | `storage.rs`, `validate.rs`, `mesh_finalize.rs`, `mod.rs` (`Release`) | `no_allocation_is_large_except_the_input_and_the_final_arrays`, `no_step_gives_back_a_big_piece_of_memory` | OK. `cancel` is synchronous, see below. |
| 12.6. Cancelled work discards output, a finished bake is validated | `mod.rs`, `mesh_ops.rs` | `cancellation_at_each_step_and_work_limit` | OK |
| 13. Canonical hash and asset round trip | `hash.rs` | `canonical_hash_orders_unassigned_links_by_every_field`, `effective_profile_round_trips_at_minimum_height` | OK |
| 18.3. Doors, transformed inputs, integration boundaries | `mesh_finalize.rs`, `validate.rs` | `authored_door_link_preserves_enabled_state`, `g10_g11_transformed_and_mirrored_geometry`, `hostile_12_explicit_bounds_cut_room_wall_ramp` | OK. G14 adapters and G15 dynamic blockers belong to WP9 and WP12. |
| 19. Limits before allocation, estimated peak memory | `memory.rs`, `storage.rs`, `grid.rs`, `mesh.rs` | `the_estimate_covers_the_live_memory_and_is_not_far_above_the_peak`, `every_scratch_limit_ends_cleanly_and_is_kept`, `the_other_limits_stop_the_phase_that_checks_them` (`ground3d_memory`, counting allocator) | OK. The estimate is within 2 % of the counted peak on terrain, floors and flat ground, and 16 % above it at 224,000 transitions. |
| 19. Longest operation, 256 m time and memory, differential results | `tools/nav-eval` (`perf_ours`, `compare_ours`) | The tables below | OK, with the allocator pause described there |

### Time and memory

Native release build, three runs, median and range, other builds running on the machine (load
about 5 to 8). `max_cells` 4,194,304 and `max_scratch_bytes` 256 MiB. Each step was timed with a
budget of one work unit. "Same step" is the longest step that was slow in all three runs; "any
step" is the longest of each run and includes interruptions by the system.

| Fixture | Triangles | Polygons | Total ms | Work units | Same step µs | Any step µs | Peak MiB | Cancel µs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| flat_obstacles | 48 | 39 | 38.0 (36.6..38.5) | 445,811 | 24 | 24..37 | 2.8 | 138 |
| slopes | 180 | 24 | 13.9 (13.7..14.0) | 181,774 | 5 | 14..36 | 1.3 | 5 |
| stairs | 336 | 30 | 10.3 (10.0..10.3) | 136,747 | 5 | 7..19 | 0.9 | 5 |
| two_storeys | 240 | 39 | 31.8 (31.6..32.1) | 341,683 | 43 | 43..44 | 2.5 | 127 |
| two_storeys_unconnected | 24 | 12 | 15.9 (15.5..18.6) | 189,752 | 5 | 16..65 | 1.4 | 23 |
| low_ceiling | 216 | 10 | 11.8 (11.3..11.8) | 145,771 | 6 | 6..12 | 1.2 | 4 |
| narrow_doors | 264 | 14 | 14.4 (14.3..14.6) | 186,177 | 6 | 17..24 | 1.4 | 27 |
| tile_diagonal_corridor | 156 | 41 | 33.7 (33.2..34.7) | 431,349 | 41 | 41..60 | 2.7 | 142 |
| pathological_tile_8m | 1,044 | 144 | 32.1 (31.0..32.5) | 324,878 | 13 | 28..48 | 2.5 | 126 |
| terrain 64 m, 0.25 m cells | 8,384 | 230 | 127 (123..128) | 1,243,039 | 24 | 81..244 | 6.1 | 471 |
| huge_single_tri_100m | 1 | 458 | 100 (91..103) | 1,257,262 | 94 | 236..357 | 6.9 | 477 |
| terrain 128 m | 33,536 | 1,037 | 581 (572..674) | 5,051,649 | 30 | 1,876..2,159 | 23.6 | 1,997 |
| terrain 256 m | 134,144 | 4,718 | 2,200 (2,133..2,719) | 20,531,883 | 69 | 69..350 | 94.2 | 7,531 |

The median, p95 and p99 of a work unit are below 1 µs everywhere, p99.9 is at most 4 µs.

- Target 5 s and 128 MiB for 256 x 256 m: met (2.2 s, 94.2 MiB with input and result). Memory
  grows with the number of polygons: the 64 m terrain with `detail_max_error` 0 (224,000
  transitions) peaks at 56 MiB, so 256 m of such ground does not fit into 128 MiB.
- Target 100 µs for the longest operation: met by the work of the baker itself. One pause remains
  on glibc: when the cells are freed, the allocator at some point returns all free memory at the
  end of its heap to the system in a single call. It took 1.0 to 2.2 ms in every run of the 128 m
  terrain and about 0.3 ms on the 100 m triangle, at a slightly different work unit each time. With
  `GLIBC_TUNABLES=glibc.malloc.trim_threshold=4000000000:glibc.malloc.mmap_threshold=4000000000`
  the median of the longest step fell from about 1.2 ms to 0.1 ms. Avoiding it needs an arena that
  the job keeps, or another allocator. Wasm memory is never returned, so browsers do not have it.
- `cancel` frees everything at once: 7.5 ms on the 256 m terrain.
- The step time in a browser was not measured.

### Comparison with rerecast

Same fixtures and agent, `compare_ours`. Neither baker had a wall or ceiling violation.

| Fixture | Area rerecast m² | Area ours m² | Difference | Components | Differing point pairs of 780 | Total ms |
|---|---:|---:|---:|---:|---:|---:|
| flat_obstacles | 342.86 | 346.56 | +1.1 % | 7 / 4 | 0 | 6.9 / 37 |
| slopes | 83.94 | 92.81 | +10.6 % | 9 / 9 | 0 | 2.0 / 14 |
| stairs | 61.80 | 66.09 | +6.9 % | 5 / 6 | 42 | 1.6 / 10 |
| two_storeys | 269.66 | 279.81 | +3.8 % | 1 / 1 | 0 | 4.8 / 31 |
| two_storeys_unconnected | 143.27 | 150.12 | +4.8 % | 2 / 2 | 0 | 2.4 / 23 |
| low_ceiling | 76.56 | 80.48 | +5.1 % | 4 / 4 | 0 | 2.7 / 16 |
| narrow_doors | 95.70 | 100.00 | +4.5 % | 4 / 4 | 0 | 2.5 / 15 |
| tile_diagonal_corridor | 272.89 | 196.94 | -27.8 % | 15 / 3 | 4 | 6.2 / 33 |
| pathological_tile_8m | 122.32 | 127.44 | +4.2 % | 5 / 5 | 0 | 13 / 30 |
| terrain 64 m | 3751.28 | 3841.00 | +2.4 % | 1 / 17 | 0 | 15 / 123 |
| huge_single_tri_100m | 4763.62 | 4814.25 | +1.1 % | 1 / 1 | 0 | 24 / 88 |

Pairs are rerecast / ours. Why they differ, points as (x, y, z):

- **Floor edges (all positive differences).** Ours starts 0.375 m from an edge, rerecast 0.5 m, for
  example along x = 0.44 on `flat_obstacles`. Radius and skin are 0.36 m, which is three cells of
  0.125 m. Rerecast first drops the cell at the ledge and then erodes three more. Ours is right: the
  judge finds no ledge within the radius.
- **Closed boxes (`tile_diagonal_corridor`, `flat_obstacles`).** Rerecast keeps floor inside closed
  boxes, for example 12.94 m² around (1.06, 0.03, 9.75). All 4 differing pairs and the 9 points
  without a polygon of ours lie inside boxes. Ours is right.
- **Curb (`stairs`).** A curb 0.05 m wide and 0.25 m high crosses the lane at z = 4. Rerecast walks
  over it, ours does not, so (16.28, 0.03, 0.69) and (15.63, 0.03, 6.06) are connected only in
  rerecast (all 42 pairs). Ours is right for the engine's character, which needs 0.15 m to step on
  (`step_min_width` in physics3d). `min_step_width` 0 turns the rule off.
- **Box tops (`terrain 64 m`).** The 16 tops of 1 m² such as (9.00, 4.92, 9.00) are smaller than
  rerecast's minimum region. Ours keeps small platforms unless `min_region_cells` is set.

Rerecast is 3 to 8 times faster in total. It cannot stop in between: its longest operation took
0.6 to 5.9 ms on these fixtures.

### Commands

All exited successfully.

```sh
cargo test --offline -p efeengine-navigation -j 4                       # also --features scripts, --all-features
EFE_NAV_SEEDS=6..606 cargo test --offline --release -p efeengine-navigation --test ground3d_random -- --include-ignored --skip print_scene_hashes
cargo clippy --offline -p efeengine-navigation --all-targets -j 4 -- -D warnings   # also with both feature sets
cargo clippy --offline --release --manifest-path tools/nav-eval/Cargo.toml --all-targets -j 3 -- -D warnings
CARGO_ENCODED_RUSTFLAGS='-Ctarget-feature=-atomics,+bulk-memory' cargo check --offline -p efeengine-navigation --lib --target wasm32-unknown-unknown --target-dir target/web-st -j 4
cargo build --offline --release --manifest-path tools/nav-eval/Cargo.toml --bins -j 3
tools/nav-eval/target/release/perf_ours
tools/nav-eval/target/release/compare_ours
# The reference scene in wasm32: call the export `eval_ground3d_reference` in Node.js, 1 means equal hashes
CARGO_ENCODED_RUSTFLAGS='-Ctarget-feature=-atomics,+bulk-memory' cargo rustc --offline --release --manifest-path tools/nav-eval/Cargo.toml --target wasm32-unknown-unknown --target-dir tools/nav-eval/target/web-st --lib --crate-type=cdylib -j 3
```

Not checked: a run in a browser, the threaded wasm32 build, and a replay of paths with the physics
character controller.
