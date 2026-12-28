# Run scripts

Load a script once and the engine calls it every frame: `init()` once, then `frame(dt)`, then the entry of every entity with a `Script`.

```rust
use efeengine_core::prelude::*;

const SRC: &str = "
func init():
    print(\"hello\")

func frame(dt: float):
    pass
";

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.load_buke("main", SRC).unwrap(); // `init` has already run here
    engine.run_frames(2, 1.0 / 60.0);
    assert!(engine.scripting().log_lines().any(|l| l.text.contains("hello")));
}
```

## Loading

| Call | Does | Returns |
|---|---|---|
| `engine.load_buke(name, src)` | compile Büke text as a game module | `Result<ModuleId, LoadBukeError>` |
| `engine.load(path)` | `.buke`, `.efa`, `.efvm`, `.efmod` or mod folder, by extension; not on wasm | `Result<Loaded, LoadError>` |
| `engine.load_input(LoadInput::Buke { name, files, root })` | from any `FileSource`, e.g. `efa::asm::MemSource`; also works on wasm | `Result<Loaded, LoadError>` |
| `engine.load_module(name, bytes)` | compiled `.efvm` bytes | `Result<ModuleId, ScriptError>` |
| `engine.unload_module(id)` | unload; refused while another module needs it | `Result<(), ScriptError>` |

`Loaded::id()` gives the `ModuleId`. All load calls run `init` immediately. The name must be a free identifier. For the web, embed the source with `include_str!` and use `load_buke`.

## Script components

`engine.world_mut().insert_one(entity, Script::new(module, "update"))` makes the script system call the export `update(entity, dt: f32, state: i64) -> i64` every frame; the result is stored in `Script.state` for the next call. This raw form is for `.efa` modules. A Büke script attaches its `@script` classes itself with `script.attach(e, "ClassName")` (see [world](../../buke/world.md)).

A missing or wrongly typed entry, or a `Script` pointing at an unloaded module, is warned once and skipped.

## Hot reload (native)

```rust,no_run
use efeengine_core::prelude::*;

fn main() {
    let mut engine = Engine::new("game").unwrap();
    let path = "scripts/main.buke";
    let id = engine.load(path).unwrap().id();
    engine.watch_source(id, path).unwrap();
    engine.game_loop();
}
```

- `watch_source(id, path)` watches the source files of the same kind below the directory of `path`; `watch_module` watches one `.efvm`; `watch_package` watches a `.efmod`. Checks happen at most every 0.25 s.
- A reload keeps the `ModuleId`, runs `init` again, resets `Script.state` to 0 and gives Büke a fresh heap (globals are lost). Entities stay, so make `init` check before it spawns.
- A compile or link error is logged and the old version keeps running.
- `engine.scripting_mut().reload_buke(id, src)` reloads from a string; its `init` runs at the next frame.
- Insert the resource `ScriptReloadPolicy { defer_init: true }` to delay the `init` of reloaded code.

## Errors and limits

- A runtime error (trap) is logged as `[name] \`frame\` failed: ...`. The module is not disabled: it is called again next frame.
- Each module has a budget of 1,000,000 VM units per frame (`engine.scripting_mut().set_budget(id, units)`). When it runs out, a warning is logged and the rest of that module is skipped for the frame.
- `engine.scripting().log_lines()` yields the last 256 `LogLine { level, text }`, including script `print`. Use it in tests.
- `engine.scripting().modules()` lists `ModuleInfo` (name, loaded, budget left, jit). `module_id(name)` finds one.

## Threads and stats

Modules that do not call each other run in parallel. Every module sees the world as it was when the script phase started (plus its own writes). If two modules set the same component of one entity, the later module wins.

`engine.script_stats()` returns `ScriptStats`: `write_conflicts`, `spawn_overflows` (`world.spawn` calls refused because the module's per-frame pool was empty; the pool grows with demand), `lanes`, `dropped_events` (more than 4096 script events in a frame), `code` (JIT reuse).

## Cache and backend

- `EngineConfig::script_cache` is a `CacheConfig { disk: CacheDir, memory, max_disk_bytes }`. `.efa` programs are cached on disk (`CacheDir::Platform` by default, `Off`, or `Path`); Büke compiles only in memory. `engine.cache().stats()` returns `CacheStats`.
- `EngineConfig::script_backend` is `ScriptBackend::Auto` (default), `Jit` or `Interpreter`. It needs the `jit` feature on a native target; otherwise the interpreter always runs.

## REPL

`ReplSession` compiles and runs one input at a time and keeps variables between inputs. It returns what was printed plus the value of the last expression. `":reset"` starts over. Inside a system use `session.eval(cx, src)`.

```rust
use efeengine_core::prelude::*;
use efeengine_core::scripting::ReplSession;

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    let mut session = ReplSession::new();
    session.eval_engine(&mut engine, "var x := 2").unwrap();
    let out = session.eval_engine(&mut engine, "x + 1").unwrap();
    assert_eq!(out.trim(), "3");
}
```

Full signatures: [scripting](../../reference/rust/core/scripting.md), [engine](../../reference/rust/core/engine.md), [config](../../reference/rust/core/config.md).
See also: [game-api.md](game-api.md), [mods.md](mods.md), [testing](../testing.md).
