---
name: buke
description: How to write Büke (`.buke`) code for efeengine - game scripts, mods and standalone programs. Read this before writing or fixing any `.buke` file.
---

# Büke for agents

Büke is the scripting language of efeengine. It looks like Python with GDScript's `var`/`func`, but it is **not Python**: it is checked before it runs, and much of Python's library does not exist. Do not guess a name; look it up here.

This folder is an Obsidian vault: notes link to each other with `[[note]]`, which means the file `note.md` in this folder. Read this page and [[pitfalls]], then only the notes you need.

## Pick a note

| You want to | Read |
|---|---|
| avoid the usual Python mistakes | [[pitfalls]] |
| see variables, types, loops, `match` | [[syntax]] |
| find a built-in function or a method of `str`, `List`, `Dict`, `bytes` | [[builtins]] |
| write functions, `fn`, closures | [[functions]] |
| write classes | [[classes]] |
| wait, or do something over time | [[tasks]] |
| write a game script (`init`, `frame`, `@script`) | [[game-scripts]] |
| write a mod (`mod.toml`, `@component`, `@event`, `@provide`) | [[mods]] |
| draw with your own shader in a mod (2D effects, particles) | [[shaders]] |
| call the engine (`world`, `input`, `events`, ...) | [[engine-api]] |
| write a command line program | [[standalone]] |
| check, run and debug your code | [[workflow]] |

## Which kind of file is it?

| Kind | Entry points | Imports from | Runs in |
|---|---|---|---|
| Game script | `init()`, `frame(dt)`, `@script` classes | `engine`, the game, mods | the engine |
| Mod | the same, plus `@component`, `@event`, `@provide` | `engine`, the game, mods it depends on | the engine |
| Standalone | top-level code, `init()`, `main()` | `std` | `efescript run` |

## The language in one example

```buke run
const GOAL := 3

class Counter:
    var name: str
    var count: int = 0

    func init(name: str):
        self.name = name

    func add(amount: int = 1) -> bool:
        self.count += amount
        return self.count >= GOAL

func main() -> int:
    var c := Counter("coins")
    for i in 0..5:
        if c.add():
            print(f"{c.name}: {c.count}")
            break
    return 0
```

```text
coins: 3
```

## Rules for you

1. Compile after every edit ([[workflow]]). The messages name the line and usually the fix.
2. Give parameters and results types. Errors then show up before the program runs.
3. Do not import another `.buke` file of the same project: a script or mod is **one file**.
4. When these notes and the compiler disagree, the compiler is right. Fix the note.

Every code block marked `buke` in this vault is compiled by `examples/coin_dash_buke/tests/wiki.rs`. The design document for people who work on the compiler itself is `buke/buke_lang_en.md`.
