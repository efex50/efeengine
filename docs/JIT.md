# Native script compilation (Cranelift): design and roadmap

Status (verified 2026-12-04): **the JIT is built** (`crates/efevm-jit`, feature `jit` of `efeengine-core`): J1–J3 are done. Run in release on x86-64 that day: `cargo test -p efevm-jit` (23 passed, 2 `#[ignore]`d long fuzz runs not run), the `efevm` tests on the JIT backend (483 passed, 1 ignored), and `cargo test -p efeengine-core --features jit --test jit` (5 passed). **Not built:** the flat host-table export (J0.3), the per-function interpreter fallback (J4.1), the disk cache (J4.2) and AOT (J4.3). The interpreter (`crates/efevm`) stays the portable path, including on the web.

The sections from "Decision" to "Cache" are the original design. Where the code differs:
- Compilation is per module, not per function. All ops are lowered; a module that cannot be compiled stays wholly on the interpreter.
- Fibers **do** run in native code: they suspend and resume at block leaders, and either backend can resume the other (`crates/efevm-jit/structure.md`, "Suspension and resume").
- `efevm` keeps `#![forbid(unsafe_code)]`; all JIT `unsafe` is in `efevm-jit`.
- There is no cache: modules are compiled in memory at load.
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

## AOT: shipped mods as shared libraries

JIT stays for development: a mod changed in the editor is compiled and run in memory at once. AOT is for shipping and for load-time speed:

1. Cranelift (`cranelift-object`) writes a relocatable object for the mod.
2. A linker turns it into a shared library: `.so` on Linux, `.dylib` on macOS, `.dll` on Windows.
3. The engine loads it at runtime with `libloading` (`dlopen` on Unix) and resolves one entry point, which takes the host table from `efevm`.

Linker: **rust-lld**, shipped with the Rust toolchain, so nothing extra to install. It works on all three platforms with the same flags. The editor finds it through the toolchain (`rustc --print sysroot`), not on PATH.

Plugin contract:
- The mod exports one C-ABI entry point and a version number. The engine refuses a mod whose version or `efevm` API hash does not match.
- The mod receives the host table as a pointer argument and calls nothing else. Enforce this at build time: after linking, check the library's undefined symbols (`nm -u` / `objdump`) and reject any that are not the host table symbol or the allowed libc subset. This turns trust rule 2 into a build check.
- Link with no third-party libraries.

Reload:
- `dlclose` is unreliable (thread-local storage, static destructors), so a reload loads the new build under a new file name and drops the old handle later.
- Scripts keep no pointers into their library across a reload; state lives in guest memory, which the host copies.

Trust: a loaded `.so` runs native code in the engine's process, so the rules above (linear memory, host table, fuel) are the only protection. Treat AOT mods like JIT mods: the same review gate before untrusted mods run.

## Cache

Compiled code is cached on disk, for both JIT and AOT, so a mod is compiled once per change.

- **Key:** hash of (module bytes, `efevm` API hash, Cranelift version, target triple, backend flags). Any change produces a new key, so a stale entry is never loaded.
- **Location:** the user cache directory (`dirs` crate), one folder per key. The editor and the game share it.
- **Contents:** the JIT code as a relocatable blob with its relocations (JIT) or the shared library (AOT).
- **Integrity:** entries store their own hash. A mismatch deletes the entry and recompiles.
- **Eviction:** size limit (default 256 MB), oldest first. Deleting the folder is always safe.
- **Failure:** if the cache is unreadable or unwritable, compile in memory and continue.

## Milestones added

- [ ] J4.1 **[S] Function-level JIT.** Only whole functions are compiled; unsupported functions use the interpreter. _Partly: only whole functions are compiled and all ops are supported, but there is no per-function fallback; one function over `MAX_JIT_REGISTERS` (or a codegen error) leaves the whole module interpreted (`crates/efevm-jit/src/compile.rs`)._
- [ ] J4.2 **[M] Cache** as above, with a test that a changed module byte gives a new key and a corrupted entry is recompiled. _Not built._
- [ ] J4.3 **[M] AOT feature** (`aot`): Cranelift object, rust-lld link, C-ABI entry point, undefined-symbol check. _Not built._
- _Done when_ a mod loads in the editor from cache on the second run without compiling, and the AOT build of the same mod gives the same output as the interpreter.

## Open questions

- **Fibers (coroutines).** Closed. The original decision (fibers stay interpreted) was replaced: fibers run in native code (see the top of this file).
- **Fuel cost.** Fuel checks slow loops. Recommendation: measure in J1.2 before deciding the granularity (per back edge vs per call).
- **Platform.** Cranelift targets x86_64 and aarch64 here. Other targets stay on the interpreter.
- **Memory growth.** If a guest grows memory, the JIT must reload the base pointer after every host call. Recommendation: reload after every call and grow.
- **Security review.** Because generated code is native, the trust rules above need a code review before J3 ships to users with untrusted mods. Still open: `Grant::jit` stays `false` by default; fuzzing so far is x86-64 only and not coverage-guided (`crates/efevm-jit/structure.md`, J6).
