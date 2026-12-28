# Instructions for coding agents

- The rules for changes to this repository are in [CLAUDE.md](CLAUDE.md) (section "Architectural guardrails"). They apply to every agent.
- The code layout is in [structure.md](structure.md); every crate has its own `structure.md`.
- **Before you write or fix a `.buke` file, read [docs/buke/SKILL.md](docs/buke/SKILL.md).** Büke looks like Python but is a different language. The notes next to it are linked as `[[name]]`, which means `docs/buke/name.md`.
- **To make a game, script or mod with the engine, start at [docs/gamewiki/SKILL.md](docs/gamewiki/SKILL.md)**: the API of the engine in Rust and in Büke, with a generated reference. After a change to a public API, update it as its last section says.
- Documents under `docs/archive/` are out of date. Do not use them.
