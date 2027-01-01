# efeengine: guide for coding agents

efeengine is a Rust game engine for the desktop (SDL3, wgpu) and the browser (wasm, WebGPU / WebGL2), with its own script language, Büke (`.buke`), and a mod system. This file says where to start and how to know that you are done. It is the entry point both in the repository and in the documentation package.

## Find your task

| You want to | Read, in this order |
|---|---|
| make a game in Rust | [wiki](docs/gamewiki/SKILL.md), [start](docs/gamewiki/rust/start.md), [Rust index](docs/gamewiki/rust/index.md) |
| keep a game in its own repository | [standalone games](docs/STANDALONE.md) |
| write a game script in Büke | [Büke guide](docs/buke/SKILL.md), [pitfalls](docs/buke/pitfalls.md), [engine API from Büke](docs/gamewiki/buke/index.md) |
| write a mod | [Büke mods](docs/buke/mods.md), [mods and permissions](docs/gamewiki/buke/mods.md) |
| load mods in a game, ask the player for permissions | [mods from Rust](docs/gamewiki/rust/scripting/mods.md) |
| write a native (Rust, C, C++) mod | [native mods](docs/NATIVE_MODS.md) |
| copy a finished solution | [Rust recipes](docs/gamewiki/rust/recipes.md), [Büke recipes](docs/gamewiki/buke/recipes.md) |
| look up a signature | [Rust reference](docs/gamewiki/reference/rust/index.md), [Büke reference](docs/gamewiki/reference/buke/index.md) |
| build for the web or Android, package | [tools](docs/gamewiki/rust/tools.md) |
| change the engine itself | "Change the engine" below |
| find any other document | [docs/README.md](docs/README.md): what each one is, and which are only plans |

Read one branch, not everything. The reference has hundreds of pages: search it.

```sh
grep -rn "fn add_plugin" docs/gamewiki/reference/rust
grep -rn "raycast" docs/gamewiki/rust docs/gamewiki/buke
```

## Rules

1. **Do not guess a name.** The engine is not Bevy, and Büke is not Python. If the notes and the reference do not have it, it probably does not exist. Say so instead of inventing it.
2. **Compile after every edit.** When a note and the compiler disagree, the compiler is right.
3. **Test without a window.** A headless engine runs the same game code: see "Check your work".
4. **Plans are not features.** Files named `*_PLAN.md` and the ones that [docs/README.md](docs/README.md) lists as plans also describe things that were never built. `docs/archive/` is out of date.
5. **Write only what was asked.** Add a feature to a game as a resource plus a `Plugin` or a system.

## The model in one minute

- A game is an `Engine`. It owns a `World` (entities and components, a fork of `hecs`), resources (one value per type) and systems.
- A system is `fn(&mut Ctx<'_>)`, added with `engine.add_system(Stage::Update, system)`. Stages run in this order: `Startup` once, then `PreUpdate`, `FixedUpdate`, `Update`, `PostUpdate`, `RenderExtract`.
- Movement and physics belong in `FixedUpdate` (60 steps per second by default). Read input and run game rules in `Update`.
- Everything beyond the core is a crate with a plugin: UI, audio, video, 3D, physics, navigation, multiplayer, storage. Add plugins before the game loop and before loading scripts. The table is in the [Rust index](docs/gamewiki/rust/index.md).
- Scripts run in a sandboxed VM. They see only what the engine, the plugins and the game registered. A mod also needs a permission for every namespace.
- 2D has y up and the camera in the middle; angles are radians; pointer positions are pixels with y down.

## Start a game

The engine is not on crates.io: a game uses a checkout by path, with the nightly toolchain that the engine's `rust-toolchain` names.

```sh
git clone https://github.com/efex50/efeengine
```

[start.md](docs/gamewiki/rust/start.md) has the four files of a game. Use this shape, because it can be tested:

- `src/lib.rs`: `pub fn setup(engine: &mut Engine)` builds the world and adds plugins and systems. `#[main] fn main()` creates the engine, calls `setup` and then `game_loop()`.
- `src/main.rs`: only `fn main() { my_game::run() }`.
- `tests/`: call `setup` on a headless engine.

## Check your work

| Changed | Command |
|---|---|
| Rust game code | `cargo check`, then `cargo test` with a headless test |
| how it looks | `cargo xtask capture <example> --seconds 3 --shots 1,3`, then open the pictures ([capture](docs/gamewiki/rust/capture.md)) |
| a standalone `.buke` program | `cargo run -q -p efescript -- run file.buke` |
| a mod | `cargo xtask api-export <game>`, then `cargo run -q -p efescript -- pack my_mod --api game.efapi -o my_mod.efmod` |
| a game script | run the game or its headless test; compile errors are in the log |
| the web build | `cargo xtask build <example> web` |

A test of a game that uses the shape above:

```rust
use efeengine_core::input::InputEventKind;
use efeengine_core::prelude::*;

#[test]
fn the_right_key_moves_the_player() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    my_game::setup(&mut engine);
    engine.inject(InputEventKind::key_pressed(KeyCode::Right).into());
    engine.run_frames(61, 1.0 / 60.0);
    assert!(engine.world().query::<(&Transform, &Velocity)>().iter().any(|(t, _)| t.position.x > 190.0));
}
```

You are done when the code compiles without warnings, a headless test shows the behaviour that was asked for, and, for something visible, you have looked at a captured picture. Say what you did not check.

## When nothing happens

| Symptom | Usual cause |
|---|---|
| black window, no error | no camera entity |
| sprite is invisible | no texture and no size: `Sprite::default().with_size(..)` |
| object does not move in a test | the first frame has delta 0: run one frame more |
| event is never read | it is readable in the next frame, and for one frame only |
| Büke change has no effect | components are copies: call `world.set(e, value)` |
| `from engine import audio` fails | `audio`, `ui`, `video`, `physics2d`, `physics3d` and `nav` are top-level: `import audio` |
| an import of a script or mod does not compile | the game did not add the plugin before loading it, or the mod has no permission |
| call "does nothing" in Büke | engine calls return a status and do not stop the script: check for `0` |
| script stops in the middle of a frame | budget used up by a long loop: spread it with [tasks](docs/buke/tasks.md) |
| agent does not walk | steering is only advice: the game moves the body. See [navigation](docs/gamewiki/rust/navigation.md) |
| web page stays empty | the page needs the COOP and COEP headers: use `cargo xtask serve` ([variants](docs/WEB_VARIANTS.md)) |

## What is not there

Do not promise these: a finished editor (the in-game editor is work in progress), AOT outside Linux x86-64, native mods in the browser, unloading native code safely from a crash (a native mod runs inside the game's process). Not tested on real devices: Safari, iOS, Android phones, Windows and macOS for the newest parts (navigation, native mods, network physics).

## Change the engine

For work in the engine's repository. These files are in the repository only, not in the documentation package.

- The binding rules are in [CLAUDE.md](CLAUDE.md), section "Architectural guardrails". They apply to every agent.
- The code layout is in [structure.md](structure.md); every crate has its own `structure.md`. Read it before you change the crate.
- A change to a public API also changes its wiki note. The steps are in [the wiki](docs/gamewiki/SKILL.md), section "Keep it true".
- Before you hand over:

```sh
cargo fmt --all --check
cargo clippy --workspace --exclude adana_1_6 --all-targets -- -D warnings
cargo test -p <crate you changed>
cargo test -p efeengine-gamewiki                 # notes compile, links work, Büke reference is current
bash scripts/check_platform_boundary.sh          # runtime crates reach the host only through efeengine-platform
```

- `python3 scripts/pack_docs.py` makes the documentation package (this file, `docs/` and the wiki) in `target/docs/`.
