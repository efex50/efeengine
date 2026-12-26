# Shader mods for 2D games

**Status:** accepted 2026-12-26. Part 1 (the review sheet) wins over part 2 (the first design). Written by an architecture model from the source; nothing in it was run.

---

# Part 1

# REVIEW SHEET — 2D shader mods

**Recommendation — approve with the corrections below.** Source reviewed again, including wgpu 30.0.2 and Naga 30.0.2. No files edited or builds run. These corrections supersede the original design.

## 1. Corrections

| Section | Correction | Reason |
|---|---|---|
| §1 | Change both moved `#[cfg(feature = "shader-mods")]` guards to `#[cfg(feature = "mods")]`. | `shader/registry.rs:205,479` would otherwise compile out `insert_validated_mod` and `material_status`. |
| §1 | Put `RegistryState`, `ShaderEntry`, `ShaderFrame`, `ShaderDraw`, `ShaderReporter` and feedback primitives together in lower-level `state.rs`. | Moving the reporter alone leaves a cycle through `RegistryState.cached_frame` and `ShaderFrame.reporter`. |
| §1 | Expose `ShaderReporter` and its methods, `sync_materials`, and a cloning `ShaderFrame::reporter()` accessor. Update all three accesses in `gpu/custom.rs:330,344,358`. | Current `pub(crate)` visibility stops working across crates. |
| §2 | Create the shared queue when installing the registry, even if render3d installs first. Register all six host functions together. | Closures capture their state during registration. A later plugin cannot replace that state implicitly. |
| §2 | Keep the existing `graphics_ready` signature and SDL branch in render3d. | Its unit test calls that function directly at `plugin.rs:167`. |
| §4 | Keep status 9 reserved for device loss. Do not accept it through `report_status`. | `tests/shader_registry.rs:361–379` explicitly requires rejection and preservation of prepared status across disable/re-enable. Core has no general device recovery hook. |
| §5 | Bind the queue to its registry. Store owner and a separate activation serial in each command. Increment the serial on successful disabled-to-enabled transitions. | `registry.rs:420–432` preserves revision on disable. Revision alone cannot invalidate earlier commands after re-enable. Owner is needed for per-window area accounting. |
| §5 | Keep sprite visibility and dirty tracking independent of the cached 3D snapshot. | Existing registry tests assert `Arc::ptr_eq` across unchanged snapshots, parameter no-ops and successful compilation. |
| §6 | Add `#[bytemuck(crate = "efeengine_core::bytemuck")]` to the new GPU POD derives. | The new crate consumes core's re-export, as existing `ShaderParams` does. |
| §6 | Document that the wrapper also draws above `Frame2D.draw` debug geometry. | `sprite_renderer.rs:273` draws that list inside the builtin pass. Ruin Blade's actual UI remains above the wrapper. |
| §7 | Reset an observation flag before gameplay and set it inside `combat_system`. Publish that flag as `running()`. | `core/src/engine/schedule.rs:646–662` evaluates all run conditions before the menu system changes state. Reading the new menu state can lose a final hit. |
| §7 | Extract player, enemy AI and combat systems together. | Moving combat alone leaves `lib.rs` over the requested file-size limit. |
| §9 | Pack in the native pixel test using `efescript::pack::pack_dir` against the live exported API. Add `efescript` as a native dev-dependency. | Follows `coin_dash_3d/tests/pixels.rs:65–83` and avoids requiring a pre-existing build artifact. Test `xtask mods` separately. |

## 2. Deviations from the proposal

- Separate persistent shader state from transient commands, allowing compilation with zero submitted particles.
- Add projected-area limits to bound transparent overdraw and asynchronous compilation limits to bound driver work.
- Use indexed scalar observations for spells and events because Büke rejects ordinary multiple host results.
- Move the shared material handle and GPU contract types as well as the registry. Existing registry and ABI code directly depend on them.
- Keep the proposed `Renderer2D` wrapper. `RenderOverlay` lacks a camera and runs after world UI.

## 3. Crates

- **`crates/shaders` — `efeengine-shaders`** — move `shader/`, `shader_mods/`, `MaterialHandle`, `Mat4Cols`, `MAX_LIGHTS`, `LightGpu`, `ViewGpu`, `MaterialGpu` with flags, and reusable error-scope polling. Add queue and shared installation.
- **`crates/sprite-shaders` — `efeengine-sprite-shaders`** — plugin, wrapper, trusted vertex shader, instance uploads, pipeline cache and GPU budgets. Depends on shared `mods`.
- **`crates/render3d`** — re-export moved types at every existing path. Retain material registration/allocation, scene extraction and 3D pipelines. Forward `shader-registry → registry` and `shader-mods → mods`.
- **`crates/shader-build`** — add `shaders/efe/sprite.wesl`, `EFE_SPRITE` and resolver entry. Existing packer handles WESL.
- **`crates/core`** — unchanged. No new Engine API, dependencies or frame fields.
- **`examples/ruin_blade`** — add sprite-shaders dependency, spell observations, bundled loading and `mods/arcane_sparks/`. No render3d, glTF or game-side particle simulation.

Shared features are `default = []`, `registry = ["dep:naga"]`, `mods = ["registry"]`. Contract types are unconditional. Add both crates to workspace members.

## 4. Approved interfaces

### Rust declarations

```rust
pub enum SpriteBlend { Alpha, Additive } // Default = Alpha
pub enum ShaderKind { Effect { order: i16 }, Material, Compute, Sprite { blend: SpriteBlend } }
pub struct ShaderCapabilities { pub scene: bool, pub sprite: bool }
pub fn ensure_registry(engine: &mut Engine) -> ShaderRegistry;
pub fn ensure_mod_bridge(engine: &mut Engine) -> Result<(), String>;

pub struct SpriteQuad {
    pub center: [f32; 2], pub size: [f32; 2], pub radians: f32,
    pub color: [f32; 4], pub data0: [f32; 4], pub data1: [f32; 4],
}
pub struct SpriteCommand {
    pub id: ShaderId, pub revision: u64, pub activation: u64,
    pub owner: ShaderOwner, pub quad: SpriteQuad,
}
pub struct SpriteShaderFrame {
    pub frame: u64, pub active: BTreeMap<ShaderId, ShaderDraw>, pub commands: Vec<SpriteCommand>,
}
pub struct SpriteSubmissions(ShaderRegistry); // Clone, shares the registry lock
impl ShaderRegistry {
    pub fn add_capabilities(&self, caps: ShaderCapabilities);
    pub fn sprite_submissions(&self) -> SpriteSubmissions;
    pub fn sprite_snapshot(&self) -> BTreeMap<ShaderId, ShaderDraw>;
    pub fn reporter(&self) -> ShaderReporter;
}
impl ShaderFrame { pub fn reporter(&self) -> Option<ShaderReporter>; }
impl SpriteSubmissions {
    pub fn reset(&self, frame: u64);
    pub fn open(&self);
    pub fn submit(&self, id: ShaderId, quad: SpriteQuad) -> ShaderStatus;
    pub fn close(&self);
    pub fn finish(&self) -> Arc<SpriteShaderFrame>;
}
pub struct SpriteShaderPlugin { pub linear_filtering: bool } // Default = false
impl Plugin for SpriteShaderPlugin { fn build(&self, engine: &mut Engine); }
impl ShaderSpriteRenderer {
    pub(crate) fn new(base: SpriteRenderer, registry: ShaderRegistry, published: PublishedSpriteFrame) -> Self;
}
impl Renderer2D for ShaderSpriteRenderer {
    fn init(&mut self, gpu: &Gpu);
    fn resize(&mut self, gpu: &Gpu);
    fn attach_gpu_texture(&mut self, gpu: &Gpu, handle: TextureHandle, texture: &wgpu::Texture);
    fn render(&mut self, gpu: &Gpu, target: &Target, frame: &Frame2D, textures: &TextureChanges);
}
```

`PublishedSpriteFrame` wraps `Arc<Mutex<Arc<SpriteShaderFrame>>>`. Use browser-safe `try_lock` loops throughout. Keep GPU futures local to the renderer. Preserve module generation checks, stable owner ordering, submission order within an owner and final shared parameter values.

### Fragment and GPU ABI

`efe::sprite::SpriteIn` has `@builtin(position) position:vec4f`, locations `0 uv:vec2f`, `1 world:vec2f`, `2 color:vec4f`, `3 data0:vec4f`, `4 data1:vec4f`. Default perspective/center interpolation. Fragment may consume a subset. Sole output `@location(0) vec4f`.

`@group(1) @binding(0) var<uniform> params: Params` with `slots:array<vec4<f32>,16>`. Group 0 binding 0 is the trusted vertex camera only. No textures, storage or additional entry points.

Instance stride **72 bytes**, offsets `0,16,24,40,56`, formats `Float32x4,x2,x4,x4,x4`. CPU supplies cosine/sine. Six vertices, sliced instance buffer, `draw(0..6,0..count)`. WebGL2 limits permit stride 255 and 15 inter-stage variables. Use static aligned 256-byte uniform regions and the actual surface view format.

Straight-alpha RGB factors `SrcAlpha/OneMinusSrcAlpha` or `SrcAlpha/One`, alpha `OVER`, no depth, `LoadOp::Load`. Compile safely inside Internal/OOM/Validation scopes, pop in reverse, poll without blocking. Suppress failed revisions and discard stale completions.

### Script API

`engine.shader` v1, owner `render3d` as required by `shader_mods_validation.rs:225–227`. Keep the existing five functions unchanged.

```text
enable(name:str)->i32
disable(name:str)->i32
status(name:str)->i32
set4(name:str,slot:i32,x:f32,y:f32,z:f32,w:f32)->i32
material_id(name:str)->i64
draw_sprite(name:str,x:f32,y:f32,width:f32,height:f32,radians:f32,
            r:f32,g:f32,b:f32,a:f32,d0x:f32,d0y:f32,d0z:f32,d0w:f32,
            d1x:f32,d1y:f32,d1z:f32,d1w:f32)->i32
```

`0 Ready`, `1 Pending` accept submissions. `2 Disabled`, `3 Unknown` including foreign names, `4 Denied`, `5 Unsupported`, `6 BadArgument`, `7 Limit`, `8 Pipeline`, `9 DeviceLost` reserved. Other codes drop the draw. `material_id` retains positive ID or negative status.

`ruin_blade.spells` v1, owner `ruin_blade`. Immutable, non-consuming snapshot, zero-based indices, invalid reads return zero.

```text
running()->bool    epoch()->i64    count()->i32    event_count()->i32
id(i:i32)->i64     owner(i:i32)->i32
x(i:i32)->f32      y(i:i32)->f32      vx(i:i32)->f32      vy(i:i32)->f32
event_kind(i:i32)->i32    event_id(i:i32)->i64    event_owner(i:i32)->i32
event_x(i:i32)->f32  event_y(i:i32)->f32  event_vx(i:i32)->f32  event_vy(i:i32)->f32
```

Monotonic positive spell IDs. Owners `1 player`, `2 enemy`. Events `1 cast`, `2 hit`, `3 expired`. Record terminal position before despawn, expiry takes precedence. Increment epoch on rest/reset. No entity handles or world grants.

### Manifest and limits

- `[mod] id="arcane_sparks"`, `name="Arcane Sparks"`, `version="1.0.0"`, `game="ruin_blade"`. `[build] entry="src/main.buke"`, `assets="assets"`.
- `[permissions] namespaces=["engine.shader","engine.math","ruin_blade.spells"]`. `[permissions.shader] fragment=true`. Loops require explicit request and grant.
- `[[meta.shader]] abi=1`, `name="spark"`, `kind="sprite"`, `path="shaders/spark.wgsl"`, `fragment="fs_main"`, `blend="additive"`, `params=[[1.0,0.0,0.0,0.0]]`.
- Optional blend `"alpha"` default or `"additive"`, sprite only. Optional params. Reject `order`, `vertex`, `compute`, unknown keys and mismatched assets.
- Existing Naga quotas remain. 8 shaders/mod, 64 KiB each, 256 KiB/mod, 16 parameter slots. Sprite active limits 4/owner and 32 global. Quads 512/owner and 4,096 global per frame.
- Projected area 2/owner and 8 global viewport equivalents per window. GPU buffers 1 MiB. Pipeline jobs 2 new/frame, 8 outstanding, 4 cached variants/shader.
- Finite inputs, positive dimensions ≤65,536, absolute coordinates ≤16,777,216, RGBA `[0,1]`, absolute free data ≤1e6. Observation caps 256 alive/512 events. Bundled VM budget 1,000,000/frame.

## 5. Frame order

PreUpdate reload/reset → Update menu −500 → observation reset −450 → player/enemy/combat/coins/camera −400…−360 → publish −200 → open −101 → scripts −100 → close −99 → PostUpdate reports → RenderExtract 0/3D +100/sprite +110 → 3D → sprites/debug draw → shader quads → world UI → UI overlays.

Clear transient state even after skipped rendering. Publish once for all windows. SDL retains builtin drawing and returns Unsupported. Without interleaving, foreground sprites cannot occlude sparks. A later `draw_sprite_layer` and merged batch stream can preserve this fragment ABI.

## 6. Mod responsibilities and Büke findings

**Script:** 256 pooled particles, deterministic local randomness, 45 Hz trails, maximum three emission ticks/frame, 18-particle hit bursts, cyan player/magenta enemy colours, motion, lifetime, pause and epoch reset. Shader receives age, seed, burst flag and intensity in `data0`.

**Shader:** loop-free radial core, halo, pulse and age fade. No particle storage. The game only observes spells and loads the package under the reference scoped grant.

**Büke:** API-index imports work (`crates/buke/src/check/stmt.rs:579–608`), scalar conversion works (`codegen/bridge.rs:179–192`), typed lists and push work (`check/expr.rs:226–236`, `check/call.rs:815`). Ordinary multiple results fail (`check/call.rs:581–593`), host keyword arguments fail (`:544`), and raw pointers are unsupported (`:517`). No compiler changes required.

## 7. Implementation packages

| Order | Files owned | Depends on | Pass criterion |
|---|---|---|---|
| A | Workspace Cargo files, shaders contract/state/registry/scopes, render3d adapters | — | Existing registry, plugin, GPU, feature-matrix and black hole tests unchanged and passing |
| B | shader-build resolver, `sprite.wesl`, ABI fixtures | — | Deterministic stripped WGSL, no leaked view binding |
| C | Ruin Blade `lib.rs`, `combat.rs`, `spells.rs`, observation tests | — | Same-frame events, pause/reset and existing gameplay tests pass |
| D | Shared types, ABI, validator, manifest, installation | A+B | Correct grants, strict rejection, both plugin orders share one bridge |
| E | Shared submission state, host draw function, extraction | D | Caps, isolation, stale activation, skipped frames and concurrent lane tests pass |
| F | sprite-shaders renderer, GPU state, pipelines, vertex WGSL | D | WebGL2-limit instancing, distinct params, blending and failure isolation pass |
| G | Example Cargo, `mods.rs`, setup wiring, `mods/arcane_sparks/` | C+E+F | Real package packs, loads and runs 1,000 frames within budget |
| H | Example pixel/browser tests, documentation, structure maps | G | Four backend acceptance, SDL fallback, dependency and graph checks pass |

A/B/C run in parallel. E/F run in parallel after D freezes shared frame types.

**Pixel gate:** real packaged mod versus identical unmodified simulation, 640×360, fixed 60 Hz. Require ≥12 trail pixels gaining ≥20 channel values with correct owner colour, ≥20 burst pixels outside the bolt rectangle within two frames, residual difference <3 after 0.5 seconds, identical gameplay state. Verify actual Vulkan, GL, WebGPU and WebGL2 backends. Skips are not passes.

## 8. Open risks

- Driver hangs and device loss exceed what shader validation and error scopes can isolate. Keep loop grants disabled.
- Büke throughput and browser GPU costs remain unmeasured. Concurrent global quota saturation can vary by scheduling.
- Adding an enum variant breaks external exhaustive Rust matches. Existing exported paths and descriptor literals remain compatible.
- The bundled loading guard does not authenticate replaced package files. Foreground occlusion remains deferred.
---

# Part 2

# Shader mods for 2D games

**Recommendation:** adopt `kind = "sprite"`, a fragment-only ABI, immediate-mode quad submission, and a shared shader registry. Install the additional pass through a `Renderer2D` wrapper. Keep particle simulation entirely in Büke.

Three changes to the proposal matter:

- Publish Ruin Blade's spell state **before the script system**. Otherwise a bolt can disappear a frame before its impact becomes visible to the mod.
- Bound GPU work as well as instance counts. A few thousand screen-filling transparent quads can exhaust a GPU even with a loop-free fragment shader.
- Separate transient draw commands from persistent shader registration. A shader should compile while there are no particles, and a skipped render must never replay old commands.

This design is based on source inspection. I made no edits and ran no builds. The tests below are implementation acceptance criteria.

## 1. Crate layout

Add two workspace crates.

```text
crates/shaders/                     efeengine-shaders
  src/
    lib.rs
    contract.rs                     Shared GPU layouts and MaterialHandle
    shader/
      mod.rs
      types.rs
      abi.rs
      abi_sprite.rs
      validate.rs
      registry.rs
      registry_sprite.rs
      frame.rs
      feedback.rs
    shader_mods/
      mod.rs
      handler.rs
      manifest.rs
      scripting.rs
      sprite.rs
    plugin.rs                       Idempotent installation
    submission.rs                   Transient CPU commands
    scopes.rs                       Shared asynchronous GPU error handling
  structure.md

crates/sprite-shaders/              efeengine-sprite-shaders
  src/
    lib.rs
    plugin.rs
    renderer.rs
    gpu.rs
    pipelines.rs
    sprite.wgsl                     Trusted vertex stage
  structure.md
```

Dependency direction:

```text
ruin_blade ──► sprite-shaders ──► shaders ──► core
render3d ──────────────────────► shaders
shader-build ──► build tools only
```

`shaders` uses `efeengine-core` with `default-features = false, features = ["client"]`, `thiserror`, and optional Naga 30.0.2 with `wgsl-in`. Use core's `wgpu`, `glam` and `bytemuck` re-exports.

Shared crate features:

```toml
[features]
default = []
registry = ["dep:naga"]
mods = ["registry"]
```

`render3d` depends on the shared crate unconditionally for contract types. Forward its existing features to `efeengine-shaders/registry` and `efeengine-shaders/mods`. `sprite-shaders` enables `mods`. Ruin Blade depends on `sprite-shaders` and retains core's existing Büke support.

### What moves

| Current location | Destination |
|---|---|
| `render3d/src/shader/` | Shared crate, preserving public paths through re-exports |
| `render3d/src/shader_mods/` | Shared crate |
| `components.rs` → `MaterialHandle` | Shared `contract.rs`, including its component derives |
| `contract.rs` → `Mat4Cols`, `MAX_LIGHTS`, `LightGpu`, `ViewGpu`, `MaterialGpu` and flags | Shared `contract.rs` |
| `gpu/custom.rs` → scope futures, compilation-info polling, bounded diagnostics | Shared `scopes.rs` |
| Material allocation, material pipeline variants, fullscreen pipelines, post-processing | Remain in `render3d` |

Moving `MaterialHandle` and the GPU layouts is necessary. `shader/registry.rs` currently names the former and `shader/abi.rs` checks offsets against the latter. Re-export the original definitions from their old modules, retaining a single Rust type identity.

Preserve `efeengine_render3d::shader::*` and all current root re-exports. Keep `MaterialHandle` component registration in `Render3DPlugin` only.

Make `ShaderReporter`, its existing methods and `ShaderRegistry::sync_materials` public with `#[doc(hidden)]` for renderer integration. Replace direct reads of the private `ShaderFrame.reporter` with `ShaderFrame::reporter(&self) -> Option<ShaderReporter>`.

Move the weak reporter and common registry state into lower-level modules so `frame` and `registry` do not import each other. Split registry implementation across submodules before exceeding 800 lines.

## 2. Installation and ownership

Expose these shared integration functions:

```rust
pub fn ensure_registry(engine: &mut Engine) -> ShaderRegistry;
#[cfg(feature = "mods")]
pub fn ensure_mod_bridge(engine: &mut Engine) -> Result<(), String>;

#[derive(Clone, Copy, Debug, Default)]
pub struct SpriteShaderPlugin {
    pub linear_filtering: bool,
}
```

- `ensure_registry` returns the existing resource clone or inserts a default registry. Install denial-report draining once, in `PostUpdate`.
- `ensure_mod_bridge` uses a private installed-marker resource. Register the namespace, host functions and exactly one `shaders/` handler. Store the marker only after successful installation. Reject late installation after API closure.
- Both renderer plugins call these functions during `build`. `Render3DPlugin` retains its material synchronization system.
- Preserve `engine.shader` version **1**, owner **`render3d`**, and all five existing functions. `tests/shader_mods_validation.rs` explicitly checks that owner.
- Preserve the existing `(ModuleId, generation)` ownership, byte/descriptor validation cache, grant intersection and unload handling.

Add per-renderer capability flags inside the registry. Standalone `ShaderRegistry::default()` retains today's 3D support for existing callers. On first plugin-managed installation, initialize capabilities to empty, then union the installed renderer capabilities.

```rust
#[derive(Clone, Copy, Debug, Default)]
pub struct ShaderCapabilities {
    pub scene: bool,   // effect and material
    pub sprite: bool,
}
pub fn add_capabilities(&self, caps: ShaderCapabilities);
```

`set_supported(false)` remains the global graphics-mode override. `enable` checks authorization first, then global and kind-specific support, then quotas. Compute remains reserved.

Use `on_graphics_ready` to install the wrapper only in `GraphicsMode::Wgpu`. In SDL, leave the builtin renderer installed and set global support false. Authorized enabled shaders transition to `Unsupported`, including shaders enabled before graphics initialization. Headless runs can validate and queue with `Pending` indefinitely.

No changes to `Engine`, its render frame types, or core dependencies.

## 3. Shader ABI v1

Extend the existing enum without changing `ShaderDesc` literals.

```rust
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpriteBlend {
    #[default]
    Alpha,
    Additive,
}

pub enum ShaderKind {
    Effect { order: i16 },
    Material,
    Compute,
    Sprite { blend: SpriteBlend },
}
```

In `crates/shader-build/shaders/efe/sprite.wesl`:

```wgsl
public import efe::view::Params;

public struct SpriteIn {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

@group(1) @binding(0) public var<uniform> params: Params;
```

Register `EFE_SPRITE` alongside the other three modules in `shader-build/src/lib.rs`. Check that importing `Params` does not emit an unused 3D `view` binding in the compiled WGSL.

Equivalent fragment resource declaration:

```wgsl
struct Params {
    slots: array<vec4<f32>, 16>,
}
@group(1) @binding(0) var<uniform> params: Params;
```

`position` is framebuffer position. `world` is interpolated world position. UV origin is top left, increasing downward. World Y increases upward. Colour is straight-alpha linear RGBA. Free data has no engine-defined interpretation. Shared parameters are 256 bytes, zero-filled past the declared slots.

### Trusted vertex stage

```wgsl
struct Camera {
    view_projection: mat4x4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;

struct Instance {
    @location(0) rect: vec4<f32>,
    @location(1) rotation: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) data0: vec4<f32>,
    @location(4) data1: vec4<f32>,
}

var<private> corners: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2f(0,0), vec2f(1,0), vec2f(0,1),
    vec2f(0,1), vec2f(1,0), vec2f(1,1),
);

@vertex
fn vs_main(@builtin(vertex_index) i: u32, q: Instance) -> Out {
    let uv = corners[i];
    let p = vec2f(uv.x - 0.5, 0.5 - uv.y) * q.rect.zw;
    let c = q.rotation.x;
    let s = q.rotation.y;
    let world = q.rect.xy + vec2f(c*p.x - s*p.y, s*p.x + c*p.y);
    var o: Out;
    o.position = camera.view_projection * vec4f(world, 0.0, 1.0);
    o.uv = uv;
    o.world = world;
    o.color = q.color;
    o.data0 = q.data0;
    o.data1 = q.data1;
    return o;
}
```

### Validation

Extend descriptor validation, manifest stage checks, `expected_binding`, and `check_stage_io`.

- Exactly one fragment entry matching `fragment`. No other entry points. Reject `vertex`, `compute`, and `order`.
- Permit only optional group 1 binding 0 with the existing exact `Params` layout. The camera belongs exclusively to the trusted vertex module.
- Permit any subset of the specified fragment inputs with exact types, default perspective/center interpolation, and no duplicate locations. Allow only `@builtin(position)`.
- Require exactly `@location(0) vec4<f32>` output. Reject depth, sample mask, dual-source blending, storage resources and additional bindings.
- Retain existing untrusted Naga checks and quotas. Derive `shader.fragment` and `shader.loops` from the submitted fragment module. Never charge the mod for the engine vertex stage.

Alpha blending uses the builtin sprite renderer's `SrcAlpha, OneMinusSrcAlpha` colour factors. Additive uses `SrcAlpha, One`. Both use `BlendComponent::OVER` for alpha, `Add`, no depth, no culling.

## 4. Manifest and script API

`examples/ruin_blade/mods/arcane_sparks/mod.toml`:

```toml
[mod]
id = "arcane_sparks"
name = "Arcane Sparks"
version = "1.0.0"
game = "ruin_blade"

[build]
entry = "src/main.buke"
assets = "assets"

[permissions]
namespaces = ["engine.shader", "engine.math", "ruin_blade.spells"]

[permissions.shader]
fragment = true

[[meta.shader]]
abi = 1
name = "spark"
kind = "sprite"
path = "shaders/spark.wgsl"
fragment = "fs_main"
blend = "additive"
params = [[1.0, 0.0, 0.0, 0.0]]
```

`blend` defaults to `"alpha"`. Reject it on every other kind. Reject unknown values and keys. Include blend in validation cache identity via `ShaderKind`. The source is `assets/shaders/spark.wesl`. Existing `efescript::pack` compiles it to the manifest's `.wgsl` path.

Add one host function:

```text
engine.shader.draw_sprite(
    name: str,
    x: f32, y: f32, width: f32, height: f32, radians: f32,
    r: f32, g: f32, b: f32, a: f32,
    d0x: f32, d0y: f32, d0z: f32, d0w: f32,
    d1x: f32, d1y: f32, d1z: f32, d1w: f32
) -> i32
```

Coordinates describe the centre, full world-space dimensions and counterclockwise rotation. Resolve the name using `current_module()` and `lookup_for_module`. No raw shader IDs, handles or target entity arguments.

| Code | Meaning for `draw_sprite` |
|---:|---|
| 0 Ready | Accepted for this frame |
| 1 Pending | Accepted, may be skipped until compilation succeeds |
| 2 Disabled | No submission |
| 3 Unknown | Missing, foreign or stale registration |
| 4 Denied | Missing effective permissions |
| 5 Unsupported | SDL or missing sprite renderer |
| 6 BadArgument | Wrong kind, invalid values or outside submission phase |
| 7 Limit | Command quota exhausted |
| 8 Pipeline | Failed shader revision |
| 9 DeviceLost | Renderer unavailable following device loss |

Validate finite inputs, positive dimensions up to 65,536 world units, absolute coordinates up to 16,777,216, RGB and alpha in `[0,1]`, absolute free values up to `1e6`. Reject names over 128 bytes before copying guest memory. Ordinary errors return status codes. Malformed VM pointers retain normal VM trapping semantics.

`set4` remains shader-wide. All commands use the last parameter values at extraction. Use `data0` and `data1` for per-instance differences.

## 5. Submission, limits and frame order

```rust
#[derive(Clone, Copy, Debug)]
pub struct SpriteQuad {
    pub center: [f32; 2],
    pub size: [f32; 2],
    pub radians: f32,
    pub color: [f32; 4],
    pub data0: [f32; 4],
    pub data1: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct SpriteCommand {
    pub id: ShaderId,
    pub revision: u64,
    pub quad: SpriteQuad,
}

#[derive(Clone, Debug, Default)]
pub struct SpriteShaderFrame {
    pub frame: u64,
    pub active: BTreeMap<ShaderId, ShaderDraw>,
    pub commands: Vec<SpriteCommand>,
}

#[derive(Clone)]
pub struct SpriteSubmissions(Arc<Mutex<SubmissionState>>);

impl ShaderRegistry {
    pub fn sprite_snapshot(&self) -> BTreeMap<ShaderId, ShaderDraw>;
    pub fn reporter(&self) -> ShaderReporter;
}
impl SpriteSubmissions {
    pub fn begin(&self, frame: u64);
    pub fn submit(&self, registry: &ShaderRegistry,
                  id: ShaderId, quad: SpriteQuad) -> ShaderStatus;
    pub fn finish(&self, registry: &ShaderRegistry) -> Arc<SpriteShaderFrame>;
}
```

Keep the existing 3D `ShaderFrame` and its caching independent. `sprite_snapshot` includes enabled, authorized pending and ready sprite shaders, including those without commands.

| Limit | Default |
|---|---:|
| Existing shaders per mod, all kinds combined | 8 |
| Compiled WGSL per shader / mod | 64 KiB / 256 KiB |
| Enabled sprite shaders per owner / globally | 4 / 32 |
| Submitted quads per owner / globally per frame | 512 / 4,096 |
| New pipeline jobs per frame / in flight | 2 / 8 |
| Visible projected area per owner / globally per window | 2 / 8 viewport areas |
| Sprite GPU buffers, excluding pipeline objects | 1 MiB |
| Cached sprite pipeline variants per shader | 4 |

Use separate sprite constants, preserving existing `ShaderLimits` struct literals. Apply the submission and GPU caps to plugin owners too.

Scripts can run concurrently in lanes (`core/src/engine/scripting/system.rs`). Use the registry's browser-safe `try_lock` pattern. Store commands in per-owner vectors, preserving local submission order. Check and increment global and owner counts under the same lock. Never hold a lock across GPU calls.

At extraction concatenate owners sorted by stable owner name, then generation and module ID. Preserve submission order across different shaders within an owner. At global saturation, admission is first-come, so concurrent owners can differ in which commands survive. Do not sort by shader and change alpha compositing.

### Frame sequence

1. `PreUpdate`, after script reload — clear commands, counters and previous published frame. Keep submission closed.
2. `Update`, `order::SCRIPTS - 1` — open submission. The game has already published its simulation snapshot.
3. `Update`, `order::SCRIPTS` — scripts enable, update parameters and submit.
4. `Update`, `order::SCRIPTS + 1` — close submission.
5. `PostUpdate` — drain denial reports, synchronize material handles if installed.
6. `RenderExtract`, `order::USER + 110` — take commands, snapshot current parameters and filter stale, disabled or removed IDs/revisions. Publish an immutable `Arc<SpriteShaderFrame>` through a resource shared with the renderer.
7. Render each window using its own camera and the same immutable commands. Never drain on the first window.
8. The following frame resets everything transient, including when no surface was acquired.

Split `begin` into reset/open internally and provide a private `close` operation. Unload and disable invalidate queued commands immediately, including disable followed by re-enable in one frame.

## 6. Renderer and GPU failure isolation

```rust
pub struct ShaderSpriteRenderer {
    base: SpriteRenderer,
    registry: ShaderRegistry,
    published: PublishedSpriteFrame,
    gpu: Option<SpriteGpu>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InstanceGpu {
    rect: [f32; 4],
    rotation: [f32; 2], // cos, sin
    color: [f32; 4],
    data0: [f32; 4],
    data1: [f32; 4],
}
```

`PublishedSpriteFrame` is a cloneable `Arc<Mutex<Arc<SpriteShaderFrame>>>` wrapper. The GPU state lives exclusively on the render thread.

Implement all four `Renderer2D` methods. Forward `init`, `resize`, `attach_gpu_texture` and every `render` to `base`, including texture changes when no camera exists.

Then run the sprite shader pass with `LoadOp::Load`, `StoreOp::Store` and `gpu.surface_format`. Skip drawing without a camera. Use the exact `Frame2D.camera.view_projection` matrix.

This placement follows `core/src/engine/surface.rs`. `RenderOverlay` runs after world-space UI and lacks a camera argument, making it unsuitable here.

```text
3D scene and post → ordinary sprites → shader quads
→ world Draw2D overlays → RenderOverlay → remaining Draw2D overlays
```

The limitation is explicit. Sparks appear over all sprite layers, including foreground walls. They cannot pass behind a character or between two sprite layers. A future `draw_sprite_layer(..., layer: i32)` can add ordering without changing the fragment ABI. That will require exposing a ranged sprite-batch drawing interface or composing both batch streams inside a renderer. Keep today's call equivalent to the final layer.

### Drawing and preparation

- Instance stride 72 bytes, offsets `0,16,24,40,56`, formats `Float32x4, Float32x2, Float32x4, Float32x4, Float32x4`.
- One instance upload per window. Build contiguous runs by shader ID. Bind `buffer.slice(start*72..end*72)` and issue `draw(0..6, 0..count)`.
- One camera uniform, one distinct aligned 256-byte parameter region per active shader with a static-offset bind group. Respect device alignment. No storage buffers, push constants, indirect draws or nonzero first instance.
- Project the four corners, intersect the pixel bounding box with the viewport, skip empty boxes and charge the remaining area against both limits. Skip over-budget quads and continue. These camera-dependent drops occur after submission, so expose them through diagnostics, not the earlier call's return code.
- Prepare enabled shaders independently of particle count. Cache by `(device_epoch, ShaderId, revision, surface_format, blend)`. Poll and start jobs once per frame, with round-robin selection among waiting shaders. Purge removed registrations and obsolete device resources.

### Failure rules

Reuse `gpu/custom.rs`'s safe shader-module creation and nested Internal, OutOfMemory and Validation scopes. Pop immediately in reverse order. Poll futures and compilation information without blocking the browser. Never bind a pipeline until every scope succeeded.

On failure, discard that job, report `Pipeline` for its live revision and log one bounded diagnostic. Do not retry every frame. Validate weak reporter liveness before installing any completion. Keep other shaders and ordinary sprites drawing.

Scope fallible GPU resource creation too. If shared allocation fails, skip the additional pass, log once and expose renderer diagnostics. On device recreation invalidate pending jobs and caches and transition surviving enabled sprite shaders back through `Pending`.

## 7. Ruin Blade's read-only spell API

Add `src/spells.rs`, `src/mods.rs` and extract existing combat systems into `src/combat.rs` to reduce the already oversized `lib.rs`.

Register namespace `ruin_blade.spells`, version 1, owner `ruin_blade`.

```rust
#[derive(Clone, Copy, Debug)]
struct Spell {
    id: i64,
    position: Vec2,
    velocity: Vec2,
    owner: i32,
}

#[derive(Clone, Copy, Debug)]
struct SpellEvent {
    kind: i32,
    spell: Spell,
}

#[derive(Default)]
struct SpellSnapshot {
    epoch: i64,
    running: bool,
    alive: Vec<Spell>,
    events: Vec<SpellEvent>,
}
```

Use a game-owned monotonically allocated positive `i64` spell ID stored alongside `MagicBolt`. Never recycle it within a session. Owner `1` means player, `2` means enemy. Events `1 = Cast`, `2 = Hit`, `3 = Expired`.

```text
running() -> bool
epoch() -> i64
count() -> i32
id(i: i32) -> i64
owner(i: i32) -> i32
x(i: i32) -> f32
y(i: i32) -> f32
vx(i: i32) -> f32
vy(i: i32) -> f32

event_count() -> i32
event_kind(i: i32) -> i32
event_id(i: i32) -> i64
event_owner(i: i32) -> i32
event_x(i: i32) -> f32
event_y(i: i32) -> f32
event_vx(i: i32) -> f32
event_vy(i: i32) -> f32
```

All indices are zero-based. Invalid indices return zero. Publish alive spells ordered by ID, events in simulation order. Bound the exposed snapshot to 256 alive spells and 512 events. Drop excess observations without affecting gameplay.

Host closures capture a published immutable snapshot through a shared handle. They receive no world access, entity handles, mutable components or command interface. No consuming reads. Every mod observes the same data.

### Simulation timing

Core registers scripts at `Update/-100`. Ruin Blade currently registers all gameplay systems at `0`. Set explicit orders:

| Update order | System |
|---:|---|
| -500 | Existing menu update |
| -450 | Clear this frame's spell events |
| -400 | Player |
| -390 | Enemy AI |
| -380 | Combat |
| -370 | Coins |
| -360 | Camera |
| -200 | Publish spell snapshot, even while paused |
| -101 / -100 / -99 | Open submission / scripts / close submission |

Retain existing gameplay run conditions. Emit Cast at both spawn sites. Emit Hit on solid terrain or actor collision using the final integrated position, before despawn. Lifetime exhaustion takes precedence and emits Expired. Same-frame cast and hit produce both events, even if absent from `alive`.

Increment `epoch` on sanctuary rest and run reset. Clear pending observations, with no artificial impact events for administrative despawns. Publish `running = false` during menus and pause.

## 8. The `arcane_sparks` mod

**Büke is sufficient for this design.** The compiler has one important restriction.

| Capability | Source finding |
|---|---|
| Import arbitrary registered namespaces and functions | `crates/buke/src/check/stmt.rs`, `import_from` resolves API-index namespaces and host functions |
| Numeric, string and boolean host calls | `check/call.rs` and `codegen/bridge.rs` support the required conversions |
| Ordinary multiple host return values | **Unsupported**. `check/call.rs` rejects “returns several values” |
| Persistent particle arrays | Use `List` of class instances, indexed mutation and `push`, documented in `docs/buke/builtins.md` and `classes.md` |
| Passing particle lists directly to Rust | No general list ABI. Use the scalar draw call |
| Mod compilation | `crates/efa/src/mod_folder.rs` and `crates/efescript/src/pack.rs` support Büke entries and shader compilation |

Use `from engine import shader, math` and `from ruin_blade import spells`. Compile against the exported game API index. No compiler extension, new engine particle API or `.efa` helper is needed.

### Script responsibilities

One `src/main.buke` with a `Particle` class and a persistent pool of 256 objects. Preallocate once. Maintain a circular replacement cursor, an emission accumulator, last epoch and a deterministic local integer seed.

- `init()` enables `"spark"`. Treat `Ready` and `Pending` as successful activation.
- Each frame check epoch, clear the pool on change, and freeze simulation while paused. Clear the pool on terminal shader failure.
- Clamp simulation delta to 50 ms. Emit trails at 45 Hz per live bolt, at most three emission ticks per frame. Back-project from current position using velocity and elapsed emission time.
- Trail particles inherit `-0.08 * bolt_velocity` plus radial jitter up to 12 units/s. Lifetime 0.14–0.24 s, diameter 3–7 world units.
- Each Hit emits 18 particles with evenly spaced directions, seeded angular jitter, speed 35–95 units/s, lifetime 0.18–0.35 s and diameter 4–10. Expired emits no burst.
- Use player turquoise `[0.12, 0.85, 1.0]` and enemy magenta `[1.0, 0.12, 0.72]`. Seed from spell ID and emission counter. Never use the game's RNG.
- Integrate velocity and position in Büke. Pass normalized age, seed, burst flag and intensity through `data0`. Pass zeroes in `data1`.
- Draw live particles once per frame. Stop submitting on `Limit`. Do not mistake a dropped draw for a dead particle.

### Fragment responsibilities

`assets/shaders/spark.wesl` supplies the shape, glow, age fade and brightness. It has no simulation state, texture dependency or loops.

```wgsl
import efe::sprite::{SpriteIn, params};

@fragment
fn fs_main(i: SpriteIn) -> @location(0) vec4<f32> {
    let p = i.uv * 2.0 - vec2f(1.0);
    let r2 = dot(p, p);
    let age = clamp(i.data0.x, 0.0, 1.0);
    let fade = (1.0 - age) * (1.0 - age);
    let core = 1.0 - smoothstep(0.0, 0.10, r2);
    let halo = 1.0 - smoothstep(0.0, 1.0, r2);
    let pulse = 0.9 + 0.1 * sin(i.data0.y + age * 12.0);
    let gain = params.slots[0].x * i.data0.w;
    let rgb = mix(i.color.rgb, vec3f(1.0), core * 0.65);
    let alpha = (0.45 * halo + 0.55 * core) * pulse * fade;
    return vec4f(rgb * gain, i.color.a * alpha);
}
```

### Loading

Follow `examples/coin_dash_3d/src/mods.rs`. Before API export, install the plugin, register spell functions, set the game name and install a default-deny policy. Replace the explicit `set_renderer_2d(SpriteRenderer::new())` in Ruin Blade's entry point.

Load only `arcane_sparks-1.0.0.efmod` synchronously from `target/mods/ruin_blade/` on desktop or `mods/` in the mounted asset store on web and Android. Skip loading during `EFE_API_EXPORT`.

Use the reference's scoped authorization guard around the bundled load. Grant only `ruin_blade.spells`, `engine.math`, fragment access, a budget of 1,000,000 VM units per frame and default memory restrictions. Keep JIT, loops, vertex, compute and world mutation unavailable. Reject other packages under this example's policy.

Missing packages, API registration failure or load errors produce a warning and leave the game playable. The game's bolt sprites and combat behavior remain independent of the mod.

## 9. Acceptance tests

| Test | Pass criterion |
|---|---|
| Dependency boundary | Ruin Blade's normal dependency tree contains neither `efeengine-render3d` nor `gltf`. Core has no new dependency. |
| Existing behavior | All existing render3d tests pass unchanged across its feature combinations. Black hole packs and renders unchanged. |
| Plugin combinations | Both installation orders produce one registry, handler, namespace and denial drain. Unsupported kinds return 5. |
| ABI | WESL round trip and direct WGSL succeed. Wrong types, bindings, interpolation, stages, outputs, blends and oversize inputs fail before commit. |
| Permissions | Missing fragment and loop grants independently produce 4. Vertex permission is unnecessary. A second mod cannot draw the first mod's shader. |
| Submission | Commands 513 and 4,097 return 7 at their respective limits. Invalid commands consume no capacity. Concurrent lane tests never overrun either cap. |
| Lifetime | Skipped surface, empty next frame, pause, disable, unload and reload show no stale quads. Late GPU completions cannot affect replacement registrations. |
| GPU failure | Force a backend pipeline failure alongside a healthy shader. Failed revision reports 8 once. Healthy quads, normal sprites and UI continue rendering. |
| WebGL2 | Device with downlevel WebGL2 limits renders multiple shader runs correctly with zero first instance and distinct uniform values. |
| Layering | Opaque base sprite, shader quad and world/UI overlay at the same coordinate produce the expected composited pixel. |
| Spell observations | Same-frame cast/hit, terrain hit, actor hit, expiry, reset and pause have exact IDs, positions, order and event counts. Repeated reads are identical. |
| Script workload | Real packed Büke mod runs 1,000 fixed-delta frames at pool capacity without traps, budget exhaustion or unbounded heap growth. |
| SDL | Bundled mod loads, activation reports 5, ordinary sprites and gameplay continue. |

### Required end-to-end pixel test

Use `cargo xtask mods ruin_blade` as a test fixture preparation step. Load the resulting **real `.efmod`** through `Engine::load_input` with the production policy and plugin.

Create a deterministic 640×360 offscreen game using `setup`, a playing menu, a fixed camera and controlled bolt spawns. Use real `MagicBolt` movement and collision. Remove unrelated nondeterministic actors. Warm the pipeline for at most 120 rendered frames, failing if it never becomes ready.

Capture paired runs with identical simulation inputs, with and without the package, using `core/src/engine/capture/mod.rs::screenshot`.

- After 12 frames of flight, measure a region behind each bolt excluding its sprite rectangle. Require at least 12 pixels whose relevant colour channel increases by 20 or more sRGB byte values. Player trails must have greater aggregate cyan than red gain, enemy trails greater red than green gain.
- On a controlled collision, require at least 20 changed pixels outside the former bolt rectangle within a 36-world-unit radius, two frames after impact.
- After 0.5 seconds without further casts, require the particle-region difference to fall below three byte values per channel.
- Assert identical health, damage, bolt lifetimes and positions in both runs.

Run on Vulkan and native GL. Exercise the same fixture in browser WebGPU and forced WebGL2 with asynchronous readback or browser screenshot comparison. A missing backend is a reported skip, never evidence that the backend passed.

## 10. Ordered work packages

| Package | Work | Requires |
|---|---|---|
| A | Extract shared contracts, registry, bridge and scope handling. Preserve 3D tests and features. | — |
| B | Add `efe::sprite`, trusted vertex source, ABI fixtures and shader-build tests. | — |
| C | Extract Ruin Blade combat, implement spell observations, ordering and read-only host API. | — |
| D | Add sprite kind, validation, manifest, capabilities and idempotent installation. | A, B |
| E | Implement bounded command submission, script function, extraction and concurrency tests. | D |
| F | Implement wrapper, GPU pipelines, budgets, feedback and backend tests. | D, B |
| G | Author Büke mod and WESL shader, integrate policy, packaging and loading. | C, E |
| H | Run combined renderer, lifecycle, failure, real-mod pixel and platform tests. | E, F, G |
| I | Update structure documents, `MOD_LOADING.md`, `RENDER3D.md`, add `SPRITE_SHADERS.md`, run `graphify --update` and inspect cycles. | H |

A/B/C can run in parallel. E/F can run in parallel once the shared interfaces are fixed. G can proceed while F is being completed.

## Open risks

1. **GPU isolation has a hard boundary.** Validation, scopes and quotas isolate ordinary shader failures. They cannot guarantee survival of a driver crash, GPU hang or machine-wide device loss. Keep `shader.loops` denied for this mod.
2. **Büke throughput needs measurement.** Scalar host calls and per-particle class access may dominate execution. The real-mod workload test determines whether the proposed pool and budget are sustainable on browsers.
3. **Global saturation is scheduling-dependent.** Parallel admission is bounded and safe, but competing mods may receive different shares. Deterministic reservation would require an explicit fairness policy.
4. **Public Rust enum compatibility.** Adding `ShaderKind::Sprite` breaks downstream exhaustive matches. Current paths, constructors and tests can remain unchanged, but universal source compatibility with external exhaustive matches is impossible.
5. **Bundled provenance.** The reference policy guard distinguishes the loading path from arbitrary package claims. It does not authenticate a replaced file on disk. Distribution requiring authenticated mods needs a separate integrity policy.
6. **Layer interleaving remains deferred.** The proposed ABI supports it later, but the current sprite renderer does not expose the required batch boundaries. Verify the foreground-wall trade-off visually in Ruin Blade before treating the rendering order as final.