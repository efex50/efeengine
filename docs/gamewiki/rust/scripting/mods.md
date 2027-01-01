# Load mods

A mod is a folder (`mod.toml`, `src/`, optional `assets/`) or the packed `.efmod` file of it. The game decides what each mod may use.

```rust
use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::{Grant, LoadInput, ModRequest};
use efeengine_core::prelude::*;

const TOML: &str = r#"
[mod]
id = "hello"
version = "1.0.0"
name = "Hello"
game = "demo"

[permissions]
namespaces = ["engine.log"]

[build]
entry = "src/main.buke"
"#;

const SRC: &str = "
func init():
    print(\"hello from a mod\")
";

fn policy(request: &ModRequest<'_>) -> Result<Grant, String> {
    if request.manifest.id != "hello" {
        return Err("unknown mod".into());
    }
    Ok(Grant { namespaces: vec!["engine.log".into()], ..Grant::default() })
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.set_game_name("demo");
    engine.set_mod_policy(policy);
    let files = MemSource::new().with("mod.toml", TOML).with("src/main.buke", SRC);
    engine.load_input(LoadInput::Folder { label: "hello", files: &files, assets: &[] }).unwrap();
    assert!(engine.scripting().log_lines().any(|l| l.text.contains("hello from a mod")));
}
```

The mod side (`@component`, `@event`, `@provide`, `mod.toml`): [Büke mods](../../buke/mods.md).

## A directory of mods

```rust,no_run
use efeengine_core::mods::DirSource;
use efeengine_core::prelude::*;

fn main() {
    let mut engine = Engine::new("demo").unwrap();
    engine.add_mod_source(DirSource::new("mods"));
    let report = engine.load_mods();
    for (label, error) in &report.failed {
        global_warn(&format!("{label}: {error}"));
    }
    engine.game_loop();
}
```

| Call | Does |
|---|---|
| `engine.set_mod_policy(policy)` | a `ModPolicy` or closure `FnMut(&ModRequest) -> Result<Grant, String>` |
| `engine.add_mod_source(source)` | `DirSource::new(dir)` (native: `*.efmod` and mod folders) or your own `ModSource` |
| `engine.load_mods()` | load every source's mods in dependency order; `LoadReport { loaded, failed, skipped, .. }` |
| `engine.reload_mods()` | also replaces changed mods and unloads removed ones |
| `engine.unload_mods()` | unload all mods; game scripts stay |
| `engine.load(path)`, `engine.load_input(LoadInput::Package { label, bytes })` | one mod |
| `engine.reload_mod(path)` | replace a loaded mod and reload its dependents; `Reloaded` |
| `engine.unload_module(id)`, `unload_module_and_dependents(id)` | unload by id |
| `engine.package(id)`, `engine.package_asset(id, "icon.png")` | manifest, grant, asset bytes (path without `assets/`) |

## Policy and grant

Pick a permission level in one line with `PresetPolicy` (re-exported from `efeengine_core::mods`):

```rust,no_run
use efeengine_core::mods::{Preset, PresetPolicy};
use efeengine_core::prelude::*;

fn configure(engine: &mut Engine) {
    engine.set_mod_policy(
        PresetPolicy::visual()
            .game("ruin_blade.spells")
            .without("engine.input")
            .budget(500_000)
            .for_mod("fx", |m| m.preset(Preset::Trusted).without("shader.loops")),
    );
}
```

- `PresetPolicy` never grants more than the package requests in `manifest.permissions`.
- Each preset uses an explicit allow-list (exact namespace names). A namespace added later to the engine or a plugin is never granted silently by `restricted`, `visual`, or `trusted`.
- Unknown permission names in `.with(...)` / `.without(...)` fail loudly: `unknown_permissions()` lists them, `validate()` returns `Err`, and `grant()` fails closed with `ModError::Denied` naming the preset and the unknown permission. Removing a known permission that is already absent (for example `.without("engine.input")` on `visual()`) is allowed.
- Refused permissions are reported by name together with the preset that refused them: refused imported/event namespaces return `ModError::Denied`; refused shader permissions and unimported requested namespaces log a warning without blocking the load.
- Limits (`budget`, `memory_pages`, `max_component_types`, `max_component_size`, `max_heap_bytes`, `max_objects`, `max_string_bytes`, `max_collection_len`, `jit`) stay adjustable globally and inside `.for_mod(id, ...)`.
- `for_mod(id, |m| ...)` configures per-mod overrides (`.preset`, `.game`, `.with`, `.without`, `.deny`, and limits) without writing a full policy. Calling `.preset(...)` inside an override switches to that preset cleanly while keeping base game namespaces and limits unless overridden.
- `DefaultPolicy` and custom `ModPolicy` / closure implementations keep working unchanged.

### Presets and permissions

| Permission | `restricted` | `visual` | `trusted` | Notes |
|---|---|---|---|---|
| `engine.log` | Yes | Yes | Yes | Writes `[mod]`-prefixed log lines only |
| `engine.math` | Yes | Yes | Yes | Pure scalar `f32` math, no side effects |
| `engine.time` | Yes | Yes | Yes | Read-only frame timing |
| `engine.random` | Yes | Yes | Yes | Isolated per-module PRNG stream |
| `engine.mods` | Yes | Yes | Yes | Read-only access to the mod's own package assets and `[meta]` (not host files) |
| `engine.world` | No | No | Yes | ECS reads and writes (`spawn`, `despawn`, `set`, `insert`, `remove`) |
| `engine.input` | No | No | Yes | Live keyboard and mouse state |
| `engine.events` | No | No | Yes | Send and read typed script events |
| `engine.script` | No | No | Yes | Attach per-entity `Script` components |
| `audio` | No | No | Yes | Sound playback, voices, buses |
| `ui` | No | No | Yes | Mod-owned UI widgets |
| `video` | No | No | Yes | Mod-owned video players |
| `physics2d` | No | No | Yes | 2D physics mutations and queries |
| `physics3d` | No | No | Yes | 3D physics mutations and queries |
| `console` | No | No | No | Opt-in only via `.with("console")` (developer console helpers) |
| `engine.native` | No | No | No | Opt-in only via `.with("engine.native")`; lifecycle/call glue (`load`, `unload`, `loaded`, `call`) for a mod's own already-approved native part (never grants native execution without content-bound approval) |
| `engine.particles2d`, `engine.text2d` | No | No | No | Opt-in via `.with(...)`; 2D particles and in-world text |
| `nav` | No | No | No | Opt-in only via `.with("nav")`; paths, obstacles and maps of the mod itself |
| `native` | No | No | No | Native-code approval id (`NATIVE_PERMISSION`); stored per package in `BoundConsent`, never granted by `PresetPolicy` |
| `engine.shader`, `buke` | Exempt | Exempt | Exempt | Always importable; shader execution checks `shader.*` at runtime |
| `shader.vertex` | No | Yes | Yes | Vertex shader stage |
| `shader.fragment` | No | Yes | Yes | Fragment shader stage |
| `shader.compute` | No | No | Yes | Compute shader stage |
| `shader.loops` | No | No | Yes | Loops in shaders (can freeze the GPU) |
| `shader.textures` | No | No | Yes | Textures in sprite shaders, from the mod's package or by id |
| Game namespaces (`.game(...)`) | Yes | Yes | Yes | Only those explicitly named by the game (prefix match; `.without` blocks descendants) |
| Future / unknown namespaces | No | No | No | Never granted silently; add explicitly with `.game(...)` or `.with(...)` |
| Host file access | — | — | — | Does not exist for engine mods (`std.fs` is only in the standalone `efescript` CLI host) |
| `jit` | Off | Off | Off | Opt-in via `.jit(true)`; always cleared for `ModItem::user_provided` |

To add a new shader permission, add the field to `efemod::ShaderPermissions` and the variant to `efemod::ShaderPermission` (and `ShaderPermission::ALL`); exhaustive matches in `efemod` and `Preset::allows_shader` force you to assign its manifest key, policy name, and preset level.

### Details

- Without a policy, `DefaultPolicy` grants nothing: a mod that imports any `engine.*` or game namespace fails with `ModError::NotGranted`.
- A mod gets the intersection of `Grant::namespaces` and `permissions.namespaces` in `mod.toml`. A grant of `engine.world` covers `engine.world.x`. Namespaces of its `[dependencies]` are allowed without a grant.
- `Grant` also sets `budget`, `memory_pages`, `max_component_types` (16), `max_component_size` (256), `jit` (false), Büke heap limits (`max_heap_bytes` 16 MiB, `max_objects`, `max_string_bytes`, `max_collection_len`) and `shader` permissions. Start from `Grant::default()` when writing a custom policy.
- Grant `jit` and `shader.loops` only to mods you trust. A mod marked `ModItem::user_provided` never gets `jit`.
- `ModRequest` has `manifest` (including `manifest.meta`, your free-form `[meta]` table), `imports`, `events`, `components`.

## Refusals to expect (`ModError`)

`Package` (container, manifest or undeclared import), `Denied` (policy said no), `NotGranted`, `GameMismatch` (`game` differs from `set_game_name`), `IdClash` (the id equals or prefixes a namespace, e.g. `audio` or your `game`), `Resolve` (missing dependency, wrong version, cycle), `Script` (link/reload/name error), `AlreadyLoaded` (use `reload_mod`), `Asset`, `Component`, `Build` (compile error text).

## Assets

`AssetHandler` (`matches`, `check`, `commit`, `unload`; `engine.add_asset_handler`) takes over matching asset files: `check` can refuse the whole mod, `commit` puts the data in your resources, `unload` removes it. Assets a handler owns are not in `package_asset`. Add handlers before loading. The first matching handler wins, so media plugins that install their own handlers own their file types.

## Unload and reload

- Unloading removes the mod's namespace and functions; it is refused while a loaded module depends on it.
- Changed mods of a registered source are reloaded in place while the game runs. New files are only picked up by `load_mods` / `reload_mods`.
- `reload_mod` and `reload_mods` give new `ModuleId`s and run `init` again. If the new version fails, the old one is loaded back (`ModError::ReloadFailed { restored }`).
- In the browser there is no `DirSource` and no `load(path)`. Bundled and player-imported mods: [storage](../online/storage.md).

## Packing

```sh
efescript pack my_mod --api game.efapi -o my_mod.efmod
efescript inspect my_mod.efmod
```

`pack` compiles `[build] entry` against the `--api` files (the game's [index](game-api.md), plus a `.efmod` or `.efapi` of each dependency) and writes the package and a `.efapi` of the mod next to it. Without `-o` the file is `<id>-<version>.efmod`. In the engine repository run it as `cargo run -p efescript --bin efescript -- pack ...`.

Full signatures: [engine](../../reference/rust/core/engine.md), [scripting](../../reference/rust/core/scripting.md).
See also: [host.md](host.md), [game-api.md](game-api.md).

## Native mods and consent screen

- **Host loader (native only):** add `efe_native_host::NativeHostPlugin` (compiles empty on
  `wasm32`). Configure limits and staging (`StagingMode::{Auto, PrivateDir}`) via `NativeHost` and
  `NativeHostConfig`. Adding the plugin does not approve any mod.
- **Mod author SDKs:** Rust native mods use `efe_native` (re-exports `efe_native_abi` as `abi`,
  plus `#[export]`, `#[derive(NativeStruct)]` and `module!`). Rust wasm mods use `efe_guest`.
- **Inspection and consent API (no UI required):** inspect package bytes with
  `efemod::inspect_mod(bytes, &ReadLimits::HARD)`, keep decisions in
  `efeengine_core::mods::consent_store::ConsentStore`, build a sanitized `ConsentRequest` with
  `ConsentContext`, and answer against fresh bytes with `Choice::{Deny, Script, Fallback,
  Native(NativeRiskAccepted::player_confirmed())}`.
- **Enforcement and revocation:** install `store.approval_policy()` (or `ApprovalPolicy`), or
  approve one package via `approve_mod` and load with `load_approved_mod`. Revoke with
  `revoke_loaded_consent` or `revoke_to_fallback`.
- **Built-in consent UI:** add `UiPlugin`, then `efeengine_ui::mod_consent::ModConsentPlugin`.
  Open a request on `ModConsent`, override text with `ConsentLabels` (`TextKey`), and poll
  `ModConsent::take_reply()` -> `ConsentReply`. Deny is shown first, native execution needs a
  second confirmation step, and Escape/Close yields `choice: None`.
- **Selection and diagnostics:** `Scripting::set_native_host_mode` (`NativeMode::{Off,
  InProcess, WasmOnly}`), `native_host_mode`, `native_selection`,
  `set_provider_stats_enabled(true)` + `provider_stats()` (`Vec<ProviderDiagnostics>`), and
  `external_provider_stats` / `external_provider_loaded`.

References: [efemod](../../reference/rust/efemod/index.md),
[efe-native](../../reference/rust/efe-native/index.md),
[efe-native-abi](../../reference/rust/efe-native-abi/index.md),
[efe-native-host](../../reference/rust/efe-native-host/index.md),
[efe-guest](../../reference/rust/efe-guest/index.md).
Full walkthrough: [native mod consent](../../../NATIVE_MODS.md#your-own-launcher).
