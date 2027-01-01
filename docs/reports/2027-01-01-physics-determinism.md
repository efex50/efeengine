# Physics determinism and `enhanced-determinism` benchmark (Package C5)

**Date:** 2027-01-01  
**Scope:** Package C5 of `docs/reports/2026-12-31-net-physics-mods.md` (sections 3.9 and 5.4).  
**Tooling:** `tools/physics-bench` (19 fixtures: 10 in 2D, 9 in 3D, including `efeengine-net-physics` predicted characters; snapshot restore excluded because it belongs to C6).  
**Defaults changed:** None. `enhanced-determinism` remains opt-in.

> [!WARNING]
> **Shared-machine timing caveat.** Other agents and builds ran on this 14-logical-CPU Linux host during measurement (`loadavg` varied from `10.62` down to `3.99` over the session). All step times and ratios are rough measurements. Back-to-back alternating runs (`loadavg` `4.11` -> `3.99`) are reported separately from the initial un-interleaved runs for fairer relative comparisons.

---

## 1. Environment

| Item | Value |
|---|---|
| Host | Linux `x86_64`, 14 logical CPUs (`sse`, `sse2`, `sse4.1`, `sse4.2`, `avx`, `avx2`, `fma` present; default Rust target builds only with `sse2`) |
| Compiler | `rustc 1.99.0-nightly (73dc9167f 2026-08-01)`, `cargo 1.99.0-nightly (7c83d4cc0 2026-07-29)` |
| Wasm runtime | Node.js `v22.23.4`, `wasm-bindgen 0.2.130` |
| Installed physics crates | `rapier2d 0.36.1`, `rapier3d 0.36.1`, `parry2d 0.31.1`, `parry3d 0.31.1`, `simba 0.10.2`, `glamx 0.3.1`, `glam 0.33.12` (via `glamx`), `glam 0.34.3` (via `efeengine-core`), `wide 1.8.0` |
| Installed rustup targets | `x86_64-unknown-linux-gnu`, `wasm32-unknown-unknown`, `x86_64-pc-windows-gnu`, `x86_64-pc-windows-msvc`, `aarch64-linux-android`, `x86_64-linux-android` |
| Wasm runner in repo | `scripts/test_wasm_vm.sh` uses `wasm-bindgen-test-runner` in Node.js with `RUSTFLAGS="-C link-arg=-zstack-size=4194304"`; `xtask/src/web.rs` builds single-threaded web wasm with `CARGO_ENCODED_RUSTFLAGS="-Ctarget-feature=-atomics,+bulk-memory"`. For benchmarks without a browser, `tools/physics-bench/run_wasm.mjs` runs `wasm-bindgen --target nodejs` output directly in Node.js. |
| Not measured | Windows x86-64, macOS x86-64/ARM64, Linux ARM64, Android, real browsers (frame rate / long frames), and snapshot size/restore time (C6). |

---

## 2. Installed source audit: `enhanced-determinism` and SIMD

`ROADMAP.md:404` previously said `enhanced-determinism (it excludes SIMD)`. Checking the installed sources shows that is too broad and misses an important distinction between `parry`, `simba`, and `glam`:

- **`rapier2d 0.36.1` (`Cargo.toml:74-76,93`, `src/lib.rs:19-22`) and `rapier3d 0.36.1` (`Cargo.toml:73-75,92`, `src/lib.rs:19-22`)**: `enhanced-determinism` enables `simba/libm_force` and `parry*/enhanced-determinism`, and a `compile_error!` forbids combining `simd8` with `enhanced-determinism`. In `efeengine-physics2d` and `efeengine-physics3d`, `simd8` is never enabled (`default-features = false, features = ["dim2"|"dim3", "f32", "std"]`; note `rapier2d`'s `block-solver` default feature is also off).
- **`parry2d 0.31.1` (`Cargo.toml:77-82,103`, `src/lib.rs:26-30,83-112`) and `parry3d 0.31.1` (`Cargo.toml:79-84,104`, `src/lib.rs:26-30,83-112`)**: the same `compile_error!` rejects `simd8` + `enhanced-determinism`, while without `simd8`, `SimdReal` stays 4-lane `simba::simd::WideF32x4` (`SIMD_WIDTH = 4`). `enhanced-determinism` additionally enables `indexmap` (deterministic maps), `glamx/libm`, `glamx/scalar-math`, and `simba/libm_force`.
- **`simba 0.10.2` (`src/simd/wide_simd_impl.rs:1004-1066`)**: under `libm_force`, `simd_sin`, `simd_cos`, and `simd_sin_cos` stop using `wide`'s SIMD polynomial (which uses `mul_add`) and run per-lane via `libm`.
- **`glamx 0.3.1` (`Cargo.toml`, `src/rot2.rs:67-69`) and `glam 0.33.12` (`Cargo.toml:100`, `src/lib.rs:257,335-395`)**: `glamx` depends on `glam 0.33.x` (resolved to `0.33.12`), separate from `efeengine-core`'s `glam 0.34.3`. `parry*/enhanced-determinism` enables `glamx/scalar-math` and `glamx/libm`, which enables `glam/scalar-math` (disabling SIMD and using native alignment inside `glam 0.33.12`) and `glam/libm`. `glam 0.34.3` in `efeengine-core` is unaffected.

`ROADMAP.md:404` has been updated to match these source facts.

### Real Cargo feature graphs (built separately)

Default (`--no-default-features`, identical crate features on `x86_64-unknown-linux-gnu` and `wasm32-unknown-unknown`):

- `rapier2d v0.36.1`: `alloc`, `dim2`, `f32`, `std`
- `rapier3d v0.36.1`: `alloc`, `dim3`, `f32`, `std`
- `parry2d v0.31.1`: `alloc`, `dim2`, `downcast-rs`, `ena`, `f32`, `hashbrown`, `required-features`, `slab`, `smallvec`, `spade`, `std`
- `parry3d v0.31.1`: `alloc`, `dim3`, `downcast-rs`, `ena`, `f32`, `hashbrown`, `required-features`, `rstar`, `slab`, `smallvec`, `std`
- `simba v0.10.2`: `libm`, `std`, `wide`
- `glamx v0.3.1`: `approx`, `i32`, `nalgebra`, `nostd-libm`, `std`
- `glam v0.33.12` (via `glamx`): `approx`, `approx-05`, `f64`, `i32`, `nostd-libm`, `std`, `u32` (no `scalar-math`, no `libm`)
- `wide v1.8.0`: `std`

`enhanced-determinism` (`--features enhanced-determinism`, identical crate features on `x86_64-unknown-linux-gnu` and `wasm32-unknown-unknown`; separate `CARGO_TARGET_DIR` per build):

- `rapier2d v0.36.1`: adds `enhanced-determinism`
- `rapier3d v0.36.1`: adds `enhanced-determinism`
- `parry2d v0.31.1` / `parry3d v0.31.1`: add `enhanced-determinism`, `indexmap`
- `simba v0.10.2`: adds `libm_force` (`wide` remains enabled)
- `glamx v0.3.1`: adds `libm`, `scalar-math`
- `glam v0.33.12` (via `glamx`): adds `libm`, `scalar-math`
- `wide v1.8.0`: unchanged (`std`)

`efeengine-core`'s `glam v0.34.3` carries `default` (`std`, `all-types`) and `bytemuck` in both builds (no `scalar-math`, no `libm`).

---

## 3. Fixtures and canonical hashing

All 19 fixtures run with fixed seed `0x5EED00C520270101`, fixed insertion order, fixed `dt = 1/60 s`, `10,000` ticks, checkpoints every `100` ticks plus final tick, and `--all-ticks` enabled so `first_diff_tick` has granularity `1` tick.

- 2D (`length_unit = 32.0` px/m): `resting_stack_2d`, `collapsing_stack_2d`, `dynamic_pile_2d`, `joint_chain_2d`, `character_slopes_stairs_2d`, `one_way_platforms_2d`, `character_dynamic_2d`, `events_ordering_2d`, `impulse_explosion_2d`, `predicted_character_2d`.
- 3D (`length_unit = 1.0` m): `resting_stack_3d`, `collapsing_stack_3d`, `dynamic_pile_3d`, `joint_chain_3d`, `character_slopes_stairs_3d`, `character_dynamic_3d`, `events_ordering_3d`, `impulse_explosion_3d`, `predicted_character_3d`.
- State hash: FNV-1a 64-bit over canonicalized `f32` (`-0.0` normalized to `+0.0`; non-finite bit patterns preserved and counted). Every run reported `non_finite_count = 0` for all 19 fixtures.
- Note on `dynamic_pile_3d`: the open-top bin has walls up to `y = 11.0 m` with no ceiling; the periodic upward kick at `tick % 2000 == 0` (and earlier bouncing) ejects a body that falls to `y ≈ -44,000 m` by tick 10,000 (finite, no NaN/Inf). That amplifies tiny early differences into `max_pos_diff = 1.335e4 m` when runs diverge.
- Note on `joint_chain_2d` and `impulse_explosion_2d`: `efeengine-physics2d` does not expose a `Joint2D` component or `explosion()` method, so those two fixtures use `physics.impulse_joints_mut()` and `physics.apply_impulse()`.

---

## 4. Determinism agreement matrix (10,000 ticks, `g=1`)

| Reference | Candidate | Exact matches | Summary |
|---|---|---:|---|
| `native-release-default` (run 1) | `native-release-default` (in-process repeat) | **19/19** | Bit-identical |
| `native-release-default` (process 1) | `native-release-default` (process 2) | **19/19** | Bit-identical |
| `native-release-default` | `native-debug-default` | **19/19** | Bit-identical |
| `native-release-enhanced` (run 1) | `native-release-enhanced` (in-process repeat) | **19/19** | Bit-identical |
| `native-release-enhanced` (process 1) | `native-release-enhanced` (process 2) | **19/19** | Bit-identical |
| `native-release-enhanced` | `native-debug-enhanced` | **19/19** | Bit-identical |
| `wasm32-default` (no `simd128`) | `wasm32-enhanced` (no `simd128`) | **19/19** | Bit-identical |
| `wasm32-enhanced` (no `simd128`) | `wasm32-enhanced-simd128` (`+simd128`) | **19/19** | Bit-identical |
| `native-release-default` (SSE2) | `wasm32-default-simd128` (`+simd128`) | **10/19** | All 7 pure-Rapier 3D + 3 2D (`character_slopes_stairs_2d`, `one_way_platforms_2d`, `predicted_character_2d`) match; 7 2D (`Rot2::angle()` / initial `sync.rs` round-trip) + 2 3D (`character_slopes_stairs_3d`, `predicted_character_3d`) differ |
| `native-release-enhanced` (SSE2) | `wasm32-default` (no `simd128`) | **15/19** | All 7 pure-Rapier 3D + 8/10 2D match |
| `native-release-enhanced` (SSE2) | `wasm32-enhanced` (no `simd128`) | **15/19** | Same exact 4 host-libm fixtures differ |
| `native-release-enhanced` (SSE2) | `wasm32-enhanced-simd128` (`+simd128`) | **15/19** | Same exact 4 host-libm fixtures differ |
| `wasm32-default` (no `simd128`) | `wasm32-default-simd128` (`+simd128`) | **12/19** | All 7 pure-Rapier 3D differ (`glam 0.33.12` SIMD128 vs scalar) |
| `wasm32-default-simd128` | `wasm32-enhanced-simd128` | **12/19** | All 7 pure-Rapier 3D differ (`glam 0.33.12` SIMD128 vs `scalar-math`) |
| `native-release-default` | `native-release-enhanced` | **5/19** | 7 pure-Rapier 3D differ (`glam 0.33.12` SSE2 vs `scalar-math`); 7 2D differ only in `Rot2::angle()` hash (`pos`/`vel` match at all 100 checkpoints) |
| `native-release-default` | `wasm32-default` (no `simd128`) | **3/19** | 7 pure-Rapier 3D + 5 2D (`Rot2::angle()`) + the 4 host-libm fixtures differ |

### Root causes of every observed divergence

1. **`glam 0.33.12` SIMD vs `scalar-math` (all 7 pure-Rapier 3D fixtures):**
   - `native-release-default` (x86-64 SSE2) matches `wasm32-default-simd128` (`+simd128`) bit-for-bit on all 7 pure-Rapier 3D fixtures (`resting_stack_3d`, `collapsing_stack_3d`, `dynamic_pile_3d`, `joint_chain_3d`, `character_dynamic_3d`, `events_ordering_3d`, `impulse_explosion_3d`).
   - `wasm32-default` (no `simd128`, so `glam 0.33.12` falls back to scalar) matches `native-release-enhanced`, `wasm32-enhanced`, and `wasm32-enhanced-simd128` bit-for-bit on all 7 pure-Rapier 3D fixtures.
   - Without `enhanced-determinism`, enabling or disabling `simd128` in the web build changes 3D physics results (`max_pos_diff` up to `25.60 m` in `collapsing_stack_3d`, `15.05 m` in `character_dynamic_3d`, `18.96 m` in `events_ordering_3d`, `1.335e4 m` in `dynamic_pile_3d` after bin ejection). With `enhanced-determinism`, `glam/scalar-math` removes this divergence completely (`wasm32-enhanced` == `wasm32-enhanced-simd128` across 19/19 fixtures).
2. **`glamx::Rot2::angle()` glibc vs `libm::atan2f` (5 non-rotated 2D fixtures + angle hash of the 2 rotated 2D fixtures):**
   - `glamx-0.3.1/src/rot2.rs:68` calls `RealField::atan2(self.im, self.re)`.
   - In `native-release-default` vs `native-release-enhanced`, all 7 diverging 2D fixtures (`resting_stack_2d` tick 10, `collapsing_stack_2d` tick 12, `dynamic_pile_2d` tick 1, `joint_chain_2d` tick 3, `character_dynamic_2d` tick 23, `events_ordering_2d` tick 46, `impulse_explosion_2d` tick 1) had **`max_pos_diff = 0.0` and `max_vel_diff = 0.0` across all 100 checkpoints**; only the hashed angle differed.
   - On `wasm32`, `std` math matches `libm`, so `native-release-enhanced` matched `wasm32-default`, `wasm32-enhanced`, and `wasm32-enhanced-simd128` 100/100 checkpoints on the 5 fixtures without initial rotations.
3. **Host `std::f32` trig outside Rapier (the 4 fixtures that still diverge with `enhanced-determinism` on):**
   - `dynamic_pile_2d` (tick 1; `cp0` diff `0.144 px`, max `267.0 px` at tick 8100 body 0, max vel `247.0 px/s` at tick 6100 body 8) and `impulse_explosion_2d` (tick 1; `cp0` diff `1.298 px`, max `318.9 px` at tick 3700 body 9, max vel `116.4 px/s` at tick 7600 body 9): `crates/physics2d/src/sync.rs:398,502` routes even root bodies (no parent) through `transform_to_local_affine` (`Affine2::from_scale_angle_translation` on `glam 0.34.3`, host `f32::sin_cos`) and `affine_to_pose_scale` (`ux.y.atan2(ux.x)` in `crates/physics2d/src/convert.rs:124`, host `f32::atan2`) before calling `pose_to_rapier`. Both `native-release-default` and `native-release-enhanced` received the glibc initial angle (matching positions/velocities across all checkpoints), while all four `wasm32` builds received the wasm32 initial angle (matching hashes across all four wasm builds).
   - `character_slopes_stairs_3d` (tick 619; `max_pos_diff = 0.0`, `max_vel_diff = 1.192e-7 m/s` at tick 9800): fixture input computes `((tick as f32) * 0.01).sin() * 0.25` via host `f32::sin`.
   - `predicted_character_3d` (tick 24; `max_pos_diff = 1.423e-4 m` at tick 5900, `max_vel_diff = 3.439e-6 m/s` at tick 4100): fixture input computes `((tick as f32) * 0.017).sin() * PI * 0.95` via host `f32::sin`, and `crates/net-physics/src/motor/dim3.rs:375` calls host `yaw.sin_cos()`.
   - Note: `dynamic_pile_3d` and `impulse_explosion_3d` also call `glam 0.34.3` `Quat::from_euler` / `Quat::from_rotation_y` during setup; they happened to match between native and wasm32 on these specific seeded angles, which is not guaranteed for arbitrary angles.

### Divergence details (`native-release-default` vs `wasm32-default`, and `native-release-enhanced` vs `wasm32-enhanced`)

| Fixture | `nat-def` vs `wasm-def` first diff | `max_pos_diff` (tick, body) | `max_vel_diff` (tick, body) | `nat-enh` vs `wasm-enh` first diff | `max_pos_diff` (tick, body) | `max_vel_diff` (tick, body) |
|---|---:|---:|---:|---:|---:|---:|
| `resting_stack_2d` | 10 | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `collapsing_stack_2d` | 12 | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `dynamic_pile_2d` | 1 | `2.670e2` px (8100, 0) | `2.470e2` px/s (6100, 8) | 1 | `2.670e2` px (8100, 0) | `2.470e2` px/s (6100, 8) |
| `joint_chain_2d` | 3 | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `character_slopes_stairs_2d` | — | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `one_way_platforms_2d` | — | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `character_dynamic_2d` | 23 | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `events_ordering_2d` | 46 | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `impulse_explosion_2d` | 1 | `3.189e2` px (3700, 9) | `1.164e2` px/s (7600, 9) | 1 | `3.189e2` px (3700, 9) | `1.164e2` px/s (7600, 9) |
| `predicted_character_2d` | — | `0.000e0` | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `resting_stack_3d` | 1 | `1.091e-8` m (100, 7) | `0.000e0` | — | `0.000e0` | `0.000e0` |
| `collapsing_stack_3d` | 5 | `2.560e1` m (3000, 12) | `8.366e0` m/s (2100, 12) | — | `0.000e0` | `0.000e0` |
| `dynamic_pile_3d` | 1 | `1.335e4` m (10000, 12) | `3.081e2` m/s (4000, 12) | — | `0.000e0` | `0.000e0` |
| `joint_chain_3d` | 1 | `7.753e-2` m (400, 4) | `1.861e-2` m/s (300, 3) | — | `0.000e0` | `0.000e0` |
| `character_slopes_stairs_3d` | 619 | `0.000e0` | `1.192e-7` m/s (9800, 0) | 619 | `0.000e0` | `1.192e-7` m/s (9800, 0) |
| `character_dynamic_3d` | 13 | `1.505e1` m (10000, 3) | `1.523e0` m/s (800, 1) | — | `0.000e0` | `0.000e0` |
| `events_ordering_3d` | 45 | `1.896e1` m (5600, 7) | `1.030e1` m/s (6500, 9) | — | `0.000e0` | `0.000e0` |
| `impulse_explosion_3d` | 1 | `6.300e0` m (9600, 10) | `2.895e0` m/s (100, 7) | — | `0.000e0` | `0.000e0` |
| `predicted_character_3d` | 24 | `1.423e-4` m (5900, 0) | `3.439e-6` m/s (4100, 0) | 24 | `1.423e-4` m (5900, 0) | `3.439e-6` m/s (4100, 0) |

### Final canonical state hashes

| Fixture | `nat-def` | `nat-enh` | `wasm-def` | `wasm-enh` | `wasm-def-simd` | `wasm-enh-simd` |
|---|---|---|---|---|---|---|
| `resting_stack_2d` | `ffff74cf13c515ea` | `b6ebb449409463b3` | `b6ebb449409463b3` | `b6ebb449409463b3` | `b6ebb449409463b3` | `b6ebb449409463b3` |
| `collapsing_stack_2d` | `553fe0b8a9a0e7e5` | `553fe0b8a9a0e7e5` | `553fe0b8a9a0e7e5` | `553fe0b8a9a0e7e5` | `553fe0b8a9a0e7e5` | `553fe0b8a9a0e7e5` |
| `dynamic_pile_2d` | `c30c08730eb43c5e` | `9570e6e7084e0f54` | `700dd174bb854b55` | `700dd174bb854b55` | `700dd174bb854b55` | `700dd174bb854b55` |
| `joint_chain_2d` | `5374ecc97a4b509c` | `eab60518938ab493` | `eab60518938ab493` | `eab60518938ab493` | `eab60518938ab493` | `eab60518938ab493` |
| `character_slopes_stairs_2d` | `f85971efb94409db` | `f85971efb94409db` | `f85971efb94409db` | `f85971efb94409db` | `f85971efb94409db` | `f85971efb94409db` |
| `one_way_platforms_2d` | `d9dbc572e8e5527a` | `d9dbc572e8e5527a` | `d9dbc572e8e5527a` | `d9dbc572e8e5527a` | `d9dbc572e8e5527a` | `d9dbc572e8e5527a` |
| `character_dynamic_2d` | `c463dc9b7a1a1668` | `c463dc9b7a1a1668` | `c463dc9b7a1a1668` | `c463dc9b7a1a1668` | `c463dc9b7a1a1668` | `c463dc9b7a1a1668` |
| `events_ordering_2d` | `967aa96add2f3b76` | `31355bc4953d3210` | `31355bc4953d3210` | `31355bc4953d3210` | `31355bc4953d3210` | `31355bc4953d3210` |
| `impulse_explosion_2d` | `b98d753c7eb90930` | `b09d40c537085849` | `c9a07fed180af312` | `c9a07fed180af312` | `c9a07fed180af312` | `c9a07fed180af312` |
| `predicted_character_2d` | `84dc4d32e0b0561e` | `84dc4d32e0b0561e` | `84dc4d32e0b0561e` | `84dc4d32e0b0561e` | `84dc4d32e0b0561e` | `84dc4d32e0b0561e` |
| `resting_stack_3d` | `982c4eb419382017` | `7b56da4d3b3a2915` | `7b56da4d3b3a2915` | `7b56da4d3b3a2915` | `982c4eb419382017` | `7b56da4d3b3a2915` |
| `collapsing_stack_3d` | `f38e081092ef3784` | `0e6d67cdfa56bac6` | `0e6d67cdfa56bac6` | `0e6d67cdfa56bac6` | `f38e081092ef3784` | `0e6d67cdfa56bac6` |
| `dynamic_pile_3d` | `e88e82919df6796e` | `ec35845bea238794` | `ec35845bea238794` | `ec35845bea238794` | `e88e82919df6796e` | `ec35845bea238794` |
| `joint_chain_3d` | `2d3d1c911f88ded1` | `137a21fa0700efd4` | `137a21fa0700efd4` | `137a21fa0700efd4` | `2d3d1c911f88ded1` | `137a21fa0700efd4` |
| `character_slopes_stairs_3d` | `c5a7d2a0407df844` | `c5a7d2a0407df844` | `c5a7d2a0407df844` | `c5a7d2a0407df844` | `c5a7d2a0407df844` | `c5a7d2a0407df844` |
| `character_dynamic_3d` | `ba012a9714151f8a` | `ba4ab05c16bf1546` | `ba4ab05c16bf1546` | `ba4ab05c16bf1546` | `ba012a9714151f8a` | `ba4ab05c16bf1546` |
| `events_ordering_3d` | `c41fb69fd94bc8f4` | `c131a9800860f435` | `c131a9800860f435` | `c131a9800860f435` | `c41fb69fd94bc8f4` | `c131a9800860f435` |
| `impulse_explosion_3d` | `abcf251c4b978aa9` | `803ec41f89ecf854` | `803ec41f89ecf854` | `803ec41f89ecf854` | `abcf251c4b978aa9` | `803ec41f89ecf854` |
| `predicted_character_3d` | `9785e12003e357e8` | `9785e12003e357e8` | `9785e12003e357e8` | `9785e12003e357e8` | `9785e12003e357e8` | `9785e12003e357e8` |

---

## 5. Step cost (rough, shared host) and binary sizes

### Aggregate total step time across all 19 fixtures × 10,000 ticks

Back-to-back runs in the same load window (`loadavg` `4.11` -> `3.99`):

- **Native x86-64 release (3 alternating rounds):**
  - Round 1: default `846.48 ms`, enhanced `802.01 ms` (`0.947x`, `-5.3%`)
  - Round 2: default `780.19 ms`, enhanced `805.39 ms` (`1.032x`, `+3.2%`)
  - Round 3: default `790.47 ms`, enhanced `796.17 ms` (`1.007x`, `+0.7%`)
- **Wasm32 Node.js release (1 round each, sequential):**
  - `wasm-def` (no `simd128`): `1605.29 ms`
  - `wasm-enh` (no `simd128`): `1708.80 ms` (`1.064x`, `+6.4%` vs `wasm-def`)
  - `wasm-def-simd` (`+simd128`): `1267.47 ms` (`0.790x`, `-21.0%` vs `wasm-def`)
  - `wasm-enh-simd` (`+simd128`): `1365.32 ms` (`1.077x`, `+7.7%` vs `wasm-def-simd`; `0.799x`, `-20.1%` vs `wasm-enh`)

Initial un-interleaved runs (recorded under higher/shifting load, kept for audit):
`native-release-default` `962.65 ms`, `native-release-default-p2` `898.20 ms`, `native-release-enhanced` `858.93 ms`, `native-release-enhanced-p2` `874.32 ms`, `native-debug-default` `37,078.87 ms`, `native-debug-enhanced` `36,392.26 ms`, `wasm32-default` `1882.01 ms`, `wasm32-enhanced` `1801.71 ms`, `wasm32-default-simd128` `1315.64 ms`, `wasm32-enhanced-simd128` `1424.20 ms`.

### Native x86-64 release per-fixture median (3 alternating runs; `p50`/`p95`/`p99` µs, total ms)

| Fixture | Default (`p50`/`p95`/`p99` µs) | Default ms | Enhanced (`p50`/`p95`/`p99` µs) | Enhanced ms | Delta |
|---|---:|---:|---:|---:|---:|
| `resting_stack_2d` | `0.28 / 0.30 / 0.60` | 3.14 | `0.30 / 0.32 / 0.48` | 3.32 | `+5.6%` |
| `collapsing_stack_2d` | `0.31 / 7.38 / 10.91` | 13.91 | `0.32 / 7.42 / 10.35` | 13.37 | `-3.9%` |
| `dynamic_pile_2d` | `0.33 / 12.44 / 15.99` | 21.75 | `0.34 / 12.71 / 16.20` | 22.30 | `+2.5%` |
| `joint_chain_2d` | `3.12 / 4.43 / 5.65` | 32.22 | `3.17 / 4.27 / 6.91` | 32.15 | `-0.2%` |
| `character_slopes_stairs_2d` | `1.98 / 9.73 / 11.09` | 40.23 | `2.03 / 9.96 / 10.06` | 40.55 | `+0.8%` |
| `one_way_platforms_2d` | `3.49 / 6.95 / 8.81` | 37.98 | `3.59 / 6.84 / 9.03` | 38.23 | `+0.7%` |
| `character_dynamic_2d` | `6.11 / 11.47 / 14.80` | 64.79 | `6.39 / 11.72 / 15.40` | 66.37 | `+2.4%` |
| `events_ordering_2d` | `6.93 / 9.38 / 11.85` | 70.22 | `7.12 / 9.89 / 13.37` | 72.31 | `+3.0%` |
| `impulse_explosion_2d` | `0.31 / 12.90 / 16.88` | 23.51 | `0.33 / 12.96 / 17.76` | 23.69 | `+0.8%` |
| `predicted_character_2d` | `0.32 / 2.09 / 3.15` | 6.70 | `0.31 / 2.14 / 3.24` | 6.77 | `+1.0%` |
| `resting_stack_3d` | `0.29 / 0.30 / 0.33` | 3.33 | `0.35 / 0.36 / 0.64` | 3.93 | `+18.0%` |
| `collapsing_stack_3d` | `2.79 / 4.10 / 21.41` | 32.94 | `2.92 / 6.59 / 25.30` | 38.73 | `+17.5%` |
| `dynamic_pile_3d` | `5.12 / 20.05 / 27.22` | 72.82 | `4.85 / 21.08 / 28.93` | 70.98 | `-2.5%` |
| `joint_chain_3d` | `6.66 / 9.98 / 12.40` | 69.39 | `7.05 / 9.62 / 12.67` | 72.47 | `+4.4%` |
| `character_slopes_stairs_3d` | `3.05 / 12.86 / 19.01` | 40.76 | `2.85 / 12.11 / 17.76` | 37.72 | `-7.5%` |
| `character_dynamic_3d` | `8.15 / 23.82 / 29.86` | 102.46 | `7.68 / 23.57 / 28.84` | 97.43 | `-4.9%` |
| `events_ordering_3d` | `11.63 / 14.92 / 18.75` | 112.79 | `12.37 / 16.20 / 20.64` | 121.04 | `+7.3%` |
| `impulse_explosion_3d` | `0.32 / 8.02 / 29.45` | 17.84 | `0.37 / 7.59 / 33.13` | 18.83 | `+5.6%` |
| `predicted_character_3d` | `0.37 / 7.03 / 29.03` | 20.80 | `0.38 / 6.72 / 28.70` | 20.20 | `-2.9%` |

### Wasm32 Node.js release per-fixture (`p50`/`p95`/`p99` µs, total ms; single back-to-back window)

| Fixture | `def` | `enh` | `def+simd128` | `enh+simd128` |
|---|---:|---:|---:|---:|
| `resting_stack_2d` | `1.19/1.67/3.34` (23.64) | `1.19/2.15/3.58` (24.50) | `1.19/2.15/3.58` (24.07) | `1.19/1.67/3.58` (24.13) |
| `collapsing_stack_2d` | `0.71/30.04/43.87` (47.22) | `0.71/29.80/46.97` (48.09) | `0.72/21.46/33.38` (36.19) | `0.72/23.13/36.95` (37.95) |
| `dynamic_pile_2d` | `0.71/28.13/35.76` (43.13) | `0.48/29.33/37.91` (45.88) | `0.48/18.36/28.37` (30.65) | `0.48/20.27/26.94` (32.99) |
| `joint_chain_2d` | `4.29/5.72/9.30` (45.34) | `4.29/7.63/9.78` (46.47) | `4.05/7.39/12.87` (45.60) | `4.53/5.72/9.78` (46.75) |
| `character_slopes_stairs_2d` | `4.05/19.07/25.99` (78.99) | `4.05/18.84/25.75` (81.19) | `3.81/17.64/35.29` (76.91) | `4.05/19.31/26.23` (80.01) |
| `one_way_platforms_2d` | `6.68/13.35/17.64` (68.26) | `6.91/14.54/22.41` (71.53) | `5.48/12.40/17.88` (62.41) | `6.44/13.11/18.60` (69.01) |
| `character_dynamic_2d` | `12.40/24.08/30.04` (133.65) | `13.11/26.23/42.20` (142.26) | `10.01/18.60/30.76` (104.32) | `10.49/20.98/32.66` (113.30) |
| `events_ordering_2d` | `13.59/19.31/24.32` (137.70) | `14.78/20.74/27.89` (149.34) | `10.01/19.79/27.66` (110.46) | `10.97/15.97/24.08` (113.84) |
| `impulse_explosion_2d` | `0.48/29.09/42.20` (49.32) | `0.48/31.23/46.25` (53.23) | `0.48/16.21/23.60` (29.94) | `0.48/17.88/24.56` (32.19) |
| `predicted_character_2d` | `0.48/3.81/5.25` (11.87) | `0.71/4.29/7.63` (14.51) | `0.48/3.58/5.25` (11.63) | `0.71/4.05/5.72` (12.51) |
| `resting_stack_3d` | `0.95/1.19/1.43` (21.64) | `0.95/1.91/2.62` (25.21) | `0.95/1.19/1.43` (20.70) | `0.95/1.19/1.43` (20.68) |
| `collapsing_stack_3d` | `6.91/17.17/113.72` (117.12) | `7.15/22.89/113.25` (121.97) | `4.05/11.44/76.29` (69.74) | `4.53/12.64/74.15` (80.06) |
| `dynamic_pile_3d` | `7.39/51.26/71.76` (139.02) | `8.11/55.31/82.02` (153.92) | `7.63/30.52/43.15` (109.93) | `7.63/31.23/43.39` (110.53) |
| `joint_chain_3d` | `9.30/14.07/23.60` (98.87) | `9.78/14.54/24.56` (104.30) | `8.82/11.44/22.41` (92.90) | `9.30/13.83/22.65` (97.16) |
| `character_slopes_stairs_3d` | `5.01/20.74/30.99` (66.18) | `5.25/21.46/31.71` (68.82) | `4.77/20.03/30.52` (65.18) | `5.48/23.13/34.81` (74.71) |
| `character_dynamic_3d` | `14.54/46.97/56.51` (194.63) | `15.50/50.07/61.75` (208.92) | `11.92/34.57/42.68` (147.74) | `12.88/38.39/53.17` (164.00) |
| `events_ordering_3d` | `27.18/36.72/45.06` (254.67) | `28.13/40.05/50.78` (270.36) | `17.17/23.84/30.76` (171.84) | `19.31/26.23/33.62` (193.09) |
| `impulse_explosion_3d` | `0.48/24.32/79.16` (43.83) | `0.71/25.03/83.21` (45.64) | `0.71/11.44/41.72` (26.48) | `0.71/10.97/48.16` (26.88) |
| `predicted_character_3d` | `0.72/9.78/36.48` (30.21) | `0.72/10.49/42.91` (32.66) | `0.71/10.01/38.15` (30.78) | `0.72/11.92/43.39` (35.56) |

### Binary and Wasm artifact sizes (release, debuginfo off, uncompressed)

| Artifact | Bytes | MiB | Delta vs default |
|---|---:|---:|---:|
| `target/release/physics-bench` (default) | 15,601,248 | 14.88 | — |
| `target/native-enhanced/release/physics-bench` (enhanced) | 15,988,168 | 15.25 | `+386,920` (`+2.48%`) |
| `physics_bench_bg.wasm` (default, no `simd128`) | 10,259,894 | 9.78 | — |
| `physics_bench_bg.wasm` (enhanced, no `simd128`) | 10,371,931 | 9.89 | `+112,037` (`+1.09%`) |
| `physics_bench_bg.wasm` (default, `+simd128`) | 10,320,392 | 9.84 | `+60,498` (`+0.59%`) |
| `physics_bench_bg.wasm` (enhanced, `+simd128`) | 10,244,924 | 9.77 | `-14,970` (`-0.15%` vs `default`; `-75,468` / `-0.73%` vs `default+simd128`) |

Note: these artifacts include `efeengine-core`, `efevm`, `serde_json`, both physics crates, and `efeengine-net-physics`.

---

## 6. Commands run

```sh
# Tests & checks
cargo test -j 2 -p physics-bench --no-default-features
cargo test -j 2 -p physics-bench --features enhanced-determinism
cargo fmt -p physics-bench -- --check
cargo clippy -p physics-bench --all-targets -j 2
CARGO_ENCODED_RUSTFLAGS="-Ctarget-feature=-atomics,+bulk-memory" \
  cargo check -j 2 -p physics-bench --target wasm32-unknown-unknown --no-default-features

# Native release default (built earlier in this worktree) + enhanced (separate target dir)
CARGO_TARGET_DIR=target/native-enhanced CARGO_PROFILE_RELEASE_DEBUG=0 \
  cargo build --release -j 2 -p physics-bench --features enhanced-determinism --bin physics-bench
target/native-enhanced/release/physics-bench run --label native-release-enhanced --repeat-in-process --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-enhanced-native.txt \
  --feature-graph-cmd "cargo tree -p physics-bench --features enhanced-determinism -e features -i <crate>" \
  --out target/physics-bench-results/native-release-enhanced.json
target/native-enhanced/release/physics-bench run --label native-release-enhanced-p2 --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-enhanced-native.txt \
  --feature-graph-cmd "cargo tree -p physics-bench --features enhanced-determinism -e features -i <crate>" \
  --out target/physics-bench-results/native-release-enhanced-p2.json

# Native debug default (`target/debug/physics-bench`, built with `cargo build -j 2 -p physics-bench --no-default-features --bin physics-bench`)
# Executed in 5 fixture batches under `--all-ticks` to stay inside a 30 s shell limit, then merged into `native-debug-default.json` with `tree-default-native.txt` attached.

# Native debug enhanced (separate target dir)
CARGO_TARGET_DIR=target/native-debug-enhanced \
  cargo build -j 2 -p physics-bench --features enhanced-determinism --bin physics-bench
target/native-debug-enhanced/debug/physics-bench run --label native-debug-enhanced --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-enhanced-native.txt \
  --feature-graph-cmd "cargo tree -p physics-bench --features enhanced-determinism -e features -i <crate>" \
  --out target/physics-bench-results/native-debug-enhanced.json

# Wasm32 release builds (separate target dirs per feature/RUSTFLAGS combination)
# 1) default (no simd128): target/wasm-bench/pkg-default (built earlier in this worktree)
# 2) enhanced (no simd128):
RUSTFLAGS="-C link-arg=-zstack-size=4194304" CARGO_TARGET_DIR=target/wasm-bench-enhanced CARGO_PROFILE_RELEASE_DEBUG=0 \
  cargo build --release -j 2 --target wasm32-unknown-unknown --lib -p physics-bench --features enhanced-determinism
wasm-bindgen --target nodejs --out-dir target/wasm-bench-enhanced/pkg-enhanced \
  target/wasm-bench-enhanced/wasm32-unknown-unknown/release/physics_bench.wasm
node tools/physics-bench/run_wasm.mjs --pkg target/wasm-bench-enhanced/pkg-enhanced --label wasm32-enhanced --all-ticks \
  --feature-graph-file target/physics-bench-results/tree-enhanced-wasm32.txt \
  --feature-graph-cmd "cargo tree -p physics-bench --target wasm32-unknown-unknown --features enhanced-determinism -e features -i <crate>" \
  --out target/physics-bench-results/wasm32-enhanced.json
# 3) default + simd128: same with -C target-feature=+simd128, CARGO_TARGET_DIR=target/wasm-bench-def-simd, --no-default-features
# 4) enhanced + simd128: same with -C target-feature=+simd128, CARGO_TARGET_DIR=target/wasm-bench-enh-simd, --features enhanced-determinism

# Comparisons
target/release/physics-bench compare <ref.json> <cand.json> --out <diff.json>
```

### Commands for unmeasured platforms (not run here)

- **Windows x86-64:**
  ```powershell
  $env:CARGO_PROFILE_RELEASE_DEBUG="0"
  cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench
  target\release\physics-bench.exe run --label win-x86_64-default --repeat-in-process --all-ticks --out win-default.json
  $env:CARGO_TARGET_DIR="target\native-enhanced"
  cargo build --release -j 2 -p physics-bench --features enhanced-determinism --bin physics-bench
  target\native-enhanced\release\physics-bench.exe run --label win-x86_64-enhanced --repeat-in-process --all-ticks --out win-enhanced.json
  ```
- **macOS x86-64 / ARM64:**
  ```sh
  CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench
  target/release/physics-bench run --label macos-default --repeat-in-process --all-ticks --out macos-default.json
  CARGO_TARGET_DIR=target/native-enhanced CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --features enhanced-determinism --bin physics-bench
  target/native-enhanced/release/physics-bench run --label macos-enhanced --repeat-in-process --all-ticks --out macos-enhanced.json
  ```
- **Linux ARM64:**
  ```sh
  CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --no-default-features --bin physics-bench
  target/release/physics-bench run --label linux-arm64-default --repeat-in-process --all-ticks --out linux-arm64-default.json
  CARGO_TARGET_DIR=target/native-enhanced CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -j 2 -p physics-bench --features enhanced-determinism --bin physics-bench
  target/native-enhanced/release/physics-bench run --label linux-arm64-enhanced --repeat-in-process --all-ticks --out linux-arm64-enhanced.json
  ```

---

## 7. Recommendation

1. **Keep `enhanced-determinism` opt-in by default** (matching section 3.9 and O12). The authoritative-server model does not require bit-identical simulation on clients, and ARM64/Windows/macOS/browser runs are still unmeasured.
2. **Enable `enhanced-determinism` for profiles that replay or compare simulations across x86-64 and wasm32** (especially if the web build ever enables `+simd128`). On this host:
   - Aggregate CPU cost stays below section 3.9's 10% review threshold (`~0–3%` noise band on native x86-64, `+6.4%` on wasm32 without `simd128`, `+7.7%` on wasm32 with `+simd128`). Two individual small 3D fixtures (`resting_stack_3d`, `collapsing_stack_3d`) spiked to `+17.5–18.0%` natively on this loaded host; re-measure on an idle host if those workloads dominate a game.
   - Artifact size impact is small (`+2.48%` native binary, `+1.09%` / `-0.73%` wasm32).
   - It eliminates 100% of the Rapier/Parry/glamx divergence observed between x86-64 and wasm32 (including `+simd128`), achieving 19/19 match across `wasm32` SIMD vs scalar and 15/19 match between x86-64 and wasm32 (with the remaining 4 fixtures diverging solely due to host `std::f32` trig outside Rapier).
   - `+simd128` on wasm32 cuts total step time by **~20%** (`-21.0%` default, `-20.1%` enhanced) and stays bit-identical to non-SIMD wasm32 when `enhanced-determinism` is enabled.
3. **Follow-up items (outside C5 scope, not changed here):**
   - `crates/physics2d/src/sync.rs:398,502`: root 2D bodies currently round-trip `Transform.rotation` through `Affine2` (`glam 0.34.3` `f32::sin_cos`) and `affine_to_pose_scale` (`f32::atan2` at `crates/physics2d/src/convert.rs:124`), causing `dynamic_pile_2d` and `impulse_explosion_2d` to diverge at tick 1 across OS libm even with `enhanced-determinism` enabled. Passing `(t.position, t.rotation)` directly for root bodies avoids that round-trip.
   - `crates/net-physics/src/motor/dim3.rs:375`: calls host `yaw.sin_cos()`, so cross-platform `predicted_character_3d` bit-equality also needs deterministic trig outside Rapier (and deterministic caller inputs).
   - Measure Windows, macOS, Linux ARM64, and real browsers (plus `C6` snapshot restore) before turning `enhanced-determinism` on globally.

---

## After the fixes (same day)

Our own code no longer calls the platform's `sin`, `cos`, `tan`, `acos` or `atan2` on the way into the simulation: `physics2d`, `physics3d` and `net-physics` use `libm` always, not only with the feature. On this machine glibc and `libm` differ in the last bit for 47 of 1,999 angles with `sin`/`cos`, and for 323 of 1,999 points with `atan2`. A 2D body or collider without a parent keeps the angle the game wrote instead of taking it through a matrix.

| Native x86-64 release against wasm32 (Node.js, no `simd128`), 10,000 ticks, every tick compared | Before | After |
|---|---:|---:|
| `enhanced-determinism` | 15/19 | **19/19** |
| default | 3/19 | 5/19 |

In the default configuration positions and velocities of all ten 2D fixtures agree at every checkpoint; seven of them still differ only in the angle Rapier computes itself. The 3D differences come from SIMD in `glam` 0.33 and need the feature.

**A bug this uncovered:** `StaticCollision2d::content_hash`, which `geometry_digest_2d` puts into the handshake, contained angles from the platform's `atan2`. A browser could be refused by a native server because of the same turned wall. The digest now has the same value on both (test `digest_of_turned_walls_is_the_same_on_every_platform`). In 3D the rotation is the game's own quaternion, often made with the platform's sine: the digest rounds it to steps of 2^-14, which hides last-bit differences except in the rare case that a value lies exactly between two steps.

Left as they are: `Transform::affine` and `GlobalTransform` of the engine core (drawing), `slerp` and the smoothing of remote bodies (drawing), and the change detection of attached 2D colliders. Angles that a game computes itself with `f32::sin` can still differ; use `libm` there if two platforms must agree. Windows, macOS, ARM and real browsers are still not measured, and the times were not measured again in a quiet machine.
