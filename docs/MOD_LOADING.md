# Loading scripts and mods

A practical guide to what the engine does when you load code. Source:
`crates/core/src/engine/scripting/{load,packages,reload,cache,mods}.rs` and `engine.rs`.
Format of a package: [`crates/efevm/MOD_PACKAGE.md`](../crates/efevm/MOD_PACKAGE.md). Design:
`crates/efescript/docs/e10-design.md`. Tests: `crates/core/tests/{load,reload,packages}.rs`.

## Game scripts and mods

| | Game script | Mod |
|---|---|---|
| Inputs | `.efa` source, `.efvm` bytecode | `.efmod` package, mod folder (`mod.toml`) |
| Who wrote it | you | a third party |
| Checks | none: it may import any registered namespace | game check, id clash, dependencies, **policy**, asset check |
| Can provide functions | no (`ScriptError::NotAMod`) | yes (`provide`, section 13) |
| Reloadable by `reload_mod` | no | yes |

A script you ask for by path is game code and is trusted. A mod only *requests* namespaces
(`[permissions]` in `mod.toml`); your `ModPolicy` decides what it *gets*:

```rust
engine.set_mod_policy(|r: &ModRequest<'_>| match r.manifest.id.as_str() {
    "inventory" => Ok(Grant { namespaces: vec!["engine.log".into()], ..Grant::default() }),
    other => Err(format!("{other} is not welcome")), // becomes ModError::Denied
});
```

The grant is intersected with the request and covers the whole package. A mod's imports (and
the events it uses) must lie inside the grant or in the namespaces of its declared
dependencies, else `ModError::NotGranted`. The exact namespace `engine.shader` (not
`engine.shaders` or `engine.shader.*`, matched by `efemod::is_shader_ns`) is exempt alongside
`buke` at manifest, negotiation and link checks so a denied mod still loads and gets a run-time
error. `Grant` also carries the VM `budget` per frame, `memory_pages`, `shader`
(`efemod::ShaderPermissions`: `vertex`, `fragment`, `compute`, `loops`, `textures`, all `false` by default;
intersected with `permissions.shader` and never refusing a package for missing flags), and the
component limits `max_component_types` (16) and `max_component_size` (256 bytes), see
[Mod components](#mod-components). The default policy (`DefaultPolicy`) grants nothing, and
nothing is loaded unless you register a source or call `load`.

## Consent: inspect, then approve and load

The engine never shows a prompt and never grants `native` through any preset (including
`PresetPolicy::trusted()`). Games inspect a package without executing code, show the
engine-written capability explanations, obtain explicit approval, and supply a content-bound
`BoundConsent`:

```rust
use efeengine_core::efemod::{ReadLimits, inspect_mod};
use efeengine_core::mods::{
    ApprovalPolicy, BoundConsent, ConsentDecision, Grant, NativeMode, PresetPolicy,
    approve_mod, capability_catalog, load_approved_mod,
};

let inspection = inspect_mod(&bytes, &ReadLimits::HARD)?; // pure: runs nothing, opens no library
let catalog = capability_catalog(); // `native` states it gets the same access to the computer as the game
let consent = approve_mod(&inspection, ConsentDecision {
    game_id: "my_game".into(),
    grant: Grant::default(),
    native_mode: NativeMode::Off, // or NativeMode::InProcess with `native_target: Some(triple)`
    native_target: None,
    dependencies: vec![],
    user_provided: false,
})?;
let saved: String = consent.encode()?; // format_version 1 JSON, <= 64 KiB, no paths/personal data
let restored = BoundConsent::decode(saved.as_bytes())?;

// Either load directly (free function; no new methods on `Engine`):
let id = load_approved_mod(&mut engine, &bytes, &restored)?;

// Or keep standing approvals for `load_mods`, `DirSource`, hot reload, and `watch_package`:
engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::trusted()).with_approval(restored));
```

- **Script-only mods keep working without an approval record.** `DefaultPolicy`, `PresetPolicy`,
  and ordinary `ModPolicy` closures need no `BoundConsent` for format 1/2 packages.
- **Native mods always require explicit approval.** Only `NativeMode::Off` (optional native mod
  with a runnable fallback) and `NativeMode::InProcess` exist today (helper and Wasm modes are
  omitted until implemented). No preset, mod manifest, or server can grant `native`.
- **Content binding.** `BoundConsent` pins `package_hash` (exact BLAKE3 of the `.efmod`),
  `request_hash` (canonical digest of requests, interface, systems, components, dependencies, and
  native metadata), `game_id`, `mod_id`, effective `grant`, `dependencies` (exact versions and
  hashes), and — for `NativeMode::InProcess` — `native_target` and `native_library_hash`. A
  changed byte in the package, library, or dependency invalidates approval.
- **All load paths.** Approval is checked on direct bytes (`load_input`, `load_approved_mod`,
  `check_package`), registered `ModSource`s (`load_mods`, `reload_mods`, `check_sources`),
  `DirSource`, mod folders (`LoadInput::Folder`, `build_folder`), package watchers
  (`watch_package`), explicit reload (`reload_mod_input`, `reload_mod`), dependent folder rebuilds
  (`rebuild_dependents`), rollback (`swap_mods` / `restore`), and retained-package reinstallation.
- **Final loader gate.** Until the native loader (D4) is built, an unapproved or changed format 3
  package fails with a consent error (`not approved` / `approval invalid`), whereas an approved
  format 3 package passes consent and policy negotiation and is refused at the final gate
  (`refuse_format3`) with a distinct error stating that this build has no native loader.

## `Engine::load` and `load_input`

```rust
engine.load("scripts/mover.efa")?;       // native: dispatch on the path
engine.load("mods/inventory.efmod")?;    // native
engine.load("mods/inventory")?;          // a folder with mod.toml
engine.load_input(LoadInput::Package { label: "inventory.efmod", bytes: &bytes })?; // every target
```

`load` reads the path and calls `load_input`. The `LoadInput` kinds:

- `Efa { name, files, root }`: game script, compiled through the cache (feature `efa`).
- `Efvm { name, bytes }`: game module.
- `Package { label, bytes }`: a mod from `.efmod` bytes.
- `Folder { label, files, assets }`: a mod from source; `files` is any `efa::asm::FileSource`
  (`FsSource`, `MemSource`, your own), `assets` the asset paths relative to `[build] assets`.

The result is `Loaded::Module(id)` or `Loaded::Package(id)`. `init` runs right away. Without
the `efa` feature, `.efa` and folders give `LoadError::CompilerDisabled`.

## Mod sources

```rust
pub trait ModSource {
    fn list(&mut self) -> Vec<ModItem>;                       // every mod, now
    fn changed(&mut self) -> Vec<String> { vec![] }           // labels that changed (hot reload)
}
pub struct ModItem { pub label: String, pub body: ModBody, pub user_provided: bool }
                                        // body: Package(Vec<u8>) | Folder { files, assets }
```

`user_provided` says the player brought the item (an import, a download) and the game did not
ship it. The engine clears `Grant::jit` for such a mod whatever the policy answers, also on every
reload, so a source that lists user content must set it, libraries among them included.

`DirSource::new(dir)` (native, `user_provided: false`) lists `*.efmod` files and sub-folders with a `mod.toml`; its
`changed` compares file length and modification time, and the content of files written in the last
two seconds. It is never installed for you:

```rust
engine.add_mod_source(DirSource::new("mods"));
```

`efeengine-storage` has such a source for the mods that ship with a game plus the ones the player
imports (`add_mods`, [STORAGE.md](STORAGE.md#mods)); `Scripting::check_package` runs the checks that
come before instantiation without loading anything.

A custom source (a download, a workshop) only has to turn what it has into `ModItem`s:

```rust
struct Workshop { cache: Vec<(String, Vec<u8>)>, dirty: Vec<String> }

impl ModSource for Workshop {
    fn list(&mut self) -> Vec<ModItem> {
        let item = |(name, bytes): &(String, Vec<u8>)| {
            ModItem { label: name.clone(), body: ModBody::Package(bytes.clone()), user_provided: true }
        };
        self.cache.iter().map(item).collect()
    }
    fn changed(&mut self) -> Vec<String> { std::mem::take(&mut self.dirty) }
}
engine.add_mod_source(Workshop { cache: downloaded, dirty: vec![] });
```

`label` is only a name for reports; the mod's identity is its manifest id. A folder source
should implement `FileSource::list` (`FsSource` and `MemSource` do) so the engine can hash it;
without it every load of the folder counts as changed.

## What `load_mods` does

`engine.load_mods() -> LoadReport` (`loaded`, `failed`, `skipped`; `reload_mods` also fills
`reloaded` and `unloaded`):

1. **List** every source, in registration order.
2. **Read manifests** only (`read_package`, or `prepare_mod` for folders) and hash the content.
   Unreadable items go to `failed`. An item whose id is loaded with the same hash goes to
   `skipped`; with another hash it fails with `AlreadyLoaded` (see below).
3. **Resolve** all items and the loaded mods with one `efemod::resolve`: missing or
   mismatched dependencies, duplicate ids and cycles are `ModError::Resolve`.
4. In dependency order, per item: **compile** a folder (through the cache, against the game
   index plus the indexes of its dependencies), then game check, id clash and dependency check,
   **grant** (policy, then imports against the grant), **check assets** (every handler's
   `check`; any `Err` refuses the whole mod, `ModError::Asset`), **instantiate** (link, register
   what it provides) and **commit** (handlers' `commit`; unhandled assets stay in
   `PackageInfo.assets`).
5. A mod whose dependency failed is reported as `ResolveProblem::DependencyFailed`.
   `init` of every loaded mod runs after all loads.

A failed item changes nothing: no namespace, no handler commit, no module id.

A mod folder can also declare explicit system sides (`[[system]]` in `mod.toml` for `.efa` and
`.wasm` mods, or `@server_system` / `@client_system` / `@hybrid_system` decorators in `.buke`
mods), which produces a format version 2 `.efmod` (`crates/efevm/MOD_PACKAGE.md` sections 3–4).
Untagged folders continue to produce format version 1 packages unchanged. For `.buke` mods, a
`[[system]]` entry for the same export as a decorator is rejected even when the values match,
naming both files. `efescript inspect` prints `format_version: 2` and the `systems:` list for
format 2 packages. The engine runs the declared systems by role (see below); an engine older
than format 2 refuses such a package.

## Dependencies

```toml
[mod]
id = "shop"
version = "1.2.0"

[dependencies]
inventory = "^1"          # a loaded mod within that range; its namespace needs no grant
```

A dependency must be a loaded package in range. A folder mod is compiled against the
dependency's index, so it can `import inventory.add_item`.

## `[meta]` and `AssetHandler`

`[meta]` in `mod.toml` is a free-form table (at most 64 KiB, depth 16) kept in the manifest as
JSON: `engine.package(id).unwrap().manifest.meta`. Assets are any files under `[build] assets`.
An `AssetHandler` takes over the assets it `matches` (first handler wins):

```rust
struct Items(Vec<String>);
impl AssetHandler for Items {
    fn matches(&self, path: &str) -> bool { path.ends_with("items.json") }
    fn check(&mut self, _m: &Manifest, path: &str, bytes: &[u8]) -> Result<(), String> {
        std::str::from_utf8(bytes).map(|_| ()).map_err(|e| format!("{path}: {e}")) // before anything loads
    }
    fn commit(&mut self, id: ModuleId, m: &Manifest, path: &str, bytes: &[u8], res: &mut Resources) {
        res.insert(/* put the items where the game reads them */);
    }
    fn unload(&mut self, id: ModuleId, res: &mut Resources) { /* take them out again */ }
}
engine.add_asset_handler(Items(vec![]));
```

`AssetHandler` also has two default methods: `check_package(&mut self, m, assets)` runs once per
package before per-asset `check` (on preflight, initial load, in-place reload and replacement,
even when no asset matches the handler), and `commit_granted(&mut self, id, m, grant, path,
bytes, res)` receives the effective negotiated `Grant` and defaults to calling `commit`.
`unload` runs when the mod unloads and before the `commit_granted` of a hot reload or reload.
Names `manifest.json`, `module.efvm` and `engine/*` are reserved.

## Mod components

A mod can declare components of its own in `[meta]`. They are real archetype columns (plain
bytes, `Pod`), so scripts and Rust use them like built-in ones.

```toml
[[meta.component]]
name = "Health"
doc = "optional"
fields = [ { name = "hp", type = "f32" }, { name = "max", type = "f32" }, { name = "pos", type = "f32", count = 2 } ]
tracked = true   # optional, default true: change ticks on
```

- **Fields.** `type` is a primitive name: `u8 i8 u16 i16 u32 i32 u64 i64 f32 f64 bool entity`;
  `count` (default 1) makes an array. The layout follows `repr(C)`: each field is aligned to the
  size of its type, the component is aligned to its largest field and its size is padded to
  that. At least one field; field names are identifiers and unique; unknown keys are errors.
- **Name.** The component is registered as `mod:<mod id>/<Name>` (owner `mod:<mod id>`, id
  `fnv1a32(name)`), in the `TypeRegistry`, the API index and the world, before the mod's `init`
  runs. `StructDesc::validate` accepts this form (`efevm::api::is_type_name`); it cannot appear
  in a `&Name` function parameter and `.efa` code cannot spell it, so scripts get the id with
  `engine.world.component_id("mod:inventory/Health")` (put it in a global in `init`). An `.efa`
  `component` block is not supported.
- **Declaration errors** fail the load before anything is touched, as
  `ModError::Component { id, component, reason }`: bad type, duplicate field, no fields, a
  duplicate or non-identifier name, a name that is already registered, a component over 64 KiB,
  more than 256 components or 64 fields.
- **Limits.** `Grant::max_component_types` (default 16) and `Grant::max_component_size` (default
  256 bytes) are checked after the policy answers; `ModRequest::components` lists what the mod
  declares (`name`, `size()`, `align()`, `desc`) so a policy can decide or raise the limits.
- **Scripts.** `engine.world.get/set/has/insert/remove/changed/query` work on the id exactly as
  for Rust components, including the buffered `set` and a module seeing its own sets. They can be
  put on any entity, including game entities that keep their typed components.
- **Rust.** `ctx.dyn_get(e, id) -> Result<DynRef, CompError>` (bytes, shared borrow of the
  column) and `ctx.dyn_get_mut` (stamps the change); `engine.types().view(world, e, id)`
  gives a `DynView` with `field::<T>("name")`, `field_f32("hp")` and `DynComponent { desc, bytes }`
  underneath; `view_mut(..).set_field("hp", 1.0f32)` writes. `TypeEntry::read/write/insert/remove/has`
  work on them (so `Commands::insert_raw` too). Parallel systems cannot declare a mod component
  in `Access`: `ParCtx::dyn_get` reads it through a run-time checked shared borrow (a conflicting
  write would panic; only exclusive systems write them, so treat them as read-only there).
- **Entities of a mod.** An entity spawned by a script (`engine.world.spawn`) carries a Rust-only
  untracked `SpawnedBy(module)` component (not visible to scripts).
- **Unload** (`unload_mods`, a mod dropped by `reload_mods`, `Engine::unload_module`): first
  every entity with `SpawnedBy(module)` is despawned (collected in query order, then despawned),
  then each component is unregistered, which removes it from all remaining entities, and its type
  leaves the registry and the index. Loading the mod again registers a new generation.
- **Replacing a mod** (`reload_mod`, `reload_mods`): the old module's spawned entities are
  despawned (its `init` runs again and spawns anew). A component with an identical layout (same
  size, alignment, field names, types, counts and `tracked`) in the new version is kept as it
  is: data, ticks and registration stay. If the layout changed it is *migrated* after the whole
  swap succeeded: every entity that has it (world order) gets the new layout, where a field with
  the same name, primitive type and count keeps its bytes and every other field is zero.
  Components the new version does not declare are removed from all entities. If the swap fails
  and the previous versions are restored, the component data was never touched. The spawned
  entities of the failed attempt's old version are gone (they are despawned before the new
  version loads), and `init` of the restored version spawns them again.
- **Hot reload in place** (watched file or source, module id kept): changing the code is fine,
  the entities stay. Changing the declared components is refused (`ModError::Component`, the old
  version keeps running); a source reload then queues `reload_mods`, which replaces the mod with
  the migration above, and a watched package or file needs `Engine::reload_mod`.
- **Determinism.** Spawn, despawn and migration order comes from query order and sorted maps,
  never from hash iteration; one thread and four threads give identical worlds.

## Shaders

When `efeengine-render3d` is built with the `shader-mods` feature (which implies `shader-registry`),
`Render3DPlugin` installs a `shaders/` `AssetHandler` and registers the `engine.shader` v2 script
namespace. A 2D game gets the same bridge from `SpriteShaderPlugin` (`efeengine-sprite-shaders`,
without the 3D renderer); both plugins may be installed and share one registry (`efeengine-shaders`).
A shader of a kind that no installed renderer draws loads, and `enable` returns `Unsupported`.

```toml
[permissions.shader]
vertex = true
fragment = true
compute = false
loops = false            # dangerous: grant only to trusted mods (see Permissions below)
textures = false         # sprite shader texture sampling (group 2 bindings 0..=7)

[[meta.shader]]
abi = 1
name = "glow"
kind = "effect"          # "effect", "material", "compute" or "sprite" (2D, see below)
path = "shaders/glow.wgsl"
fragment = "fs_main"     # "effect": fragment only; "material": fragment + optional vertex; "compute": compute only
order = 100              # optional i16, effects only (default 0)
params = [[1.0, 0.0, 0.0, 1.0]] # optional defaults; length sets writable vec4 slots (max 16)
# textures = [{ path = "shaders/noise.png", filter = "linear", wrap = "repeat" }] # sprite only, max 4
```

- **`kind = "sprite"`** is a fragment shader for quads of the 2D world, drawn by the script with
  `draw_sprite` or `draw_sprite_ex`. It takes `blend = "alpha"` (default) or `"additive"`, optional
  `textures` (up to 4 slots: `path` optional PNG under `shaders/`, `filter = "nearest"|"linear"`,
  `wrap = "clamp"|"repeat"`), and no `order`. The input is `efe::sprite` (`SpriteIn`: `uv`, `world`,
  `color`, `data0`, `data1`; `params`; optional `tex0..tex3`/`samp0..samp3`), the vertex stage is
  the engine's. No `view` binding. Limits: 4 active shaders and 512 quads per frame for each mod, 32
  and 4,096 for all; sprite shader PNGs are checked from their header before decoding (max
  1024x1024 each, 4 MiB decoded per mod counted once per unique path, 5 MiB compressed per file and
  in total per mod), must be valid PNG content (not only `.png` extension), are loaded into
  `Textures` at commit in any asset order, and are removed on unload, reload and failed load. See
  [RENDERING.md](RENDERING.md#shaders-in-2d-spriteshaderplugin).
- **Strict checks before commit.** `[[meta.shader]]` rejects unknown keys, unsupported `abi`,
  duplicate shader names or paths, invalid paths (shaders must be under `shaders/` and end in
  `.wgsl`; textures must be under `shaders/` and end in `.png` with valid PNG content), mismatched
  or undeclared entry points, bad WGSL, forbidden constructs and quota violations (8 shaders, 64 KiB
  each, 256 KiB total per mod; max 4 texture slots per sprite shader). Every file under `shaders/`
  must match a shader or texture declaration.
- **Permissions.** `engine.shader` is exempt from namespace grants so even `DefaultPolicy` mods
  load and get a runtime status instead of a link error. Each shader permission (`vertex`, `fragment`,
  `compute`, `loops`, `textures`) is intersected against the policy's `Grant::shader`; a missing permission does
  not refuse the package, it makes `enable` return `Denied` (4) and emits one warning naming the mod,
  shader and every missing `shader.<perm>` permission on one line. Loop usage and texture slot usage
  are detected from the parsed Naga module (any `for`, `while` or `loop`, or any group 2 binding),
  never from a claim by the mod; shaders without them do not need `loops` or `textures`.
  `set_texture` also returns `Denied` without `shader.textures`, and texture PNGs are not uploaded
  when `shader.textures` is false.
- **What `loops` means (grant only to trusted mods).** A long or endless loop can freeze the GPU for
  the whole machine, and nothing stops or preempts it once it runs. Safe
  `wgpu::Device::create_shader_module` in wgpu 30 passes `ShaderRuntimeChecks::checked()`
  (`force_loop_bounding: true`), which does **not** make loops safe: on Vulkan (SPIR-V), Metal
  (MSL) and DX12 (HLSL), Naga 30 injects a 64-bit countdown counter that only breaks after `2^64`
  iterations (to prevent compilers from treating infinite loops as undefined behavior, not as a
  timeout); on GL / WebGL2 (GLSL backend), Naga 30 injects no loop bound at all; on the WebGPU
  backend, raw WGSL is passed straight to the browser without applying `ShaderRuntimeChecks`.
  Grant `shader.loops` only to mods you trust.
- **Script API (`engine.shader`, version 2).** All calls are scoped to the calling mod; anything
  else returns `Unknown` (3) and ordinary failures never trap:
  `enable(name) -> i32`, `disable(name) -> i32`,
  `set4(name, slot: i32, x: f32, y: f32, z: f32, w: f32) -> i32`,
  `status(name) -> i32`, `material_id(name) -> i64` (positive `MaterialHandle.id` or negative status),
  `draw_sprite(name, layer: i32, pos: Vec2, size: Vec2, color: Vec4) -> i32`,
  `draw_sprite_ex(name, layer: i32, pos: Vec2, size: Vec2, radians: f32, color: Vec4, data0: Vec4, data1: Vec4) -> i32`,
  `set_texture(name, slot: i32, texture: i32) -> i32` (binds a live texture id, `0` = white fallback;
  negative/unknown ids or slots and another mod's private shader PNGs return `BadArgument` without
  changing the slot; requires `shader.textures` else `Denied`)
  (queues one sprite quad on `layer` during the open submission window; vectors use the canonical `BukeVec2`/`BukeVec4` wire layout, non-finite values return `BadArgument`).
- **Status codes.** `0` Ready, `1` Pending, `2` Disabled, `3` Unknown, `4` Denied, `5` Unsupported,
  `6` BadArgument, `7` Limit, `8` Pipeline, `9` DeviceLost. Compute shaders validate and register
  but return `Denied` or `Unsupported` on activation.
- **Reload and unload.** Unloading removes the mod's shaders and releases their fallback materials.
  A failed in-place reload leaves the previous generation active; a successful reload registers a
  new generation with the newly negotiated grant.
- **Example.** [`examples/coin_dash_3d/mods/black_hole`](../examples/coin_dash_3d/mods/black_hole)
  is a bundled fullscreen effect mod (WESL source packed to WGSL via `cargo xtask mods coin_dash_3d`).
  [`examples/ruin_blade/mods/arcane_sparks`](../examples/ruin_blade/mods/arcane_sparks) is a Büke mod
  for a 2D game: it reads the magic bolts through the game's own `ruin_blade.spells` namespace and
  draws a particle trail and impact bursts with a `sprite` shader.

## The `.efapi` of a mod

A mod's API fragment is built from its declaration, without running the game: its namespace
(`<id>`, the manifest's `api_version` and doc), the functions it provides, its events, its own
structs, and every `[[meta.component]]` as a struct `mod:<id>/<Name>` owned by `mod:<id>` with its
component id. It is the same data the engine registers when the mod loads (a test compares them),
built by `efemod::api_fragment(&manifest, &module)`.

- `efescript pack DIR` writes `<out>.efapi` next to the `.efmod`; `cargo xtask mods <example>` writes
  one beside each package in `target/mods/<example>/`.
- `cargo xtask mod-api examples/<example>/mods/<name> [-o FILE] [--api GAME.efapi]` writes just the
  fragment (default `<name>.efapi`). Inside an example it builds against that example's exported
  game index and the sibling mods it depends on; elsewhere pass `--api`.
- `cargo xtask check-scripts <example>`: a script with `; needs-mod: NAME` as one of its leading
  comment lines is checked against the game index merged with the fragment of
  `examples/<example>/mods/NAME` (and the fragments of the mods that one depends on), using
  `ApiIndex::merge`. If no such mod folder exists, or it does not build, the command fails and says so.
- Use a fragment the same way as any `--api` input of `efescript` and the LSP: merge it with the
  game's `.efapi` (`--api game.efapi --api mod.efapi`).

Mods register at any time, also after the game loop started: the lock of
[SYSTEMS.md](SYSTEMS.md) is for the game's own registration.

## System sides (package format 2)

A package manifest with explicit `systems` (format version 2, validated against `module.efvm` by
`efemod::validate_systems`) or a raw EFVM module loaded with `ModOptions::with_systems(...)` builds
a `SystemPlan` once when the module is validated and instantiated (or reloaded).

- **Role lookup:** `script_system` reads `Option<efemod::Role>` once per scripting phase and copies
  it into the immutable `FrameView` shared across serial and parallel lanes. No `Role` resource
  means every system runs (`Server`, `Client`, and `Hybrid`). Untagged conventional `frame` and
  untagged `@script` entries default to `Hybrid` and therefore run on `Server`, `Client`, and no
  role.
- **Dispatch order per module:** pending role-neutral `init`, budget reset (one shared budget per
  module), task cancellation and eligible task resumes, untagged conventional `frame(dt)` (if present
  and `"frame"` is not explicitly declared), explicit frame systems in declaration order, then
  eligible attached `Script` entries. An explicitly declared `"frame"` runs only at its declared
  position.
- **Scheduling versus authorization:** side declarations control automatic scheduling only. They do
  not block calling a mod's provided functions from a dependent mod running on a side where the
  provider's own systems are disabled, and they do not isolate bytecode inside the same module.
- **Disabled systems:** never enter the VM, consume no budget, and do not update `Script.state`.
  Exhausting the shared module budget skips the rest of that module's work for the frame without
  affecting other mods in the same lane or other lanes.
- **Acceptance suite:** [`docs/reports/2027-01-01-mod-sides-acceptance.md`](reports/2027-01-01-mod-sides-acceptance.md)
  maps every requirement of the matrix, additional tests, security edge cases, and the browser page
  (`examples/native_mod/tests/web/run_mod_sides.mjs`).
- **Büke tasks and role switches:** tasks inherit their creator's module generation, system id, and
  side (`init` and untagged entries are `Hybrid`). Tasks of an inactive side or old generation are
  cancelled before they can resume (including sleeping tasks). On a role transition, `Script.state`
  resets to `0` for entity entries leaving or re-entering eligibility; shared module globals survive
  until reload.
- **Reload:**
  - Package reloads (`watch_package`, `reload_mod`, `reload_mods`, and source hot reload) validate
    and swap the new `SystemPlan` with the new instance; if validation, linking, or policy checks
    fail, the previous instance, plan, metadata, and tasks keep running.
  - A behavioral fingerprint (`packages/fingerprint.rs`) covers module bytes, ordered explicit
    system declarations, Büke `module.roots`, `id`, `version`, `api_version`, `game`, dependencies
    (order-insensitive), canonical `[meta]` (including components), requested permissions, and
    `user_provided`. When a dependency reloads (from a mod source or `watch_package`), folder
    dependents are rebuilt transitively and reloaded whenever their behavioral fingerprint or
    negotiated `Grant` / allow-list changes — even when `module.efvm` bytes are unchanged — and
    skipped otherwise (so doc-only or asset-only edits do not restart an unchanged dependent).
    Note: changing a dependency's `description` changes its `namespace_doc`, which changes the
    `ApiIndex::hash` compiled into dependents.
  - In-place reloads bump the module generation, cancel all old tasks (including sleeping tasks),
    reset `Script.state` to `0`, clear cached entry resolutions, and clear that module's
    `entry:*`/`frame:*` warning deduplication keys so a disappearing entity system warns again if
    it returns and disappears later. Manifest-only dependents also block incompatible version bumps
    during in-place reloads.
  - Full replacement (`reload_mod` / `reload_mods`) rebinds surviving game-owned (and
    foreign-mod-spawned) `Script` components to the replacement `ModuleId` with `state = 0` on
    both commit and rollback (entities spawned by an unloaded mod are still despawned). If an
    entity system disappears or changes kind to `frame`, the attached `Script` warns and skips
    safely and resumes if a compatible entry returns; if its side changes (or becomes untagged
    `Hybrid`), dispatch follows the new side.
  - Raw watched `.efvm` reloads retain and re-validate the original `ModOptions::systems`. Watched
    `.buke` sources regenerate their `SystemPlan` from source decorators via `reload_buke_game`.
  - Raw watch/reload entry points (`watch_module` / `Scripting::watch`, `watch_source`,
    `reload_module_with_meta`, `reload_buke`) refuse package slots so package metadata is never
    silently discarded.

## Content hash and `AlreadyLoaded`

Loading a mod records `PackageInfo.hash` (blake3, 64 hex characters) and `PackageInfo.source`
(the label). A package hashes its `.efmod` bytes; a folder hashes every file of the folder,
sorted by path, each as its path and its bytes. If a mod with the same id is loaded,
`load`, `load_input` and `load_mods` fail with

```
ModError::AlreadyLoaded { id, module, same_contents }
// "mod `x` is already loaded"
// "mod `x` is already loaded (contents changed; use reload_mod)"
```

`load_mods` does not report an identical mod as a failure: it lands in `LoadReport::skipped`,
so calling it twice is harmless.

## Reload and unload

```rust
match engine.reload_mod("mods/inventory")? {          // or reload_mod_input(LoadInput) on web
    Reloaded::Unchanged(id) => {}                      // same hash: nothing happened
    Reloaded::Replaced { id, dependents } => {}        // new module id; dependents reloaded
    Reloaded::Loaded(id) => {}                         // it was not loaded: a plain load
}
let report = engine.reload_mods();   // new: load; changed: replace; same: skipped; gone: unloaded
let gone = engine.unload_mods();     // UnloadReport { unloaded, failed }
```

**Replacing a mod.** The mod and every loaded dependent are unloaded (dependents first, handlers'
`unload` called), the new version loads, then each dependent loads again against it (a folder
dependent is recompiled, a package dependent loads from the module the engine retained).
Module ids change (an id is never reused) and `init` runs again for each of them. The entities
the old modules spawned are despawned; mod components are kept or migrated (see
[Mod components](#mod-components)).

**Failure and rollback.** A new version that does not build fails before anything is touched.
Any later failure (a dependent no longer links, the policy refuses) unloads what was loaded in
the attempt and loads the previous versions back. The error is
`ModError::ReloadFailed { id, cause, restored }`: `restored == true` means the old versions run
again; `false` means the restore failed too, the mod is left unloaded and the log says why.
A game module that uses the mod cannot be put back (the engine keeps no source for it), so the
reload is refused up front and nothing changes.

**`reload_mods`.** Re-lists every source and classifies each item by id and hash, with one
dependency resolve. Mods that came from a source and are no longer listed are unloaded with
their dependents. All changed mods are swapped together, so a mod and its dependent can change
in step (an API break plus the matching update). Limit: a new mod that a changed mod needs
but that itself needs another changed mod cannot be ordered, and the changed mod fails.

**`unload_mods`.** Every mod, latest loaded first, with handlers' `unload`, its spawned entities
despawned and its components removed. Game modules stay loaded; a mod that a game module still imports from stays too, listed in `failed`.

**Hot reload.** The script system asks each source `changed()` at most every 0.25 s of engine
time, reloads the changed loaded mods *in place* (module ids stay, `init` runs again, a failure keeps
the old version; an incompatible change is refused there, which `reload_mod` can do), and rebuilds
dependent folder mods transitively (also after a `watch_package` reload) when their behavioral
fingerprint or effective grant changes. Queue the explicit
version from a system with `ctx.commands.reload_mods()` (script_demo: press R) and `ctx.commands.unload_mods()`
(coin_dash_mods: press U); the engine logs both reports.

**Game scripts from source.** `engine.watch_source(id, "scripts/main.efa")` (native) watches every `.efa` file under the
root's directory: a change recompiles the root through the cache and swaps the module in place (same module id,
`init` runs again, `Script.state` resets, a compile error is logged and the old version keeps running). The world
is kept; the module's memory is not (see `examples/coin_dash_scripts`).

## `ScriptCache`

`engine.cache()` is the engine-owned cache; configure it with `EngineConfig.script_cache`:

```rust
EngineConfig { script_cache: CacheConfig { disk: CacheDir::Path("cache".into()), memory: true, max_disk_bytes: 64 << 20 }, ..Default::default() }
```

`CacheDir::Platform` (default: `$XDG_CACHE_HOME` or `~/.cache`, `Library/Caches`, `%LOCALAPPDATA%`,
under `efeengine/<game name>`, resolved on first use), `CacheDir::Off`, `CacheDir::Path(p)`.

- **Memory** (all targets): skips decoding and verifying the same bytes twice. Key: blake3 of
  the bytes; a hit is confirmed by comparing the full bytes. Capped at 64 MiB, cleared past it.
- **Disk** (native only; web is memory only): stores compile results of `.efa` and mod
  folders as `<base>/efa/v{CACHE_FORMAT}/<xx>/<hash>.{efvm,deps}`. Key: blake3 of the cache
  format, the `efa` version, the root file's name and contents, and the API index hash.
  `.deps` lists every file the compile read with its hash.
- **A hit is checked:** each file in `.deps` is re-read and re-hashed, the `.efvm` is decoded
  and verified, and its recorded index hash must equal the current one. Any mismatch is a miss
  and the stale entry is deleted. Linking and the policy always run after a hit. Writes go to
  a temp file, then `rename`. `max_disk_bytes` is enforced once per engine, oldest first.
- `engine.cache().stats()` returns `CacheStats` (`mem_hits`, `decodes`, `disk_hits`,
  `compiles`, ...); `clear_memory()` and `clear_disk()` reset it.

## Errors

`load` and `load_input` return `LoadError`: `Io`, `Compile(Diagnostics)` (a `.efa` script),
`Script(ScriptError)`, `Mod(ModError)`, `CompilerDisabled`, `UnknownKind(path)`, `NotAMod(name)`
(`reload_mod` of a game module). Mod failures are `ModError`:

| Variant | Meaning |
|---|---|
| `Package` | container, manifest, module decode or verify |
| `Build` | folder: `mod.toml`, limits (`BuildLimits`), compile diagnostics as text |
| `Resolve` | missing or wrong-version dependency, duplicate id, cycle, failed dependency |
| `GameMismatch` | the manifest names another game |
| `IdClash` | id equals or prefixes a registered namespace |
| `Denied` | the policy refused |
| `NotGranted` | imports or events outside the grant and dependencies |
| `Asset` | reserved name, or an `AssetHandler::check` or `check_package` failed |
| `Script` | name taken, link errors, struct mismatch, `Needed`, ... |
| `AlreadyLoaded` | a mod with that id is loaded (`same_contents` tells if identical) |
| `ReloadFailed` | `reload_mod` failed; `restored` tells if the old version is back |
| `Component` | a declared mod component is invalid, over the grant's limits, or a hot reload in place would change the declarations |
