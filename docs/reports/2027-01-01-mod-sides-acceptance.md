# Mod system sides — acceptance suite (A6)

Design reference: [`docs/reports/2026-12-31-net-physics-mods.md`](2026-12-31-net-physics-mods.md), sections 1.3–1.7.

Status: **Complete.** Native tests, the server build and the browser page (Chromium and Firefox) passed on 2027-01-01.

## 1. Acceptance matrix and proof table

### Required matrix (section 1.7)

Four counters per mod (`server_tick` `Server`, `client_tick` `Client`, `hybrid_tick` `Hybrid`, untagged `frame`), run for 10 frames per role (`Server`: `[10, 0, 10, 10]`, `Client`: `[0, 10, 10, 10]`, `None`: `[10, 10, 10, 10]`), **before and after reload**.

| Matrix row | Initial inventory | Proof (file::test) |
|---|---|---|
| Büke folder | Partial (`systems_pack_tests.rs::buke_sides_run_by_role_from_folder_and_package`, 3 frames, no reload) | `crates/core/tests/mod_sides/main.rs::matrix_buke_folder_and_package_before_and_after_reload` (10 frames, all 3 roles, cold + warm cache, in-place reload + full unload/load) |
| Büke packed `.efmod` | Partial (`systems_pack_tests.rs::buke_sides_run_by_role_from_folder_and_package`, 3 frames, no reload) | `crates/core/tests/mod_sides/main.rs::matrix_buke_folder_and_package_before_and_after_reload` (10 frames, all 3 roles, cold + warm cache, `watch_package` + full unload/load) |
| EFA folder | Partial (`system_sides_reload/main.rs::metadata_only_reload_folder_package_and_reload_mod_by_role`, 1 frame, no legacy `frame`) | `crates/core/tests/mod_sides/main.rs::matrix_efa_folder_and_package_before_and_after_reload` (10 frames, 4 counters, all 3 roles, cold + warm disk cache, in-place reload + full unload/load) |
| EFA package `.efmod` | Partial (`metadata_only_reload_folder_package_and_reload_mod_by_role`, raw EFVM builder, 1 frame; `efescript/tests/pack.rs::cli_pack_and_inspect_efa_systems_format_2_and_untagged_format_1`, pack/inspect only) | `crates/core/tests/mod_sides/main.rs::matrix_efa_folder_and_package_before_and_after_reload` (EFA-compiled `.efmod`, 10 frames, 4 counters, all 3 roles, `watch_package` + full unload/load) |
| C translated to EFVM | Missing (`efescript/tests/guest_wasm.rs::c_guest_compiles_with_clang_when_available` checks ABI only; `efa/src/mod_folder/tests.rs::wasm_build_mod_validates_frame_and_entity_systems` validates only) | `crates/core/tests/mod_sides/main.rs::matrix_c_wasm_translated_before_and_after_reload` (checked-in `fixtures/c_counter.wasm` compiled from `fixtures/c_src/mod.c`; requires `--features wasm-mods`, no clang needed at test time; folder + packed `.efmod`, cold + warm disk cache, in-place reload + full unload/load, all 3 roles) |
| Rust/Wasm translated to EFVM | Missing (`efescript/tests/guest_wasm.rs::rust_guest_compiles_and_follows_the_abi` checks ABI only) | `crates/core/tests/mod_sides/main.rs::matrix_rust_wasm_translated_before_and_after_reload` (checked-in `fixtures/rust_counter.wasm` compiled from `fixtures/rust_src/`; requires `--features wasm-mods`, no wasm32 target needed at test time; folder + packed `.efmod`, cold + warm disk cache, in-place reload + full unload/load, all 3 roles) |
| Raw EFVM with `ModOptions` | Partial (`system_sides.rs::matrix_raw_efvm_with_mod_options`, before reload only) | `crates/core/tests/mod_sides/main.rs::matrix_raw_efvm_before_and_after_reload` (10 frames, all 3 roles, before + after `watch_module` reload + `unload_module` and reload) |
| Attached entity scripts | Partial (`system_sides.rs::matrix_prepacked_package_serial_and_parallel`, before reload only; `system_sides_reload/main.rs::attached_scripts_rebind_on_disappear_return_kind_side_and_rollback`, Client only) | `crates/core/tests/mod_sides/main.rs::matrix_attached_entity_scripts_before_and_after_reload` (all 4 entity entries `srv_ent`, `cli_ent`, `hyb_ent`, `leg_ent`, all 3 roles, 10 frames, `Script.state`, before + after `watch_package` and `unload_mods` + reload) |
| Cold and warm package cache | Partial (`systems_pack_tests.rs::efa_build_folder_matches_in_memory_and_survives_stale_disk_cache`, `wasm_build_folder_survives_stale_disk_cache`, `buke_build_folder_matches_in_memory_and_invalidates_on_decorator_and_toml_changes` check stats only) | `crates/core/tests/mod_sides/main.rs::matrix_warm_package_read_cache` (cold `mem_misses=1, decodes=1` vs warm `mem_hits=1, decodes=1`) plus cold/warm folder caches in `matrix_buke_...`, `matrix_efa_...`, `matrix_c_wasm_...`, `matrix_rust_wasm_...` |
| In-place reload | Partial (`system_sides.rs::reload_package_and_raw_watch_preserve_and_swap_systems`, Client only; `metadata_only_reload_folder_package_and_reload_mod_by_role`, 1 frame) | Covered across all 3 roles and 10 frames in `matrix_buke_...`, `matrix_efa_...`, `matrix_c_wasm_...`, `matrix_rust_wasm_...`, `matrix_raw_efvm_...`, `matrix_attached_entity_scripts_...`, and `matrix_serial_and_parallel_multi_lane_...` |
| Full unload + load | Missing explicit `unload_mods` + reload on 4-counter matrix | Covered with explicit `unload_mods` (and `unload_module` for raw EFVM) + fresh load across all 3 roles and 10 frames in `matrix_buke_...`, `matrix_efa_...`, `matrix_c_wasm_...`, `matrix_rust_wasm_...`, `matrix_raw_efvm_...`, `matrix_attached_entity_scripts_...`, and `matrix_serial_and_parallel_multi_lane_...` |
| Serial and parallel script execution | Partial (`system_sides.rs::matrix_prepacked_package_serial_and_parallel` only loads 1 module so `lanes.len() == 1` and never enters the parallel branch at `system.rs:500`; `parallel_lanes_with_independent_and_dependent_sided_mods` checks 2 lanes, 5 frames, no `None`, no legacy `frame`, no reload) | `crates/core/tests/mod_sides/main.rs::matrix_serial_and_parallel_multi_lane_before_and_after_reload` (asserts `lanes().len() == 2`, runs `Threads::Single` and `Threads::Fixed(4)` across all 3 roles, 10 frames before + after in-place reload and unload/load) |
| Browser runtime build (prepacked `.efmod`) | Missing | Written: `examples/native_mod/mods/mod_sides/`, `examples/native_mod/src/mod_sides.rs`, `examples/native_mod/tests/web/{mod_sides.efmod, mod_sides.html, run_mod_sides.mjs}`. Native check: `examples/native_mod/tests/mod_sides.rs::committed_mod_sides_efmod_is_up_to_date_and_matches_expected_counters`. **Chromium and Firefox: passed, same counters as native.** |

### Additional tests (section 1.7)

| Requirement | Initial inventory | Proof (file::test) |
|---|---|---|
| Only the side in `mod.toml` changes while module bytes stay equal | Proven | `crates/core/tests/system_sides_reload/main.rs::metadata_only_reload_folder_package_and_reload_mod_by_role`; `crates/core/src/engine/scripting/packages/systems_pack_tests.rs::efa_build_folder_matches_in_memory_and_survives_stale_disk_cache` |
| Only a Büke decorator changes | Proven | `crates/core/tests/system_sides_reload/tasks.rs::watched_buke_source_reload_by_role_with_sleeping_tasks`; `crates/core/src/engine/scripting/packages/systems_pack_tests.rs::buke_game_script_sides_run_by_role_and_follow_a_reload`, `buke_build_folder_matches_in_memory_and_invalidates_on_decorator_and_toml_changes` |
| Reload while a task of a disabled side sleeps (must not resume on wrong side, must not leak) | Partial (behavior proven; no leak stress check) | Behavior: `crates/core/tests/system_sides.rs::tasks_inherit_side_cancel_on_role_switch_and_reload`, `crates/core/tests/system_sides_reload/tasks.rs::sleeping_tasks_cancelled_on_metadata_reload_and_preserved_on_skip`, `watched_buke_source_reload_by_role_with_sleeping_tasks`. Leak check (80 cycles > `DEFAULT_MAX_TASKS = 64`): `crates/core/tests/mod_sides/additional.rs::reload_with_sleeping_disabled_side_task_does_not_resume_or_leak` |
| Role switch with outstanding tasks and attached script instances | Partial (split across two tests; not all 4 scripts + 3 task sides together) | `crates/core/tests/mod_sides/additional.rs::role_switch_with_outstanding_tasks_and_attached_scripts` (all 4 attached scripts + sleeping Server, Client, Hybrid tasks across `Server -> Client -> None -> Server`); also `crates/core/tests/system_sides.rs::role_switch_resets_entity_state_and_preserves_globals` and `tasks_inherit_side_cancel_on_role_switch_and_reload` |
| Duplicate exports, aliases, malformed signatures, conflicting annotations | Proven | `crates/efemod/tests/systems.rs::manifest_limits_names_reserved_and_duplicates`, `validate_systems_enforces_all_module_rules`, `strict_json_shape_for_systems`, `never_panics_on_mutated_format2_manifests`; `crates/core/tests/system_sides.rs::invalid_mod_options_systems_rejected_without_consuming_slot`; `crates/efa/src/mod_folder/tests.rs::mod_toml_rejects_bad_system_entries`, `buke_systems_flow_into_manifest_and_reject_mod_toml_collisions`; `crates/buke/tests/system_sides.rs::diagnostics_with_positions_for_every_invalid_use` |
| Explicitly declared `frame` runs once, not twice | Proven | `crates/core/tests/system_sides.rs::explicit_frame_runs_once_in_declared_order` |
| Body exhausting shared budget suppresses following systems of that mod and not those of other mods | Partial (single mod only) | `crates/core/tests/mod_sides/additional.rs::budget_exhaustion_suppresses_only_same_mod_systems` (hog + same-lane provider + separate-lane mod); also `crates/core/tests/system_sides.rs::shared_budget_and_disabled_systems_skip_budget` |
| Invalid replacement metadata leaves previous module running with its state | Partial (did not assert global counter or `Script.state`) | `crates/core/tests/mod_sides/additional.rs::invalid_replacement_metadata_preserves_state_and_plan` (asserts global counter, `Script.state`, generation, version, and plan survive invalid `watch_package` and `reload_mod`); also `crates/core/tests/system_sides_reload/main.rs::invalid_replacements_keep_old_plan_and_refuse_raw_package_paths` |
| Golden bytes of format 1 unchanged | Proven | `crates/efemod/tests/systems.rs::format1_golden_bytes_are_unchanged` |
| Old reader (format 1 only) rejects format 2 | Missing | `crates/efemod/tests/systems.rs::format1_only_reader_rejects_format2_package` (reads real packed format-2 container for both mixed and explicit-`Hybrid`-only manifests, checks `manifest.json` declares `format_version: 2`, and checks a strict format-1-only gate modeled on pre-A1 `Manifest::from_json` rejects it; no pre-A1 binary exists in this tree; the real reader before A1, `656ba3ee^:crates/efemod/src/manifest.rs:327`, refuses every version except 1 in the same way) |
| Server-only build has no window, GPU or audio dependency | Partial (`scripts/check_server_deps.sh` left out audio crates and `efeengine-core` itself; both added) | `scripts/check_server_deps.sh` (runs in CI) checks window, GPU, and audio crates (`sdl3`, `sdl3-sys`, `sdl3-src`, `wgpu`, `wgpu-*`, `naga`, `raw-window-handle`, `pollster`, `efeengine-audio`, `opus`, `lewton`, `cpal`, `rodio`, `symphonia`, `alsa`) for `efeengine-core --no-default-features --features server,efa,buke`, `server_demo`, and `net_game --no-default-features --features server` — all clean (exit 0). |

### Security-relevant edge cases (Work list 5)

| Case | Initial inventory | Proof (file::test) |
|---|---|---|
| Client loading a mod cannot run its Server systems by sending anything | Missing | `crates/core/tests/mod_sides/security.rs::client_cannot_trigger_server_systems_via_events_or_inputs` (broadcast `ScriptEvent`, targeted `TargetedScriptEvent`, and attached `Script` on `Client` leave Server frame and entity counters at `0` and `Script.state` at `0`) |
| Role change Client -> Server in one process starts Server systems only on the next frame boundary, in declared order | Missing | `crates/core/tests/mod_sides/security.rs::role_change_client_to_server_starts_on_next_frame_boundary_in_order` (flips `Role` in `Stage::Update` after `script_system`; frame 1 runs only `c1`, frame 2 runs `s1`, `s2`, `s3` in exact declared order) |
| Two mods with the same system name do not mix | Missing | `crates/core/tests/mod_sides/security.rs::two_mods_with_same_system_name_do_not_mix` (two mods both export `tick` and `ent` with opposite sides; checked across all 3 roles with `Threads::Fixed(4)`) |
| Dependent calls a provider function on a side where the provider's own systems are off | Partial (`parallel_lanes_with_independent_and_dependent_sided_mods`, 5 frames, no `None`) | `crates/core/tests/mod_sides/security.rs::dependent_calls_provider_function_when_provider_systems_disabled` (10 frames across `Server`, `Client`, `None`; provider's `Server` system is off on `Client` while dependent's `Client` system receives `compute(7) == 107`) |

## 2. Bugs found and fixed

No engine bugs were found by the acceptance suite; all engine code under `crates/core/src/`, `crates/efemod/src/`, `crates/efa/src/`, `crates/buke/src/`, and `crates/buke-rt/src/` remained unchanged.

Test-authoring mistakes corrected during development:
- `trigger_reload` helper (`crates/core/tests/mod_sides/common.rs`): `script_reload` runs in `Stage::PreUpdate` before `Time` advances by that frame's `dt`, so a single `run_frames(1, 0.3)` after 10 `DT` frames checked `game_time = 0.167 < 0.25`. Advancing once at `0.3` and then running one frame at `DT` triggers the reload deterministically.
- `role_switch_with_outstanding_tasks_and_attached_scripts`: when `SrvEnt` re-enters eligibility at `Script.state == 0`, frame 1 runs `ready()` and frame 2 runs `update()`, so `hit(201)` fires once in 2 frames, not twice.
- `matrix_buke_folder_and_package_before_and_after_reload`: moved `TempDir` inside the `for role` loop so the second role iteration did not pick up `buke_pkg.efmod` written into the same directory by the first iteration.

## 3. Differences between design (section 1) and implemented code

- **Format 3 already exists:** section 1.4 proposed reserving `format_version = 3` for future native packages; the implemented `efemod` reader/writer already supports format 3 (with `native` and `permissions.native = true`). Format 1 and 2 rules match section 1.4.
- **No pre-A1 binary for "old reader":** `efemod` was updated in A1 to read formats 1, 2, and 3, so `format1_only_reader_rejects_format2_package` verifies the real packed container's `manifest.json` (`"format_version": 2`, including explicit `Hybrid`-only) against a strict format-1-only gate matching the pre-A1 `Manifest::from_json` check.
- **Single-lane vs multi-lane in existing test:** `crates/core/tests/system_sides.rs::matrix_prepacked_package_serial_and_parallel` passes `Threads::Fixed(4)` with only 1 loaded mod, so `system.rs:500` (`self.lanes.len() > 1`) stays serial. The new `matrix_serial_and_parallel_multi_lane_before_and_after_reload` loads 2 independent mods and asserts `lanes().len() == 2`.
- **`efescript pack` sidecar `.efapi`:** packing `examples/native_mod/mods/mod_sides` writes `examples/native_mod/tests/web/mod_sides.efapi` alongside `mod_sides.efmod`; the redundant sidecar was removed and is not committed.

## 4. Design decisions

- **Checked-in `.wasm` fixtures under `crates/core/tests/mod_sides/fixtures/` behind `--features wasm-mods`:** keeps `crates/core/Cargo.toml` free of any new dependency (zero runtime and zero dev dependency additions) while exercising the real `efe-wasm` translator path without requiring `clang` or the `wasm32` target at test time.
- **Minimal standalone `rust_src/Cargo.toml` (`[workspace]`, `#![no_std]`, zero deps):** keeps the root workspace and `Cargo.lock` untouched and reproduces the 560-byte `rust_counter.wasm` deterministically offline.
- **Browser page inside `examples/native_mod` (`--no-default-features` headless wasm32):** reuses an existing crate that already has `wasm-bindgen`, `serde_json`, `efa`, `buke`, and `tests/web/run.mjs` without adding a new example crate or pulling `wgpu`/UI into the mod-sides browser runner.
- **Dedicated `test.efapi` namespace for `mod_sides.efmod`:** keeps the committed browser package independent of unrelated `engine.log` documentation changes, and `examples/native_mod/tests/mod_sides.rs` verifies both `test.efapi` and `mod_sides.efmod` are up to date (with `EFE_BLESS=1` documented only if `test.efapi` changes).
- **80-cycle leak test over `DEFAULT_MAX_TASKS = 64`:** proves sleeping disabled-side task cancellation and reload cleanup never leak task/fiber slots without adding any public inspection API to `Engine`.

## 5. Browser test

- Prepacked fixture source: `examples/native_mod/mods/mod_sides/{mod.toml, src/main.buke, test.efapi}`
- Committed package: `examples/native_mod/tests/web/mod_sides.efmod` (822 bytes)
- Regeneration command (verified byte-identical to `build_mod` + `Package::write_with_roots`):
  ```sh
  cargo run --offline -p efescript -- pack examples/native_mod/mods/mod_sides \
    --api examples/native_mod/mods/mod_sides/test.efapi \
    -o examples/native_mod/tests/web/mod_sides.efmod
  ```
  (Remove the generated sidecar `examples/native_mod/tests/web/mod_sides.efapi` if not wanted.)
- Runner: `node examples/native_mod/tests/web/run_mod_sides.mjs [chromium firefox ...]` (page: `examples/native_mod/tests/web/mod_sides.html`; builds `native_mod` headless for `wasm32-unknown-unknown` with `--no-default-features`).
- Result on 2027-01-01, Chromium and Firefox: `server [10,0,10,10]`, `client [0,10,10,10]`, no role `[10,10,10,10]`, no page errors.

## 6. Also done

- Updated `docs/MOD_LOADING.md` to explicitly state untagged `frame`/`@script` default to `Hybrid`, sides schedule automatic execution rather than blocking provided functions, budget exhaustion does not affect other mods, and linked this report.
- Updated `docs/gamewiki/buke/mods.md` with a `## System sides` section and role table (was previously absent).
- Updated `docs/buke/game-scripts.md` to state untagged `frame`/`@script` default to `Hybrid` and `init` is role-neutral.
- Updated `crates/core/structure.md` and `crates/efemod/structure.md` for the new tests.
