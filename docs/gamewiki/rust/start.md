# Start a game

A new game is a library crate with the game in `lib.rs` and a three-line binary. This page ends with a square you move with the arrow keys.

## Files

```text
my_game/
  Cargo.toml
  src/lib.rs     the game
  src/main.rs    fn main() { my_game::run() }
  tests/         headless tests
```

```toml
[package]
name = "my_game"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib", "rlib"]   # cdylib is for web and Android

[[bin]]
name = "my_game"
path = "src/main.rs"

[dependencies]
efeengine-core = { path = "../efeengine/crates/core" }   # point at your engine checkout
```

A game in its own repository also needs the engine's `rust-toolchain` and, for the web and `cargo xtask`, its `.cargo/config.toml`: see [standalone games](../../STANDALONE.md).

A package outside the engine's workspace needs an empty `[workspace]` table in its `Cargo.toml` when one of its parent folders has a workspace.

The native build needs SDL3, also for headless tests, because the game links it. Either install it, or add `features = ["static"]` to build it from source (needs cmake and a C compiler).

## The game

`src/lib.rs`:

```rust,no_run
use efeengine_core::prelude::*;

const SPEED: f32 = 200.0;

/// Marks the entity the keys move.
struct Player;

/// Builds the world and adds the systems. Tests call it too.
pub fn setup(engine: &mut Engine) {
    let world = engine.world_mut();
    // Nothing is drawn without a camera.
    world.spawn((Camera::orthographic_2d(), Transform::default()));
    // A sprite with no texture is a flat rectangle of its colour.
    let square = Sprite { color: [1.0, 0.6, 0.1, 1.0], ..Sprite::default() }.with_size(vec2(32.0, 32.0));
    world.spawn((Player, Transform::default(), Velocity::default(), square));
    engine.add_system(Stage::Update, move_player);
}

fn move_player(ctx: &mut Ctx<'_>) {
    let input = ctx.game_input();
    let mut dir = Vec2::ZERO;
    if input.pressed(KeyCode::Left) {
        dir.x -= 1.0;
    }
    if input.pressed(KeyCode::Right) {
        dir.x += 1.0;
    }
    if input.pressed(KeyCode::Down) {
        dir.y -= 1.0;
    }
    if input.pressed(KeyCode::Up) {
        dir.y += 1.0;
    }
    // The engine moves the Transform by the Velocity in FixedUpdate.
    for (_, velocity) in ctx.world.query::<(&Player, &mut Velocity)>().iter() {
        velocity.linear = dir.normalize_or_zero() * SPEED;
    }
}

#[main]
fn main() {
    match Engine::new("My game") {
        Ok(mut engine) => {
            setup(&mut engine);
            engine.game_loop(); // returns when the game quits
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}
```

`src/main.rs` is only this:

```text
fn main() {
    my_game::run()
}
```

`#[main]` creates `run()` and the web and Android entry points. The file that uses it must have `use efeengine_core::prelude::*;`. Do not write your own `run`.

## Check it without a window

```rust
use efeengine_core::input::InputEventKind;
use efeengine_core::prelude::*;

struct Player;

fn move_player(ctx: &mut Ctx<'_>) {
    let right = ctx.game_input().pressed(KeyCode::Right);
    for (_, v) in ctx.world.query::<(&Player, &mut Velocity)>().iter() {
        v.linear = if right { vec2(200.0, 0.0) } else { Vec2::ZERO };
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    let player = engine.world_mut().spawn((Player, Transform::default(), Velocity::default()));
    engine.add_system(Stage::Update, move_player);
    engine.inject(InputEventKind::key_pressed(KeyCode::Right).into());
    engine.run_frames(61, 1.0 / 60.0);
    let x = engine.world().get::<&Transform>(player).unwrap().position.x;
    assert!(x > 190.0 && x <= 200.0, "{x}");
}
```

## What happens

1. `Engine::new(title)` (or `Engine::with_config`) builds the engine. It returns `Err` when no window can be opened.
2. Your setup spawns entities, inserts resources, adds plugins and systems.
3. `game_loop` opens the graphics and runs frames: `Startup` once, then `PreUpdate`, `FixedUpdate`, `Update`, `PostUpdate`, `RenderExtract`.

| `EngineConfig` field | Meaning | Default |
|---|---|---|
| `title`, `size` | window title and logical size | from `EngineConfig::new(title)` |
| `fixed_dt` | step of `FixedUpdate` in seconds | 1/60 |
| `max_fps` | frame cap of the native loop; `None` = uncapped | 60 |
| `threads` | `Threads::Auto`, `Fixed(n)`, `Single` | `Auto` |
| `headless` | no window, no GPU | `EngineConfig::headless()` sets it |

Use `..EngineConfig::new("My game")` to set only some fields.

## The examples

`examples/<name>/` in the engine repository has this same layout and is run with `cargo xtask run <name> native`. `coin_dash` is a complete 2D game with textures, menus and tests; `coin_dash_scripts`, `coin_dash_buke` and `coin_dash_mods` add scripting and mods.

## Traps

- No camera: a black window and no error.
- `Sprite::default()` is sized by its texture. Without a texture call `with_size`; `size` in the struct literal is ignored while `auto_size` is 1, the default.
- A texture is PNG bytes: `engine.textures_mut().add_png(include_bytes!("..."))`, see [textures](render/textures.md). Embedding them also works on the web.
- Read input through `game_input()`, so typing in a UI field does not move the player.

Next: [world](core/world.md), [systems](core/systems.md), [input](core/input.md), [testing](testing.md).

Full signatures: [engine](../reference/rust/core/engine.md), [config](../reference/rust/core/config.md), [components](../reference/rust/core/components.md).
