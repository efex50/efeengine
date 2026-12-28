# Scripts and mods

Run Büke (`.buke`) or `.efa` code inside a Rust game, give it your own API, and load mods written by others.

| You want to | Read |
|---|---|
| load, run and hot reload game scripts, see their errors, make a REPL | [host.md](host.md) |
| give scripts your own functions, components and events | [game-api.md](game-api.md) |
| load mod folders and `.efmod` packages with permissions, pack them | [mods.md](mods.md) |

Facts all three need:

- Default features of `efeengine-core` include `buke` and `efa` (the compilers). `jit` is off by default.
- A **game script** is trusted: it may use every namespace. A **mod** only gets what the game's policy grants.
- Script errors never panic the game. Load errors are returned; runtime errors are only logged.
- Register your API (functions, components, structs, events) before the first frame and before loading the code that uses it.
- Crate types: `efeengine_core::scripting`, `efeengine_core::mods`, `efeengine_core::cache`; VM types are in `efeengine_core::efevm`.
- The Büke language: [language guide](../../../buke/SKILL.md), [Büke API notes](../../buke/index.md).
