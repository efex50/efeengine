# Native script compilation (Cranelift): design and roadmap

Status (verified 2026-12-04): **the JIT is built** (`crates/efevm-jit`, feature `jit` of `efeengine-core`): J1–J3 are done. Run in release on x86-64 that day: `cargo test -p efevm-jit` (23 passed, 2 `#[ignore]`d long fuzz runs not run), the `efevm` tests on the JIT backend (483 passed, 1 ignored), and `cargo test -p efeengine-core --features jit --test jit` (5 passed). **AOT (J4.3) is built** for Linux x86-64 (2026-12-24, "AOT" below). **Not built:** the flat host-table export (J0.3), the per-function interpreter fallback (J4.1) and the on-disk cache of the old J4.2 (compiled code is reused in memory only, `CodeCache`). The interpreter (`crates/efevm`) stays the portable path, including on the web.

The sections from "Decision" to "Cache" are the original design. Where the code differs:
- Compilation is per module, not per function. All ops are lowered; a module that cannot be compiled stays wholly on the interpreter.
- Fibers **do** run in native code: they suspend and resume at block leaders, and either backend can resume the other (`crates/efevm-jit/structure.md`, "Suspension and resume").
- `efevm` keeps `#![forbid(unsafe_code)]`; all JIT `unsafe` is in `efevm-jit`.
- There is no cache on disk: modules are compiled in memory at load, and the code is reused while the process lives.
- A panic in a host function aborts the process under the JIT (no unwind info in generated code).
- `Grant::jit` is `false` by default, so mods run natively only when the game's policy grants it.

## Decision

- Scripts compile to native machine code with Cranelift on native targets.
- Compiled code has **one** way to reach the outside: the host functions that `efevm` already defines (`HostRegistry`, `Imports`, `Caller`). It has no other syscalls, no direct engine pointers, no globals.
- Compiled code is loaded by a separate native-only crate. The engine crates do not link to it; they only see `efevm` hosts.
- **Cranelift is the standard backend**, for both JIT and AOT. It works with `efevm` through the same host table.
- **Granularity: whole functions only.** A function is either compiled or runs in the interpreter. Fibers and coroutines stay interpreted. A function that uses an unsupported instruction falls back to the interpreter without failing the mod.
- **AOT is optional.** The default is JIT with a cache (below). AOT shared libraries are a feature flag for shipping.
- **Linker for AOT: rust-lld**, shipped with the Rust toolchain. mold is not used.
- `efevm` drops `#![forbid(unsafe_code)]`. Unsafe is allowed only where it is needed: the executable-memory boundary and the call into generated code. Those go in the JIT crate, and `efevm`'s interpreter stays safe Rust.

Reading of "no compiled code goes in engine": the engine crate (`crates/core`) never contains or links generated code. Generated code is produced at mod load time into process memory by `efevm-jit`, and that crate is only reachable through the `efevm` module API.

## Trust model

Generated machine code is not sandboxed by the hardware, so the safety rules are enforced by the compiler we emit:

1. **Linear memory only.** Every guest load and store is emitted with a bounds check against the instance's memory size, the same check the interpreter does (`Trap::OutOfBounds`). No raw host pointers in guest code.
2. **Calls only through a host table.** A host call is an indirect call through a fixed table of `extern "C"` trampolines built from `HostRegistry`. The table is read-only after load. Guest code receives no other function addresses.
3. **Fuel and depth.** Back edges and calls decrement a fuel counter and check `max_call_depth`, so a loop cannot hang the host. Same limits as `efevm`'s `limits`.
4. **Traps unwind through the host.** A trap returns an error code from the trampoline; the JIT never unwinds across generated frames.
5. **Same semantics as the interpreter.** Integer wrap, shifts modulo width, `f32`/`f64` bit layout (SPEC section 2). The interpreter is the reference; JIT output is tested against it.

Consequence to accept: a Cranelift codegen bug is a host-memory bug, not a guest trap. That is why the JIT is native-only, behind a feature, and the interpreter remains the default until the JIT passes the same test suite.

## Pipeline

```
mod source ──► efescript ──► efevm Module (bytecode, unchanged)
                                   │
                    native build   ▼
                          efevm-jit: Module ──► Cranelift IR ──► machine code
                                   │                              (exec memory)
                                   ▼
                    efevm Instance (same API as interpreter), calls go to host table
```

- The `efevm` module format does not change. The JIT consumes the same decoded module, so mods remain one artifact.
- `efevm-jit` exposes a backend that implements the same entry points as the interpreter (`Instance::call`, fibers). Fibers need a separate decision (see open questions).

## Roadmap

### J0: boundary (no codegen yet)

- [ ] J0.1 **[S] Unlock `efevm` unsafe.** Replace `#![forbid(unsafe_code)]` with `#![deny(unsafe_code)]`; the interpreter keeps a `#![deny]` so no unsafe creeps in by accident. _Done when_ `cargo test -p efevm` passes unchanged. _Not done, on purpose: `crates/efevm/src/lib.rs` still has `#![forbid(unsafe_code)]`; the JIT needed no unsafe in `efevm`._
- [x] J0.2 **[S] Backend trait.** `efevm` defines the execution entry points as a trait (`ExecBackend`) that the interpreter implements; `efevm-jit` implements the same trait. _Done when_ the existing `efevm` tests run through the trait. _Done as `efevm::backend::Backend` (`crates/efevm/src/backend.rs`, `Instance::set_backend`; seam tests `crates/efevm/tests/backend.rs`). The interpreter is the free function `run_interpreter`, not an implementor; `EFEVM_TEST_BACKEND=jit` (`crates/efevm/tests/common/mod.rs`) runs the `efevm` tests with the JIT behind the trait._
- [ ] J0.3 **[S] Host table export.** A function that turns `Imports<H>` into a flat table of `(namespace, name, FuncType, trampoline)` the JIT can index. _Done when_ a test lists every import of `script_demo` in the table. _Not built as described: generated code calls imports by index through one thunk per import and `RunCx::call_host` (`crates/efevm-jit/src/compile.rs`, `helpers.rs` `h_host_call`); nothing exports a `(namespace, name, type, trampoline)` table._

### J1: Cranelift spike

- [x] J1.1 **[M] Compile one function.** `efevm-jit` compiles a single integer-only `Function` (arithmetic, branches, calls to other module functions) with `cranelift-jit`; a test calls it and checks the result against the interpreter for 1000 random inputs. _Done and exceeded (whole modules, all ops): `crates/efevm-jit/src/compile.rs`; differential tests `tests/ops.rs`, `tests/calls.rs`, random modules in `tests/fuzz.rs`._
- [x] J1.2 **[S] Measure.** Compile time per function and run time against the interpreter on a fib and a loop benchmark. Record in this file. _Done: `crates/efevm-jit/examples/bench.rs`; numbers below._
- _Done when_ the spike matches the interpreter on all tests and the numbers are recorded. If the speedup is small on the real script workload, stop here and keep the interpreter.

Measured (copied from `crates/efevm-jit/structure.md`, "Benchmark"; x86-64, unlimited budget; microbenchmarks, not a game's script workload):

| Program | interpreter ns/instr | JIT ns/instr |
|---|---|---|
| count loop | 3.24 | 0.47 |
| recursive fib(32) | 7.45 | 1.26 |
| memory loop | 3.35 | 0.33 |
| f64 mul/add loop | 3.11 | 0.95 |

Compile time (`opt_level` speed): 0.5–1.1 ms per small module.

Re-run 2026-12-04 on a loaded machine (load average about 8, so absolute times are 2–8x higher than above): speedups with an unlimited budget were x6.9 (count), x5.8 (fib), x7.4 (memory) and x5.4 (f64); compile time 3–8 ms.

### J2: full instruction set

- [x] J2.1 **Memory ops** with bounds checks (trust rule 1). _Done: explicit bounds checks in `crates/efevm-jit/src/compile.rs`; `tests/memory.rs`._
- [x] J2.2 **Host calls** through the table (trust rule 2), including `Caller` memory access from host code. _Done: `crates/efevm-jit/src/helpers.rs` `h_host_call` → `RunCx::call_host` (`Caller` sees memory, which is reloaded afterwards); `tests/calls.rs`, `tests/charge_frames.rs`, `tests/examples.rs` (real `std` host)._
- [x] J2.3 **Fuel and depth** (trust rule 3). _Done: budget charged at every block leader, depth and register limits checked at calls (`src/compile.rs`); `tests/limits.rs`, `tests/charge_frames.rs`._
- [x] J2.4 **Traps** as error codes (trust rule 4). _Done: `src/helpers.rs` `h_trap` / `h_trap_frame` record kind and backtrace; `tests/ops.rs` `trap_kinds_and_locations`._
- [x] J2.5 **Differential tests.** Every opcode in `OPCODES.md` runs in both backends and results match, including traps. _Done: `crates/efevm-jit/tests/ops.rs`, `tests/memory.rs`, and differential fuzzing over all op groups (`tests/fuzz.rs`, `tests/common/randmod.rs`)._
- _Done when_ the whole `efevm` test suite passes with the JIT backend selected. _Run: `EFEVM_TEST_BACKEND=jit cargo test -p efevm --tests`._

### J3: integration

- [x] J3.1 **[S] Feature flag.** `jit` feature on `efevm-jit` and on the game; default off. Web builds never enable it. _Done: feature `jit` of `efeengine-core` (optional `efevm-jit` dependency, off by default; `crates/core/Cargo.toml`), forwarded by `examples/script_demo` and `examples/coin_dash_wasm`; `efevm-jit` is empty on `wasm32` and has no feature of its own. `--jit` in `cargo xtask`._
- [x] J3.2 **[S] Load-time choice.** The mod loader picks the JIT when the feature is on and the target is native, else the interpreter. _Done: `ScriptBackend` / `JitConfig` (`crates/core/src/engine/config.rs`), `Scripting::attach_backend` (`crates/core/src/engine/scripting/mod.rs`), `Grant::jit` for mods; `crates/core/tests/jit.rs`._
- [x] J3.3 **Hot reload.** A changed mod recompiles its functions; fits with E6 (hot-patching) later. _Done: a reload compiles the new module again and keeps the backend choice; `crates/core/tests/jit.rs` `hot_reload_keeps_the_choice`._
- _Done when_ a mod runs natively with the JIT on and in the interpreter with the feature off, with identical output.

## AOT: first-party scripts compiled with the game

Built for Linux x86-64 (feature `aot` of `efeengine-core`, crate `efevm-aot`). The first design, shared libraries opened with `dlopen`, was dropped (`docs/reports/2026-12-24-platform-architecture.md`, section 5): nothing native is ever loaded from a file at run time. The code is part of the application's own executable.

### Using it

```toml
[dependencies]
efeengine-core = { path = "...", features = ["efa"] }
[build-dependencies]
efa = { path = "..." }
efevm = { path = "..." }
efevm-aot = { path = "...", optional = true }
[features]
aot = ["efeengine-core/aot", "dep:efevm-aot"]
```

```rust
// build.rs: compile the script once, embed those bytes, and compile the same module ahead of time
let module = efa::asm::assemble(&source, "kernels.efa")?;
std::fs::write(out_dir.join("kernels.efvm"), module.encode())?;
let settings = efevm_aot::Settings { name: "kernels".into(), runtime: "::efeengine_core::efevm_jit".into() };
efevm_aot::build(&[("kernels", &module)], &settings)?;

// main.rs
include!(concat!(env!("OUT_DIR"), "/kernels_table.rs")); // pub static KERNELS_MODULES
engine.scripting_mut().register_aot(KERNELS_MODULES);
engine.load_module("kernels", include_bytes!(concat!(env!("OUT_DIR"), "/kernels.efvm")))?;
```

`examples/aot_demo` is the whole program. Code that imports host functions is assembled with the game's API index (`AsmOptions::api`), so the build script needs the signatures. On `wasm32` there is no `efevm_jit`: put the `include!` and the registration behind `cfg(not(target_arch = "wasm32"))`. The including crate cannot `forbid(unsafe_code)` (the table declares the symbols and vouches for them).

### Build

- `efevm-aot` calls the same `efevm_jit::lower` as the JIT, on a `cranelift-object` module. There is no second lowering.
- The object may only reference the nine helpers of `efevm_jit::HELPERS` (the versioned helper ABI table, also used to declare them in the lowering and to register them in the JIT). `check_object` rejects any other undefined symbol, any writable or loader-run section, and any relocation outside code or not aimed at a function of the object or a helper.
- **Linking:** `efevm-aot` only archives the objects (`ar`, through the `cc` crate); the application's ordinary link step links them, with whatever linker `rustc` is configured to use. On `x86_64-unknown-linux-gnu` that is the toolchain's `rust-lld` by default (since Rust 1.90). A separate link step would need a second linker invocation and would still leave the helpers to be resolved in the final link.
- The table has one `AotModule` per module: digest (blake3 of the encoded module), helper ABI, helper table hash (names, signatures, context layout, status codes), required CPU features (SSE3, SSSE3, SSE4.1, SSE4.2, POPCNT) and the entry of every function.
- Targets other than Linux x86-64 (gnu, musl) get an empty table and a cargo warning; the game builds and runs as without AOT. musl is not tested.

### Run time

- `Scripting::register_aot(table)` applies to loaded modules and to later instances. `ScriptBackend::Auto` and `Jit` prefer registered code to compiling; `Interpreter` ignores it. `Scripting::runs_on_aot(id)` tells which.
- An artifact is used only if the digest, ABI, helper table hash, CPU features and function count all match. Otherwise none of it is called, the module runs on the JIT, and one warning says why. A module with the same name as an artifact but other bytes (stale build, hot reload) gets that warning too.
- A hot-reloaded module has other bytes, so it leaves the AOT code.
- Fuel, traps, suspended fibers (which may move between AOT code and the interpreter), host calls and memory growth are those of the JIT: same lowering, same backend.
- Feature `aot` enables `jit`: the fallback and the runtime live there, so Cranelift is still in the binary.

### Trust

The only way in is `register_aot`, which takes a `&'static` table built with an `unsafe` constructor: code linked into the game. No package, path or mod can carry one. A mod runs it only if it may run on the JIT (`Grant::jit`), which is always cleared for a user-provided mod (`ModItem::user_provided`), even when its bytes equal a registered module. A shipped mod therefore needs `jit: true` in the game's policy; game modules (`load_module`, `load`) need nothing.

### Tests

- `EFEVM_TEST_BACKEND=aot cargo test -p efevm --tests` and `EFEVM_TEST_BACKEND=aot cargo test -p efevm-jit`: the existing suites on AOT code. Modules made at run time are loaded by `efevm-aot-harness` (test-only: it links the emitted object with stubs and `dlopen`s it).
- `cargo test -p efevm-jit --test aot` (always), `cargo test -p efeengine-core --features aot --test aot` (fallbacks, trust, hot reload), `cargo test -p aot_demo --features aot` (a table linked by a real build).

### Measured

`cargo run -p aot_demo --features aot --release`, 2026-12-24, x86-64, 16 CPUs, shared machine (load average 16–21). Three runs of 15 interleaved rounds; each cell is the range of the three medians.

| | interpreter | JIT | AOT |
|---|---|---|---|
| startup: decode, link, attach (µs) | 41–45 | 3227–3486 | 71–75 |
| `count(3000000)` (ms) | 37.9–53.4 | 3.4–4.9 | 2.9–4.4 |
| `fib(24)` (ms) | 7.4–10.3 | 1.31–1.76 | 1.21–1.72 |
| `loads(2000000)` (ms) | 60–82 | 4.5–6.1 | 3.5–5.2 |
| `floats(1000000)` (ms) | 18.9–24.7 | 12.3–14.2 | 12.5–14.4 |

Over all rounds the minima were: startup 16 / 2273 / 54 µs. AOT and JIT run time differ by less than the spread (single rounds reach 2–3x the median under this load): they are the same code. What AOT buys is the compile time, about 3 ms here for four small functions.

## Cache

Built in commit f4cbb4a (`crates/efevm-jit/src/cache.rs`): a bounded, in-memory `CodeCache` of compiled code. Nothing is written to disk, so the native code never comes from a file that another process could change.

- **Key:** a BLAKE3 hash of the module digest, the helper ABI version, the Cranelift version, the target triple and ISA flags, the optimisation level, the maximum native stack and `MAX_JIT_REGISTERS`. A changed module, or a changed compiler setting, gives a new key.
- **Contents:** the compiled code of each module, and also a refusal (a module that could not be compiled), so a refused module is not compiled again.
- **Bounds:** 128 entries and 32 MiB of native code (`DEFAULT_MAX_ENTRIES`, `DEFAULT_MAX_CODE_BYTES`). The least recently used entry is evicted first.
- **Tests:** `crates/efevm-jit/tests/cache.rs` (equal modules share code; least-recently-used eviction).
- **Not built:** the on-disk cache from the first design, with its integrity check and size limit on the user cache directory. The corrupted-entry case therefore does not occur.

The bytecode cache on disk is a different cache: the script cache of `efeengine-core` (E10.3, `<base>/efa/v2`). AOT needs no cache, because its code is in the executable.

## Milestones added

- [ ] J4.1 **[S] Function-level JIT.** Only whole functions are compiled; unsupported functions use the interpreter. _Partly: only whole functions are compiled and all ops are supported, but there is no per-function fallback; one function over `MAX_JIT_REGISTERS` (or a codegen error) leaves the whole module interpreted (`crates/efevm-jit/src/compile.rs`)._
- [ ] J4.2 **[M] Cache** as above, with a test that a changed module byte gives a new key and a corrupted entry is recompiled. _Partly: in-memory reuse is built (`crates/efevm-jit/src/cache.rs`, commit f4cbb4a; `crates/efevm-jit/tests/cache.rs` has two tests: equal modules share code, and least-recently-used eviction). The on-disk cache was dropped, so the corrupted-entry test does not apply. No test for a changed module byte giving a new key was found._
- [x] J4.3 **[M] AOT feature** (`aot`): Cranelift object, linked into the application, versioned helper table, undefined-symbol check, module-hash table. _Done for Linux x86-64; see "AOT" above._
- _Done when_ the AOT build of a module gives the same output as the interpreter (checked). The "from cache on the second run" criterion was dropped with the on-disk cache.

## Open questions

- **Fibers (coroutines).** Closed. The original decision (fibers stay interpreted) was replaced: fibers run in native code (see the top of this file).
- **Fuel cost.** Fuel checks slow loops. Recommendation: measure in J1.2 before deciding the granularity (per back edge vs per call).
- **Platform.** Cranelift targets x86_64 and aarch64 here. Other targets stay on the interpreter.
- **Memory growth.** If a guest grows memory, the JIT must reload the base pointer after every host call. Recommendation: reload after every call and grow.
- **Security review.** Because generated code is native, the trust rules above need a code review before J3 ships to users with untrusted mods. Still open: `Grant::jit` stays `false` by default; fuzzing so far is x86-64 only and not coverage-guided (`crates/efevm-jit/structure.md`, J6).
