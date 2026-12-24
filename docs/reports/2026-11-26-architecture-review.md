# Architecture Review (2026-11-26)

Analysis based on the repository workspace (~195k LOC across 25+ crates: ~143k `src` + ~52k `tests`) and the knowledge graph in `graphify-out/` (`17,998` nodes, `48,294` edges, `518` communities).

> **Note on graph freshness:** `graphify-out/graph.json` was generated on 2026-11-25 at 18:31, shortly before `crates/buke` was updated (20:46). Run `graphify --update` to bring `crates/buke` into the graph.

---

## Executive Summary

For a ~195k-line Rust monorepo written almost entirely with AI assistance, the architecture is **surprisingly disciplined**. It is not typical "vibe-coded spaghetti" — core abstractions (ECS, bytecode VM, engine-agnostic UI model, render extraction, and headless testability) are cleanly separated at the right boundaries.

However, the classic symptoms of rapid AI-driven growth are clearly visible:
- An overgrown **`efeengine-core` mega-crate** centered on an **`Engine` god object**
- An **unnecessary dependency chain** pulling the full engine into the standalone editor
- **Overloaded `crates/ui`** tightly coupled to `core`
- **Internal 2-file import cycles** in scripting and audio
- **Duplicated systems, monolithic 2,000+ LOC files, and unpruned legacy crates**

---

## 1. Architectural Strengths

### Clean leaf/foundation crates
Cross-crate graph metrics show well-directed dependencies at the bottom of the stack:
- **`efevm`**: `605` incoming / `2` outgoing cross-crate edges — a true zero-dependency bytecode VM core (with `0` non-test `.unwrap()` calls).
- **`ui-core`**: `136` incoming / `1` outgoing cross-crate edge — UI tree, styling, themes, and diffing are cleanly decoupled from the engine.
- **`buke`**: depends only on `efevm` (`crates/buke/Cargo.toml`).
- **`project`**: `9` incoming / `0` outgoing cross-crate edges.

### Render extraction & cross-platform backends
Splitting `Stage::RenderExtract` into plain-data `RenderFrame` (`Frame2D` / `Frame3D`) consumed by `Renderer2D` / `Renderer3D` / `Draw2DOverlay` lets Native (SDL3 + wgpu / SDL_Renderer), Web (WASM + WebGPU/WebGL2 + Web Workers), and Headless share the same engine loop cleanly.

### Contract-driven modding
Host functions are registered in a single `HostRegistry` that drives both runtime dispatch and `.efapi` schema generation, paired with deny-by-default capability `Grant` policies.

### Testing & `structure.md` discipline
Having ~52k lines of tests (including headless end-to-end tests) and per-crate `structure.md` files is one of the strongest guardrails for keeping AI-assisted development coherent over time.

---

## 2. Architectural Issues & Findings

### A. `efeengine-core` Mega-Crate & `Engine` God Object
- `Engine` (`crates/core/src/engine.rs`) is the **#1 god node** in the graph (`184` edges).
- `crates/core` alone holds **~31.3k LOC of non-test source** (~22% of the entire repo) with **`541` incoming and `284` outgoing** cross-crate edges.
- `struct Engine` (`crates/core/src/engine.rs`) owns **28 fields**, and `impl Engine` is spread across 6 files totaling **~194 public methods**:
  - `crates/core/src/engine.rs`: 98 `pub fn`
  - `crates/core/src/engine/scene.rs`: 33 `pub fn`
  - `crates/core/src/engine/prefab.rs`: 28 `pub fn`
  - `crates/core/src/engine/inspect.rs`: 19 `pub fn`
  - `crates/core/src/engine/scripting/repl.rs`: 14 `pub fn`
  - `crates/core/src/engine/schema.rs`: 2 `pub fn`
- One crate currently bundles: Windowing/Input + GPU/wgpu/SDL2D + Schedule/Parallel Executor + Scene/Prefab/Inspect + Scripting VM + Mod Loader + **Büke GC Runtime** (`crates/core/src/engine/scripting/buke_rt.rs`, 2,353 LOC) + Thread Pool.
- Core internal coupling clusters show clear natural seams: `engine -> scripting` (65 edges), `scripting -> types` (35), `prefab -> scene` (40), `inspect -> scene` (34).

### B. Standalone `efeengine-editor` Pulls In the Entire Engine
- `crates/editor/Cargo.toml` depends on `efeengine-editor-link` solely to speak the localhost IPC protocol.
- However, `crates/editor-link/Cargo.toml` depends directly on `efeengine-core` (with default features: `efa` + `buke`, plus `wgpu`, `sdl3`, `efecs`, `efevm`, `efemod`).
- As a result, building the standalone desktop editor pulls the entire game engine dependency graph.

### C. `crates/ui` Is Overloaded & Tightly Coupled to `core`
- `crates/ui -> crates/core` is the **heaviest cross-crate edge pair in the entire workspace (`334` edges)**, with `crates/ui` totaling ~19k src LOC and `482` outgoing cross-crate edges.
- `crates/ui` mixes together:
  - Core UI backends (`iced`, `web`, `fallback`)
  - A **2,347-line** `crates/ui/src/debug_menu.rs` (`168` outgoing edges — one of the largest god-files)
  - The in-game scene editor (`crates/ui/src/editor/`)
  - UI scripting bindings (`crates/ui/src/scripting.rs`, 1,219 LOC)

### D. Internal 2-File Import Cycles
Detected by Graphify (`graphify-out/GRAPH_REPORT.md`):
- `crates/core/src/engine/scripting/`:
  - `host.rs <-> mod.rs`
  - `load.rs <-> mod.rs`
  - `load.rs <-> packages.rs`
- `crates/audio/src/`:
  - `effects.rs <-> mixer.rs`
  - `host.rs <-> mixer.rs`
  - `decode/async_ogg.rs <-> decode/ogg_stream.rs`

While legal in Rust, tight bidirectional module cycles increase ripple effects during refactors and make isolated comprehension harder for both humans and AI tools.

### E. Duplicated Systems, Monolithic Files & Legacy Drift
Common side effects of fast AI iteration ("easy to add, rarely pruned"):
- **Two parallel build tools:** `build.py` (26 KB Python) and `xtask/` (Rust). Maintaining both invites drift.
- **Two editor surfaces:** in-game editor (`crates/ui/src/editor/`) and standalone `iced` app (`crates/editor/`).
- **Multiple scripting frontends + leftover stub:** `.efa` (`efa`), Büke (`buke`), WASM guests (`efe-wasm` + `efe-guest`), plus the unfinished `crates/efescript/src/compiler/` stub.
- **Unused / legacy code:**
  - `crates/efepages` (contains `todo!()`, no longer used)
  - `crates/efescript/proc_macros` and `crates/efescript/strtohx` (leftovers from the removed `.efe` VM)
  - `crates/core/src/engine/flags.rs` (unused placeholder)
  - `crates/core/shaders/video.wgsl` (unused placeholder)
  - Leftover wasm `zort()` export in `crates/core/src/lib.rs`
- **Documentation & integration drift:**
  - `README.md` still lists only 7 older crates and omits `ui`, `audio`, `video`, `buke`, `editor`, etc.
  - `crates/video` (~10k LOC) has `0` incoming cross-crate edges in the graph and is missing from the root `structure.md` map.
- **Monolithic 2,000+ LOC source files:**
  - `crates/efecs/src/query.rs` (2,705)
  - `crates/buke/src/check.rs` (2,549)
  - `crates/efa/src/asm/parser.rs` (2,398)
  - `crates/core/src/engine/scripting/buke_rt.rs` (2,353)
  - `crates/ui/src/debug_menu.rs` (2,347)
  - `crates/audio/src/scripting.rs` (2,196)
  - `crates/video/src/native_backend.rs` (2,178)
  - `crates/core/src/engine.rs` (2,054)
  - `crates/video/src/webm.rs` (2,006)

---

## 3. Recommended Action Plan (Prioritized)

### 1. Split out `efeengine-editor-protocol` (Quick win, high ROI)
Move the IPC message types (`protocol`, `gizmo` structs) out of `crates/editor-link` into a tiny, engine-independent crate (`serde` + `serde_json` only):
- `efeengine-editor` → `efeengine-editor-protocol` + `efeengine-project` + `iced`
- `efeengine-editor-link` → `efeengine-editor-protocol` + `efeengine-core`

This completely decouples standalone editor builds from `efeengine-core`, `wgpu`, `sdl3`, and the scripting stack.

### 2. Split `crates/core` along its natural seams (Highest architectural leverage)
- **`efeengine-scripting` (or `efeengine-mods`):** Move `core/src/engine/scripting/*` (mod loader, cache, provides, `buke_rt`, `buke_api`, `repl`) into a dedicated plugin crate (`ScriptingPlugin`). Currently `audio` and `video` already try to depend on `core` with `default-features = false`, yet `efevm` and `efemod` remain mandatory dependencies of `core`.
- **`efeengine-scene`:** Move `scene.rs`, `prefab.rs`, `inspect.rs`, and `schema.rs` out of `core`. They operate purely on `World` + `TypeRegistry` and will immediately remove ~82 methods from `Engine`, restoring `Engine` to a focused lifecycle/loop orchestrator.
- *(Phase 2)* **`efeengine-render`:** Optionally extract `render/*` + `wgpu`/`sdl_draw2d` so pure headless servers/simulations never need to compile GPU backends.

### 3. Extract developer/editor tools from `crates/ui`
Move `debug_menu.rs` and `ui/src/editor/` into a separate `efeengine-devtools` (or `efeengine-in-game-editor`) crate. Production game builds only need `efeengine-ui`, significantly reducing the 334-edge coupling between `ui` and `core`.

### 4. Prune dead code & consolidate duplicated tooling
- Remove (or archive) unused legacy crates and placeholders: `efepages`, `efescript/proc_macros`, `efescript/strtohx`, `efescript/src/compiler/` stub, `flags.rs`, `shaders/video.wgsl`, and `zort()`.
- Pick a single source of truth between `build.py` and `cargo xtask` (e.g., keep all logic in `xtask` and either drop `build.py` or reduce it to a thin wrapper).
- Define crisp boundaries between the in-game editor and standalone `efe-editor` so features are not implemented twice.
- Update `README.md` and root `structure.md` (including `crates/video`).

### 5. Break internal cycles & split oversized files
- Break the `scripting/{mod, host, load, packages}` cycles by extracting shared core types (`ModuleId`, `ScriptError`, `ModuleSlot`) into a lower-level `scripting/types.rs` or `state.rs` so dependencies form a DAG.
- Do the same for `audio/src/{mixer, effects, host}`.
- Split 2,000+ LOC monoliths (`buke_rt.rs` → `heap.rs` / `gc.rs` / `value.rs`; `debug_menu.rs` → per-tab submodules).

### 6. Add architectural guardrails to `CLAUDE.md`
Currently `CLAUDE.md` only contains `rtk` output instructions. Adding a concise set of architectural rules will prevent future AI sessions from re-bloating `core`:
1. **No new fields/methods on `Engine` for features** — add new subsystems as `Resource` + `Plugin` (preferably in their own crate).
2. **Keep source files under ~800–1,000 LOC** — split into submodules before a file becomes a monolith.
3. **Avoid bidirectional module imports** — keep intra-crate module graphs acyclic (DAG).
4. **No new workspace dependencies in `crates/core`** without confirming the feature cannot live in a plugin crate.
5. **Run `graphify --update`** after major refactors to audit god nodes, cross-crate edges, and import cycles.
