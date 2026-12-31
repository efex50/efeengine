# Büke Language and Runtime Architecture (`buke_lang`)

> English translation of [buke_lang_tr.md](buke_lang_tr.md). The Turkish file is the original; keep both in sync.
>
> To *write* Büke, read the short linked notes in [docs/buke/SKILL.md](../docs/buke/SKILL.md) (also meant for AI agents); this document describes the design.

Status: Design and Verified Architecture Specification (v1.2, 2026-11-25: GC and REPL design reviewed, code references verified; see Section 8)  
Target: a safe (sandboxed), high-performance, **general-purpose** language with Python and GDScript syntax, running on `efeengine` (`efevm` + `efevm-jit` + `efemod` + `wasm32`); also the game/mod language and the language of the **REPL developer console**.  
File extension: `.buke`

> **Implementation status (2026-12-26): B0–B6 are complete except the editor integration.** B3: f-strings, boxed structs and vectors, plain classes with inheritance, `super` and `is T`, closures, the prelude (`map`, `filter`, `sorted`, `items.sort`), `bytes` and the cross-mod copy ABI. B4: `efescript run program.buke`. B5: `await`, `spawn_task` and `efescript debug program.buke`. B6: the language server. Creating and running `.buke` scripts from the editor is not started. The design of B3–B6 is `docs/reports/2026-12-25-buke-b3-b6.md`.

---

## 1. Motivation and Design Principles

`efeengine` already has a verifiable register virtual machine (`crates/efevm`), a Cranelift-based native JIT compiler (`crates/efevm-jit`), the `.efapi` type/function index and the `.efmod` packaging system. However, `crates/efescript/src/compiler/` contains only 3 files left over from an old prototype (`mod.rs`, empty AST types and a 465-line symbol lexer); there is no working high-level compiler yet. Game and mod logic today is written either in low-level `.efa` assembly or with the external Rust/C → WASM (`efe-wasm`) toolchain.

**Büke** is designed so that developers on a Roblox-like UGC/mod platform can write games within seconds, directly from the editor or the packager, without installing an external compiler.

### 7 Core Architecture Rules

1. **The `.efvm` Binary Format and Instruction Set Do Not Change:** Büke compiles to the existing `.efvm` v2 binary format (no new opcodes or new `.efvm` sections are added). Only small, out-of-format runtime APIs are added to `efevm` (see B0). Compiler metadata such as GC root maps is kept outside `.efvm`, next to `BukeHeap` / the session. This way it runs directly in the interpreter, on `efevm-jit` (Cranelift) and in the browser (`wasm32-unknown-unknown`).
2. **Hybrid Execution (Numbers in the VM, Objects on the Host):**
   - Numeric operations (`int`, `float`, `bool`), control flow (`if`, `while`, `for`, `match`), local variables and known structural types run directly on `efevm` registers and opcodes (**0 host calls**, ~0.47 ns/instruction on the JIT).
   - `str`, `bytes`, `List`, `Dict`, `class` instances and `closure` environments are **not** held as raw pointers in script memory; they are managed as **64-bit generational handles** in the module-specific heap (`BukeHeap`) on the engine's Rust side.
3. **Gradual Typing:** Like GDScript 2.0 and Python type hints, it supports both dynamic (`var x = 10`) and static (`var hiz: float = 120.0` or `var hiz := 120.0`) code. When the type is known, boxing and tag checks disappear completely. (`hiz` = speed)
4. **Full Compliance with the Host → VM Callback (*Re-entrancy*) Ban:** By the `efevm` rule, a host function cannot call back into the VM instance of the same module while it is running (`SPEC.md` Section 7; `slot.instance` is set to `None` while `ScriptHost::run_inner` runs). Büke resolves all dynamic method calls and operator overloads with the **host resolution + VM `call_indirect`** pattern.
5. **Parallel Lane Isolation (Zero Locks):** `BukeHeap` does not live inside a global `Mutex`; it lives directly in `ModuleSlot` (`Option<BukeHeap>`, *field to be added*), and in the REPL inside `ReplSession` (Section 5.6). The parallel lane execution of `Scripting::run_phase` (`compute_lanes`) keeps running without any lock contention; since `ScriptHost::current` switches automatically to the target module on cross-module `provide` calls, each module sees only its own heap.
6. **Zero Pointers, Panic-Free Host and Strict Quota Safety:** Script code never sees a raw memory address. Because Cranelift frames on `efevm-jit` have no unwind tables (`h_host_call` is `extern "C"`), the `buke.*` host functions **can never panic** (`unwrap`/indexing are forbidden; all errors return `Err(Trap::Host(...))`).
7. **Single Source of Truth `.efapi` and a Lean Crate (`crates/buke`):** `efeengine-core` does not depend on `efescript`, so that it does not carry the CLI/LSP/LZMA-writer dependencies. For this reason the `.buke` compiler lives in a separate **`crates/buke`** crate, lean and `wasm32`-compatible like `crates/efa`; both the engine (`efeengine-core`) and the toolchain (`efescript`) use this crate.

---

## 2. Syntax and Language Overview (A Python + GDScript Synthesis)

Büke takes Python's readable indented structure (`:` + indentation, `#` comments), collection literals and `f-string` expressions; but instead of Python's `global`/`nonlocal` scoping rule, which is error-prone in game development, it uses GDScript's explicit `var` / `const` / `func` declarations and the engine decorators (`@component`, `@script`, `@event`, `@provide`).

### 2.1. Variables, Constants and Types

```python
# Constants (folded at compile time)
const YERCEKIMI: float = 980.0       # YERCEKIMI = gravity
const HARITA_BOYUTU = Vec2(640.0, 480.0)   # HARITA_BOYUTU = map size

# Dynamic type (64-bit NaN-boxed `Any`)
var durum = "hazir"                  # durum = state, hazir = ready

# Explicit static type (unboxed, pure VM register)
var can: int = 100                   # can = health
var hiz: float = 220.5               # hiz = speed

# Type inference (`:=` determines the static type from the right-hand side)
var ivme := 12.0          # float (f64)   # ivme = acceleration
var aktif := true         # bool (i32)    # aktif = active
```

**Built-in Types:**
- **Value Types (VM Register / Stack-Scratch, do not use the Host Heap):**
  - `int` (static: `i64`; inside a dynamic `Any`, a 48-bit signed integer, automatically boxed as `i64` on overflow)
  - `float` (`f64`; automatic `f32` conversion at engine component boundaries)
  - `bool` (`true` / `false`)
  - `null` (empty value; the equivalent of `None` in Python)
  - `Entity` (64-bit `hecs::Entity` identifier)
  - Math/Engine Structs: `Vec2`, `Vec3`, `Vec4` and the structs of the API index (expanded by the compiler into flat scalar fields on registers — *SROA*)
- **Reference Types (live on `BukeHeap`, collected by the tracing GC):**
  - `str` (UTF-8, immutable)
  - `bytes` (byte array, for reading/writing `.efmod` assets)
  - `List` / `List[T]` (`[1, 2, 3]`)
  - `Dict` / `Dict[K, V]` (`{"altin": 50, "elmas": 2}`)    # altin = gold, elmas = diamond
  - `class` instances and `Callable` / lambda closures (*closures*)

### 2.2. Control Flow and Functions

```python
func hasar_hesapla(taban: float, zirh: float = 0.0, kritik: bool = false) -> float:   # hasar_hesapla = calculate damage; taban = base, zirh = armor, kritik = critical
    var net := max(taban - zirh, 1.0)
    if kritik and net > 0.0:
        net *= 2.0
    elif net == 0.0:
        return 0.0
    return net

func durum_metni(kod: int) -> str:   # durum_metni = state text, kod = code
    match kod:
        0:
            return "Bekliyor"        # "Waiting"
        1, 2:
            return "Saldiriyor"      # "Attacking"
        _:
            return f"Bilinmeyen ({kod})"   # "Unknown ({kod})"
```

- Logical operators: `and`, `or`, `not`, `in`, `is` (type check: `if x is Dusman:`).
- Loops: `while kosul:`, `for i in 0..10:` (allocation-free integer range), `for oge in liste:`, `for anahtar, deger in sozluk:`, `break`, `continue`, `pass`. (`kosul` = condition, `oge` = item, `liste` = list, `anahtar` = key, `deger` = value, `sozluk` = dictionary)
- **Anonymous functions (`fn`) and nested `func` (closures):**
  - Inline expression/statement: `var filtre := fn(x: int) -> bool: x > 10` or `var artir := fn(x: int) -> int: return x + 1`.
  - Indented suite (when used as a statement RHS, `return` value, or field initializer):
    ```python
    func sayac_uret(baslangic: int):   # sayac_uret = make counter, baslangic = start
        var n := baslangic
        func ilerlet(adim: int = 1) -> int:
            n += adim
            return n
        return ilerlet

    var s := sayac_uret(10)
    s()        # 11
    s(5)       # 16
    ```
  - **Capture by cell:** Mutable captured locals and parameters (including captured struct/vector locals) live in a shared `HeapObj::Cell` across the defining function and every closure that reads or writes them; immutable locals and `self` are captured by value; transitive captures forward through intermediate closures.
  - **Fresh cell per loop iteration:** Captured loop variables (`for` range, `for-in`, two-variable `for`, `events.read`, and `while`-body locals) get a new cell each iteration:
    ```python
    var fns: List[Callable] = []
    for i in 0..3:
        fns.push(fn() -> int: i)
    # fns[0]() == 0, fns[1]() == 1, fns[2]() == 2
    ```
  - **Recursive local `func` and `super`:** A nested named `func` reserves its cell before constructing the closure so self-recursion works (and cyclic `Closure -> Cell -> Closure` graphs are GC-collected). Closures inside methods retain `self` and the declaring class for `super.method(...)`. Closures work in `@script` methods, field initializers and REPL inputs.
  - **Narrowing safety:** Flow-sensitive `is` type narrowing does not survive for a captured local that a closure may assign.
  - **Multi-line REPL:** `check_input` accepts nested `func` definitions and indented `fn` suites. (Inside `()`, `[]` or `{}`, newlines are suppressed, so bind a multi-line `fn` suite to a variable before passing it as a call argument.)

### 2.3. Classes (`class`) and Inheritance

```python
class Canli:                  # Canli = living being
    var ad: str               # ad = name
    var can: float = 100.0    # can = health

    func init(ad: str, can: float = 100.0):
        self.ad = ad
        self.can = can

    func vur(miktar: float):  # vur = hit, miktar = amount
        self.can = max(self.can - miktar, 0.0)

class Boss(Canli):
    var faz: int = 1          # faz = phase

    func vur(miktar: float):
        super.vur(miktar * 0.5)
        if self.can < 50.0:
            self.faz = 2
```

- **Single inheritance:** Class schemas are flattened at compile time (*flattened slot layout*). The field indices of the parent class are preserved in the subclass; this way the `self.can` access is a fixed `O(1)` slot index regardless of inheritance depth.
- Dynamic field addition (`obj.rastgele_alan = 5`) is **disabled** by default (it catches typos and keeps the memory layout fixed). For dynamic keys, a `Dict` is used. (`rastgele_alan` = random field)
- **Dispatch and defaults:** Constructors allocate via `buke.new_obj`, run field initializers once base-first in declaration order (with fresh mutable defaults per instance; typed primitives, vectors and structs default to zero; `str`/`List`/`Dict` default to empty; class and `Callable` fields start `null` and trap when dereferenced or called while `null`), then run the `init` chain (`super.init(...)` must be the first statement when the parent defines `init`). Virtual calls dispatch through the method slot (direct call when the exact class is proven), and `super.method(...)` always calls the lexical parent implementation directly without redispatching.
- **Bound methods, callables and `Any` receivers:** Reading `obj.method` produces a bound method retaining a strong handle to `obj`. Capture-free top-level function names can be used as `Callable` values. Dynamic calls use uniform `(i64 context, i64 argv) -> i64` `$dyn` trampolines with a fresh argument `List` (defaults filled by the trampoline; keyword arguments rejected on dynamic calls). On `Any` receivers, `x.method(args)` resolves between user methods / callable fields (`resolve_attr_call`) and built-in `List`/`Dict`/`str` methods at runtime, and `x.field = v` mutates instances in place (`set_attr`, legal even on an `Any` temporary) while value types use `with_attr` writeback (trapping on temporaries).
- **Type tests and narrowing:** `is` / `is not` supports `null`, built-in scalars, `str`, `bytes`, `Entity`, `Vec2`/`Vec3`/`Vec4`, named structs, `List`, `Dict`, `Callable` and class ancestry (parameterized `List[T]`/`Dict[K, V]` tests are rejected). Bare local names are narrowed inside `if x is T:` branches (and single-test `if x is not T: ... else:` branches) and invalidated on assignment or mutation inside nested blocks/loops; globals, session entries and attributes are not narrowed.
- **`@script` compatibility and REPL identity:** `@script` classes share the class descriptor, slot and dispatch pipeline while keeping `HeapObj::ScriptInstance` (`List`-compatible on `self`), legacy defaults/field order, the `(i64 entity, f32 dt, i64 state) -> i64` export ABI (`ready` only on creation, never `update`), and now allow vector, struct, class and `Callable` fields. In the REPL, classes and dynamic targets are append-only: redefinition allocates new IDs, existing instances/bound methods/function references keep old code and layout, `old is Player` becomes `false` after redefining `Player`, session calls stay late-bound, and `@script` is rejected.

### 2.4. ECS, Mod and Engine Integration (End-to-End Example)

```python
from engine import world, events, input, time, log, Transform
import ui

# 1) Mod component: the compiler automatically generates a [[meta.component]] entry in the manifest
@component
class HizBileseni:           # HizBileseni = speed component
    vx: f32 = 0.0
    vy: f32 = 0.0

# 2) Mod event: automatically registered in .efvm Section 13 (structs/events) and Section 14
@event
class AltinToplandi:         # AltinToplandi = gold collected
    miktar: i32
    x: f32
    y: f32

# 3) Function exposed to other mods (.efvm Section 13 `provide`, copy ABI)
@provide
func toplam_skor() -> i64:   # toplam_skor = total score
    """Returns the total score."""
    return skor

var skor: int = 0            # skor = score

# Runs once when the mod is loaded (the `init` export)
func init():
    log.info("Oyun basladi!")    # "The game has started!"

# Runs once every frame (the `frame(dt)` export)
func frame(dt: float):
    for ev in events.read(AltinToplandi):
        skor += ev.miktar

# 4) Behavior attached to an entity (`engine.script.attach` + `Script.state` bridge)
@script
class Oyuncu:                        # Oyuncu = player
    var atilma_suresi: float = 0.0   # atilma_suresi = dash time

    func ready(entity: Entity):
        log.info(f"Oyuncu hazir: {entity}")    # "Player ready: {entity}"

    func update(entity: Entity, dt: float):
        if self.atilma_suresi > 0.0:
            self.atilma_suresi -= dt

        var tr := world.get(entity, Transform)
        if tr == null:
            return

        var hiz := 180.0
        if input.key_down("LShift") and self.atilma_suresi <= 0.0:
            hiz = 420.0
            self.atilma_suresi = 0.8

        if input.key_down("D"):
            tr.position.x += hiz * dt
        if input.key_down("A"):
            tr.position.x -= hiz * dt

        world.set(entity, tr)
```

---

## 3. Value Representation (Value Semantics and NaN-Boxing)

### 3.1. Two-Layer Representation

| Context | `efevm` Equivalent | Description |
|---|---|---|
| Static `int` | `ValType::I64` | Full 64-bit signed integer, zero tagging |
| Static `float` | `ValType::F64` (or `F32` in a component field) | IEEE-754 floating-point number, zero tagging |
| Static `bool` | `ValType::I32` | `0` or `1` |
| Static `Entity` | `ValType::I64` | Full 64-bit `hecs::Entity::to_bits()` |
| Static `Vec2`/`Vec3` | 2 or 3 `ValType::F32` registers | No stack allocation for local variables (*SROA*) |
| Dynamic `Any` (or `str`/`List`/`Dict`/`class`) | `ValType::I64` (64-bit NaN-Box) | Carried in a single register with the bit layout below |

> **Register Limit Note:** `efevm-jit` has a limit `MAX_JIT_REGISTERS = 4096` (`crates/efevm-jit/src/compile.rs`). For scalability, the Büke MIR register allocator reuses temporary registers whose lifetime has ended and keeps the per-function register count well below this limit.

### 3.2. 64-Bit NaN-Boxing Bit Layout (`Any`)

In the IEEE-754 `f64` format, values whose top 13 bits are `1` form the *Quiet NaN* space. Büke pins all real `f64` NaN results to a single positive canonical QNaN value (`0x7FF8_0000_0000_0000`); it uses the negative-signed QNaN space (`0xFFF8_...` – `0xFFFF_...`) for tagged values:

```text
63          51 50   48 47                                             0
┌─────────────┬───────┬────────────────────────────────────────────────┐
│ 1 1111111111│1 TTT  │               48-bit Payload                   │
└─────────────┴───────┴────────────────────────────────────────────────┘
  Negative QNaN   Tag
   (12 bits)    (4 bits, top bit=1)
```

| Top 16 Bits (`u16`) | Tag (`TTT`) | Meaning | 48-Bit Payload |
|---|---|---|---|
| `< 0xFFF8` | — | **Unboxed `f64`** | Direct IEEE-754 `f64` bits (including the canonical NaN `0x7FF8_0000_0000_0000`) |
| `0xFFF8` | `0` | **`null`** | `0` |
| `0xFFF9` | `1` | **`bool`** | `0` (`false`) or `1` (`true`) |
| `0xFFFA` | `2` | **Small `int` (`i48`)** | 48-bit signed integer (`±140.7 trillion`); no host call for game counters and indices |
| `0xFFFB` | `3` | **Symbol (`SymId`)** | 32-bit field/method id interned at compile time |
| `0xFFFC` | `4` | **Callable (`FuncRef`)** | 32-bit `.efvm` `table` index + 16-bit arity summary (functions without closures) |
| `0xFFFD` | `5` | **Reserved** | Reserved for future extension |
| `0xFFFE` | `6` | **Weak Handle (`Weak`)** | `20-bit slot_idx \| 28-bit generation` (not counted as a root in GC) |
| `0xFFFF` | `7` | **Strong Heap Handle (`Obj`)** | `20-bit slot_idx \| 28-bit generation` (a `BukeHeap` object) |

> **Why 20 + 28 bits:** Since the default `max_objects` is `262_144` (2¹⁸), a 20-bit slot index (≈1 M objects) is enough. A 16-bit generation wraps when a slot is reused 65 536 times, and an old handle would silently point to the new object; 28 bits make this practically impossible.
>
> **Warning:** Static `int` registers are untagged; the top 16 bits of negative `i64` values in the range `[-2^48, -1]` are also `0xFFFF`. For this reason registers are **never scanned conservatively**; the GC uses only the precise root maps produced by the compiler (Section 4.2).

### 3.3. Verified Corner Cases and Their Solutions

1. **`efevm-jit` NaN Payload and the `f64.neg` / `f64.copysign` Rule:**
   - In `efevm-jit` all VM registers are Cranelift `I64` variables; `mov`, `const.i64`, `select`, `global.get/set`, `i64.load/store` and `i64.reinterpret_f64` do not change all 64 bits.
   - However, on x86-64 hardware `0.0 / 0.0` or `sqrt(-1.0)` produces `0xFFF8_0000_0000_0000` (negative QNaN = the `null` tag!). Also, in `efevm-jit` `f64.neg` directly flips bit 63 (`compile.rs:1196`), so it turns the positive canonical NaN (`0x7FF8_...`) into the `0xFFF8_...` tag!
   - **Rule:** After **every** `f64` operation whose result will be boxed as `Any` (`add`, `sub`, `mul`, `div`, `sqrt`, **`neg`**, **`copysign`**, etc.), the compiler emits `f64.ne tmp, d, d` + `select res, tmp, 0x7FF8_0000_0000_0000, d_bits`. This way no float operation can leak into the `0xFFF8..0xFFFF` tag space.
2. **64-bit `hecs::Entity` and Large `i64` Integers:**
   - `hecs::Entity::to_bits()` uses a full 64 bits (32-bit generation + 32-bit index), so it does not fit in the 48-bit payload.
   - Statically typed `e: Entity` and `n: int` variables live in a raw `i64` register (lossless, zero cost).
   - When put into a dynamic `Any`, `Entity` values and `i64` values exceeding 48 bits are boxed in `BukeHeap` into lightweight `HeapObj::Entity(u64)` and `HeapObj::Int64(i64)` cells (a `0xFFFF` handle).

---

## 4. Host Memory Architecture (`BukeHeap`) and Garbage Collection

### 4.1. Isolated Heap Inside `ModuleSlot` and Its Lifecycle

Every `ModuleSlot` in `crates/core/src/engine/scripting/host.rs` (`host.rs:51`) gets its own `Option<BukeHeap>` and `Vec<WaitingFiber>` fields (*fields to be added*; they do not exist today):

```rust
pub struct BukeHeap {
    slots: Vec<Slot>,                 // Generational object table
    free_head: u32,                   // Free slot list (O(1) allocation)
    classes: Vec<ClassDesc>,          // The module's registered class schemas and vtables
    used_bytes: usize,                // Current memory usage (for quota checks)
    max_bytes: usize,                 // Upper bound from the grant (default: 16 MiB)
    max_objects: u32,                 // Object limit from the grant (default: 262_144)
    gc_threshold: usize,              // Threshold that triggers the next GC (yield)
}

enum HeapObj {
    Free { next: u32 },
    Int64(i64),
    Entity(u64),
    Str(Box<str>),
    Bytes(Vec<u8>),
    List(Vec<u64>),                   // Elements are NaN-boxed `Any` (u64)
    Dict(IndexMap<DictKey, u64>),     // Preserves insertion order (deterministic iteration!)
    Instance { class_id: u32, fields: Box<[u64]> },
    Closure { table_idx: u32, captures: Box<[u64]> },
    BoundMethod { recv: u64, table_idx: u32 },
}
```

> **Critical `ModuleSlot` Lifecycle Rule (compatible with `mods.rs`):**
> `ModuleSlot` entries in `Scripting::modules` are never removed from the vector (`ModuleId` is permanent).
> - **`unload_now` (`mods.rs:479`):** Besides `slot.instance = None`, it **must also run `slot.buke_heap = None` and `slot.waiting_fibers.clear()`**, freeing the memory immediately.
> - **In-place Hot-Reload (`reload_module`, `mods.rs:507`):** It keeps the same `ModuleSlot` and `system.rs:59-66` sets `Script.state = 0`. Therefore `reload_module` resets the old `buke_heap` and `waiting_fibers` fields **only after the new module has been compiled and linked successfully** (on a failed compile the old module and its heap keep running without interruption).

### 4.2. Memory Management: Yield-Triggered Precise Tracing GC

> **v1.2 change:** The "tag-protected RC + end-of-frame backup sweep" of v1.1 was removed. Reasons: (a) having the compiler emit `retain`/`release` on every copy, overwrite, early return and trap path is the most bug-prone part; (b) conservative scanning of registers can corrupt the `rc` counters (the warning in Section 3.2); (c) in general-purpose use (`efescript run`, the REPL) there is no "end of frame", and the GC must be able to run in the middle of execution too.

**Why reading registers at a host call is not enough (verified):**
- In the interpreter, registers live in `FiberStack::regs` (`efevm/src/backend.rs:37-46`), but `invoke_host` (`backend.rs:111-156`) does not give the stack to `Caller` (`efevm/src/imports.rs:24-31`); `func`/`pc`/`fp` are cached in local variables and are not saved before a host call (`interp.rs:174-196`, `412-424`).
- In `efevm-jit`, every VM register is a Cranelift SSA variable (`compile.rs:414`) and is written to memory only on cold suspend paths (`Fc::spill`, `compile.rs:636-655`, `825`, `965`). During a host call `rt.stack` is stale (`helpers.rs:119-142`). Fixing this requires spilling all registers on every call and maintaining a shadow frame: every call pays the cost even if the GC almost never runs.

**Design:**
1. The fast path has no extra cost: no `retain`/`release`, no extra register spills, no Cranelift changes.
2. When a `buke.*` allocation exceeds the soft GC threshold (`gc_threshold`), the host completes the allocation (leaving headroom under `max_bytes`), sets `pending_gc = true` and returns **`Ok(HostOk::Yield)`**. This is the existing suspend mechanism (`interp.rs:428-431`, `efevm-jit/src/compile.rs:816-849`, `efevm-jit/src/backend.rs:154-156`): the JIT writes all local frames to the `FiberStack`.
3. `ScriptHost::drive()` (`host.rs:522-549`) now owns `&mut Instance` and traces all roots **precisely**:
   - every frame `(func, pc, regs)` of the suspended fiber and of all `waiting_fibers` (*to be added*: read-only `Instance::fiber_frames(fiber)`),
   - module globals (`Instance::global`, `instance.rs:485`),
   - `Script.state` values in `frame.world` and in `ScriptHost::script_state` that have not been merged yet (`host.rs:186`),
   - in the REPL, the session environment `Dict` (a pinned root).
4. Which register holds an object is told by the compiler-generated **`(func, pc) → register bit map`**. This map is kept outside `.efvm`, next to `BukeHeap` (Rule 1 is preserved). Unmarked objects are swept, then the fiber is resumed in the same `drive()` loop.
5. If a single large allocation hits the hard `max_bytes` limit: the GC is tried first; if it still does not fit, `Err(Trap::Host("buke: heap limit exceeded"))`. (Optional: a small `HostOk::RetryAfterYield` that saves `pc` as `pc` instead of `pc + 1`.)
6. At the end of the frame (`Scripting::leave`, `mod.rs:586`), since there is no active frame, the same tracing can also be run cheaply (the `Script.state` objects of despawned entities are collected here).
7. Cyclic references are not a problem in a tracing GC; `Weak` handles are not counted as roots, and when their target is swept they read as `null` through the generation mismatch.

`Slot` is simplified accordingly:

```rust
struct Slot {
    generation: u32,                  // 28 bits are used (Section 3.2)
    mark: bool,
    kind: HeapObj,
}
```

> **Note:** The existing `Instance::fiber_registers(fiber)` (`instance.rs:443`) returns only the innermost frame (`s.regs[s.fp..]`); precise tracing needs `fiber_frames`, which also gives the frame boundaries.

---

## 5. Compilation and `efevm` Lowering Architecture

### 5.1. Compiler Pipeline (`crates/buke`)

```text
 .buke source files (`efa::asm::FileSource` / in-memory buffer) + .efapi indexes
        │
        ▼
  1. Lexer          Indentation generation (INDENT / DEDENT / NEWLINE), `#` comments, f-string splitting
        │
        ▼
  2. Parser         Error-recovering AST production (returns an AST even for incomplete code, for the LSP)
        │
        ▼
  3. Resolver       `import` graph, class inheritance flattening, `.efapi` function/component/event binding
        │
        ▼
  4. HIR & Types    Gradual type inference, `@component` / `@event` / `@provide` / `@script` expansion
        │
        ▼
  5. MIR            Register pool allocation, SROA (`Vec2`/`Vec3`), GC root bit maps (`(func, pc) → register`)
        │
        ▼
  6. Codegen        `efevm::ModuleBuilder` → `CompiledBuke { module: efevm::Module, components: Vec<Value> }`
                    (the `names.funcs`, `names.regs` and `lines` debug sections are filled in completely)
```

### 5.2. Getting Around the Host → VM Re-entrancy Ban: The Dual Entry Point Pattern

1. **Direct Call (`call f`):** If the target function or class method is known at compile time, it is called directly with its own typed signature.
2. **Universal Dynamic Trampoline (`call_indirect`):** For every dynamically callable function and method, a wrapper with a **single, fixed signature** is added to the `.efvm` `table` section:
   ```text
   DYN_SIG = (recv_or_env: i64, argc: i32, argv_off: i32) -> (result: i64)
   ```
   - Since all dynamic targets share the same canonical `FuncType` id, no `IndirectCallTypeMismatch` occurs.
   - The caller writes the arguments to the argument stack (`argv_off`) in VM linear memory with `i64.store` (0 host calls).
   - `buke.resolve_call(hedef, sym_id)` is called; the host returns only the pair `(table_idx: i32, bound_recv: i64)`. (`hedef` = target)
   - Inside the VM the caller runs `call_indirect DYN_SIG, table_idx`; the wrapper handles `argc` and default arguments and calls the real function.
   - **Custom operators (`__add__`, `__eq__`, `__str__`):** Two numeric `Any` values are handled directly inside the VM; for objects `buke.binop(op, a, b) -> (status_or_table_idx: i32, val_or_recv: i64)` is called (if `status == 0` the built-in `str`/`List` result is ready; if `status >= 0` the VM does `call_indirect` with the returned `table_idx`).

### 5.3. Decorator Verifier (`verify.rs`) and Packager Rules

- **`@component` → `manifest.meta["component"]` Merge:**
  - No new `.efvm` section is invented. The `crates/buke` compiler produces, in `CompiledBuke::components`, records that conform directly to the `efemod::components` JSON schema (`name`, `doc`, `tracked`, `fields`).
  - During packaging (`efescript::pack_dir`, `efa::mod_folder`) and runtime folder loading (`packages.rs::build_folder`), these records are added to the `prep.manifest.meta["component"]` array (a compile error is raised if a name collides with a hand-written component in `mod.toml`) and `prep.manifest.validate()` is run. This way `ModPolicy::grant` (`packages.rs:101`) and `efemod::components::api_fragment` (`efemod/src/components.rs:176`) see `@component` classes with no changes at all.
- **`@provide` and `@event` → Section 13 (`verify_interface`) Compatibility:**
  - **Copy ABI Types Only:** A module's `BukeHeap` handle (`0xFFFF_...`) is invalid in another module, and there is no `Any` in `efevm::ApiType`. Therefore the parameters and return types of `@provide` functions accept only copy-ABI types (`int`, `i32`, `i64`, `u32`, `float`, `f32`, `f64`, `bool`, `Entity`, `str`, `bytes`, `Vec2`/`Vec3`/`Vec4` via `BukeVec2`/`BukeVec3`/`BukeVec4`, and registered named structs); `List`/`Dict`/`Any`/arbitrary `class` and `mod:<id>/Name` components are rejected at compile time.
  - For `@provide` functions with `str`, `bytes`, vector or struct parameters/results, the compiler generates a `$provide` wrapper conforming to Section 13 (importing arguments from `0x4500..=0x54FF`, copying mutable `bytes` back on normal return only, keeping struct scratch untouched so language-level struct parameters remain value-copied, and writing non-scalar results to the trailing `__buke_out_str`/`__buke_out_bytes`/`__buke_out_struct` buffer).
  - Since `verify_interface` rules 2 and 9 reject empty `doc` strings, the compiler generates an automatic summary docstring for `@provide` and `@event` declarations that have no docstring.
  - Using `await` inside `@provide` functions is forbidden at compile time (`provides.rs` waits for a synchronous result).
  - Using `@provide` in game scripts (`LoadInput::Buke`, non-mod) is rejected with a clear message by the compiler/loader (`ScriptError::NotAMod`).

### 5.4. `.efvm` Linear Memory Layout (`engine.*` Bridge)

> **v1.2:** The 64 KiB default is enough for mods; for general-purpose code and the REPL the memory size must be adjustable (`memory.min_pages` grows when needed). Data larger than the 8 KiB string bridge (e.g. reading a large file as `bytes`) is transferred in chunks.

Since the existing engine functions (`engine.world.get/set`, `engine.events.send/read`, `engine.log.info`, `ui.set_text`) expect `(ptr, len)` or `&Struct`, every Büke module declares **1 page (64 KiB)** of linear memory:

```text
0x0000 .. 0x00FF   Reserved (null-pointer guard region)
0x0100 .. 0x04FF   1 KiB Marshal & Component Scratch (component and event struct copy buffer)
0x0500 .. 0x24FF   8 KiB Dynamic Call Argument Stack (`argv` stack, tracked with `global g_arg_sp`)
0x2500 .. 0x44FF   8 KiB Dynamic String / Bytes Bridge Buffer (temporary transfer with `buke.str_export`)
0x4500 .. 0x54FF   4 KiB Section 13 `provide` Scratch Region (8-byte aligned, `offset = 17664`)
0x5500 ..          Constant data segment (immutable string literals: `log.info("merhaba")` is zero-copy!)   # merhaba = hello
```

### 5.5. `@script` and Coroutine (`await`) Integration

- **`@script` Entity Binding:** For `@script class Oyuncu` the compiler generates the export function `Oyuncu$entry(entity: entity, dt: f32, state: i64) -> i64` (if `state == 0` it creates the `Oyuncu` instance and calls `ready`; in later frames `state` is directly the `self` handle). `update` runs synchronously every frame (it cannot contain `await`; for a background flow it can start `spawn_task`).
- **Coroutine (`await`) and `TaskState`:**
  - Cooperative tasks are backed by `efevm::FiberId` values managed by `buke_rt::TaskState` and driven through `buke_rt::resume_buke`. A `buke.sleep(s)` / `buke.next_frame()` call records `Suspend::Wait(Wake)` and returns `Ok(HostOk::Yield)`; `DriveOutcome::Waiting` retains the fiber in `TaskState::waiters`, while `Done`, `Exit`, `Trap`, `OutOfBudget` and `TaskLimit` remove it immediately.
  - Every frame, `ScriptHost::run_module_tasks` cancels invalid script-owned tasks, prepares the rooted ready batch (keeping unresumed fibers and queued spawns inside `TaskState` so GC traces every root), and resumes tasks in creation-sequence order under the module's shared frame budget.

### 5.5.1. Cooperative Tasks (`await` and `spawn_task`)

Supported operations are recognized as compiler intrinsics:

```python
from std import time  # or `from engine import time` in engine scripts

func flash():
    print("on")
    await time.sleep(0.25)
    print("off")
    await next_frame()
    await time.next_frame()

func main() -> int:
    spawn_task(flash)
    return 0
```

- `await` is a statement (it produces no value). `time.sleep` uses the imported `engine.time` or `std.time` namespace, rejects negative/non-finite/unrepresentable durations at run time, and treats `0.0` as waking on the next scheduling tick.
- `spawn_task(callable, ...args)` queues a request containing the callable (function, closure or bound method) and boxed argument `List` and returns `null`. Spawned tasks become eligible on the next tick.
- When a module uses `await` or `spawn_task`, the compiler emits a non-exported, synthetic `$task: (i64 callable, i64 argv) -> ()` dispatcher inside `LinkPlan` and records its index in `RuntimeMeta::task_dispatcher`. Modules that do not use tasks omit `$task` and task host imports.
- **Effect restrictions:** the compiler computes `may_suspend` and `may_spawn` to a fixed point over direct calls, virtual overrides, constructors, field initializers, generated entry points and prelude calls, reporting forbidden transitive calls with their call chain:

| Context | `await` | `spawn_task` |
|---|---|---|
| Task body and ordinary helpers | Yes | Yes |
| Standalone `main` | Yes | Yes |
| Engine `init`, `frame`, top-level init | No | Yes |
| `@script.ready`, `@script.update` | No | Yes |
| `@provide` and its call tree | No | No |
| Field initializers and constructors | No | No |
| Prelude callbacks (`map`, `filter`, `sorted`, `list.sort`) | No | No |
| REPL | No | No |

- **Dynamic enforcement:** unknown dynamic targets are checked at run time through the invocation permission mask. When tasks are used, constructors, `@provide` wrappers and prelude dynamic calls bracket execution with `buke.perm_push(0)` / `buke.perm_pop()`; entry wrappers (`$init`, `$frame`, `@script`) restrict to `SPAWN`. The permission stack can only narrow permissions (never escalate) and is cleared whenever a context is restored, including after traps.
- **Local narrowing across `await`:** narrowing from `if x is T:` survives `await` for uncaptured/unmutated local variables; globals, attributes and closure-mutated captured variables are excluded because another task may change them while suspended.
- **Standalone scheduler:** `efescript run` treats `main` as a task (`$main` may `await`), uses a monotonic clock (sleeping the thread until the earliest deadline without busy looping), paces frame waiters alongside active timers at 60 Hz, runs all remaining tasks before exiting with `main`'s code, shares one instruction budget across all tasks, and cancels all remaining tasks immediately on `std.exit(code)`, trap or budget exhaustion.
- **Default limits:** 64 live/queued tasks per module, 32 starts/resumes per tick, 16,384 registers and 256 call frames per task, and 1,048,576 retained task register slots per module. See `examples/coin_dash_buke/scripts/tasks_demo.buke`.

### 5.6. REPL Developer Console (`ReplSession`)

Every console input is one line of mostly untyped code (`world.get(e, Transform)`, `for e in world.query(Dusman): print(e)`). For this reason `Any`, `print`/`repr` and access to components by name (the type registry, ROADMAP 3.4) belong to the first milestone. (`Dusman` = enemy)

**Why `reload_module` cannot be used (verified):** `reload_module` (`mods.rs:507-626`) links a new `Instance` (`mods.rs:517`; `Instance::new` resets globals and linear memory, `instance.rs:95-137`), re-JITs the whole module (`mods.rs:619`), drops the old instance (all waiting fibers are lost) and runs `init` again with `pending_init = true` (`mods.rs:624`). In addition, recompiling the whole session from scratch on every input takes `O(N²)` in total, and if the `FuncRef`/`Closure`/`BoundMethod` table indices and `class_id`s in the heap shift, **the wrong function is silently called**: because all dynamic calls share the same `DYN_SIG`, the `call_indirect` type check (`interp.rs:393-397`, `compile.rs:932-935`) cannot catch the shift.

**Why a single module:** If inputs are split into separate modules, every callback cycle such as `snippet2 -> snippet1 -> snippet2` runs into the host re-entry ban (`slot.instance = None` while `run_inner` runs, `host.rs:447-454`; `RunError::Busy`, `mod.rs:613-635`).

**Design:**
1. **A separate `ReplSession`:** `reload_module` and `ScriptCache` are skipped (so that one-off module bytes do not fill the 64 MiB `MEMORY_CAP`, `cache.rs:17`). The session has its own `BukeHeap`, a session environment `Dict` that is a pinned GC root (the equivalent of `globals()` in Python) and a persistent `ModuleData` builder.
2. **Compile only the new input and append it at the end:** Every input is compiled against the session symbol table; new `efevm::Function`s, `table` entries and `class_id`s are **only appended at the end**, and existing indices are never renumbered. Old `FuncRef`, `Closure`, `BoundMethod` and `Instance` objects in the heap stay valid forever.
3. **Late binding:** If `func foo` or `class Bar` is redefined, a new `table_idx` / `class_id` is allocated and `"foo"` / `"Bar"` in the session `Dict` is updated. Top-level calls are resolved through the `Dict`; closures and instances created earlier keep their old code/layouts.
4. **Interpreter backend:** The session runs with `jit = false` (so as not to recompile all functions with Cranelift on every input); the JIT only if explicitly requested (`OptLevel::None`).
5. Every input runs only the newly exported `$repl_eval_k()` function; `init` is never run again. If static data exceeds the page, `memory.min_pages` is grown (or REPL string literals are interned directly in `BukeHeap`).
6. `await` is forbidden at the REPL top level (or `waiting_fibers` is explicitly cancelled before switching the module): a `FiberStack` holds raw `(func, pc)` indices and cannot be moved to the new instance.
7. **Trusted context:** The console runs in a trusted slot: all namespaces, file reading, inspecting every entity. Mods stay in the sandbox (the same as the trusted/mod split in the audio and video script layers). The console can be turned off in release builds.
8. **Errors:** Error messages that show the line and the cursor; a trap does not kill the session, and the heap and variables stay usable.
9. Location of the console: the debug menu (F5), the open "REPL pane" item in ROADMAP 6.4.

### 5.7. Standard Library and Prelude

Because of the re-entry ban, built-in functions that call back into script code (`list.sort(key = ...)`, `sorted`, `map`, `filter`, a user-defined `__eq__`/`__hash__` on `Dict` keys) **cannot** be host functions. These are linked as a **prelude** (`crates/buke/src/prelude.buke`) written in Büke and compiled to bytecode:

- `map(f, items: List) -> List` — returns a new list with `f(x)` for each element.
- `filter(f, items: List) -> List` — returns a new list with elements where `f(x)` is truthy.
- `sorted(items: List, key = null) -> List` — returns a new sorted list using a stable bottom-up merge sort.
- `items.sort(key = null)` — sorts `items` in place with the same stable bottom-up merge sort; returns `null`.

Both `sorted` and `items.sort` evaluate `key` once per element and leave `items` unchanged if `key` or comparison traps (aside from explicit side effects performed inside `key`). In compiled files, only reachable prelude helpers are linked (modules that do not use the prelude produce identical encoded bytes, with no `<prelude>` file entry). In the REPL, the prelude is installed once on the first input; user definitions may shadow `map`, `filter` or `sorted` without breaking previously saved bindings. Prelude functions are marked `synthetic: true` in debug metadata; backtraces point from `<prelude>` back into the caller.

```python
var kareler := map(fn(x: int) -> int: x * x, [1, 2, 3, 4])      # [1, 4, 9, 16]
var ciftler := filter(fn(x: int) -> bool: x % 2 == 0, kareler)   # [4, 16]
var azalan := sorted(kareler, key = fn(x: int) -> int: -x)       # [16, 9, 4, 1]
ciftler.sort(key = fn(x: int) -> int: -x)                        # ciftler == [16, 4]
```

For general-purpose use, `std.*` (file, time, math, string methods) is offered as a trusted namespace in the standalone runner (`efescript run`).

---

## 6. `buke.*` Host Runtime API, Permissions and Budget Accounting

The engine registers the `buke` (v1, owner `engine`) namespace in `HostRegistry<ScriptHost>`.

> **Automatic Permission Exemption (`mods.rs` & `packages.rs`):**
> The existing `link()` (`mods.rs:125`, check around line 134) and `negotiate()` (`packages.rs:397`) functions reject every namespace outside `grant.namespaces ∩ manifest.permissions.namespaces`. So that `.buke` mods do not have to request the `"buke"` permission in `mod.toml` every time, the `"buke"` namespace is built-in exempt in these two checks (like the module's own namespace). `buke.*` provides no external I/O or world access; it only manages the module's own isolated `BukeHeap` memory.

| Group | Functions | Description |
|---|---|---|
| **GC** | `gc_collect()` (optional, trusted script/REPL only) | Requests a manual full collection; normally the GC runs by itself with `HostOk::Yield` at the allocation threshold (Section 4.2) |
| **Box Conversion** | `box_i64(v) -> i64`, `unbox_i64(a) -> i64`, `box_entity(e) -> i64`, `unbox_entity(a) -> entity`, `type_of(a) -> i32` | Boxing of `i64` beyond 48 bits and of 64-bit `Entity`; `is` / `typeof` check |
| **Class & Object** | `register_class(id, parent, nslots, meta_bytes)`, `new_obj(class_id) -> i64`, `get_slot(obj, slot) -> i64`, `set_slot(obj, slot, val)`, `get_attr(obj, sym) -> i64`, `set_attr(obj, sym, val)`, `is_instance(obj, class_id) -> bool` | `O(1)` slot access and inheritance check |
| **Call & Operator** | `resolve_call(target, sym) -> (i32, i64)`, `new_closure(table_idx, ncap, argv_off) -> i64`, `closure_get(env, idx) -> i64`, `binop(op, a, b) -> (i32, i64)`, `unop(op, a) -> (i32, i64)` | Re-entrancy-compatible dynamic call, closure and operator helpers |
| **String (`str`)** | `str_lit(bytes) -> i64`, `str_concat(a, b) -> i64`, `str_format(val, spec) -> i64`, `str_len(s) -> i64`, `str_slice(s, start, end) -> i64`, `str_export(s, dst_bytes) -> i64` | UTF-8-safe string operations, f-string formatting and the `engine.*` memory bridge |
| **List (`List`)** | `list_new(cap) -> i64`, `list_len(l) -> i64`, `list_get(l, idx) -> i64`, `list_set(l, idx, val)`, `list_push(l, val)`, `list_pop(l) -> i64`, `list_remove(l, idx) -> i64` | Dynamic array with negative index support (`l[-1]`) |
| **Dictionary (`Dict`)** | `dict_new(cap) -> i64`, `dict_len(d) -> i64`, `dict_get(d, k, default) -> i64`, `dict_set(d, k, v)`, `dict_has(d, k) -> bool`, `dict_remove(d, k) -> bool`, `dict_iter_at(d, pos) -> (i32, i64, i64)` | Deterministically ordered dictionary and allocation-free indexed iteration |
| **Coroutine** | `sleep(seconds: f32)`, `next_frame()` | Moves the active fiber into the `ModuleSlot::waiting_fibers` list with `HostOk::Yield` |

### Security, Budget and DoS Protection

1. **Memory Quotas (`Grant` Extension — `packages.rs`):**
   - `max_heap_bytes` (default: `16 MiB`)
   - `max_objects` (default: `262_144` live objects)
   - `max_string_bytes` (upper bound of a single string: `1 MiB`)
   - `max_collection_len` (upper bound of elements in a single `List`/`Dict`: `65_536`)
   - When a limit is exceeded no panic occurs; `Err(Trap::Host("buke: heap limit exceeded"))` is returned.
2. **Proportional CPU Budget Accounting (`Caller::charge`):**
   - In the existing `efevm`, `ModuleSlot::remaining` is updated only after `drive()` finishes; the active budget counter is the local `budget: i64` in the interpreter and `JitCtx::budget` in the JIT.
   - So that `O(n)`-cost host calls such as `str_concat`, `str_fmt` and `list_remove` can immediately deduct from the active fiber's budget, a small `charge(&mut self, units: u64)` counter is *added* to the `efevm::Caller<'a, H>` struct (`efevm/src/imports.rs:24`) (it does not exist today); `invoke_host` (`efevm/src/backend.rs:130`) and `h_host_call` (`efevm-jit/src/helpers.rs`, in the same way as the existing `h_copy`/`h_fill` `helpers::charge` mechanism) deduct this extra cost directly from the active budget. This way, huge string/list operations are stopped with the standard `Exit::OutOfBudget` when the budget runs out.
3. **Generation Validation:**
   - Every slot in `BukeHeap` holds a 16-bit `generation`; if a deleted handle is used again, the `slot.generation != handle_gen` check returns `Err(Trap::Host("buke: stale object handle"))`.

---

### Compiler limits

Source files are untrusted, so the compiler reports a diagnostic instead of recursing or allocating without bound: blocks, brackets, prefix operators, `**` and type arguments nest at most 96 deep; a long chain (`a + b + ...`, `a.b.c`, `f()()`, `x[0][0]`) is at most 200 high (split it into several statements); the folded string constants of one program take at most 8 MiB.

## 7. Crate Layout and Implementation Roadmap

| Crate / File | Role |
|---|---|
| **`crates/buke` (new, `no-fs`, `wasm32`-compatible)** | The `.buke` lexer, error-recovering parser, type resolver, MIR and the `efevm::ModuleBuilder` code generator (`CompiledBuke`). Takes no heavy dependencies besides `efevm`. |
| **`crates/efevm` (small, out-of-format additions)** | `Instance::fiber_frames(fiber)` (all frames: `func`, `pc`, register slice; for precise GC), `Caller::charge(u64)` (extra budget cost of a host call), and behavior that lets `drive()` keep the fiber on `Yield` for coroutines. |
| **`crates/core/src/engine/scripting/buke_rt.rs`** | `BukeHeap`, NaN-box helpers and the panic-free `buke.*` host functions; support for `LoadInput::Buke` and `ScriptCache::compile_buke` through the `buke` feature (on by default) on `efeengine-core`. |
| **`crates/efa/src/mod_folder.rs`** | Detection of `mod.toml` `[build] entry = "src/main.buke"` and merging the `CompiledBuke::components` records into `manifest.meta["component"]`. |
| **`crates/efescript`** | Cleaning up the old 3 empty `src/compiler/` skeleton files; integration of `pack`, `build`, `run`, `debugger` (the `buke_inspect` command) and `lsp` (`.efa` / `.buke` routing inside `Doc`). |

### Phased Implementation Plan (B0 – B6, v1.2: REPL first)

> **Status (2026-11-25):** B0 and B1 are implemented. B0: `fiber_frames`, `Caller::charge`, `BukeHeap`, the `buke.*` namespace and the yield-triggered precise GC (`crates/core/src/engine/scripting/buke_rt.rs`, `buke_api.rs`). B1: `crates/buke` (lexer, parser, gradual checker, codegen, REPL compiler), `ReplSession` and `Engine::load_buke` (`repl.rs`), and the Console tab in the debug menu. Differences from this document in B1: every function uses a uniform `Any` ABI at the VM level; `Vec2` is a typed local only (no printing or storing); the REPL fixes its imports (whole API index) at the first input; `Script.state` roots are not traced yet (B2).
>
> **B2 (complete, 2026-12-04):** what `@provide` accepts today, where it differs from Section 5:
> parameters are `int`/`i32`/`i64`/`u32`/`float`/`f32`/`f64`/`bool`/`Entity`/`str`; the result is one of those except `str`, or nothing (efevm allows scalar results only). B3.4 below adds `str`, `bytes`, vectors and structs. `u32` crosses as `i32`; an `i32`/`u32` result that does not fit traps. `str` arguments share the 1 KiB scratch at `0x0100` (not the `0x4500` region of Section 5.4). A docstring (also `"""..."""`, which may span lines) becomes the provide's doc. Another mod's component is imported with `from <mod id> import Name`.
>
> **B3.4 bytes and cross-module copy ABI (implemented, 2026-12-26):**
> - **`bytes` (`Type::Bytes`):** `bytes(n)` allocates a zero-filled buffer, `bytes(str)` encodes UTF-8; supports `len`, `b.len()`, `is_empty()`, indexing (including negative indices), iteration (yields `int`), indexed writes checked to `0..=255`, content equality, `repr` (`b'...'`), strict UTF-8 decoding via `str(bytes)` (and `f"{b}"`, while `f"{b!r}"` uses `repr`). Backed by append-only `buke.{bytes_new,bytes_from_str,bytes_import,bytes_export,bytes_update}` with `max_string_bytes` quotas, byte-work charging and no partial writes on failure.
> - **`@provide` copy ABI:** parameters and results now support scalars (`int`/`i32`/`i64`/`u32`/`float`/`f32`/`f64`/`bool`/`Entity`), `str`, `bytes`, registered named structs (external structs keep their registered owner; own `@event` structs use empty owner; `Interface.structs` is deduplicated; `mod:<id>/Name` components are rejected), and vectors (`Vec2`/`Vec3`/`Vec4` carried via canonical `f64` wire structs `BukeVec2`/`BukeVec3`/`BukeVec4`, with collision validation and reuse of equivalent descriptors).
> - **Result encoding and scratch:** section 13 still requires scalar results, so non-scalar results lower to a reserved trailing output parameter (`__buke_out_str: bytes -> i64`, `__buke_out_bytes: bytes -> i64`, `__buke_out_struct: &Name`). Büke callers reconstruct the logical signature only when the entire shape matches; `.efa` and other languages call the ordinary buffer-based API. Provider scratch moved to `0x4500..=0x54FF` (4096 bytes, 8-byte aligned). Outgoing arguments are all evaluated before marshalling into disjoint 8-byte-aligned ranges of the 8 KiB bridge (`0x2500..=0x44FF`); variable-size result buffers are zero-initialized and capped at `min(2048, remaining_bridge, remaining_provider_scratch)`. Overflow, negative/inconsistent lengths and invalid UTF-8 trap; nothing is copied back when a provider traps.
>
> **F-strings (implemented, 2026-12-25):** `f"..."`, `f'...'`, `f"""..."""` and `f'''...'''` work in file modules, `@script` classes and the REPL. Same escapes as plain strings plus `{{`/`}}`. `{expr}` converts like `str(expr)` (structs/vectors via their repr path); `{expr!r}` uses `repr`. Strict compile-time-checked format specs: `[[fill]align][0][width][.precision][type]` with `align` in `<`/`>`/`^`, `type` in `f`/`d`/`x`, and `width`/`precision <= 1000`. Specs go through `buke.str_format(value, spec)` (`crates/buke/src/fmt_spec.rs`, `crates/core/src/engine/scripting/buke_fmt.rs`), which re-validates untrusted specs, enforces `max_string_bytes` and charges budget. Nested f-strings alternate quotes up to the nesting limit (96); long f-strings join with a balanced `str_concat` tree so they do not trip the 200 height limit.
>
> **B4 standalone runner (implemented, 2026-12-26):** `efescript run program.buke [--budget N] [--memory-pages N] [--heap-bytes N] [--fs-root DIR] [--allow-stdin] [--api FILE]...` compiles through `buke::compile_standalone` (exporting `$main: () -> i32`, running top-level statements + `init()` once then optional `main()`; rejecting `frame`, `@script`, mod decorators, required `main` parameters and non-`int`/`Any` declared `main` returns; trapping on non-`int`/`null` or out-of-`i32`-range dynamic returns), installs validated `RuntimeMeta`, and runs through `buke_rt::drive_gc`. Capabilities are denied by default (`std.read_line` sees EOF without `--allow-stdin`; `std.fs` returns `-2` without `--fs-root` and uses race-resistant opens relative to a directory handle (`cap-std`) and 1 MiB/op, 16 MiB cumulative caps; direct source imports of `buke` / `buke.*` are rejected; `--api` inputs are declaration-only and unresolved engine imports fail linking). Standalone runs register `buke.*`, `std`, `std.time`, `std.fs` and `std.math` (pure scalar functions), sharing a 1 MiB output cap across Buke `print` and `std.*`. Defaults: 10,000,000 budget, 64 memory pages, 16 MiB heap, 262,144 live objects, 1 MiB string/bytes, 65,536 collection elements, call depth 512, 65,536 registers/fiber. Exit codes: `main`/`std.exit` code, 2 for compile/link/CLI errors, 3 for traps/budget exhaustion. `main` may `await` and spawn tasks (Section 5.5.1).
>
> **B5.2 source debugger (implemented, 2026-12-26):** `efescript debug program.buke [--budget N] [--memory-pages N] [--heap-bytes N] [--fs-root DIR] [--api FILE]...` runs `BukeDebugger` (`crates/efescript/src/debugger/{buke,buke_step,buke_cmd,inspect}.rs`) with commands on stdin (rejecting `--allow-stdin`; program `std.read_line` always sees EOF). Execution uses only `Instance::step_units` against the runner's remaining budget, matching `run`'s output, budget use and cooperative task scheduling order while preserving `perm_stack` across steps and pauses. GC yields are transparent, inspection pauses never collect, synthetic wrappers and prelude frames are hidden by default (`bt all` shows them), and caller frames display call-site lines and scopes. Commands: `break file:line`/`line`/`func` (rejecting non-executable lines and binding all executable functions on a line), `delete`, `continue` (executes current instruction before re-testing breakpoint), `step`, `next`, `finish`, `stepi`, `bt [all]`, `frame [N]`, `locals`, `print` (live locals, shadowed scopes, globals, cell/capture values, unavailable locals), `buke_inspect` (read-only over `buke_rt::inspect`, depth 4, children 64, 16 KiB cap, cycle detection), `tasks`, `task [N]` (selects suspended tasks for inspection without running them), `list`, `where`, `regs`, `mem`, `quit`, `help`. `.efa`/`.efvm` debugging is unchanged.
>
> **System-side decorators (compiler support A2, implemented, 2026-12-31):** `@server_system`, `@client_system` and `@hybrid_system` can tag free functions and `@script` classes (in either decorator order with `@script`). A decorated free function takes exactly one `float` or `Any` frame-delta parameter, returns no value (no return type annotation and no `return <value>`; bare `return` and nested functions returning values are allowed), shares `frame`'s suspension/spawn rules (`await` forbidden directly or transitively, `spawn_task` allowed, wrapped in `buke.perm_push(EXEC_PERM_SPAWN)` / `buke.perm_pop()` when tasks are used), and exports a `(f32) -> ()` wrapper under its own name (`$frame` debug name for `frame`, `<name>$frame` for other functions). A decorated `@script` class tags its `(i64, f32, i64) -> i64` entry export (applying to both `ready` and `update`). At most one side decorator is allowed per declaration, with no arguments; `@init` (`func init`), ordinary classes, `@component`, `@event`, `@provide`, methods, nested functions, non-function/class declarations, non-ASCII names, names over 128 bytes, more than 256 systems, standalone mode and the REPL are rejected. Decorated `frame` is allowed and appears in `CompiledBuke::systems`. Untagged `frame` and `@script` entries remain unrecorded and compile to identical bytes. Declarations are exported in source order in `CompiledBuke::systems: Vec<CompiledSystem>` using compiler-local `CompiledSystemKind` (`Frame`, `Entity`) and `CompiledSide` (`Server`, `Client`, `Hybrid`). `buke::analysis::Decl::side` and LSP completion/hover expose the decorator. Folder builds and `efescript pack` write them into `.efmod` format 2, and the engine runs each system by the role of the engine (`docs/MULTIPLAYER.md`).
>
> **B3.1 boxed values (implemented, 2026-12-25):** `Vec2`/`Vec3`/`Vec4`, API structs and `OptStruct` remain scalar-replaced in typed locals, and now box/unbox as immutable `HeapObj::Value` objects (via `buke.value_box`/`value_unpack` and the `0x0500..=0x24ff` raw lane transfer buffer) across `Any`, parameters, returns, module globals (one boxed rooted global), session variables, `List` items, `Dict` values (keys stay unhashable), `for` loops, equality (IEEE float equality), formatting (`print`, `str`, `repr`, `type_of`, f-strings), and REPL results (`gen_eval` returns the boxed value directly). Nested writes lower through `Place` (`codegen/place.rs`) with evaluate-once receivers/indices/RHS and leaf-outward `with_attr` writeback; `world.set`/`world.insert` and dynamic `events.send` validate through `value_marshal` / `value_layout` and keep using the permission-checked `engine.*` imports. `RuntimeMeta` carries deduplicated, deterministic (append-only in REPL) `symbols` and `layouts`.

- **B0 — `efevm` Hooks and `BukeHeap` (`crates/efevm`, `crates/core`):** Add `Instance::fiber_frames` + `Caller::charge`; 64-bit NaN-box helpers (20-bit slot / 28-bit generation), `BukeHeap` (generational slots, `str`/`List`/`Dict`, quota checks), yield-triggered precise GC (Section 4.2), the `"buke"` permission exemption, and unit + JIT panic-freedom tests of the `buke.*` host functions.
- **B1 — `crates/buke` Core Compiler + REPL (first milestone):** Indentation-aware error-recovering lexer/parser; `Any` + static types (including NaN canonicalization); `str`, `List`, `Dict`; functions; `if`/`while`/`for`/`match`; `print`/`repr`; `engine.*` calls; GC root maps; `ReplSession` (Section 5.6) and the console in the debug menu. No classes, closures, `@provide` or coroutines yet.
- **B2 — `@script` and Mods:** The `.efapi` binder, `@script` (the `Script.state` bridge), `@component`, `@event`, `@provide` (Section 13/14 copy ABI wrappers), `LoadInput::Buke`, `ScriptCache::compile_buke`, `efescript pack` and `examples/coin_dash_buke`.
- **B3 — Classes, Closures and Dynamic Calls:** `class` inheritance flattening, `O(1)` slot access, `DYN_SIG` trampolines, `f-string`, `closure` and the prelude (Section 5.7).
- **B4 — General-Purpose Runner:** `std.*` for `efescript run`, adjustable memory size, `watch_source` hot-reload.
- **B5 — Coroutine (`await`) and Debugger:** `ModuleSlot::waiting_fibers` + `drive()` keeping the fiber on `Yield` (`await time.sleep(...)`), line-based `efescript debug` via `names`/`lines`, and an object inspector.
- **B6 — LSP and Editor Integration:** `.buke` autocomplete / hover / instant diagnostics in `efescript lsp`, and creating and running `.buke` scripts directly from `efe-editor` / the in-game editor.

Büke replaces items E6.1–E6.4 (language design, lexer/parser, type checker, language server) in `crates/efescript/ROADMAP.md`.

---

## 8. Verification Notes (2026-11-25)

The code references in the document were checked against the repository.

**Correct:** `MAX_JIT_REGISTERS = 4096` (`efevm-jit/src/compile.rs:67`), `f64.neg` flips bit 63 (`compile.rs:1196-1199`), `fiber_registers` (`instance.rs:443`), `slot.instance = None` while `run_inner` runs, `unload_now` (`mods.rs:479`), `reload_module` (`mods.rs:507`), `system.rs:59-66` `Script.state = 0`, `build_folder` (`packages.rs:716`), `ModPolicy::grant` (`packages.rs:101`), the SPEC.md Section 7 re-entry ban, `verify_interface` rules 2 and 9, `provides.rs` synchronous result, `h_host_call` `extern "C"` (`helpers.rs:188`), `helpers::charge` (`helpers.rs:44`), `LoadInput`, `ScriptCache`, `ScriptError::NotAMod`, `run_phase`, `compute_lanes`, `resume_units`, `remove_fiber` and all the `engine.*` / `ui.*` functions in the examples.

**Corrected:** `drive()` is at `host.rs:522-549` and deletes the fiber on every exit; `link()` is `mods.rs:125`; `negotiate()` is `packages.rs:397`; `Caller` is at `efevm/src/imports.rs:24` (only `invoke_host` is in `backend.rs`); the `api_fragment` path is `efemod::components::api_fragment`; `ScriptHost::current` is a `pub(crate)` field (`host.rs:196`), not a method.

**Does not exist yet (to be added):** `crates/buke`, `buke_rt.rs`, `BukeHeap`, `ModuleSlot::buke_heap` / `waiting_fibers`, `Instance::fiber_frames`, `Caller::charge`, the `Grant` memory quotas (`max_heap_bytes`, `max_objects`, `max_string_bytes`, `max_collection_len`; `Grant` is at `packages.rs:60`), `LoadInput::Buke`, `ScriptCache::compile_buke`, `examples/coin_dash_buke` (all of these exist as of B2, except `waiting_fibers`).

## 9. Example: coin_dash (Script and Mod Paths)

This section shows how coin_dash looks in the v1.2 design, compared with the .efa examples (`examples/coin_dash_scripts`, `examples/coin_dash_mods`). The listings are design sketches (some use B3 features such as imports of the mod's own files or `Vec2` methods); the runnable B2 version is `examples/coin_dash_buke`.

### 9.1 Script path (game scripts, like coin_dash_scripts)

The game loads its own scripts and they are trusted: no `mod.toml`, no permission list, all namespaces are accessible. All the files together form ONE module; so they share a single heap and can freely pass List, Dict and class objects to each other. On the Rust side the game scripts load and bind `Player` to the player entity (`engine.script.attach`). Editing a `.buke` file triggers hot reload through `watch_source`.

```
examples/coin_dash_buke/
  src/lib.rs          engine.load("scripts/main.buke"), spawns entities, attaches scripts
  scripts/main.buke   rules: score, rounds
  scripts/player.buke
  scripts/coin.buke
  scripts/enemy.buke
```

```python
# scripts/player.buke
from engine import world, input, Transform, Sprite, Velocity
from game import texture, autoplay

const SPEED := 120.0

@script                       # attach to an entity: engine.script.attach(e, "Player")
class Player:
    var target := Vec2(0.0, 0.0)

    func ready(e: Entity):
        world.insert(e, Sprite(texture("player.png"), size = Vec2(16.0, 16.0), layer = 4))
        world.insert(e, Velocity())

    func update(e: Entity, dt: float):
        var dir := Vec2(0.0, 0.0)
        if input.key_down("D") or input.key_down("Right"): dir.x += 1.0
        if input.key_down("A") or input.key_down("Left"):  dir.x -= 1.0
        if input.key_down("W") or input.key_down("Up"):    dir.y += 1.0
        if input.key_down("S") or input.key_down("Down"):  dir.y -= 1.0
        if autoplay():
            dir = self.target - world.get(e, Transform).position
        var tr := world.get(e, Transform)
        tr.position += dir.normalized() * SPEED * dt
        world.set(e, tr)
```

```python
# scripts/main.buke
import player, coin                 # same module: shared heap, direct calls
from engine import log

var score := 0
var round := 1
var coins: List[Entity] = []

func init():
    log.info("coin dash started")
    coin.spawn_batch(coins, 5)

func frame(dt: float):
    for c in coins.copy():
        if coin.touches_player(c):
            coins.remove(c)
            score += 1
    if coins.is_empty():
        round += 1
        coin.spawn_batch(coins, 5 + round * 3)
```

### 9.2 Mod path (like coin_dash_mods)

Each mod is a separate, sandboxed module. `mod.toml` stays as it is today, with only a `[build] entry` line added; the game's policy decides which capabilities are granted. Mods talk only through `@provide` functions and `@event` types. The values passed between mods are only copy types (int, float, bool, Entity, str, bytes, structs such as Vec2), because one mod's heap handle is meaningless in another mod.

```toml
# mods/dash_core/mod.toml (only [build] is new)
[mod]
id = "dash_core"
version = "1.0.0"
[build]
entry = "src/main.buke"
[permissions]
namespaces = ["engine.world", "engine.input", "engine.log", "engine.time", "engine.events", "game"]
```

```python
# mods/dash_core/src/main.buke: owns the player, the score and the rounds
from engine import world, events, Transform
import player                        # player.buke in the same mod = same module

@event                               # other mods can read it
class RoundStarted:
    number: i32
    coins: i32

var score := 0
var round := 0
var needed := 0

@provide
func player_x() -> f32:
    """The x position of the player, in world units."""
    return world.get(player.entity, Transform).position.x

@provide
func player_y() -> f32:
    """The y position of the player, in world units."""
    return world.get(player.entity, Transform).position.y

@provide
func pickup(value: int):
    """A coin was collected; starts the next round when enough are in."""
    score += value
    if score >= needed:
        start_round(round + 1)

func start_round(r: int):
    round = r
    needed += 5 + r * 3
    events.send(RoundStarted(number = r, coins = 5 + r * 3))

func init():
    player.spawn()
    start_round(1)
```

```python
# mods/dash_coins/src/main.buke: a different author's mod
from engine import world, events, random, Transform, Sprite
from game import texture
from dash_core import player_x, player_y, pickup, RoundStarted   # needs [dependencies] dash_core = "^1"

var coins: List[Entity] = []          # lives in dash_coins' own heap

func frame(dt: float):
    for ev in events.read(RoundStarted):
        for i in 0..ev.coins:
            var e := world.spawn()
            world.insert(e, Transform(position = Vec2(random.f32() * 300.0, random.f32() * 200.0)))
            world.insert(e, Sprite(texture("coin_sheet.png"), size = Vec2(12.0, 12.0)))
            coins.push(e)
    var p := Vec2(player_x(), player_y())   # two calls into dash_core
    for c in coins.copy():
        if (world.get(c, Transform).position - p).length() < 10.0:
            world.despawn(c)
            coins.remove(c)
            pickup(1)
```

This B2 listing returns scalars only, so the position is two functions; since B3 a `@provide` can also return a struct or vector (`player_pos() -> Vec2`).

### 9.3 Differences

| Aspect | Script | Mod |
|---|---|---|
| Trust | Trusted, all namespaces, file reading | Sandboxed, only the granted namespaces, its own package assets, quotas |
| Files | All files form a single module | One module per mod; its own files share the same heap |
| Calls across parts | Direct call, any type (List, objects) | Only `@provide` with copy types |
| Events | Plain engine events | `@event` types that other mods read |
| Loading / reloading | `engine.load` / `watch_source` | Mod loader, `[dependencies]` version check, unload cleanup |
| Web | Embedded or fetched by the game | `mods/*.efmod` of the build, or imported by the player |

Three rules apply after the table:

1. **No callback during a call:** While dash_coins is inside `dash_core.pickup()`, dash_core cannot call back into dash_coins (this becomes `Busy`). So rounds are announced with an event that dash_coins reads on the next frame; the .efa version already does it this way.
2. **Heap objects cannot cross between mods:** `coins: List[Entity]` lives only inside dash_coins. If dash_core wanted the coin list, it would need a `@provide` that returns copy values, or a struct.
3. **Compared with today's .efa:** no hand-filling of buffers (`resb Transform.size`, `i32.store ... Sprite.layer`); `world.get` / `world.set` do the copying.
