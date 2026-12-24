# efevm-aot

Build-time AOT for `efevm` modules (roadmap J4.3): a build-script dependency. Design and usage: `docs/JIT.md`, "AOT".

| | |
|---|---|
| Path | `crates/efevm-aot` |
| Used by | games' `build.rs` (`examples/aot_demo`), `efevm-aot-harness` |
| Depends on | `efevm`, `efevm-jit` (the lowering), `cranelift-object`, `cc` (archiving) |
| Output | Linux x86-64 (gnu, musl); elsewhere an empty table and a warning |

## Modules
- `emit.rs`: module to checked relocatable object (`emit`, `CPU_FEATURES`); adds `.note.GNU-stack`.
- `check.rs`: `check_object`, the symbol, section and relocation rules.
- `link.rs`: `build` for build scripts: objects, static library, link directives, the generated table (`Settings`).

`tests/emit.rs` covers emission and the object check. The linked result is tested by `examples/aot_demo`.
