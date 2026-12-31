# efeengine-particles

Shared deterministic particle spawn clock and opt-in 2D CPU particle emitter plugin (native, headless and `wasm32`).

| Field | Value |
|---|---|
| Path | `crates/particles` (package `efeengine-particles`) |
| Default features | `d2` (enables `efeengine-core` with `client`) |
| Used by | `efeengine-render3d` (`default-features = false`, `spawn` only), `examples/coin_dash`, `efeengine-gamewiki` |

## Layout

```text
crates/particles/
├── Cargo.toml
├── structure.md
├── src/
│   ├── lib.rs        # Crate header, platform-boundary & unwrap_used lints, re-exports
│   ├── spawn.rs      # Core-free RNG (SplitMix64), SpawnClock, SpawnBatch, range helpers
│   ├── component.rs  # ParticleEmitter2D (#[script_component]), limits, PARTICLE_QUAD_RANK (10)
│   ├── sim.rs        # SoA EmitterPool (swap_remove), CullBounds, step_emitter, emit_emitter_quads
│   ├── pool.rs       # Particles2D resource (cap scaling, pool cleanup, camera culling, Quads2D push)
│   ├── scripting.rs  # engine.particles2d namespace: burst, clear, count, caps, reload guards
│   └── plugin.rs     # Particles2DPlugin and system name constants
└── tests/
    ├── particles2d.rs # Simulation, culling, limits, SDL & wgpu pixels, API-closed, layout
    ├── scripting.rs   # Real Büke scripts, mod permissions, call caps, queue order, hot reload
    └── perf.rs        # 10,000 live particles step + extract timing and zero-alloc steady frame
```

## Module graph (acyclic DAG)

`spawn`, `component` -> `sim` -> `pool` -> `scripting` -> `plugin`.

`spawn` has no dependency on `efeengine-core`. Everything 2D is gated behind the default `d2` feature.

## Schedule order

- `PreUpdate`: `particles2d_script_pump` (`order::PHYSICS - 1`) — drops unloaded/reloaded mod ops, sorts remaining ops by `(module_id, seq)`, applies `burst` and `clear`.
- `PostUpdate`: `particles2d_step` (`order::TRANSFORM + 10`) — frees pools of despawned entities or removed components, enforces per-emitter (8,192) and global (32,768, one fair ceiling for all emitters) caps, steps emitters, syncs script `count` table.
- `Stage::RenderExtract`: `particles2d_extract` (`order::USER + 50`) — collects main + secondary cameras from `RenderFrame`, culls by particle circumradius, pushes one `Quads2D` batch per visible emitter at rank `10`.

## Key design notes

- `ParticleEmitter2D` is `#[script_component]` (POD, 116 bytes, align 4). Zero fields are safe for scripts: `max_particles = 0` means `256`, `paused = 0` runs, `additive = 0` uses alpha blend, `local_space = 0` emits in world space. `size`, `color_start` and `color_end` have no hidden defaults and must be set.
- `step_emitter` uses exact constant-acceleration kinematics when `drag == 0.0` and closed-form exponential damping when `drag > 0.0` (with Taylor expansion for `drag * dt < 1e-4`).
- `engine.particles2d` is NOT exempted from mod permissions: mods must declare `"engine.particles2d"` (or `"engine"`). Untrusted mods are capped at `256` calls per frame (`burst`, `clear`, `count`).
