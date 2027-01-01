# efescript

`efescript` is the scripting layer and CLI tooling of efeengine. A text assembler (`crates/efa`) lowers `.efa` source to an `efevm` module (`.efvm`); the `efescript` library and CLI assemble, run, disassemble, bundle, pack `.efmod` packages, inspect modules/packages, export and merge API indices, generate Rust and C/C++ guest bindings (`api-export --rust|--c`), and serve an LSP server and a line debugger. The engine core (`efeengine-core`) does not depend on this crate and runs `.efvm` modules on `efevm` directly. The legacy `.efe` VM/format was removed in roadmap E3.6; `.efe`/`.efec` files are rejected with exit code 2. Design notes live in `docs/`.

## At a glance
| | |
|---|---|
| Path | `crates/efescript` |
| Kind | library (`efescript`) plus two binaries: `efescript` (`src/main.rs`, `default-run`) and `efescript-runner` (`src/bin/runner.rs`, runs an embedded module) |
| Depends on (workspace) | `efevm`, `efa` (with `wasm`, `buke` features), `efemod` (with `write` feature), `buke`, `buke-rt`, `efe-native-abi` |
| Used by | `xtask` (`[dependencies]`); `[dev-dependencies]` of `efevm-jit`, `examples/script_demo`, and `examples/coin_dash_wasm` |
| Key external deps | `toml` 1, `blake3` 1.8.7 (`default-features = false`, `std`), `lsp-server` 0.10, `lsp-types` 0.97, `serde_json` 1.0.154, Unix `rustix` 1.1 (`fs`, for `std.fs` directory-handle confinement); dev-dep `wasmparser` 0.245 (`tests/guest_wasm.rs`) |
| Features | none |
| Targets | native (the `std` host, CLI, LSP, debugger, bundler, and packer are native-only; `efevm` and `efa` carry the portable VM/assembler core) |
| Lints | `unsafe_code` forbidden; non-test code denies `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `as_conversions`, `wildcard_enum_match_arm` and warns on `pedantic` (allow list with reasons at the top of `lib.rs`, `main.rs`, `bin/runner.rs`) |
| Tests | 23 integration test files under `tests/` (including `tests/run_buke.rs`, `tests/buke_lsp.rs`, `tests/buke_lsp_b6.rs`, `tests/native_gen.rs`, `tests/native_pack.rs`), plus unit tests in `src/lsp/framing.rs`, `src/lsp/buke/mod.rs`, `src/main.rs`, `src/bundle.rs`, `src/host_std/tests.rs`, `src/disasm/tests.rs`, `src/run_v2.rs`, `src/lsp/{text,project}.rs`, and `src/compiler/ast/lexer/mod.rs` |

## Layout
```text
crates/efescript
├── Cargo.toml           package efescript; bins efescript and efescript-runner
├── README.md            user guide: CLI, exit codes, host functions, language, tools
├── ROADMAP.md           E-items and status notes
├── docs/
│   ├── efa-syntax.md         full `.efa` syntax reference
│   ├── efa-instructions.md   guide to every instruction (`efevm` mnemonics)
│   ├── e0-design.md          original design (the removed `.efe` path; history)
│   ├── e2-design.md          `.efa` assembler and v2 runner
│   ├── e3-design.md          host registry, std host, API index, LSP, debugger, engine integration
│   ├── e7-cranelift-design.md Cranelift JIT backend design notes
│   ├── e7.4-wasm-design.md   guest wasm ABI, binding generators, custom sections
│   ├── e8-design.md          multi-file `.efa` modules, linker, and `.efmod` packages
│   └── e10-design.md         engine loading API, script cache, mod sources
├── examples/            `.efa` programs with expected output in header comments (`hello`, `strings`,
│   │                    `jumps`, `recursion`, `floats`, `sound` + `ominous_worse.ogg`, `exit`, `echo`,
│   │                    `write_file`), plus legacy `main.sfe`
├── src/
│   ├── main.rs          CLI entry point (`main()`, `tests`, `grok`), delegating to binary modules `cli_args.rs`, `cli_run.rs`, `cli_pkg.rs`, `cli_tools.rs`
│   ├── cli_args.rs      shared CLI `USAGE`, option parsers (`V2Args`, `Allow`, `v2_args`, `first_positional`), API index loading, error exit and stdout helpers
│   ├── cli_run.rs       CLI `run` (`.efa`, `.efvm`, `.buke`), `debug` (`.buke` option parser seam for P14), and `build`
│   ├── cli_pkg.rs       CLI `api`, `api-export` (std host, `.efmod`/`.efvm`, `--rust`/`--c`, `--native-rust`/`--native-c`), `pack`, and `inspect`
│   ├── cli_tools.rs     CLI `dis`, `bundle`, and `native-describe` (declarative `*.efnative.json` generator/merger/checker)
│   ├── lib.rs           public module exports (re-exports `efa::{asm, link}`)
│   ├── escape.rs        keeps index, package and module strings inside the comment, literal or listing entry they are written into
│   ├── read.rs          bounded file reads (`MAX_TEXT` 16 MiB, `MAX_BINARY` 256 MiB)
│   ├── num.rs           saturating integer conversions (private)
│   ├── prelude.rs       common re-exports (`CaptureHost`, `Host`, `StdHost`)
│   ├── host.rs          `Host` trait (output, sound), `StdHost` (process stdio; `play_sound` returns `Err`), `CaptureHost` (tests)
│   ├── host_std/        `StdEnv<H>`, `StdHostEnv<H>`, `StdOptions`, `FsLimits`, `std_registry` (fixed 12 v2 functions), `register_std`, `register_math` (`std.math`); `fs.rs` implements directory-handle-relative `openat`/`fstat` confinement (`O_NOFOLLOW`, `O_NONBLOCK`, no `O_TRUNC` before `fstat`, no check-then-open fallback) with 1 MiB/op and 16 MiB cumulative caps; `tests.rs` holds unit tests
│   ├── run_buke.rs      standalone `.buke` runner: `BukeLimits`, `BukeRunOptions`, `BukeEnv<H>` (implements `StdHostEnv` + `BukeHost` including `TaskState` and monotonic clock; exposes read-only/scheduler seams for the debugger), `buke_registry` (replaces `buke.print` for shared 1 MiB cap + exact interleaving and `std.exit` for `Suspend::Exit`), `load_buke_path`/`load_buke_source`, `buke_prepare_instance`, `run_buke`/`run_buke_metered`, `drive_standalone`/`drive_standalone_metered` (cooperative task scheduler over `buke_rt::resume_buke`, sleeps until next deadline, shared budget), `trap_report`
│   ├── run_v2.rs        `load_path`/`load_path_with`/`load_bytes`, `run`/`run_with`/`run_embedded`, trap reports
│   ├── disasm.rs        `.efvm` -> `.efa` disassembler facade (`disassemble`, `disassemble_data`); uses `names` section
│   ├── disasm/          disassembler submodules: `names.rs` (sanitisation, signatures, expected type table), `format.rs` (floats, data segments), `func.rs` (register names, stack sizing, labels, instructions), `tests.rs`
│   ├── pack.rs          mod packaging: `pack_dir` -> `Packed` (`.efmod` formats 1/2/3 + `.api` `ApiIndex` fragment), `write_native_inspect` (formats `inspect`'s `native:` section), `read_api_input` (`.efapi`/`.efmod`), and re-exports from `efa::mod_folder`
│   ├── bindmodel.rs     language-neutral binding model built from `ApiIndex` (`Node` tree, padded `Layout`, `wasm_lower`)
│   ├── rustgen.rs       `generate(&ApiIndex)` for `api-export --rust` (`#![no_std]` `wasm32` bindings using `efe-guest` + `efe.api` custom section)
│   ├── cgen.rs          `generate(&ApiIndex)` for `api-export --c` (`efe_api.h` header for clang `wasm32` + `EFE_API_IMPLEMENTATION` `efe.api` section)
│   ├── native_rustgen.rs `generate(&ApiIndex)` for `api-export --native-rust` (`#[derive(::efe_native::NativeStruct)]` structs + layout-hash asserts)
│   ├── native_cgen.rs   `generate(&ApiIndex)` for `api-export --native-c` (C/C++ structs, `EFE_NATIVE_STATIC_ASSERT`, `EFE_LAYOUT_HASH_*`, `EfeNativeLayoutMeta`)
│   ├── native_desc.rs   `native-describe` declarative `*.efnative.json` generator/checker/merger using TOML specs + `--api` + BLAKE3 without loading libraries
│   ├── bundle.rs        standalone executables: runner + module bytes + 16-byte `EFVMBNDL` trailer
│   ├── debugger/        line-oriented `efescript debug` adapters
│   │   ├── mod.rs       `Debugger<H>` (`.efa`/`.efvm` stepping loop over `efevm` with JIT disabled); shared `MAX_COMMAND` / `MAX_DUMP` / `parse_u64`
│   │   ├── buke.rs      `BukeDebugger<H>`: metered standalone `.buke` stepping over `Instance::step_units`, transparent GC yields, mirrored cooperative task scheduler preserving `perm_stack`
│   │   ├── buke_step.rs executable-statement breakpoint resolution and `continue`/`step`/`next`/`finish`/`stepi` loops
│   │   ├── buke_cmd.rs  command dispatch, backtrace/frame/task selection, `locals`/`print`/`buke_inspect`, `list`/`where`/`regs`/`mem`
│   │   └── inspect.rs   read-only variable/path lookup and bounded tree/summary formatting over `buke::metadata::debug` and `buke_rt::inspect`
│   ├── lsp/             `Server::handle(Message) -> Vec<Message>`, `run_stdio` / `run_stdio_code`; `buke/` is the `.buke` adapter backed by `buke::analysis::SemanticIndex` (`mod.rs` state & standalone `std.*` fallback, `resolve.rs` cursor/scope/item resolution, `completion.rs` completion including safe `Any` ops & `await` intrinsics, `format.rs` markdown hover & document symbols, `query.rs` hover/definition/signature help)
│   │   ├── mod.rs       protocol loop, capabilities, `definition`, `completion`, `hover`, index reload
│   │   ├── framing.rs   `Content-Length` framing with bounded headers and bodies (32 MiB)
│   │   ├── analysis.rs  diagnostics and symbol tables from the last AST that parsed
│   │   ├── project.rs   multi-file programs: buffer-first `BufSource`, program root from nearest `mod.toml` `[build] entry`, per-file diagnostics
│   │   └── text.rs      UTF-16/line-column text helpers
│   ├── bin/runner.rs    `efescript-runner`: runs the module embedded in its own executable
│   └── compiler/        high-level language frontend stub (`mod.rs`, `ast/mod.rs`, `ast/lexer/mod.rs`), not wired to anything
├── proc_macros/         sibling workspace crate (legacy compile-time const macros; not a dependency)
├── strtohx/             sibling workspace crate (legacy dev tool for removed `.efe` format)
└── tests/
    ├── api_index.rs         std registry vs index, `api`/`api-export`, assembling with `--api`
    ├── api_merge.rs         repeated `--api` flags merged via `ApiIndex::merge`
    ├── asm_lower.rs         `.efa` assembler/lowering tests (ops, immediates, call sugar, `ret`, data, memory, globals)
    ├── bindgen.rs           `rustgen`/`cgen` golden tests (`fixtures/guest_test.*`), determinism, CLI `--rust`/`--c`, name collision/error checks
    ├── buke_debugger.rs     standalone `.buke` debugger acceptance tests (`debug_break_step_next_finish`, `debug_shadowed_locals`, `debug_optional_struct`, `debug_wait_gc`, `debug_budget_exhaustion`, parity with `run`, recursion, lambdas/tasks, hostile commands)
    ├── fuzz_tools.rs        deterministic fuzz of LSP sessions and streams, debugger, `.efapi` and bindgen; `EFESCRIPT_FUZZ=N` multiplies the iterations
    ├── hostile_efapi.rs     a hostile index generates the same Rust and C declarations as a plain one (`syn`, `cc` when present); debugger command cap
    ├── hostile_inputs.rs    regressions: inputs that used to panic, overflow the stack or allocate without bound
    ├── guest_common/mod.rs  shared `efe.provide` custom section decoder for guest wasm tests
    ├── guest_wasm.rs        builds Rust (`fixtures/guest_mod`) and C (`fixtures/guest_c/mod.c`) wasm guests and checks ABI with `wasmparser` (skips if toolchain missing)
    ├── fixtures/            `guest_test.efapi`, `guest_test.api.rs`, `guest_test.efe_api.h`, `guest_mod/`, `guest_c/mod.c`
    ├── pack.rs              `pack_dir`, `.efmod` determinism, manifest checks, `.efapi` fragment output, CLI `pack`/`inspect`/`api-export`
    ├── run_buke.rs          standalone `.buke` CLI and security tests (`run_buke_main_and_init`, `runner_gc`, `runner_budget`, `fs_symlink_escape`, `fs_replace_race`, `fs_special_file_denied`, `stdin_denied`, `no_core_dependency`, output/FS caps, exit codes, bad options, adversarial edge cases)
    ├── run_buke_tasks.rs    standalone cooperative task tests (`sleep_zero_next_tick`, `standalone_task_exit`, shared budget, per-frame resume cap, runtime permission guards, narrowing across `await`, invalid sleeps, closures, bound methods)
    ├── v2_backtrace.rs      trap backtraces with source lines
    ├── v2_bundle.rs         `bundle` and embedded execution
    ├── v2_cli.rs            CLI options, exit codes, `.efe`/`.efec` rejection
    ├── v2_debugger.rs       debugger commands on scripted stdin
    ├── v2_diagnostics.rs    assembler diagnostics
    ├── v2_events.rs         `import event` and `provide event` (`efa-syntax.md` section 17)
    ├── v2_examples.rs       every `examples/*.efa` against expected output and exit code
    ├── v2_lsp.rs            LSP protocol tests (`Server::handle` and stdio binary)
    ├── v2_multifile.rs      multi-file `.efa` programs (`use`, visibility, imports, interface, structs, scratch, `FsSource`)
    ├── v2_multifile_tools.rs  LSP, debugger, and `run` on multi-file programs
    ├── v2_never_panics.rs   deterministic mutation fuzzing on assembler, decoder, disassembler
    ├── v2_ported.rs         ported legacy examples (`exit.efa`, `echo.efa`, `write_file.efa`) and legacy rejection
    └── v2_roundtrip.rs      `build` -> `dis` -> `build` byte-identical round trip across `examples/*.efa`
```

`lib.rs` exports `read`, `prelude`, `compiler`, `debugger`, `host`, `host_std`, `disasm`, `run_buke`, `run_v2`, `bundle`, `lsp`, `pack`, `bindmodel`, `rustgen`, `cgen`, and `pub use efa::{asm, link}` (whose implementation lives in `crates/efa`).

## Main concepts
- **Pipeline.** `.efa` text goes through `efa::asm` (lexer and parser per file of the `use` graph) and `efa::link` (two-phase linking into `efevm::ModuleBuilder`) to an `efevm::Module`. `run_v2` checks imports against `host_std`'s `HostRegistry`, creates an `Instance`, and runs export `main` under an optional instruction budget. `disasm` prints a module back as `.efa`.
- **Host functions.** `host_std::std_registry` registers three v1 namespaces (owner `std`):

  | Namespace | Functions |
  |---|---|
  | `std` (v1) | `print(text)`, `println(text)`, `print_i64(v)`, `print_f64(v)`, `print_char(c)`, `read_line(buf) -> (len)`, `play_sound(path) -> (status)`, `exit(code)` |
  | `std.time` (v1) | `now_ms() -> (ms)` (monotonic since `StdEnv` creation), `unix_ms() -> (ms)` |
  | `std.fs` (v1) | `read_file(path, buf) -> (len)`, `write_file(path, data) -> (status)` |

  `std.fs` is always registered but denied unless `fs_root` (`--fs-root`) is configured; denied calls return `-2` (`IO_ERROR` is `-1`). Paths are resolved by `cap-std` relative to an open handle of the root (relative links inside the root work; absolute paths and links, `..`, backslashes, trailing slashes, NUL and `.` are denied), leaves are opened with `O_NONBLOCK` on Unix and must be regular files before anything is truncated. Per-operation cap is 1 MiB and cumulative cap is 16 MiB. Standalone `.buke` runs additionally register `std.math` (pure scalar functions: `sqrt`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `floor`, `ceil`, `round`, `trunc`, `pow`, `exp`, `log`, `log10`, `clamp`, `lerp`, `pi`, `tau`) and `buke.*` (replacing `buke.print` so total output across Buke `print` and `std.*` shares the 1 MiB cap without truncating early at `buke_rt::OUTPUT_CAP`).
- **Standalone Büke runner.** `efescript run program.buke [--budget N] [--memory-pages N] [--heap-bytes N] [--fs-root DIR] [--allow-stdin] [--api FILE]...` compiles through `buke::compile_standalone` (`$main: () -> i32`), installs validated `RuntimeMeta`, runs through `buke_rt::drive_gc`, and denies stdin (`EOF`) and `std.fs` (`-2`) by default. Defaults: 10,000,000 budget units, 64 memory pages, 16 MiB heap, 262,144 live objects, 1 MiB strings/bytes, 65,536 collection elements, call depth 512, 65,536 registers per fiber, 1 MiB total output, 1 MiB per `std.fs` op, 16 MiB cumulative `std.fs` I/O. Additional `--api` inputs provide declarations only; unresolved engine imports fail linking (exit 2). `efescript debug program.buke` shares `parse_buke_args` (rejecting `--allow-stdin`) and `load_buke_path` as the P14 seam.
- **Untrusted input.** Project files, modules, `.efapi` indices, arguments and protocol messages end in an error or a diagnostic. Limits: source/`mod.toml`/`.efapi` files 16 MiB, modules and packages 256 MiB, protocol messages 32 MiB, open documents 16 MiB, 1000 published diagnostics per file, 16 namespace segments in bindings, `mem` dumps 64 MiB, debugger command lines 4 KiB. Free strings (game, owners, docs) are escaped where they are written; names C reserves get a `_` suffix or are an error. `lsp::serve(server, input, output)` is the loop behind `run_stdio` for any `BufRead`/`Write` pair.
- **API index.** `efescript api FILE` prints an index; `api-export [-o FILE]` writes the `std` index (or a `.efmod`/`.efvm` index with `FILE` and optional `--id ID` for bare `.efvm`). `build`, `run`, `debug`, `pack`, and `lsp` accept repeatable `--api` inputs (`.efapi` or `.efmod`), merged via `ApiIndex::merge`.
- **Guest bindings (`--rust` / `--c`).** `bindmodel` validates and converts a merged `ApiIndex` into a sorted namespace tree (`Node`), padded struct `Layout`s, and wasm32 ABI types (`docs/e7.4-wasm-design.md`). `rustgen` emits a `no_std` Rust module targeting `efe-guest` (nested namespace modules, `raw` `wasm_import_module = "<ns>@<ver>"` externs, safe wrappers, `#[repr(C)]` structs with `size_of`/`align_of`/`offset_of!` assertions, event modules, and the `efe.api` custom section). `cgen` emits `efe_api.h` for `clang --target=wasm32` (with `EFE_API_IMPLEMENTATION` emitting `efe.api`). Invoked via `efescript api-export --rust|--c INPUT... [-o FILE]`.
- **Mod packages.** `pack DIR` reads `DIR/mod.toml`, merges CLI `--api` inputs with `[build] api`, calls `efa::mod_folder::build_mod` and `Package::write`, writes `<id>-<version>.efmod` (or `-o FILE`), and writes the mod's API fragment `<out>.efapi` (`efemod::api_fragment`) alongside it. `inspect` dumps a `.efmod` or `.efvm`'s manifest (including `format_version` when > 1 and `systems:` when declared), dependencies, permissions (including requested shader permissions — stages and `loops` — when any are set), interface, imports, events, API section, and assets.
- **Standalone executables.** `bundle` appends an encoded `.efvm` and a 16-byte trailer (`[module_len: u64 LE][b"EFVMBNDL"]`) to `efescript-runner` (or `--runner PATH` / current exe). When started with an embedded module, `run_embedded()` executes it with `std.fs` denied and ignores CLI arguments.
- **Büke in the LSP.** Documents with language id or extension `buke` are analysed with `buke::analyze_module` (a file under a `mod.toml` as that mod) against the same `.efapi` index: diagnostics, completion (locals, module names, host functions, engine struct fields, `self.`, imports), hover, signature help, definition, document symbols. While the text does not parse, queries resolve names from the current text against the last analysis that parsed. Without an index only syntax errors are reported. Each file is its own module (no multi-file `use`).
- **LSP & Debugger.** `lsp` runs a synchronous `lsp-server` loop over stdio with buffer-first multi-file analysis (`BufSource`), diagnostics, go-to-definition, completion, hover, and mtime/size-based `.efapi` reload. `debug` runs `Debugger` for `.efa`/`.efvm` (`break`, `delete`, `step`, `next`, `continue`, `regs`, `mem`, `bt`, `list`, `quit`) and `BukeDebugger` for `.buke` (`break file:line`/`line`/`func`, `delete`, `continue`, `step`, `next`, `finish`, `stepi`, `bt [all]`, `frame [N]`, `locals`, `print`, `buke_inspect`, `tasks`, `task [N]`, `list`, `where`, `regs`, `mem`, `quit`, `help`) over stdin/stdout with the JIT backend explicitly disabled. `BukeDebugger` executes strictly via `Instance::step_units` against the runner's remaining budget, keeps GC yields transparent without collecting at inspection pauses, hides synthetic and prelude frames by default, freezes suspended tasks while paused mid-turn, preserves `perm_stack` across steps/pauses, and matches `run`'s output, budget usage and task scheduling order.
- **Exit codes.** `run`: `main`'s return value or `std.exit` code; `2` for CLI/load/assembly/API-index errors or `.efe`/`.efec` input; `3` for VM trap or exhausted `--budget`. `debug` on `.buke` exits with the program/error exit code once ended, or `0` after `quit`/EOF.

## Known gaps
- `std.print_char` traps on an invalid Unicode scalar value; `std.play_sound` returns `1` on non-UTF-8 paths or always in the standalone host (no playback).
- `dis` -> `asm` without `--api` drops section 12 (API hash/version provenance); with the matching `--api` index the round trip is byte-identical (excluding `lines`).
- LSP `definition` and `completion` fall back to the last parsed AST when the current buffer has syntax errors.
- `compiler/` is an unused stub; there is no high-level language frontend yet.
- `bundle` executables are unprotected raw payloads; on macOS bundled binaries must be re-signed.
