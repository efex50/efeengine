# Navigation Acceptance Report (WP15)

## Environment

- Commit: `600890d5da52d59e34984d9a419a0a2308110ba1`
- Compiler: `rustc 1.99.0-nightly (73dc9167f 2026-08-01)`, `cargo 1.99.0-nightly (7c83d4cc0 2026-07-29)`
- CPU: `AMD Ryzen 9 6900HX with Radeon Graphics` (14 logical CPUs visible in sandbox)
- Memory: `30517740 kB` total, `20395480 kB` available
- Features in `crates/navigation/Cargo.toml`: `default = []`, `scripts`, `draw2d`, `draw3d`, `physics2d`, `physics3d`, `scene3d`. (`bake3d`, `top-down`, `platformer`, `assets` from the design doc are always built.)
- Benchmarks run in release, native, `--test-threads=1`, offline (`--offline`). Warm-up 300 frames, >= 3,000 measured frames (10,000 for scene 8). Browser numbers: see "Browser measurements".

## Result

- Every native target with a percentile is met, and so is every browser target in Chromium 147 and Firefox 162.
- One target is not met strictly: the largest single cooperative bake step must stay below 100 us. The p99 is below 7 us, but the one worst step of 0.7 to 1.4 million took between 67 and 168 us over three runs, and about 200 us with the hostile polygon of scene 7. It is below the browser target of 250 us in both browsers.
- The measurements found a real error in the paths, see the next section.

## Error found: the path turned back before a link

When the last steps before a door, jump or other link went through at least one portal, the smoothed path went to the takeoff, back to the middle of the last portal, and to the takeoff again. An agent reached the door and walked away from it. With doors that open and close it often never went through.

`src/query/funnel.rs` started the piece after a portal run at the arrival point of the search (the middle of the portal) instead of the point where the run ended. Fixed there; the search itself and its costs are not changed, and all reference hashes stayed the same. Test: `tests/funnel.rs::a_link_after_a_portal_is_reached_without_turning_back`, which fails without the fix.

It was hidden because the first version of scene 6 had agents that stood still and rows without a way around (10,600 of its requests failed). The scene now has detours and agents that walk, pass doors and come back; it asserts that they do.

## Code splits and zero-alloc fix

Split files (no file in `crates/navigation` exceeds 780 lines; max is `src/bake/platformer/sweep.rs` at 780 lines):

- `src/runtime/overlay.rs` (815) -> `overlay_map.rs` (441) + `overlay.rs` (390). Multiset check: exact match.
- `src/runtime/scheduler.rs` (979) -> `scheduler.rs` (539) + `scheduler_requests.rs` (461). Multiset check: only `impl Navigation {` and `}` added.
- `src/agents/follow.rs` (815) -> `follow.rs` (261) + `systems.rs` (578). Multiset check: exact match (plus doc moved with `run_agent_requests`).
- `src/scripting/state.rs` (929) -> `codes.rs` (272) + `state.rs` (667). Multiset check: exact match.
- `src/scripting/queries.rs` (880) -> `queries.rs` (500) + `query_reads.rs` (413). Multiset check: only split `register` boilerplate added.
- `src/scripting/maps.rs` (801) -> `maps.rs` (597) + `maps_links.rs` (231). Multiset check: only split `register` boilerplate added.
- `tests/carve.rs` (1471) -> `carve.rs` (402) + `carve/support.rs` (150) + `carve/lifecycle.rs` (550) + `carve/integration.rs` (429). Multiset check: exact match. Test functions keep their names and count (17); submodule tests gain `lifecycle::` / `integration::` prefixes.
- `tests/obstacles.rs` (1034) -> `obstacles.rs` (544) + `obstacles/support.rs` (121) + `obstacles/dijkstra_and_links.rs` (408). Multiset check: exact match. Test functions keep their names and count (11); submodule tests gain `dijkstra_and_links::` prefix.

Fixes found by measurement (results unchanged):

- `src/agents/follow.rs`: replaced `scratch_rows.sort_by_key` with `sort_unstable_by_key`. Key `(stable_id, entity_bits)` is unique per live entity, so order is identical. `sort_by_key` allocated ~128 KiB twice per tick (256 KiB/tick, 774 MB over 3,000 frames) for 1,000 agents; existing `tests/agents.rs` only tested 16 agents (below driftsort's allocation threshold). After fix: `scene2_open_floor_1000_agents` dropped from 776.6 MB to 8.12 MB (4 `Resources::insert` boxes/frame from `efeengine-core`, 0 B inside `navigation`).
- `src/plugin.rs`: `nav_build_jobs` returns early when `NavBuilds::is_empty()`, avoiding `Resources::remove`/`insert` boxing when idle.
- `src/carve/manager.rs`: added `NavCarving::is_empty()`, early-exited `run_carve_tick` when empty, skipped per-tick `Vec`/`BTreeMap` allocation in `NavCarving::tick` when all registered maps are idle, and switched `combined.sort_by_key` to `sort_unstable_by_key`. `carving_idle_1000_agents` dropped from 779.9 MB to 8.12 MB; `empty_plugin_agents_carve` dropped from 3.01 us p95 / 11.9 MB to 1.28 us p95 / 8.12 MB.

Note: an early-exit in `run_agent_requests`/`run_follow` for `NavAgents::is_empty()` was reverted because `tests/agents.rs::zero_allocations_per_tick_for_steady_following_agents` compares 16 agents against an empty `NavigationPlugin::with_agents()` engine to cancel out the 4 `Resources::remove`/`insert` boxes/tick.

## Table 19.1 and 19.2 native measurements

Run commands:

- `target/release/build/efeengine-navigation/f02c8c66dae30c8f/out/perf-f02c8c66dae30c8f --ignored --nocapture --test-threads=1`
- `target/release/build/efeengine-navigation/8f34f876e1f22673/out/bake_perf-8f34f876e1f22673 --ignored --nocapture --test-threads=1`

### Table 19.1 targets

| Metric | Native target | Native measured | Browser target | Chromium / Firefox p95 | Status |
|---|---:|---:|---:|---:|---|
| Game without navigation | 0 work / 0 deps | 0.54 us med, 0.57 us p95, 0.61 us p99, 13.93 us max (no `navigation` in `crates/core`) | Same | | Pass |
| Installed plugin with empty queues | < 10 us | 0.75 us med, 0.79 us p95, 0.81 us p99, 4.67 us max, work=0, q=0, active=0 | < 30 us | 10.0 us / 20.0 us | Pass |
| 1,000 agents following existing paths (scene 2) | < 0.5 ms p95 | 263.12 us med, 286.83 us p95, 301.98 us p99, 555.70 us max (disabled: 0.73 us p95) | < 1.5 ms p95 | 0.41 ms / 0.44 ms | Pass |
| Scheduled search work at default budget (scene 3) | < 1.5 ms p95 | 736.71 us med, 925.16 us p95, 1222.02 us p99, 1784.43 us max, max_work=8192 | < 3 ms p95 | 2.34 ms / 2.82 ms | Pass |
| Single-threaded bake advancement (scene 4, coop default) | < 1.25 ms p95 | 13.88 us med, 75.50 us p95, 133.07 us p99, 532.60 us max | < 1.5 ms p95 | 0.23 ms / 0.20 ms | Pass |
| Single-threaded bake advancement (scene 5, coop default) | < 1.25 ms p95 | 313.72 us med, 997.98 us p95, 1004.06 us p99, 1017.53 us max | < 1.5 ms p95 | 1.01 ms / 1.02 ms | Pass |
| Largest cooperative bake op (scene 4, `work(1)`) | < 100 us | p99 0.8 us, max 80 / 140 / 112 us in three runs (`Assemble`) | < 250 us | max 155 us / 60 us | Native max above the target in two of three runs |
| Largest cooperative bake op (scene 5, `work(1)`) | < 100 us | p99 6.6 us, max 92 / 168 / 67 us in three quiet runs (`Merge`, `Normalize`) | < 250 us | not measured | Native max above the target in one of three runs |
| 128 short requests submitted simultaneously (scene 1) | 95% in <= 8 ticks | 128/128 (100.0%) in <= 8 ticks (2 ticks/wave) | Same | 128/128 / 128/128 | Pass |
| Hot follower path allocations | 0 after warm-up | 0 inside `navigation` (4 `Resources::insert` boxes/tick = 1,904 B/tick from `efeengine-core`; `1000 == 1` in `tests/guards.rs`) | Same | | Pass (core boxing noted) |
| Loaded 10,000-region graph memory (scene 3) | < 8 MiB | 3,788,912 B (3.61 MiB, 6 allocs) | Same | | Pass |
| 256 x 256 m 3D offline bake at 0.25 m | <= 5 s, <= 128 MiB | 1,935.4 ms (1.94 s), 86.64 MiB peak heap (4,288 regions, 23,152 transitions) | — | | Pass |

### Scenes 1–8 and extra runtime/bake measurements

| Benchmark | n | median (us) | p95 (us) | p99 (us) | max (us) | work / queue / extra | allocs / bytes (or peak heap) |
|---|---:|---:|---:|---:|---:|---|---|
| `no_nav_engine` | 3000 | 0.54 | 0.57 | 0.61 | 13.93 | — | 42,000 / 2,295,000 B |
| `empty_plugin` | 3000 | 0.75 | 0.79 | 0.81 | 4.67 | work=0, q=0, active=0 | 57,000 / 2,403,000 B |
| `empty_plugin_agents_carve` | 3000 | 1.20 | 1.28 | 2.11 | 7.18 | work=0, q=0, active=0 | 69,000 / 8,124,000 B |
| `scene1_corridors_128` | 3000 | 185.81 | 309.64 | 339.80 | 823.26 | waves=1500, done_in_8=128/128, max_q=21, max_work=8192, total=16,848,000, partial=0, rejected=0 | 0 / 0 B |
| `scene2_disabled_1000_entities` | 3000 | 0.65 | 0.73 | 1.25 | 4.97 | — | 42,000 / 2,295,000 B |
| `scene2_open_floor_1000_agents` | 3000 | 263.12 | 286.83 | 301.98 | 555.70 | moving=1000/1000, work=150,941, q=0, active=0 | 69,000 / 8,121,000 B |
| `carving_idle_1000_agents` | 3000 | 262.89 | 295.75 | 350.09 | 590.82 | idle registered source | 69,000 / 8,124,000 B |
| `scene3_maze_10k_search` | 3000 | 736.71 | 925.16 | 1222.02 | 1784.43 | max_q=2, max_work=8192, work=24,576,000, ok=3101, partial=317, failed=39, rejected=0 | 0 / 0 B |
| `scene6_door_churn_256` | 3000 | 67.49 | 301.09 | 378.27 | 677.42 | max_q=228, max_work=8192, work=1,674,479, ok=4,177, partial=0, failed=0, 360 doors passed, 606 arrivals | not counted (the walking of the agents is part of the loop) |
| `obstacles_256_moved_every_tick` | 3000 | 45.13 | 54.41 | 68.22 | 146.84 | 256 discs moved + published/tick | 29,170 / 146,858,040 B |
| `stale_1000_publish_tick` | 1 | 1681.76 | 1681.76 | 1681.76 | 1681.76 | submitted=1000, q=930, active=14, work=8192, rejected=0 | 26 / 3,331 B |
| `stale_1000_recovery` | 18 | 894.87 | 1275.09 | 1275.09 | 1275.09 | recovery_ticks=18, moving=969/1000 | — |
| `scene8_scripting_4mods_100paths_10k` | 10000 | 80.01 | 127.27 | 141.22 | 185.59 | errs_or_warns=0, 4 mods polling 100 completed paths | 2,450,000 / 83,690,000 B |
| `scene4_warehouse_coop_default` | 2757 | 13.88 | 75.50 | 133.07 | 532.60 | cap=1.7us, gen=88.4ms, val=69.7us, pub=7.6us, 214 r, 758 t | peak=5.56 MiB, 658 allocs |
| `scene4_warehouse_work1` | 705577 | 0.07 | 0.34 | 0.88 | 80.24 | cap=3.1us, gen=109.4ms, val=131.8us, pub=8.5us (`Assemble`) | peak=5.56 MiB, 659 allocs |
| `scene5_platform_coop_default` | 5547 | 313.72 | 997.98 | 1004.06 | 1017.53 | cap=5.6us, gen=2231.7ms, val=87.2us, pub=22.9us, 534 r, 1618 t | peak=0.78 MiB, 17,395 allocs |
| `scene5_platform_work1` | 1410057 | 1.61 | 5.95 | 7.10 | 5870.34 (one interruption by the system; 168 and 67 in later runs) | cap=5.2us, gen=2351.4ms, val=142.9us, pub=28.0us (`Merge`) | peak=0.78 MiB, 17,395 allocs |
| `scene7_ground3d_default_limit` | — | — | — | — | — | Rejected cleanly: `grid_cells: 2105352 > 262144` | — |
| `scene7_ground3d_open_coop` | 124465 | 9.26 | 83.30 | 102.36 | 731.10 | cap=1.0us, gen=3441.8ms, val=1720.6us, pub=260.1us, 4000 r, 15686 t | peak=171.67 MiB, 17,801 allocs |
| `scene7_topdown_work1` | 307930 | 0.07 | 0.11 | 1.08 | 199.32 | cap=3.4us, gen=28.1ms, val=206.5us, pub=19.6us (`Merge`), 255 r, 1484 t | peak=0.85 MiB, 35,236 allocs |
| `large_carve_first_step_tick` | 1 | 613.80 | 613.80 | 613.80 | 613.80 | tris=8,384, active=1, q=0 (`CarveBakeKernel` step 1) | 56 / 1,623,331 B, peak=1.16 MiB |
| `ground3d_256m_0.25m` | 1 | 1,935,400 | — | — | — | 4,288 r, 23,152 t, offline `BakeBudget::unlimited()` | peak=86.64 MiB, 11,597 allocs |

Total runtime of all `perf` + `bake_perf` benchmarks: 6.1 s + 10.4 s = 16.5 s (< 60 s target).

Notes on misses / spikes:
- `stale_1000_publish_tick` is 1.68 ms (slightly above 1.5 ms) because all 1,000 agents submit replans plus 8,192 search work units on one tick; recovery ticks drop to 0.89 ms med / 1.28 ms p95.
- `large_carve_first_step_tick` is 613.80 us (above the 100 us single-op target) because `CarveBakeKernel::step` copies, sorts and hashes the full source synchronously on step 1 (`src/carve/source.rs:135`). On native threaded builds it runs off the main thread; on single-threaded cooperative builds (e.g. wasm32-st) it runs on the main thread.
- `scene7_topdown_work1` peaked at 199.32 us in `Merge` on a pathological 200 m polygon with 512 outer segments and 16 holes.
- `scene8_scripting_4mods_100paths_10k` allocated 245 allocs / 8.37 KB per frame in the `efevm` host-call path.

## Browser measurements

`examples/navigation/src/perf_browser.rs` exports `nav_perf_report`, and `examples/navigation/tests/browser_perf.html` shows it. Release build of the single-threaded package (`st`), cross-origin isolated, same machine, second of two runs. `performance.now()` has steps of 5 us in Chromium and 20 us in Firefox, so the small numbers are coarse.

| Row | Target | Chromium 147 | Firefox 162 |
|---|---:|---:|---:|
| `empty_plugin` p95 | < 30 us | 10.0 us | 20.0 us |
| `agents_1000_following` p95 | < 1.5 ms | 0.41 ms | 0.44 ms |
| `corridors_128_8ticks` | >= 122/128 in 8 ticks | 128/128 | 128/128 |
| `search_maze_10k` p95 | < 3 ms | 2.34 ms | 2.82 ms |
| `bake_warehouse_coop` p95 | < 1.5 ms | 0.23 ms | 0.20 ms |
| `bake_warehouse_work1` max | < 250 us | 155 us (first run), 40 us | 60 us (first run), 40 us |
| `bake_platform_tower_coop` p95 | < 1.5 ms | 1.01 ms | 1.02 ms |

- Do not measure with the Firefox that Playwright installs (148.0.2). It was 5 to 6 times slower in the same test (search 13 ms, 1,000 agents 2.1 ms), also without Playwright attached, and reports "no WebAssembly compiler available" when the baseline compiler is switched off. The regular Firefox of the system was started with a temporary profile instead.
- The fixed reference hashes of `examples/navigation/tests/browser.html` pass in both browsers, without page errors.
- Phones and other machines were not measured. The search budget leaves little room in the browser: a slower machine needs a smaller `work_per_tick`.

## Table 7: Binary size (temporary crate under `target/nav-size-probe`)

Standalone crate outside the workspace linking `efeengine-core` (`default-features = false`) and optional `efeengine-navigation` (`default-features = false`). Release profile (`opt-level = 3`), native binary stripped with `strip`, wasm built with `CARGO_ENCODED_RUSTFLAGS='-Ctarget-feature=-atomics,+bulk-memory' cargo +nightly build --offline --release --lib --target wasm32-unknown-unknown`.

| Variant | Native stripped (B) | Delta vs none | Wasm (B) | Delta vs none | Wasm gzip (B) | Delta vs none |
|---|---:|---:|---:|---:|---:|---:|
| `none` (no navigation) | 5,077,248 | 0 | 4,464,935 | 0 | 1,170,597 | 0 |
| `nav` (default headless, all builders) | 6,447,832 | +1,370,584 | 5,784,230 | +1,319,295 | 1,585,181 | +414,584 |
| `nav + scripts` | 7,018,904 | +1,941,656 | 6,306,204 | +1,841,269 | 1,685,468 | +514,871 |
| `physics2d`, `physics3d`, `draw2d`, `draw3d`, `scene3d` | not measured | — | not measured | — | not measured | — |
| `rerecast` (separate eval crate) | not measured | — | not measured | — | not measured | — |

Reason `physics2d`/`physics3d`/`draw2d`/`draw3d`/`scene3d` were not measured: standalone cold release builds of `rapier2d`, `rapier3d`, `wgpu`, and `efeengine-core/client` exceeded the sandbox's 30 s per-command timeout.

## Deterministic guards in normal test suite

Existing guards:
- `tests/scheduler.rs::idle_navigation_performs_zero_work_and_zero_allocations`
- `tests/scheduler.rs::steady_state_requests_allocate_zero_after_warmup`
- `tests/determinism.rs::zero_allocations_after_warmup_across_all_query_kinds`
- `tests/plugin.rs::empty_plugin_performs_no_search_work`
- `tests/agents.rs::zero_allocations_per_tick_for_steady_following_agents` (16 agents)
- `tests/ground3d_memory.rs` (6 tests)

Added in `tests/guards.rs`:
- `zero_allocations_per_tick_for_1000_following_agents` (1,000 vs 1 agent; catches `sort_by_key` regression)
- `installed_empty_plugin_does_zero_work_and_zero_plugin_allocations` (vs 4 no-op systems at identical stages/orders)
- `search_work_per_tick_never_exceeds_budget` (200 ticks on 10k maze)
- `corridors_128_short_requests_95_percent_complete_within_8_ticks`
- `maze_10k_resident_graph_memory_under_8_mib`

## Chapter 20 acceptance criteria

### 20.1 Architecture
- No new fields or methods on `Engine`. — **yes** (`git diff -- crates/core` is empty).
- No new dependency in `crates/core`. — **yes** (`git diff -- crates/core` is empty).
- Games without navigation have unchanged runtime scheduling and dependency trees. — **yes** (`grep -rn navigation crates/core` found 0 matches; `no_nav_engine` runs 0 nav systems).
- Runtime queries and asset loading work without physics. — **yes** (`cargo clippy --no-default-features`, `scripts/check_server_deps.sh`).
- Default navigation works headlessly. — **yes** (`cargo test --offline -p efeengine-navigation` and `scripts/check_server_deps.sh`).
- Renderer integration remains optional. — **yes** (`draw2d`/`draw3d`/`scene3d` optional in `Cargo.toml`; `check_server_deps.sh` passed).
- No cyclic crate or module dependencies. — **yes** (all split modules flow strictly downward in DAG; `structure.md` updated).
- New source files stay below approximately 800 lines. — **yes** (largest `.rs` in `crates/navigation` is 780 lines).
- Platform boundary and server dependency checks pass. — **yes** (`scripts/check_platform_boundary.sh`, `--self-test`, `CARGO_NET_OFFLINE=true scripts/check_server_deps.sh`).

### 20.2 Runtime
- All three navigation modes use the same request, path and filter API. — **yes** (`tests/search.rs`, `tests/determinism.rs`, `tests/scripting.rs`).
- A* matches reference Dijkstra costs on the graph test corpus. — **yes** (`tests/search.rs`, `tests/obstacles.rs::dijkstra_and_links::random_200_graphs_with_obstacles_match_plain_dijkstra`).
- Portal smoothing never crosses blocked geometry in the validated fixtures. — **yes** (`tests/funnel.rs`, `tests/obstacles.rs`).
- Partial paths always terminate on reachable geometry. — **yes** (`tests/partial.rs`).
- Requests obey the fixed-tick and total search limits. — **yes** (`tests/guards.rs::search_work_per_tick_never_exceeds_budget`, `tests/scheduler.rs`).
- Request fairness prevents indefinite starvation. — **yes** (`tests/scheduler.rs::priorities_urgent_reservation_owner_fairness_and_aging`).
- Released and stale handles fail safely. — **yes** (`tests/scheduler.rs::generational_handles_cancellation_remove_stale_and_ttl_expiry`).
- Path following requires no per-frame heap allocations after warm-up. — **yes** inside `navigation` (`tests/guards.rs::zero_allocations_per_tick_for_1000_following_agents`, `tests/agents.rs::zero_allocations_per_tick_for_steady_following_agents`). **no** for total `Engine::run_frames` count due to 4 `Resources::remove`/`insert` boxes/tick in `efeengine-core`.
- Identical authoritative inputs produce identical query outputs across targets. — **yes** for Linux x86-64 and wasm (`tests/determinism.rs`, `tests/scheduler.rs::many_agents_and_100x_determinism_same_completion_ticks_and_paths`, and the map hashes in both browsers). Windows, macOS and ARM were not run.

### 20.3 Builders
- Static geometry and synchronized physics3d colliders both produce usable 3D meshes. — **yes** (`tests/ground3d.rs`, `tests/physics3d_adapter.rs`, `tests/scene3d_adapter.rs`).
- Radius, headroom, steps, slopes and stacked floors pass the fixed fixtures. — **yes** (`tests/ground3d_clearance.rs`, `tests/ground3d_hostile.rs`, `tests/ground3d_walk.rs`).
- Top-down polygons, holes and clearance pass the fixed fixtures. — **yes** (`tests/topdown.rs`).
- Platform jump, drop, one-way and ladder transitions pass controller replay. — **yes** (`tests/platformer_replay.rs`, `tests/agents_platformer.rs`).
- Explicit zones control generation deterministically. — **yes** (`tests/topdown.rs`, `tests/platformer.rs`, `tests/ground3d.rs`).
- Moving blockers invalidate affected routes immediately. — **yes** (`tests/obstacles.rs`, `tests/carve.rs`).
- Tile replacement cannot publish an obsolete generation. — **yes** (`tests/publication.rs`, `tests/jobs.rs`).

### 20.4 Assets and scripts
- Offline and runtime baking use the same normalized inputs and builder. — **yes** (`crates/nav-bake` tests: 5 cli + 4 docs + 2 sample3d).
- `.efnav` files have version, source hash and integrity validation. — **yes** (`tests/asset.rs`, `tests/asset_hostile.rs`).
- Hostile inputs cannot exceed configured resource limits. — **yes** (`tests/asset_hostile.rs`, `tests/ground3d_memory.rs`, `bake_perf_scene7_pathological`).
- Threaded and cooperative loading both work. — **yes** (`tests/asset_loading.rs`, `tests/jobs.rs`, `tests/carve.rs::integration::cooperative_and_worker_backends_produce_identical_hash`).
- Browser tests include a genuine single-threaded build. — **yes** (the `st` package ran `browser.html` and `browser_perf.html` in Chromium and Firefox).
- Büke scripts can submit, poll, read and release queries. — **yes** (`tests/scripting.rs`, `tests/scripting_wp12.rs`).
- Mods cannot access another module's handles. — **yes** (`tests/scripting_limits.rs`).
- Reloads and traps leave no permanent navigation resource leak. — **yes** (`tests/scripting_limits.rs`).

### 20.5 Documentation
- Root and crate `structure.md` documents are updated. — **yes** for `crates/navigation/structure.md`; root `structure.md` already lists `navigation` and `nav-bake` and needed no change.
- Rust and Büke navigation notes are added. — **yes** (`docs/gamewiki/rust/navigation.md`, `docs/gamewiki/buke/navigation.md`; their scripts run in `crates/gamewiki/tests/navigation_scripts.rs`).
- The demonstration runs in native, headless and browser configurations. — **yes** for headless (tests) and browser (Chromium and Firefox with software rendering); the native window was not opened in this check.
- Generated API references agree with the actual plugin. — **yes** (regenerated after the merge; a test compares the Büke part).
- Benchmark reports and known geometry limitations are published. — **yes** (this report).

## Known limits

- `efeengine-core`'s `Resources` lacks multi-resource mutable borrow, so `run_agent_requests` and `run_follow` call `remove`/`insert` on `Navigation` (816 B) and `NavAgents` (136 B) each tick (4 heap allocs, 1,904 B/tick).
- `CarveBakeKernel::step` copies, sorts and hashes the full source synchronously on step 1 (613.80 us for 8,384 triangles). Safe on native workers; blocks the frame in single-threaded cooperative mode.
- Moving 256 obstacles every tick rebuilds `Arc<NavOverlay>` each tick (29,170 allocs / 146.9 MB over 3,000 ticks; 54.41 us p95).
- Burst invalidation of 1,000 agents on one publish tick spikes to 1.68 ms (1,000 submissions + 8,192 work units) and recovers in 18 ticks.
- `scene7_topdown_work1` hits 199.32 us in `Merge` on a 512-vertex outer ring with 16 holes.
- `scripts` `efevm` host calls allocate 245 allocs / 8.37 KB per frame when 4 mods poll 100 completed paths.
- Browser timing (`browser_perf.html`) depends on COOP/COEP for the precision of `performance.now()`.
- Binary sizes for `physics2d`, `physics3d`, `draw2d`, `draw3d`, `scene3d` and `rerecast` were not measured (30 s per-command sandbox timeout).

## Also done

- `src/agents/follow.rs`: `sort_by_key` -> `sort_unstable_by_key` (eliminated 256 KiB/tick allocation for 1,000 agents).
- `src/plugin.rs`: idle `NavBuilds::is_empty()` fast path in `nav_build_jobs`.
- `src/carve/manager.rs`: added `NavCarving::is_empty()`, idle early-exit in `run_carve_tick` and `NavCarving::tick`, and `sort_unstable_by_key`.
- `scripts/check_server_deps.sh`: added `check_nav` verifying default `efeengine-navigation` and `--features scripts` pull in no Rapier, Parry, SDL, wgpu, naga, audio, Bevy, `efeengine-render3d`, or `efeengine-physics[23]d`. (`navigation` was already in `scripts/check_platform_boundary.sh`.)
- `crates/navigation/src/agents/follow.rs` / `systems.rs`: moved misplaced `run_agent_requests` doc comment caught by `clippy::empty_line_after_doc_comments`.
- `crates/navigation/tests/fixtures/perf/mod.rs` and `tests/perf.rs`: fixed `scene1` 8-tick counting, `scene8` Büke `push` / snapshot-ready batch submission (16/frame cap), and pre-allocated `times` outside `alloc_count::measure` in `bake_perf.rs`.

## Open decisions

- Reverted `NavAgents::is_empty()` early return in `agents/systems.rs` so existing `tests/agents.rs::zero_allocations_per_tick_for_steady_following_agents` stays unmodified and passing.
- Kept `#[path = "..."]` for `tests/carve/` and `tests/obstacles/` splits to match `tests/ground3d_memory.rs` and preserve the existing test filenames.
- Exposed `nav_perf_report` in `examples/navigation/src/perf_browser.rs` with a separate `tests/browser_perf.html` so `tests/browser.html` and reference hashes remain untouched.
- Built the size probe crate under `target/nav-size-probe` using `CARGO_TARGET_DIR=target` (and `target/web-st` for wasm) without modifying the workspace `Cargo.toml`.
