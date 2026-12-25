# render3d shader architecture

**Status:** accepted 2026-12-25, with the review notes of section 0. Written by an architecture model from the source; nothing in it was run.

## 0. Review notes (they win over the text below)

1. Work package 5 (device loss in core) is not part of this work. `DeviceLost` stays a reserved status code.
2. Compute: the permission, the manifest key and the reflected stage exist now; activating a compute shader returns `Denied` or `Unsupported`.
3. The render3d registry takes the granted stages as its own small `Stages` type; the loader's `ShaderPermissions` is converted in the asset handler. So the registry does not wait for the loader.
4. The order is: shader build and features, loader, registry and validation in parallel; then renderer, and handler with script bridge; then the mod.
5. `scene_depth` is a `texture_2d<f32>` (sample type unfilterable float), read with `textureLoad(...).x`: naga 30 cannot load from `texture_depth_2d` on GL and WebGL2.
6. Loops in mod shaders are a separate permission, `permissions.shader.loops` (`[permissions.shader] loops = true`), replacing "Reject loops entirely in mod ABI v1" in section 7. Validation no longer refuses loops at load; it records `uses_loops` from the parsed Naga module (any `for`, `while`, or `loop` in any function or entry point, reachable or not), and enabling without the effective `loops` grant returns `Denied` (4) with `shader.loops` in the report. A long or endless loop can freeze the GPU for the whole machine, and wgpu 30's checked `force_loop_bounding` (64-bit countdown on Vulkan/Metal/DX12, absent on GLSL/GL/WebGL2, delegated on WebGPU) does not prevent that; grant it only to trusted mods.

**Recommendation:** adopt the proposal with three changes. Keep WESL entirely in build and authoring tools, give asset handlers access to the effective grant, and make shader activation an asynchronous operation with an observable status.

Ship materials, full-screen effects and the black hole in the first milestone. Reserve compute permissions and report compute as unsupported until there is a useful, portable resource model for it.

## 1. Build architecture

Introduce one small tooling crate, `crates/shader-build` (`efeengine-shader-build`).

```text
shader-build
  ├── wesl 0.6
  ├── naga 30.0.2 (wgsl-in)
  └── shaders/efe/              public WESL contract

render3d/build.rs ──build-dep──► shader-build
efescript pack ────────────────► shader-build
xtask mods ────────────────────► efescript pack

game ──► render3d ──► core
                        └──► efemod
```

No runtime dependency on `shader-build`. No dependency from core to render3d.

### Engine shaders

Replace the current `concat!(include_str!(...))` in `gpu/pipelines.rs` and the separate include in `gpu/sky.rs` with generated WGSL.

```text
render3d/src/shaders/
  forward.wesl
  lighting.wesl
  receive.wesl
  caster.wesl
  skin.wesl
  sky.wesl
  fullscreen.wesl
```

Use WESL imports for shared declarations and functions. Use `@if` for entry points and optional implementation sections. Compile independent roots for forward, caster, sky and fullscreen into `OUT_DIR`.

```rust
const FORWARD: &str =
    include_str!(concat!(env!("OUT_DIR"), "/forward.wgsl"));
```

Use `wesl::Compiler`, `CompileOptions`, feature selection, stripping and a bounded resolver. Keep root entry names stable. Validate generated WGSL with Naga during the build.

Proposed render3d features:

```toml
[features]
default = ["pbr", "shadows", "skinning", "sky"]
pbr = []
shadows = ["pbr"]
skinning = []
sky = []
shader-registry = ["dep:naga"]
shader-mods = ["shader-registry"]
```

Unlit static rendering is the baseline. `--no-default-features` must produce a functional renderer. Gate corresponding Rust pipeline creation, layouts, uploads and preparation paths as well as shader declarations. Missing PBR falls back to unlit, omitted shadows and sky are disabled, unsupported skinned draws are skipped with diagnostics.

**Size requirement:** WESL must never appear in the game's normal dependency tree. Strip unreachable declarations and unnecessary source text. Measure release artifacts against today's builds before claiming size parity. Generated WGSL can itself grow through mangling or formatting.

### Mod compilation

The package carries WGSL exclusively.

```rust
// shader-build
pub fn compile_mod_assets(
    assets: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ShaderBuildError>;
```

- Resolve only the mod's `shaders/` subtree and the read-only `efe` package.
- Compile declared roots into `shaders/<name>.wgsl`.
- Remove WESL sources and private helper modules from the resulting asset map.
- Reject traversal, name collisions, dependency cycles and output exceeding package limits.
- Validate the resulting contract during packing and again when loading.

Call this after `build_mod` and before `Package::write_with_roots` in `efescript/src/pack.rs`. Existing `xtask/src/mods.rs` already calls `pack_dir`.

**Native folder correction:** `core::build_folder` calls `efa::mod_folder::finish_mod` directly, bypassing `efescript pack`. Putting WESL there would put a compiler in games using the default `efa` feature.

Instead, native runtime folders accept already compiled WGSL. Provide a development command that compiles a source folder into a generated folder or `.efmod`, using the same `compile_mod_assets` function and watching source changes. Point `DirSource` at that output. Direct WESL folder loading would require a separately opted-in authoring dependency.

## 2. Registry and ownership

Install a resource from `Render3DPlugin` when `shader-registry` is enabled. Register the script bridge and handler only with `shader-mods`.

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ShaderId(u64); // monotonic, never reused

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ShaderOwner {
    Plugin(&'static str),
    Mod { module: ModuleId, generation: u64 },
}

#[derive(Clone, Debug)]
pub enum ShaderKind {
    Effect { order: i16 },
    Material,
    Compute, // reserved
}

#[derive(Clone, Debug)]
pub struct ShaderDesc {
    pub name: String,
    pub kind: ShaderKind,
    pub wgsl: Arc<str>,
    pub vertex: Option<String>,
    pub fragment: Option<String>,
    pub compute: Option<String>,
    pub params: Vec<[f32; 4]>,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub struct ShaderParams {
    pub slots: [[f32; 4]; 16],
}

#[derive(Clone)]
pub struct ShaderRegistry(Arc<Mutex<RegistryState>>);
```

Public plugin API:

```rust
impl ShaderRegistry {
    pub fn register(
        &self, plugin: &'static str, desc: ShaderDesc,
    ) -> Result<ShaderId, ShaderError>;

    pub fn enable(&self, id: ShaderId) -> ShaderStatus;
    pub fn disable(&self, id: ShaderId) -> ShaderStatus;
    pub fn set_param(
        &self, id: ShaderId, slot: u32, value: [f32; 4],
    ) -> ShaderStatus;
    pub fn status(&self, id: ShaderId) -> ShaderStatus;
    pub fn material(&self, id: ShaderId) -> Option<MaterialHandle>;
    pub fn remove(&self, id: ShaderId) -> bool;
}
```

The mod registration method is crate-private and takes its owner and grant from the loader. Scripts cannot supply an owner.

Use the existing audio scripting bridge as the model. Script lanes access captured shared state through `Caller<ScriptHost>::host().current_module()`. They have no direct `Resources` access.

Keep locks short, following `render3d::Diagnostics`' browser-safe locking approach. Never compile, log or call wgpu while holding the registry lock.

### Frame handoff

Add to `Scene3DFrame`:

```rust
pub shaders: Arc<ShaderFrame>,
```

```rust
#[derive(Default)]
pub struct ShaderFrame {
    pub effects: Vec<ShaderDraw>,
    pub materials: BTreeMap<u32, ShaderDraw>,
}

pub struct ShaderDraw {
    pub id: ShaderId,
    pub revision: u64,
    pub source: Arc<ValidatedShader>,
    pub params: ShaderParams,
}
```

`scene_extract` snapshots enabled, authorized entries once. The existing shared scene payload serves every camera. `ForwardRenderer` owns all wgpu objects and publishes compilation results through a shared diagnostics channel.

Sort effects by `(order, owner_stable_name, local_name)`. Use manifest ID for the stable mod name. Registration timing must never determine effect order.

### Materials

Use existing standalone `MaterialHandle` overrides and `MaterialKey.standalone`.

Each activated shader material receives one standalone fallback material allocated by a render3d system through `Assets3D::add_material`. Map its handle to `ShaderDraw` in the frame. The normal batching identity already contains `MaterialKey`.

At draw time, select the custom pipeline for that material. Preserve the ordinary material pipeline as fallback.

First milestone supports opaque, static meshes. Use ordinary engine shadow casting. Custom material deformation does not affect shadows in v1. Skinned and masked custom draws fall back with a diagnostic.

This avoids changing mesh import, the ECS component layout, or introducing another mesh submission system.

## 3. Shader ABI v1

Publish the contract from `shader-build/shaders/efe/`. Both engine modules and mod authors import the same definitions.

```wesl
import efe::view::{View, view};
import efe::effect::{scene_color, scene_depth, scene_sampler, params};
```

The flattened WGSL is the runtime ABI. Version it independently from the mod package format.

### Shared view

Reuse `ViewGpu` exactly, including existing lighting fields.

```wgsl
struct Light {
    position_kind: vec4f,
    direction_range: vec4f,
    color_intensity: vec4f,
}

struct View {
    view_projection: mat4x4f,
    view: mat4x4f,
    eye_exposure: vec4f,
    ambient: vec4f,
    counts: vec4u,
    lights: array<Light, 16>,
    sky: vec4f,
}

struct Params {
    slots: array<vec4f, 16>,
}

@group(0) @binding(0) var<uniform> view: View;
```

`View` is 960 bytes. `Params` is 256 bytes. Use the existing column-major matrices and WebGPU depth convention.

### Effects

| Group | Binding | Type | Visibility |
|---|---:|---|---|
| 0 | 0 | `View` uniform | vertex, fragment |
| 1 | 0 | `texture_2d<f32>` scene colour | fragment |
| 1 | 1 | `texture_2d<f32>` scene depth, not filterable | fragment |
| 1 | 2 | filtering, clamp-to-edge sampler | fragment |
| 1 | 3 | `Params` uniform | fragment |

Engine fullscreen triangle, no vertex buffers. Generate UVs from the vertex index with top-left origin.

```wgsl
struct EffectIn {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@fragment
fn fs_main(input: EffectIn) -> @location(0) vec4f;
```

Use `textureDimensions(scene_color)` for physical viewport size. Use integer `textureLoad` for depth and `textureSampleLevel(..., 0.0)` for distorted colour sampling.

Effects are fragment-only in v1. The engine's fullscreen vertex entry is in a separate trusted shader module.

### Materials

| Group | Bindings |
|---|---|
| 0 | Existing `ViewGpu` |
| 1 | Existing `MaterialGpu` at 0, base/MR/normal texture and sampler pairs at 1–6 |
| 2 | `Params` at 0, vertex and fragment visibility |

```wgsl
struct Material {
    base_color: vec4f,
    factors: vec4f,
    flags: vec4u,
}

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
}
```

Publish the current `VertexIn` unchanged, locations 0–10 from `forward.wgsl`. A custom vertex entry must match that input and `VertexOut`. Without one, use engine `vs_main`. Require a fragment entry returning location 0 `vec4f`.

Custom pipelines get their own layout. Group 2 replaces the built-in shadow receiver for these draws. Rebind the correct group when switching between custom and built-in pipelines.

**Validation:** reflect structural types, byte offsets, array strides, address spaces, binding indices, visibility and stage I/O. Allow unused bindings to be absent after stripping. Reject any extra binding, writable resource, unexpected entry point, depth output or unsupported builtin.

## 4. Package and permission model

Example source:

```text
examples/coin_dash_3d/mods/black_hole/
  mod.toml
  src/main.efa
  assets/shaders/black_hole.wesl
```

```toml
[mod]
id = "black_hole"
name = "Black Hole"
version = "1.0.0"
game = "coin_dash_3d"

[build]
entry = "src/main.efa"
assets = "assets"

[permissions]
namespaces = ["engine.shader"]

[permissions.shader]
fragment = true

[[meta.shader]]
abi = 1
name = "black_hole"
kind = "effect"
path = "shaders/black_hole.wgsl"
fragment = "fs_main"
order = 100
params = [
    [0.0, 1.5, 0.0, 0.65],
    [1.8, 1.5, 0.0, 0.0],
]
```

Source and package names differ only by extension. The declaration always names the final asset. Parameters are indexed vec4 defaults, with the list length defining writable slots. Avoid reflection-based named setters initially.

The canonical manifest JSON contains:

```json
{
  "permissions": {
    "namespaces": ["engine.shader"],
    "shader": { "fragment": true }
  }
}
```

### efemod, efa and core changes

```rust
// efemod/src/manifest.rs
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderPermissions {
    pub vertex: bool,
    pub fragment: bool,
    pub compute: bool,
}
```

Add `shader: ShaderPermissions` to both `Permissions` and core `Grant`. Implement componentwise `intersect` and `contains`.

- `efemod`: parse and serialize the nested object. Reject unknown stage keys and non-booleans. Omit an empty group when writing to preserve existing canonical packages.
- `efa/src/mod_folder.rs`: admit `shader` under `[permissions]` and parse the strict nested table.
- `packages.rs::negotiate`: intersect requested and granted shader flags. Keep the result in the existing `PackageInfo.grant`. Never reject a package for missing stage flags.

The namespace requires special care. Today `efemod::check_module`, `negotiate` and `mods.rs::link` enforce namespace permissions before execution.

**Reserve exactly `engine.shader` as a callable control namespace**, using a shared exact-match predicate alongside the existing `buke` exception at all three gates. This allows even `DefaultPolicy` to return a runtime denial. No namespace prefix exemption, no other API access. Every shader operation remains owner-scoped. Keep the namespace declaration in authored manifests for clarity.

### Asset handler changes

The existing handler sees a single asset, and `commit_assets` runs before `PackageInfo` is installed. It cannot securely retrieve the effective grant through today's interface.

Extend `AssetHandler` with two default methods:

```rust
fn check_package(
    &mut self,
    m: &Manifest,
    assets: &BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    Ok(())
}

fn commit_granted(
    &mut self,
    id: ModuleId,
    m: &Manifest,
    grant: &Grant,
    path: &str,
    bytes: &[u8],
    res: &mut Resources,
) {
    self.commit(id, m, path, bytes, res)
}
```

Call package checks during `route_assets`, including preflight, initial load and reload. Pass the negotiated grant through `commit_assets` on both commit paths. Existing handlers retain their behaviour.

`ShaderAssetHandler` owns `shaders/`. Its package check verifies one-to-one declaration/asset correspondence, duplicate names, ABI and quotas. Its per-file check parses and validates WGSL. Keep a bounded cache keyed by content and declaration for reuse at commit, with no visible registration during checks.

Derive required permissions from the actual Naga entry points. Require an exact correspondence with declared names and kinds. Reject undeclared stages even if their functions appear unused.

**No GPU work during package loading.**

## 5. Script API

Register namespace version 1 through the existing host registration mechanism before API export.

```text
engine.shader.enable(name: str) -> i32
engine.shader.disable(name: str) -> i32
engine.shader.set4(name: str, slot: i32,
                   x: f32, y: f32, z: f32, w: f32) -> i32
engine.shader.status(name: str) -> i32
engine.shader.material_id(name: str) -> i64
```

Use the EFVM string ABI already used by host functions. `material_id` returns a positive `MaterialHandle.id` or a negative status. The mod applies that value through the existing `MaterialHandle` component API, subject to its normal world permissions.

```rust
#[repr(i32)]
pub enum ShaderStatus {
    Ready       = 0,
    Pending     = 1,
    Disabled    = 2,
    Unknown     = 3,
    Denied      = 4,
    Unsupported = 5,
    BadArgument = 6,
    Limit       = 7,
    Pipeline    = 8,
    DeviceLost  = 9,
}
```

Activation sequence:

1. Resolve the caller's own registration.
2. Check all required stages against its effective grant.
3. Check renderer and backend support.
4. Check activation quotas.
5. Queue activation and return `Pending`, or `Ready` for an already prepared shader.

A denied activation records `Denied`, emits one warning per registration generation and missing-stage set, and creates no GPU objects. `status` is a pure query. `disable` is idempotent. Parameter writes validate bounds and finite values, and may precede activation.

Never return a script trap for an ordinary shader failure.

## 6. Rendering

Keep the existing core renderer order. `renderers.rs` already invokes 3D before 2D for each window.

```text
No ready effects:
    shadows → forward + sky → target → existing 2D

Ready effects:
    shadows → forward + sky → scene colour A + stored depth
            → effect 1 → B
            → effect 2 → A
            → final effect → target
            → existing 2D
```

With one effect, allocate only A and draw the effect directly to the target. Allocate B lazily for a second effect.

- Scene colour: `Rgba8UnormSrgb`, one sample, `RENDER_ATTACHMENT | TEXTURE_BINDING`.
- Depth: existing `Depth32Float`, add `TEXTURE_BINDING` and `StoreOp::Store` only for the active path.
- Intermediate colour reads return linear values. Writes use automatic sRGB conversion.
- Retain existing PBR exposure and `pbr_neutral` in the forward shader. Effects operate on display-referred linear colour after tone mapping. No second tone map.
- Final pipeline uses `gpu.surface_format`, including the surface view chosen by core. Preserve its existing conversion convention.
- All effects read the original scene depth and the preceding colour result. Never sample an attachment being written.
- Charge intermediate textures and parameter buffers to the renderer's GPU budget. Fall back to direct drawing if attachments cannot be allocated.

Choose the scene colour format before preparing sky and forward pipelines. Both currently use `gpu.surface_format` directly.

Cache custom pipelines by shader ID, source revision, target format, relevant existing `PipelineKey` state and device generation. Parameter changes never create pipelines. Allocate a distinct uniform region per active shader to avoid overwriting earlier draws before submission.

Only **ready** effects change the render path. During compilation, continue drawing normally.

### Backend dependencies

I verified with the locked wasm Cargo feature tree that `coin_dash_3d` includes Naga 30.0.2 and `wgsl-in` through wgpu-core with both `webgl` and `webgpu` enabled.

A WebGPU-only wasm build does not guarantee this. wgpu's `webgpu` feature has an optional Naga relationship. Declare `naga = { version = "30.0.2", features = ["wgsl-in"], optional = true }` explicitly in render3d.

The current combined wasm build can share that dependency. Direct validation calls can retain additional machine code, so measure the difference.

## 7. Untrusted shader execution

A sandboxed EFVM module does not make its GPU program safe. Treat shader-stage grants as privileged capabilities.

Proposed initial limits:

| Resource | Limit per mod |
|---|---:|
| Shader assets | 8 |
| WGSL per asset | 64 KiB |
| Total WGSL | 256 KiB |
| Active effects | 2 |
| Active materials | 8 |
| Parameter slots per shader | 16 |
| Pipeline variants | 32 |

Also cap active effects globally at 4 and start at most one new untrusted pipeline compilation per frame.

Validation policy:

- Parse with `naga::front::wgsl::parse_str`.
- Validate with `ValidationFlags::all()` and a conservative capability set.
- Reject unsupported extensions, overrides, storage bindings, atomics, workgroup memory, binding arrays and oversized types.
- Bound IR expression count, function count, call depth and aggregate local data.
- **Reject loops entirely in mod ABI v1.** The black hole needs none. A reliable bounded-loop recognizer can follow later. Engine and trusted Rust shaders may use ordinary loops.
- Use safe `Device::create_shader_module`, which in wgpu 30 enables checked shader runtime settings. Never use the unchecked/trusted route for mod code.

Loop rejection and runtime checks reduce risk. They cannot guarantee bounded compilation time, GPU time or driver stability. Expensive straight-line code and driver bugs remain possible.

### Pipeline errors

Create an explicit pending state containing the candidate objects and scope futures.

```text
Registered → Pending → Ready
                    ↘ Pipeline
                    ↘ DeviceLost
```

Push wgpu error scopes for internal, allocation and validation errors. Create the module and pipeline, then immediately call `pop()` on each guard in reverse order. Retain the resulting futures. Do not keep an error scope open across a frame.

Poll without blocking on native. On wasm, resolve through a local future and send the result back to the renderer. Publish the candidate only after all scopes have resolved successfully. Discard completions for obsolete generations.

Use shader compilation information to improve diagnostics. Bound log lengths. Do not rely on `catch_unwind` or an uncaptured-error callback as the normal recovery mechanism.

Validate layouts and bind groups before drawing. A failing pipeline falls back to the normal material or skips the effect. Suppress repeat attempts until reload or explicit retry.

Optional timestamp queries are useful for profiling where supported. They arrive after execution and cannot stop a hung dispatch. No timestamp dependency in v1.

### Compute

Reserve the manifest field, reflected stage and `ShaderKind::Compute` now. Permit a structurally valid compute declaration to register, then return `Denied` or `Unsupported` during activation.

The smallest useful later feature is a bounded image-generation kernel:

- One engine-sized, write-only `rgba8unorm` storage texture.
- Read-only parameters and optional scene input.
- Fixed `8×8×1` workgroups, engine-controlled dispatch dimensions.
- Output consumed by a subsequent effect.
- No arbitrary buffers, indirect dispatch or readback.

Check actual device limits and stage support. WebGL2 returns `Unsupported`. Defer this to milestone two.

## 8. Black hole proof

Add the real mod under `examples/coin_dash_3d/mods/black_hole`.

The game's changes are limited to enabling `shader-mods`, calling `set_game_name("coin_dash_3d")`, installing the mod source/policy and loading packages. Reuse its existing storage plugin and `coin_dash_mods`' bundled-source pattern. Skip package loading during `EFE_API_EXPORT`.

Grant fragment for the bundled black hole only. Avoid trusting an imported package merely because its manifest claims the same ID. For this proof, expose only the bundled source or establish trusted provenance in the policy input.

The `.efa` script initializes world position and radius, enables the effect, observes its status, and updates animation phase through `set4`.

The fragment shader:

1. Project `vec4f(world_position, 1)` with `view.view_projection`.
2. Reject behind-camera and out-of-depth-range centres.
3. Convert NDC to top-left UV and calculate projected radius using the camera projection and world radius.
4. Work in physical pixel coordinates to keep the disc circular across aspect ratios.
5. Sample the drawn scene at a radially displaced UV, with a bounded falloff.
6. Preserve foreground pixels using scene depth compared against projected hole depth.
7. Composite a dark central disc, a thin bright photon ring and an inclined, animated orange accretion band.
8. Preserve unaffected pixels outside the influence radius.

Use analytic functions and a small fixed number of texture samples. The effect must visibly bend the actual level, coins and sky as the camera moves. The HUD remains unchanged.

This is a screen-space lensing approximation. Geometry hidden behind the camera or other objects cannot be reconstructed from the colour buffer.

## 9. Failure and lifecycle behaviour

| Situation | Result |
|---|---|
| Invalid manifest, WGSL, ABI or forbidden binding | `ModError::Asset` or manifest/build error, no commit |
| Valid shader, missing stage grant | Mod loads, `enable → Denied`, one warning, no pipeline |
| Missing grant and unsupported backend | `Denied` takes precedence |
| Granted compute on WebGL2 | `Unsupported` |
| Shader API installed with SDL graphics | `Unsupported` |
| Unknown or another mod's shader | `Unknown` |
| Compilation pending | `Pending`, normal rendering continues |
| Pipeline validation or compilation failure | `Pipeline`, diagnostic and fallback |
| Quota or attachment budget exceeded | `Limit`, fallback |
| Invalid parameter | `BadArgument`, previous value retained |
| Failed in-place reload | Old registration and rendering survive |
| Successful reload or unload | Remove registrations, material handles and cached GPU state |
| Device lost | Invalidate GPU generation, report `DeviceLost`, retain CPU definitions |

**Reload:** assign a new generation even when an in-place reload retains `ModuleId`. Use existing handler `unload` before commit. Drop stale asynchronous completions. On successful replacement, `init` reactivates the shader. Purge inactive renderer caches when reconciling frame snapshots.

**Two windows:** effects apply to all 3D cameras in v1. Keep colour and depth targets per `(window, size, format)`, following `gpu/targets.rs`. Share pipelines and immutable definitions across windows on the same device. The existing renderer submits per window, allowing view buffers to be rewritten between submissions.

**Device loss:** surface loss currently triggers reconfiguration in core. Actual device loss requires separate handling. Register a generic device-loss signal in core's existing `GpuContext`, preserve renderer reinitialization through `Renderer3D::init`, and rebuild renderer-owned objects on a new device. Automatic recovery of the whole engine is a separate core graphics task if the application lifecycle cannot recreate the device. Do not promise transparent recovery until tested.

## 10. Implementation packages

Six owners, with disjoint file assignments.

| WP | Owner and files | Deliverable |
|---|---|---|
| **1** | Shader tooling — new `crates/shader-build/**`, workspace `Cargo.toml`, `Cargo.lock`, `render3d/build.rs`, `render3d/Cargo.toml`, `src/shaders/**`, `tests/gpu_abi.rs`, `efescript/{Cargo.toml,src/pack.rs,tests/pack.rs}`, `xtask/src/mods.rs` | WESL compiler, public package, feature matrix, generated WGSL, deterministic mod packing |
| **2** | Loader — `efemod/src/{manifest,package}.rs`, `efa/src/mod_folder.rs`, core `scripting/{load,packages,mods}.rs`, new scripting submodule and loader tests, `docs/MOD_LOADING.md` | Permissions, exact control namespace, grant-aware handler hooks and package preflight |
| **3** | Registry — render3d `src/{lib,plugin,extract,contract}.rs`, new `src/shader/**`, registry/validation tests | Public types, resource, frame snapshot, validation, handler, script bridge and material allocation |
| **4** | Renderer — render3d `src/gpu/**`, `src/prepare/**`, `src/settings.rs`, `tests/gpu/**` | Generated module integration, feature gates, material selection, pending pipelines, post-processing and budgets |
| **5** | Graphics lifecycle — core `render/gpu.rs`, graphics lifecycle integration and corresponding core tests | Generic device-loss signalling and reinitialization boundary |
| **6** | Proof and integration — `examples/coin_dash_3d/**`, `docs/RENDER3D.md`, `render3d/structure.md` | Black hole package, policy, native/web integration, visual tests and documentation |

**Order:** agree on ABI, feature names and the Rust boundary types first. Start WP1, WP2 and WP5 in parallel. WP3 and WP4 can then work concurrently against those definitions. WP6 can author the mod immediately and integrate after WP1–4. WP5 does not block ordinary rendering tests.

Keep shader validation and registry state below plugin and GPU modules in the dependency graph. Split `packages.rs` routing helpers into a child module since that file already exceeds 1,000 lines.

## 11. Acceptance tests

1. **Build:** default, minimal, each individual renderer feature, registry-only and shader-mods builds. Reflect actual generated WGSL in `gpu_abi.rs`. Confirm WESL is absent from normal native and wasm game dependency trees. Compare stripped native and compressed wasm sizes.
2. **Packaging:** deterministic `.efmod`, imports resolved, no WESL assets remaining, malformed paths, duplicate declarations, source/output limits, canonical permission round-trip.
3. **Permissions:** all eight requested/granted stage combinations, default denial, extra hidden entry points, same-name mods, cross-owner calls and grant reduction on reload. Assert denial creates zero shader modules and pipelines.
4. **Registry:** plugin and mod material draws, parameter updates without pipeline churn, deterministic ordering, failed reload, unload, delayed stale compilation results.
5. **GPU:** extend existing Vulkan and GL/WebGL2-limit tests. Test zero, one and three effects, depth occlusion, sRGB identity pass, resize, two cameras, low budgets, deliberate pipeline failure and device-generation reset.
6. **Proof:** extend `coin_dash_3d/tests/web/run.mjs`, which currently selects WebGL, with separate forced WebGL2 and WebGPU runs. Capture backend identity and images. Assert scene distortion, dark centre, bright ring, camera tracking, foreground occlusion, unchanged HUD, and restoration after unload. Repeat on native Vulkan and GL.

### Verification boundary

I inspected the requested repository paths, relevant adjacent implementations, the locked wasm dependency tree, and locally installed WESL 0.6.0, Naga 30.0.2 and wgpu 30.0.2 sources. `crates/core/src/engine/render/surface.rs` does not exist in this checkout. Its relevant responsibilities are in `gpu.rs`, `surface_format.rs` and `extra_surface.rs`.

The proposed ABI, generated output size, WebGL2 depth sampling behaviour, browser error recovery and black hole visuals remain **unverified experimentally**. No builds, GPU tests or browser tests were run. No repository files were changed.