---
name: efeengine-gamewiki
description: API documentation for making games with efeengine, in Rust or in the Büke scripting language. Read this before you write game code, a script or a mod for efeengine, and to look up any engine type, function, component or script call.
---

# efeengine game wiki

How to use the engine's API from Rust and from Büke. It is a tree: pick a branch here, then one note in the branch's index. Read only what you need.

## Pick a branch

| You want to | Go to |
|---|---|
| start a game, write its Rust side | [rust/index.md](rust/index.md) |
| call the engine from a `.buke` script or mod | [buke/index.md](buke/index.md) |
| learn the Büke **language** (syntax, types, tasks) | [the Büke guide](../buke/SKILL.md) |
| copy a short solution | [Rust recipes](rust/recipes.md), [Büke recipes](buke/recipes.md) |
| look up an exact signature | [Rust reference](reference/rust/index.md), [Büke reference](reference/buke/index.md) |

```text
gamewiki/
  SKILL.md
  rust/        start, testing, capture, tools, recipes, 2D and 3D physics, navigation
    core/      world, systems, resources, input, time, scenes, windows, threads
    render/    sprites, textures, draw2d, 3D, shaders, your own renderer
    ui/        tree, signals, theme, world-space UI
    media/     audio, video
    scripting/ run scripts, give them an API, load mods
    online/    storage, platform, multiplayer
  buke/        world, frame, events, physics2d, physics3d, navigation, audio, ui, video, shader, mods, std, recipes
  reference/   every public item; generated, search it
```

## Rust or Büke?

| | Rust | Büke |
|---|---|---|
| Reaches | the whole engine | what the engine and the game offer to scripts |
| Use it for | the game's setup, plugins, rendering, heavy systems | rules, enemies, levels, mods by players |
| Change it | rebuild | reload |

A game always has a Rust part that starts the engine. A script adds behaviour to it.

## Rules for you

1. Do not guess a name. The notes explain, the reference is complete: `grep -rn "fn add_plugin" docs/gamewiki/reference/rust`.
2. Compile after every edit. If a note and the compiler disagree, the compiler is right: fix the note.
3. Plans and design documents in `docs/` describe some things that were never built. For what exists, trust this wiki and the source.

## Keep it true

The code blocks are compiled, the links are checked and the Büke reference is compared with the engine by the crate `crates/gamewiki`:

```sh
cargo test -p efeengine-gamewiki
```

After a change to the public API:

```sh
GAMEWIKI_UPDATE=1 cargo test -p efeengine-gamewiki --test buke_reference
python3 docs/gamewiki/tools/gen_rust_reference.py    # needs nightly; --check only compares
```

A new note must be linked from its branch's index and listed in `crates/gamewiki/src/lib.rs`.
