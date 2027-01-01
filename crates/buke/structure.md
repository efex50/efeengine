# buke

`buke` is the compiler for Büke, the Python/GDScript-flavoured scripting language (the spec is `buke/buke_lang_en.md`, with `buke/buke_lang_tr.md` as the original). It is lean on purpose: no file system, no I/O and no engine types. It turns source text into an `efevm` module (`.efvm` v2, unchanged format), and it also provides the append-only compiler behind the REPL developer console. The only dependency is `efevm`. Everything the compiled code calls is a `buke.*` or `engine.*` host function that the embedder registers, so the compiler sees them only through the `ApiIndex`.

## At a glance
| | |
|---|---|
| Path | `crates/buke` |
| Kind | library (`src/lib.rs`), plus integration tests |
| Depends on (workspace) | `efevm` (`[dependencies]`); used by `efeengine-core` (optional, feature `buke`) |
| Used by | `buke-rt` (shared runtime), `efeengine-core` (`engine::scripting`: `load_buke`, `ReplSession`, `buke_rt.rs`, `buke_api.rs`, mod folders), `efa` (feature `buke`: `.buke` mod folders), `efescript pack` through `efa` |
| Key external deps | none |
| Features | none |
| Targets | native and `wasm32-unknown-unknown`. The crate has no target-specific code and no file system access. |
| Safety | no `unsafe` code. No statics or global state. |
| Tests | integration tests in `tests/`: `frontend.rs` (lexer, parser, checker), `codegen.rs` (lowering and execution on `efevm`), `repl.rs` (append-only sessions), `common/mod.rs` (a toy host with a few `engine.*` and `buke.*` functions) |
| Specs | `buke/buke_lang_en.md` (language and runtime design, phased plan B0-B6) |

## Layout
```text
crates/buke/
├── Cargo.toml               # package `buke` (edition 2024, v0.9.0), `efevm` dependency
├── structure.md             # this file
├── src/
│   ├── lib.rs               # entry points: `compile`, `check_source`, `check_session`, `analyze`, `check_input`; module list and re-exports
│   ├── abi.rs               # NaN-box `Any` ABI facade (re-exports `abi/{value,host,roots}.rs`)
│   ├── abi/                 # `value.rs` (NaN-box tags, type/op codes, lane buffer constants, `Value`, `decode`), `host.rs` (`HostFuncDesc`, `HOST_FUNCS`, `HOST_FUNC_SIGS`, `META_REQUIRED_FUNCS`, `EXEC_PERM_*`, `TRAP_*`, 77 `buke.*` functions), `roots.rs` (`RootMaps` and `BKRM` codec), `tests.rs`, `root_maps_codec_tests.rs`
│   ├── metadata/            # shared runtime/debug metadata below `check` and `codegen` (`mod.rs`: ID newtypes, `RuntimeMeta` including optional `task_dispatcher`, `ValueLayout` for `Vec2`/`Vec3`/`Vec4` and `StructDesc`, `ClassDesc`, `CallTarget`; `debug.rs`: `DebugInfo`, `DebugFunction`, `DebugStmt`, `DebugStmtHit`, `DebugGlobal`, `DebugLocal`, `DebugType`, `DebugLocation` and P14 lookup methods; `codec.rs`: `BKRM` v1/v2 encoder/decoder with compatible flag bit 2 for `task_dispatcher`; `validate.rs`: bounds, class-graph, `$task` signature and called-import checks)
│   ├── completeness.rs      # `InputStatus` and `check_input`: lexer-based completeness and auto-indent check for multi-line REPL input (including nested `func` and `fn` suites)
│   ├── diag.rs              # `Span`, `Diagnostic`, caret rendering, `BukeError`
│   ├── fmt_spec.rs          # strict f-string format specifier parser (`[[fill]align][0][width][.precision][type]`, width/precision <= 1000)
│   ├── lexer/               # indentation-aware lexer (`mod.rs`: tokens including `Tok::Fn`, `Tok::Await` and main scanner; `fstr.rs`: f-string scanning; `tests.rs`)
│   ├── ast.rs               # syntax tree types (including `StmtKind::Await`, `ClassDecl.base`, `ExprKind::Super`, `ExprKind::TypeTest`, `FnExpr`/`ExprKind::Fn`, `CompiledSide`, `CompiledSystemKind`, `SystemInfo`, `Program.systems`, `value_return`)
│   ├── parser/              # error-recovering parser (keeps going after a bad statement and reports every error it finds) (`mod.rs`: state, `parse_from` and recovery; `stmt.rs`: statements including `await`, nested `func`, `class A(B):`; `expr.rs`: expressions, `fn(...) -> T:` inline/suite, `super`, `is`/`is not` type tests)
│   ├── prelude.buke         # Büke standard prelude (`map`, `filter`, `sorted`, `__buke_merge_sort_keys`, `__buke_list_sort`: stable bottom-up merge sort)
│   ├── prelude.rs           # prelude metadata, dependency closure (`deps_of`), `parse_decls`
│   ├── class/               # class passes before checking (`mod.rs`: dispatch and tests; `plain.rs`: plain-class hierarchy, cycle/depth checks, limits and REPL `resolve_hierarchy_in`; `script.rs`: `@script` validation kept as `StmtKind::Class`; `record.rs`: `@component`/`@event` to records; `provide.rs`: `@provide` signatures)
│   ├── mod_decls.rs         # a mod's declarations: augmented API index, `validate_provides` (struct/wire-vec/`mod:<id>/Name` checks), section 13 interface (`PROVIDE_SCRATCH` `0x4500..=0x54FF`, deduplicated structs, `BukeVec2`/`3`/`4`, `__buke_out_*` results), `meta.component` records
│   ├── static_type.rs       # `Type`, the static types; below `check` and `structs`
│   ├── structs.rs           # engine structs as scalar-replaced value types; 1 KiB engine scratch (`SCRATCH`) and 4 KiB provider scratch (`PROVIDE_SCRATCH`); canonical wire-vector (`BukeVec2`/`3`/`4`) and `logical_provide_sig` helpers; validated `ValueLayout` builders (`checked_lane_count`, `synthetic_value_layouts`, `value_layout_of_desc`, `value_layout_of`, `value_layouts_of`) enforcing `MAX_VALUE_LANES` before expansion
│   ├── analysis/             # compiler-owned semantic export for editor tooling/LSP (`mod.rs`: `SemanticIndex`, `analyze_module`, `filter_missing_engine_diagnostics`, `PRELUDE_URI`; `build.rs`, `build_walk.rs`, `build_doc.rs`, `build_syntax.rs`, `query.rs`: declarations, scopes, branch narrowings, references, class ancestry/members/overrides, captures, signatures, effects, document symbols, safe `Any` ops, logical `@provide`/host formatting; `tests.rs`)
│   ├── check/                # resolver and gradual type checker (`Checked`); REPL `SessionEnv` (names, types, `prelude_funcs` and append-only `ClassTable` across inputs) (`mod.rs`: `check_program`, `check_program_with_trace`, `trace.rs`: opt-in `CheckTrace` for effects and branch narrowings, zero cost when `None`; `types.rs`: `Type::Callable`, `Builtin::SpawnTask`, `Method::ListSort`, `Symbol::BoundMethod`, `Symbol::DynMethod`, `Symbol::Capture`, `Symbol::Closure`, `Checked::value_funcs`, `Checked::closures`, `Checked::prelude_decls`, `Checked::uses_tasks`, `Checked::awaits`; `effects.rs`: `AwaitKind`, `await` intrinsic checking, fixed-point `may_suspend`/`may_spawn` over direct calls/overrides/constructors/generated entries/prelude with call-chain diagnostics; `capture.rs`: `ClosureInfo`, cell/transitive/loop/recursive/`self` capture analysis, narrowing invalidation and reachable prelude checking; `class_table.rs`: `ClassTable` and resolved descriptors; `classes.rs`: flattening, overrides, `super`; `type_test.rs`: `is T`/`is not T` and local narrowing preserved across `await`; `fold.rs`, `stmt.rs`, `expr.rs`, `call.rs`)
│   ├── compile.rs           # `compile` / `compile_with(.., CompileOptions { mod_id }) -> CompiledBuke { module, roots, metadata, debug, components, systems }`; exports `init`, `frame`, one `(f32) -> ()` wrapper per side-decorated free function, one per `@script` class; appends `<prelude>` file entry only when `uses_prelude`; also `compile_standalone`
│   ├── standalone.rs        # the parts of `compile_standalone` around code generation: rejects `frame`, `@script`, mod decorators, required `main` params and non-`int`/`Any` declared `main` returns; emits `$main: () -> i32` directly without altering `Body`/`LinkPlan`
│   ├── repl.rs              # `ReplCompiler`, `ReplHost`, `ReplUnit { module, roots, metadata, debug, export }`: the append-only session module (installs `prelude.buke` once on the first input)
│   └── codegen/
│       ├── mod.rs           # `FnGen` core, two register pools, root maps recorded at every call site
│       ├── shared.rs        # `TypeTable`, `ImportSet`, `StrPool`, `ReplCx`, `Shared` (append-only `symbols` and `layouts` interning)
│       ├── debug.rs         # side-effect-free `DebugInfo` collector (real pass only): statement starts, `DebugLocation::Cell`/`Capture`, disjoint lexical live ranges with shadowing, post-codegen layout resolution for debug-only structs and globals
│       ├── link.rs          # pre-emission `LinkPlan` fixing all function, closure, trampoline (`ContextKind::Closure` + `captures`), optional `$task` dispatcher and table IDs before probe/emit passes; `ABS_FUNC_FLAG` for prior REPL classes and prelude sort helper
│       ├── task.rs          # cooperative task lowering: synthetic `$task(callable, argv) -> ()` dispatcher, `await`, `spawn_task`, `with_perm` (`buke.perm_push`/`buke.perm_pop`) guards when `uses_tasks` is set
│       ├── closure.rs       # cell allocation (`init_local_home`/`assign_local_home`), closure construction with rooted partial slots, nested local `func` calls, lexical `self` resolution and `emit_list_sort`
│       ├── classes.rs       # `ClassDesc` emission, constructors (`Class$$new`, REPL `Class$$fields`), `init`, methods, `super`, `bind_method`, `is T`/`is not T`, class/callable coercions and `@script`-as-`List` checks
│       ├── dispatch.rs      # uniform `DYN_SIG = (i64, i64) -> i64` `$dyn` trampolines (including `ContextKind::Closure`), caller lowering steps 1-7 (`resolve_call` / `resolve_attr_call`), virtual dispatch and `Any` receiver dispatch (including `sort`)
│       ├── place.rs         # writable `Place` lowering for boxed values, `Cell`-rooted locals/captures, class fields (`set_slot`) and dynamic instance/value chains (`set_attr` / `with_attr`)
│       ├── entry.rs         # function driver and entry-point lowering (`user`, `init`, `frame`, `@script`, `@provide`, REPL eval, class bodies, trampolines) with raw arrival registers kept outside root maps
│       ├── provide.rs       # `@provide` section 13 wrappers (imports `str`/`bytes`/structs/wire vectors, exports mutable `bytes`, writes `__buke_out_*` results)
│       ├── bridge.rs        # outgoing copy-ABI calls (evaluates all args first, disjoint 8-byte-aligned bridge ranges, zeroed hidden output buffers, validated result import before writeback)
│       ├── expr.rs          # expression lowering (including narrowed local reads, function-name values, `get_slot`, bound methods, `is T`)
│       ├── fstr.rs          # f-string and value-formatting lowering
│       ├── call.rs          # built-in, method and inline `engine.math` VM-instruction call lowering
│       ├── stmt.rs          # statement lowering (`if`, `while`, `for`, `match`, `return`)
│       ├── binder.rs        # struct values and the `world.*` / `events.*` binder
│       └── ops.rs           # operators: NaN canonicalization of float results, inline integer-overflow checks, bitwise ops with `0..63` shift checks
└── tests/
    ├── common/mod.rs        # toy host: registers a few `engine.*` / `buke.*` functions for the tests
    ├── frontend.rs          # lexer indentation rules, error recovery, checker diagnostics
    ├── codegen.rs           # compiled programs run on efevm: values, control flow, calls, overflow traps, GC root maps
    ├── b2_d0.rs             # B2: `buke.trap` and the D0 host functions
    ├── b2_d1.rs             # B2: struct value types and the engine binder
    ├── b2_d2.rs             # B2: `@script` classes
    ├── b2_d3_d4.rs          # B2: `@component` and `@event`
    ├── b2_d5.rs             # B2: `@provide` wrappers and the section 13 interface
    ├── fstring.rs           # f-strings: lexer/parser/checker diagnostics, escapes, nesting, format specs, balanced joins, `@script`, REPL
    ├── classes_frontend.rs  # P5/P7: plain class parsing, inheritance cycles/limits, overrides, stable parent slots, `super` lexical target, type tests, compile checks
    ├── debug_info.rs        # P13b: `debug_scope_ranges`, shadowing, loops, vectors/structs/optional structs, globals, nonexecutable/multi-function lines, append-only REPL `DebugInfo` and P14 lookups
    ├── closures_prelude.rs  # P8: unchanged bytes without prelude, reachable-only prelude linking, `DebugLocation::Cell`/`Capture`, synthetic flags, narrowing invalidation, capture order, error spans and shadowing
    ├── await_tasks.rs       # P12: `await_transitive_restriction`, `await` syntax/intrinsic errors, REPL rejections, `$task` synthetic flag, `await` statement hits
    ├── repl.rs              # REPL sessions: late binding through the session Dict, state across inputs
    ├── bits.rs              # bitwise operators, constant folding, traps, REPL and inline `engine.math` checks
    └── system_sides.rs      # A2: `@server_system`/`@client_system`/`@hybrid_system` golden bytes, ABI + `efemod::validate_systems`, execution, effects, diagnostics, standalone/REPL rejections, analysis headers
```

## Main concepts
- **Entry points** (`lib.rs`): `compile` parses, checks and lowers one source file against an `ApiIndex` and returns `CompiledBuke { module, roots }`, where `roots` are the GC root maps. `check_source` runs only the frontend and returns diagnostics. `check_session` checks one REPL input against the session's `SessionEnv`. `analyze` is the analysis entry point for tooling; `analyze_module` is the mod-aware one (it also returns the index extended with the module's own declarations).
- **Value representation** (`abi/value.rs`, re-exported from `abi.rs`): every value is one 64-bit NaN-box. `0xFFF8` null, `0xFFF9` bool, `0xFFFA` i48 int, `0xFFFB` symbol, `0xFFFC` FuncRef, `0xFFFE` weak handle, `0xFFFF` strong handle (a 20-bit slot and a 28-bit generation, matching `BukeHeap` in `crates/buke-rt`). Float results are NaN-canonicalized (`codegen/ops.rs`).
- **Uniform ABI** (`codegen/`): at the VM level every Büke function has the same signature, `(i64 x n) -> i64`, with the `Any` representation on every register and argument. The static types the checker infers are used for diagnostics and for choosing operations, not for the call ABI. Raw scalar-replaced locals keep their register fast path; vectors, structs and optional structs box and unbox across `Any`, parameters, returns, module globals (one boxed rooted global), session variables, `List` items, `Dict` values (keys stay unhashable), `for` loops, equality, formatting and dynamic `world.set`/`world.insert`/`events.send` via `buke.value_box`/`buke.value_unpack`/`buke.value_marshal` and the lane transfer buffer (`0x0500..=0x24ff`). A `@provide` function additionally gets a wrapper `name$provide` with the typed section 13 signature, which boxes the arguments (copying `str` out of the scratch first) and unboxes the result.
- **Lowering** (`codegen/`): two register pools (locals and temporaries) per function. Every call site gets a root map entry, keyed by `(function, pc after the call)`, so the host's precise GC (`crates/core`, yield-triggered) knows which registers hold handles at that point. Integer `+`, `-` and `*` have an inline overflow check that traps instead of wrapping.
- **Gradual checking** (`check/`): a resolver followed by a gradual type checker, so code can mix typed and untyped parts. The parser recovers from errors (`parser/`), so one run can report several problems.
- **Diagnostics** (`diag.rs`): every error carries a `Span` (file, line, column, length). `BukeError` renders the source line with a caret under the span. The same `file:line:col` form is what `efevm` traps print on the host side (through the `lines` section of the module).
- **REPL** (`repl.rs`): `ReplCompiler` keeps one session module that only grows. Each new input becomes a `ReplUnit` appended to it, and it binds names late, through the session `Dict` (the host keeps that `Dict` pinned), so a function defined in one input is visible in the next. `ReplHost` supplies the host functions and the imports. The imports are fixed at the first input, to the whole API index.
- **Modules** (`compile.rs`): the output module exports `init` (runs once at load) and `frame` (runs per frame). A free function tagged with `@server_system`, `@client_system` or `@hybrid_system` exports a `(f32) -> ()` wrapper of its own name (reusing `frame` when `frame` itself is tagged) and is listed in `CompiledBuke::systems` in declaration order. A `@script class Name` adds the export `Name: (entity, dt, state) -> state`; when tagged with a side decorator it is also listed in `CompiledBuke::systems` as `CompiledSystemKind::Entity`. Untagged `frame` and `@script` are not added to `systems`. With a `mod_id`, `@component` records go to `CompiledBuke::components`, `@event` and `@provide` into the module's section 13 interface. (`efa::mod_folder` packs them into `.efmod` format 2; `scripting/system_plan.rs` in core schedules them by role.)

## Limits for untrusted input

Each is a diagnostic. Nesting of blocks, brackets, prefix operators, `**` and type arguments: 96 (`parser::MAX_DEPTH`). Height of an expression tree, which long chains such as `a + b + ...`, `a.b.c` or `f()()` build: 200 (`parser::MAX_HEIGHT`). Folded string constants of one program: 8 MiB. Rendered compile errors: the first 100, long lines cut to 200 characters. Non-test code denies `unwrap`, `expect`, `panic`, indexing, unchecked arithmetic, `as` and wildcard arms on enums; each `#[expect]` names the invariant it relies on. Regression tests: `tests/hardening.rs`.

## How to run
- Tests: `cargo test -p buke`.
- wasm check: `cargo check -p buke --target wasm32-unknown-unknown`.

## Notes
- Plain classes, single inheritance, virtual dispatch, `super`, typed/default/nullable fields, bound methods, capture-free top-level function values, `DYN_SIG = (i64, i64) -> i64` trampolines, `Any` receiver dispatch, `is`/`is not` tests with local narrowing, descriptor-based `@script` (`HeapObj::ScriptInstance` List-compatibility) and append-only REPL class/target redefinition are implemented (P7). Closures (`fn` expressions, nested `func`, cell/transitive/loop/recursive captures, `self`/`super` in closures, `DebugLocation::Cell`/`Capture`) and the Büke prelude (`map`, `filter`, `sorted`, `items.sort(key = ...)`, reachable-only file linking, one-time REPL install) are implemented (P8). Cooperative tasks (`await time.sleep(s)`, `await next_frame()`, `await time.next_frame()`, `spawn_task`, fixed-point `may_suspend`/`may_spawn` effect checking, runtime permission mask guards via `buke.perm_push`/`buke.perm_pop`, synthetic `$task` dispatcher) are implemented (P12).
- Compiled code runs on the `efevm` interpreter and on `efevm-jit` without changes, since the bytecode is an ordinary `.efvm` module.
