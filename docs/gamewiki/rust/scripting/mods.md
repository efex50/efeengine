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

- Without a policy, `DefaultPolicy` grants nothing: a mod that imports any `engine.*` or game namespace fails with `ModError::NotGranted`.
- A mod gets the intersection of `Grant::namespaces` and `permissions.namespaces` in `mod.toml`. A grant of `engine.world` covers `engine.world.x`. Namespaces of its `[dependencies]` are allowed without a grant.
- `Grant` also sets `budget`, `memory_pages`, `max_component_types` (16), `max_component_size` (256), `jit` (false), Büke heap limits (`max_heap_bytes` 16 MiB, `max_objects`, `max_string_bytes`, `max_collection_len`) and `shader` permissions. Start from `Grant::default()`.
- Grant `jit` and `shader.loops` only to mods you trust. A mod marked `ModItem::user_provided` never gets `jit`.
- `ModRequest` has `manifest` (including `manifest.meta`, your free-form `[meta]` table), `imports`, `events`, `components`.

## Refusals to expect (`ModError`)

`Denied` (policy said no), `NotGranted`, `GameMismatch` (`game` differs from `set_game_name`), `IdClash` (the id equals or prefixes a namespace, e.g. `audio` or your `game`), `Resolve` (missing dependency, wrong version, cycle), `AlreadyLoaded` (use `reload_mod`), `Asset`, `Component`, `Build` (compile error text).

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
