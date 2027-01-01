# efeengine-gamewiki

Test-only crate for `docs/gamewiki`. Nothing depends on it.

| File | What it does |
|---|---|
| `src/lib.rs` | lists the notes; their `rust` blocks are compiled by `cargo test --doc` |
| `tests/notes.rs` | links exist, every note is reachable from `SKILL.md` and listed in `lib.rs`, `buke` blocks compile or run |
| `tests/buke_reference.rs` | writes and checks `docs/gamewiki/reference/buke` from the engine's API index |
| `tests/common/mod.rs` | the API index of an engine with every plugin |
| `tests/navigation_scripts.rs` | executes the Büke navigation note and recipe scripts on a headless engine |

`docs/gamewiki/reference/rust` is made by `docs/gamewiki/tools/gen_rust_reference.py` (needs nightly).
