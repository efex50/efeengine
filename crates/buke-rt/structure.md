# `crates/buke-rt` Structure

## 1. Identity & Dependencies

| Field | Value |
|---|---|
| Crate | `buke-rt` (library) |
| Path | `crates/buke-rt` |
| Depends on (workspace) | `buke` (`crates/buke`), `efevm` (`crates/efevm`) |
| Depends on (external) | None (dev-dependency on `wasm32`: `wasm-bindgen-test`) |
| Used by | `efeengine-core` (optional dependency under feature `buke`, re-exported through `engine::scripting::buke_rt`) |
| Targets | Native and `wasm32-unknown-unknown` |
| Safety / lints | `#![forbid(unsafe_code)]`; non-test code denies `clippy::unwrap_used`, `clippy::expect_used`, `clippy::panic`, `clippy::indexing_slicing` and warns on `clippy::pedantic` |

## 2. File Tree

```text
crates/buke-rt/
├── Cargo.toml
├── structure.md
├── src/
│   ├── lib.rs              Public re-exports (`buke::abi::*`, heap types, `ClassEntry`, `ClassTables`, `InspectTarget`, `inspect_*`, `InspectedValue`, `InspectedChild`, `MAX_INSPECT_*`, `BukeHost`, `drive_gc`, `gc_at_yield`, `gather_roots`, `gather_all_roots`, `TaskState`, `TaskLimits`, `TaskOwner`, `TaskOrigin`, `ORIGIN_SIDE_*`, `ExecPerm`, `ExecutionContext`, `Wake`, `Suspend`, `WaitingFiber`, `QueuedSpawn`, `ReadyItem`, `ActiveTask`, `DriveOutcome`, `compute_sleep_wake`, `resume_buke`, `register*`)
│   ├── host.rs             `BukeHost` trait (including optional `buke_tasks`, `buke_tasks_ref`, `buke_now`), generic registration/charge helpers (`call`, `reg`, `any`, `unit`, `boolean`), `NS`
│   ├── gc.rs               Mark-sweep collector (`collect`, `skip_collection`, `last_gc_cost` charging scanned roots, visited edges and slots, `weak_of`) tracing lists, dicts, instances, script instances, cells, closures and bound methods; `gather_roots`, `gather_all_roots` (all waiting/ready fibers, queued/staged/ready spawns, strong owner states, globals once), `gc_at_yield`
│   ├── task.rs             Cooperative task scheduler state (`TaskState`, `TaskLimits`, `ExecPerm`, `ExecutionContext`, `TaskOrigin`, `ORIGIN_SIDE_*`, `Wake`, `Suspend`, `WaitingFiber`, `QueuedSpawn`, `ReadyItem`, `ActiveTask`), permission stack (`push_perm`/`pop_perm`, depth-bounded, cleared on context restore), `reserve_sequence`, `has_non_time_work`, duration validation (`compute_sleep_wake`), rooted ready batch, owner and origin cancellation (`retain_owners_with_origin`, `finish_origin`; default untagged origins are not stored), stack-limit checks via `fiber_frames`
│   ├── drive.rs            resume loops above `gc`, `task` and `host`: `drive_gc` (GC yields only), `resume_buke` (GC, waits, exit; returns `DriveOutcome`)
│   ├── inspect.rs          Read-only bounded debugger inspector (`inspect_value`, `inspect_location`, `inspect_local`, `inspect_global`, `inspect_unavailable`): depth 4, 64 children, 16 KiB text, cycle detection, stale/dead-weak/unavailable reporting, strict declared-type decoding for raw/vector/struct/capture/global locations
│   ├── api/
│   │   ├── mod.rs          `NS`, `NS_VERSION`, `DEFAULT_OWNER`, `register`, `register_with_owner`
│   │   ├── scalar.rs       Scalar boxing/unboxing, `type_of`, `truthy`, `int_of`, `float_of`, `trap`, `gc_collect`
│   │   ├── text.rs         `str_lit`, `str_concat`, `str_format`, `str_len`, `str_slice`, `str_export`, `to_str`, `repr`, `print` (passes `buke_meta()` for boxed values and class names)
│   │   ├── collection.rs   `eq`, `binop`, `unop`, generic container helpers, `list_*`, `dict_*` (passes `buke_meta()` for boxed-value equality)
│   │   ├── value.rs        `value_box`, `value_unpack`, `value_layout`, `value_marshal`, `get_attr` (values, instances and bound methods), `with_attr`
│   │   ├── object.rs       `new_obj`, `get_slot`, `set_slot`, `set_attr`, `is_instance`, `is_type`, `resolve_method`, `bind_method`, `cell_*`, `closure_*`, `resolve_call`, `resolve_attr_call`
│   │   ├── bytes.rs        `bytes_new`, `bytes_from_str`, `bytes_import`, `bytes_export`, `bytes_update` (checked lengths, quotas, charges, no partial writes)
│   │   └── task.rs         `task_spawn`, `sleep`, `next_frame`, `perm_push`, `perm_pop` (permission checks and non-escalating mask stack, duration validation, strong-handle checks, deterministic limits, no clock/thread access)
│   ├── heap/
│   │   ├── mod.rs          `BukeHeap` (including `Arc::ptr_eq`-keyed `ClassTables` cache and `validate_task_args`), `BukeQuota`, `BukeStats`, `HeapObj` (`Value`, `Instance`, `ScriptInstance`, `Cell`, `Closure`, `BoundMethod`), `Slot`, `OUTPUT_CAP`, allocation, quotas, pins, output buffer, scalars
│   │   ├── bytes.rs        `bytes` allocation, UTF-8 encoding, import/export (no partial writes on overflow), atomic update, `0..=255` indexed writes
│   │   ├── value.rs        Boxed value storage, lane-buffer checks, layout lookup, `value_marshal`, IEEE equality, bounded formatting, `value_get_attr`/`value_with_attr`
│   │   ├── object.rs       # object, cell, closure, bound-method and dynamic call resolver operations (`impl BukeHeap`); re-exports `object/{tables,inspect}.rs`
│   │   ├── object/         # `tables.rs` (`ClassTables`/`ClassEntry` validation and lookup cache), `helpers.rs` (lookup, ancestry, arity, type labels), `inspect.rs` (`InspectTarget`, `inspect_any`, `class_name`, `field_name`, `target_method_name`, `inspect_children`)
│   │   ├── text.rs         Strings, bounded cycle-safe `repr`/`str` (strict UTF-8 decoding for `bytes`, class names, `<function>`, `<cell ...>`, List-compatible `ScriptInstance`), `print`, `str_format` (re-validates specs, respects `max_string_bytes`, charges work including error paths)
│   │   ├── collection.rs   `DictKey`, `DictEntry`, `DictObj`, lists (and List-compatible `ScriptInstance` storage), dicts, indexing (`bytes` read/write), iteration
│   │   └── operator.rs     Numeric conversion, deep bounded equality (value IEEE check before same-slot shortcut; identity for instances/closures/cells/bound methods; byte-length charging for `str`/`bytes`; List-compatible `ScriptInstance`), ordering, unary/binary operators
│   └── tests/
│       ├── mod.rs
│       ├── bytes.rs        Unit tests for `bytes` allocation, indexing, writes (`0..=255`), iteration, content equality, strict UTF-8 decoding, quotas, charges and atomic updates
│       └── heap.rs         Unit tests for slots, generation retirement, GC, quotas, dicts, strings, operators, output cap and charges
└── tests/
    ├── runtime.rs          Standalone `BukeHost` tests: ABI descriptor parity, `drive_gc`, budget exhaustion, non-GC yield, missing roots, `allow_gc_collect`, error-path charging
    ├── values.rs           Standalone `buke_meta()` tests: `value_f64_precision`, `value_opaque_roundtrip`, `value_nan_equality`, `raw_lanes_are_not_roots`, formatting/quota, malformed inputs
    ├── objects.rs          Standalone object/callable/resolver tests: `closure_cycle_collected`, `bound_receiver_survives`, `script_self_list_compat`, `forged_target_traps`, `drive_gc` context rooting, inspection helpers, malformed inputs for every host function
    ├── host_fuzz.rs        `host_abi_fuzz_no_panic`: every `buke.*` function with forged values, handles and pointers over sound, missing and corrupted metadata
    ├── inspect.rs          P13b inspector tests: `inspect_cycle_bounded`, depth/children/text caps, vectors/structs/optional structs/opaque arrays, captures/cells/globals/stale/weak, garbage registers and read-only invariants
    └── tasks.rs            P11 standalone task tests: `sleep` duration validation, `task_spawn` strong-handle/meta/perm/limit checks, GC + wait at same safepoint, missing waiter root map skipping, stack limits, `std.exit` yield, GC root/edge cost charging
```

## 3. Core Architecture

- **Engine-independent boundary** (`host.rs`): `BukeHost` abstracts only the running heap (`buke_heap`, `buke_heap_ref`), its root maps (`buke_roots`), and whether `buke.gc_collect` is permitted (`allow_gc_collect`). No global heap, mutex, engine, filesystem, clock, or threading code exists in this crate.
- **Host registration** (`api/`): `register` defines namespace `buke` v1 with owner `"buke"`, and `register_with_owner` lets the engine keep owner `"engine"`. Every heap-backed call flows through `host::call`, which transfers `BukeHeap::take_charge()` into `Caller::charge` even on error paths and returns `HostOk::Yield` when `gc_pending()` is set.
- **Generational heap & quotas** (`heap/`): `BukeHeap` stores objects in generational slots (20-bit slot, 28-bit generation from `buke::abi`). Freeing bumps the generation; reaching `MAX_GEN` retires the slot so stale handles always trap.
- **Precise yield-triggered GC** (`gc.rs`, `drive.rs`): `gc_at_yield` checks `gc_pending()` before calling `extra_roots` (e.g. `Script.state` roots in core), gathers all fiber frame roots and globals via `gather_roots`, and either sweeps or skips cleanly if any frame lacks a root map entry. `drive_gc` loops across GC yields, charges the collection cost to the caller's budget, and returns `Exit::OutOfBudget` without resuming when no budget remains (preventing a free mid-block resume at budget 0).
- **Module graph**: `api` -> `host` -> `gc` -> `heap` (acyclic DAG; `heap::{text, operator, object}` -> `heap::value` -> `heap::mod`).
- **Cached class tables & inspection** (`heap/object.rs`, `heap/object/`): `BukeHeap` validates and builds per-class symbol-to-slot `ClassTables` once per installed `Arc<RuntimeMeta>` (keyed by `Arc::ptr_eq`, so a replaced metadata `Arc` rebuilds cleanly and a rejected one leaves the prior cache intact). `resolve_call` and `resolve_attr_call` never invoke VM code and mark result 1 (`context`) as a GC root (`result_root_mask = 0b010`). Read-only inspection helpers (`inspect_any`, `class_name`, `field_name`, `target_method_name`, `inspect_children`) expose bounded, cycle-free access for P13.
