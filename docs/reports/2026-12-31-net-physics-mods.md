# efeengine design — multiplayer, mod systems, physics and native providers

**Status:** Proposed architecture for implementation  
**Repository:** `efeengine`, branch `platform-and-roadmap`, HEAD `17e0b1c`  
**Scope:** Four roadmap items, implementation boundaries, acceptance tests and owner decisions  
**Review mode:** Read-only. No repository files were changed.

The initial review covered the requested crates and documents. I checked the subsequent changes to scripting types, dispatch, permission presets, package handling and the roadmap. Some line references in files changed during the review may have shifted. The networking and physics crates were unchanged between the two revisions I inspected.

All API additions below are proposals. Performance thresholds are proposed acceptance criteria. No benchmarks or builds were run during this review.

## Architectural decisions

| Area | Recommended decision |
|---|---|
| Mod system sides | Store an ordered list of typed, sided system exports in the package manifest. Filter dispatch at runtime using the existing multiplayer role semantics. |
| Package compatibility | Preserve format 1 for existing packages. Introduce format 2 for system declarations and format 3 for native providers. |
| Networking | Add upstream `renet` and `renet_netcode` as an optional native transport. Keep the existing WebSocket transport for browsers. |
| Connection authority | A trusted game service issues short-lived connection credentials after authenticating and authorizing the player. |
| Physics | Authoritative server physics with interpolated presentation on clients. Offer opt-in prediction for a local kinematic character against static geometry. |
| Physics rollback | Replay the character motor and its small state. Keep complete Rapier-world rollback experimental. |
| Native mods | Extend the typed provider architecture. Use existing permission presets as the policy foundation, add content-bound consent, and put native loading outside core. |
| Native security | Default to the existing VM sandbox. In-process native code requires an explicit trust decision. Third-party native code requires actual OS isolation. |

### Guardrails

The implementation must follow `CLAUDE.md:12-20` and the crate layout in `structure.md:135-173`.

1. No new fields or methods on `Engine`.
2. No new dependency in `crates/core`.
3. Use existing scripting facilities, plugins, resources and free functions.
4. Keep the dependency graph acyclic, including module-level dependencies.
5. Keep files below approximately 800–1000 lines. Split existing large files before adding substantial behavior.
6. Preserve headless-server builds and wasm32 support wherever the feature applies.
7. Update the affected `structure.md` files, generated API references, game wiki and architecture graph after implementation.

The roadmap requirements are in `ROADMAP.md:394-420`. The design treats the implemented code as authoritative where older planning documents describe earlier architecture.

### Source-reference notation

For readability, the following abbreviations are used in file references.

| Prefix | Directory |
|---|---|
| `S/` | `crates/core/src/engine/scripting/` |
| `M/` | `crates/multiplayer/src/` |
| `P/` | `crates/net-protocol/src/` |
| `F/` | `crates/efemod/src/` |
| `B/` | `crates/buke/src/` |
| `P2/` | `crates/physics2d/src/` |
| `P3/` | `crates/physics3d/src/` |

---

# 1. System sides in mods

## 1.1 Existing architecture

The multiplayer crate already has the correct public semantics.

`M/side.rs:7-39,52-64` defines `Role`, `Side` and the side predicate. The multiplayer plugin installs the role resource in `M/plugin.rs:122-128`. Rust game systems also have macro support in `crates/core/macros/src/side.rs:45-81`.

The required behavior is therefore already established.

| System side | Server role | Client role | No role |
|---|---:|---:|---:|
| `Server` | Run | Skip | Run |
| `Client` | Skip | Run | Run |
| `Hybrid` | Run | Run | Run |

The scripting runtime currently has a different scheduling model.

- A module has one precomputed `init_target` and one `frame_target`. See `S/host.rs:113-153`.
- The runtime resets module budgets, resumes tasks, calls the single frame function, then runs attached entity scripts. See `S/system.rs:187-245`.
- Attached scripts contain a module, entry name and state. See `S/types.rs:71-89`.
- Script execution is organized into dependency lanes, with parallel execution where the dependency graph permits it. See `S/system.rs:74-109,284-330,404-405`.
- Module initialization is a separate phase and may happen during loading. See `S/system.rs:146-187,319-330` and `crates/core/src/engine/mod_api.rs:353-368`.
- Büke tasks have module or attached-script ownership. See `S/buke_tasks.rs:57-63,179-196,216-280`.

Consequently, adding a `side` property to an entire mod would fail the roadmap requirement. The runtime needs multiple independently schedulable entries within one module instance.

## 1.2 Shared model and dependency direction

Move the existing role and side value types into a dependency-neutral module that core and multiplayer already share.

**Recommended location:** `crates/efemod/src/systems.rs`.

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Role {
    Server,
    Client,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Side {
    Server,
    Client,
    #[default]
    Hybrid,
}

impl Side {
    pub const fn runs_on(self, role: Option<Role>) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SystemKind {
    Frame,
    Entity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemDecl {
    pub export: String,
    pub kind: SystemKind,
    pub side: Side,
}
```

Preserve the existing multiplayer paths through re-exports.

```rust
pub use efeengine_core::efemod::systems::{Role, Side};
```

The precise re-export path should follow the existing core exports in `crates/core/src/lib.rs:127-135`.

Core already depends on `efemod`. See `crates/core/Cargo.toml:43-53,70-80`.

This gives the scheduler and multiplayer plugin the **same Rust resource type**, preserving existing `Role` insertion, lookup, Rust macros and game code.

```text
efemod
   ↑
 core
   ↑
multiplayer
```

`efemod` remains independent of the engine, ECS and networking. The two enums are simple scheduling metadata.

An alternative is to put `Role` in core and `Side` in `efemod`, but that creates two places to maintain the predicate. The shared leaf is simpler.

## 1.3 Author-facing API

### Büke

Introduce three decorators using the existing decorated-function and decorated-class grammar.

Proposed Büke syntax:

```python
@server_system
func update_score(dt: float):
    update_authoritative_score(dt)

@client_system
func update_hud(dt: float):
    refresh_hud(dt)

@hybrid_system
func update_clock(dt: float):
    advance_clock(dt)
```

An attached script can also have a side.

```python
@client_system
@script
class CameraFollow:
    func update(dt: float):
        follow_target(dt)
```

These are proposed language extensions. They are not available in the reviewed compiler.

The existing relevant implementation is:

- `B/parser/stmt.rs:287-326` parses decorated declarations.
- `B/class/mod.rs:70-107,113-150` processes supported decorators.
- `B/class/script.rs:14-33` handles `@script`.
- `B/check/stmt.rs:307-316` checks frame signatures.
- `B/check/effects.rs:379-382` enforces suspension restrictions.
- `B/codegen/link.rs:88-105` currently handles a single frame body.
- `B/codegen/entry.rs:298-349,359-371` generates initialization and frame wrappers.
- `B/compile.rs:20-44,208-214` exposes compilation results.

The new bit operators do not require any special handling here. This feature belongs to declaration processing, checking and entry generation.

#### Büke rules

1. A decorated free function becomes a scheduled frame system.
2. It takes exactly one frame delta argument and returns no value.
3. Apply the same typing, boxing and suspension rules as the existing `frame`.
4. A decorated `@script` class tags its generated entity entry.
5. The class side applies to both initialization of that script instance and subsequent updates.
6. A declaration accepts at most one side decorator.
7. Reject side decorators on ordinary classes, providers, methods, initializers and unsupported declarations.
8. Existing untagged `frame` and `@script` entries remain `Hybrid`.
9. Ordinary helper functions remain callable functions and are not automatically scheduled.

For the compiler representation:

```rust
pub enum CompiledSystemKind {
    Frame,
    Entity,
}

pub enum CompiledSide {
    Server,
    Client,
    Hybrid,
}

pub struct CompiledSystem {
    pub export: String,
    pub kind: CompiledSystemKind,
    pub side: CompiledSide,
}

pub struct CompiledBuke {
    // Existing fields remain.
    pub systems: Vec<CompiledSystem>,
}
```

Use compiler-local enums to avoid adding an `efemod` dependency to Büke. Convert them exhaustively in the folder build adapter.

Each named frame function gets an exported wrapper with the existing EFVM frame ABI. Preserve source declaration order, source locations, generated debug names, root maps and the existing effect checks.

### EFA, C, Rust/Wasm and other EFVM-producing tools

Use portable declarations in `mod.toml`.

```toml
[mod]
id = "arena"
version = "1.2.0"

[build]
entry = "main.efa"

[[system]]
export = "score_tick"
kind = "frame"
side = "Server"

[[system]]
export = "update_hud"
kind = "frame"
side = "Client"

[[system]]
export = "update_clock"
kind = "frame"
side = "Hybrid"

[[system]]
export = "follow_camera"
kind = "entity"
side = "Client"
```

For a Wasm mod, use the existing Wasm build entry and the same `[[system]]` declarations.

The exported ABI is language-independent.

| Kind | EFVM signature | Invocation |
|---|---|---|
| Frame | `(f32) -> ()` | Once per eligible frame |
| Entity | `(i64, f32, i64) -> i64` | Once per eligible attached entity |

Entity arguments retain their current meaning of entity identifier, frame delta and previous script state.

`crates/efa/src/mod_folder.rs:268-278,321-349,525-636` already owns folder parsing, building and validation. `crates/efe-wasm/src/lib.rs:388-393` is relevant to preserving the Wasm exports through translation.

Büke source annotations and manifest declarations feed the same final system table. A declaration from both sources for the same export is an error, even if the values match. This avoids ambiguous ownership during reload.

### Raw module loading

Support named systems in the existing raw module API.

```rust
impl ModOptions {
    pub fn with_systems(
        self,
        systems: impl IntoIterator<Item = SystemDecl>,
    ) -> Self;
}
```

`S/mods.rs:343-377` contains the relevant loading paths.

Raw EFVM callers must supply the declarations themselves. Ordinary raw loads with no declarations keep the existing convention.

A raw replacement of an already loaded package must go through package-aware reload or be refused. It must never silently discard package metadata.

## 1.4 Package format

### Current limitation

The package manifest currently accepts only `format_version = 1` and writes a literal version 1.

See `F/manifest.rs:327-336,418-437`.

The existing package format permits forward-compatible unknown metadata in several places. `crates/efevm/MOD_PACKAGE.md:65-71,94-98,126-136` describes the format and version handling.

Adding optional side metadata to format 1 would allow an older runtime to ignore a restriction and potentially run a server system on a client.

### Proposed format 2

Add the following public field.

```rust
pub struct Manifest {
    // Existing fields.
    pub systems: Vec<SystemDecl>,
}
```

Example serialized manifest fragment:

```json
{
  "format_version": 2,
  "id": "arena",
  "version": "1.2.0",
  "api_version": 1,
  "systems": [
    {
      "export": "score_tick",
      "kind": "frame",
      "side": "Server"
    },
    {
      "export": "update_hud",
      "kind": "frame",
      "side": "Client"
    },
    {
      "export": "update_clock",
      "kind": "frame",
      "side": "Hybrid"
    }
  ]
}
```

Version selection:

| Package contents | Written format |
|---|---:|
| No explicit systems or native metadata | 1 |
| Explicit systems, including explicit `Hybrid` | 2 |
| Native provider metadata, with or without systems | 3 |

Rules:

- Preserve the existing format 1 serialization for unmodified legacy packages.
- Read formats 1 and 2 after the system implementation.
- Reserve format 3 until native package support is implemented.
- Reject a format 1 manifest containing the reserved `systems` or `native` fields.
- Reject unknown future versions.
- Validate the shape of explicitly supported fields strictly.
- Keep `format_version`, mod semantic `version`, `api_version`, EFVM binary version and Büke root-map version independent.

No EFVM bytecode change is required. No root-map format change is required. `S/buke_meta.rs:60-94` already ties Büke metadata to module content.

Use the existing package size limits in `F/limits.rs:31-44`, plus a proposed cap of **256 system declarations** and a bounded export-name length consistent with the VM's accepted identifiers.

### Validation

Add a shared validator used by both packing and runtime loading.

```rust
pub fn validate_systems(
    module: &efevm::Module,
    systems: &[SystemDecl],
) -> Result<(), PackageError>;
```

Reject:

- Missing exports.
- Duplicate declarations.
- Different exports aliasing the same scheduled function where that would cause duplicate execution or side bypass.
- Wrong parameter or result types.
- Imported functions presented as local systems.
- Reserved bootstrap names such as `init`.
- A function declared as both an entity and frame system.
- Unknown kinds, sides or invalid names.
- Scheduled exports that conflict with a provider entry where the host would expose an unintended second invocation path.

Keep the legacy handling of missing or incorrectly typed implicit entries for old packages. Explicit declarations should always fail early with a diagnostic naming the package, export and expected signature.

### Packaging paths

The following paths must produce equivalent metadata.

| Path | Existing location |
|---|---|
| CLI packing | `crates/efescript/src/pack.rs:35-62` |
| CLI inspection and API generation | `crates/efescript/src/main.rs:500-524` |
| Folder compilation | `crates/efa/src/mod_folder.rs:525-636` |
| Engine cached folder compilation | `S/packages.rs:546-673` |
| Package decoding | `F/package.rs:39-99,102-150` |
| Retained package and reload | `S/types.rs:365-385`, `S/packages.rs:356-372,428-466` |

Keep one normalization implementation in `efa` for compiler-to-package conversion. Both CLI and runtime folder builds must use it.

## 1.5 Runtime scheduling

Replace `ModuleSlot.frame_target` with a compiled plan.

```rust
pub(crate) struct SystemPlan {
    pub frames: Box<[FrameSystem]>,
    pub entities: BTreeMap<String, EntitySystem>,
}

pub(crate) struct FrameSystem {
    pub export: String,
    pub target: CallTarget,
    pub side: Side,
}

pub(crate) struct EntitySystem {
    pub func: u32,
    pub side: Side,
}
```

Build the plan once when the module is validated and instantiated.

### Dispatch order

For each module in the existing lane:

1. Run pending module initialization when appropriate.
2. Reset the module's frame budget once.
3. Cancel queued work whose system is no longer active.
4. Resume eligible tasks.
5. Run the untagged conventional `frame`, if present and not explicitly declared.
6. Execute explicit frame systems in declaration order.
7. Execute eligible attached scripts in the existing entity job order.

A conventional `frame` explicitly included in the manifest runs only at its declared position.

One mod continues to have one instance, one global state, one heap, one permission grant and one frame budget. Multiple frame systems must not multiply its available VM budget.

A disabled system must not:

- Enter the VM.
- Consume a frame-call budget.
- Create a script instance.
- Update `Script.state`.
- Spawn work or emit events through scheduled execution.

Preserve the existing out-of-budget behavior. Exhausting the module budget skips the rest of that module's work for the frame.

### Role lookup

Read `Option<Role>` once from the existing ECS resources when preparing the scripting phase. Copy it into the immutable frame view seen by worker lanes.

```rust
let role = resources.get::<Role>().copied();

for system in plan.frames.iter() {
    if system.side.runs_on(role) {
        // Existing invocation and budget machinery.
    }
}
```

This is schematic code. The resource-access expression should use the actual resource accessor available at the phase boundary.

Do not query multiplayer state from inside a worker or add an engine-level role field.

No role must mean all systems run, including in a binary compiled without multiplayer.

### Initialization semantics

`init` remains shared module initialization.

Büke global initialization is generated as part of the initializer in `B/codegen/entry.rs:298-336`. Preventing it from running on one role could leave globals or runtime state invalid.

Therefore:

- Global initialization should be role-neutral.
- Role-specific startup can run on the first eligible invocation of a frame system or attached script.
- A later explicit `Startup` kind can be introduced if demonstrated necessary.
- Do not automatically treat module imports or provider functions as scheduled systems.

### Tasks and role changes

The existing task state tracks module and attached-script owners. Extend that ownership with a stable system identity and side.

```rust
pub struct SystemOrigin {
    pub module_generation: u64,
    pub system_id: u16,
    pub side: Side,
}
```

Either attach this to the existing execution context or carry it alongside the existing owner. Preserve it through nested task spawning and suspension.

`S/buke_tasks.rs:179-196,216-280` and `crates/buke-rt/src/task.rs:96-116,399-414,445-493` are the integration points.

Recommended rules:

- A task inherits its creator's system side.
- A task spawned from shared initialization is `Hybrid`.
- An ineligible task is cancelled before it can resume.
- Reload cancels old-generation tasks.
- A changed role is observed at the next scripting phase boundary.
- On a role transition, reset entity state for systems leaving or re-entering eligibility. Shared module globals survive unless the game explicitly reloads the mod.

Normally role is fixed for a multiplayer session. Set it before loading multiplayer mods to avoid accidental standalone initialization.

### Scheduling versus authorization

This feature controls automatic execution.

A client mod still possesses the module bytecode, and a helper can be called directly from another function. Side declarations cannot establish secrecy or server authority.

Permission checks and linking continue to cover the whole module. See `S/mods.rs:133-206` and `S/packages.rs:261-310`.

For the first implementation, require all imports in a mixed-side module to be linkable on every target where that module loads. Games can expose portable interfaces that return an explicit unsupported-operation error on headless builds.

Do not give a server build renderer, audio or window dependencies merely to satisfy a disabled client system.

## 1.6 Reload behavior

System metadata is part of module behavior, even when the EFVM bytes are identical.

There is an existing concrete issue in `S/packages.rs:751-774`. Dependent folder rebuilds skip reload when only the encoded module bytes match.

Replace that comparison with a behavioral fingerprint covering:

```text
module bytes
+ normalized system declarations in order
+ Büke roots
+ relevant interface and component metadata
+ effective policy inputs
+ native descriptor and selected implementation, when applicable
```

The existing content hash in `S/types.rs:374-384` remains useful for identifying the package. A smaller behavior fingerprint can avoid unnecessary instance replacement for asset-only changes.

### In-place reload

Follow the existing preparation and validation path in `S/packages.rs:428-466` and `S/mods.rs:588-727`.

1. Parse and build the candidate.
2. Validate the module, root map, declarations, dependencies, grants and interface.
3. Build a replacement `SystemPlan`.
4. Prepare the replacement instance.
5. Commit the instance and plan together.
6. Increment the existing module generation.
7. Clear old tasks and cached entry resolutions.
8. Reset relevant `Script.state` before the next frame snapshot.

The current reset mechanism is visible in `S/host.rs:120-139` and `S/system.rs:330-353`.

If preparation fails, the previous plan and instance must continue running.

### Full unload/reload

`S/reload.rs:188-216,301-380,620-645` includes replacement and recovery behavior which can allocate new module identifiers.

For surviving game-owned entities with an attached `Script`:

- Capture the old module identifier and logical package id.
- Bind them to the replacement identifier after a successful swap.
- Reset script state.
- Perform equivalent rebinding after recovery to a restored version.
- Never leave a stale identifier pointing at an unrelated module.

Preserve the existing destruction behavior for entities owned by an unloaded mod. See `S/components.rs:154-176` in the original review.

Full replacement involving external side effects or failed asset restoration cannot honestly promise complete transactional rollback. Preflight all feasible checks before unloading, and surface a distinct recovery failure if restoration fails.

### Raw and watched sources

Audit `S/mods.rs:727-877`.

A raw bytecode watch must retain the original explicit `ModOptions` declarations. A package or folder with system metadata must reload through its package-aware path. Source compilation must regenerate Büke declarations.

## 1.7 Tests and acceptance

### Required matrix

Create one mod with four observable counters.

- One `Server` frame system.
- One `Client` frame system.
- One `Hybrid` frame system.
- One untagged legacy frame.

After ten frames:

| Role | Server counter | Client counter | Hybrid counter | Legacy counter |
|---|---:|---:|---:|---:|
| Server | 10 | 0 | 10 | 10 |
| Client | 0 | 10 | 10 | 10 |
| None | 10 | 10 | 10 | 10 |

Repeat for:

- Büke compiled from a folder.
- Büke packed into `.efmod`.
- EFA folder and package.
- C and Rust/Wasm translated to EFVM.
- Raw EFVM with `ModOptions`.
- Attached entity scripts.
- Cold and warm package caches.
- In-place reload and full replacement.
- Serial and parallel script execution.
- Native and browser runtime builds using prepacked modules.

### Additional tests

- Change only a side in `mod.toml` while retaining identical module bytes.
- Change only a Büke decorator.
- Reload a mod while a disabled-side task is sleeping.
- Switch roles with outstanding tasks and attached script instances.
- Attempt duplicate exports, aliases, malformed signatures and conflicting annotations.
- Verify an explicitly declared `frame` runs once.
- Verify a body that exhausts the shared budget suppresses subsequent systems.
- Verify invalid replacement metadata leaves the previous module operational.
- Verify format 1 golden bytes remain unchanged.
- Verify an old reader rejects format 2.
- Verify a server-only build imports no client window dependencies.

**Acceptance:** Every row of the matrix passes before and after reload. No unsupported reader can silently erase the scheduling restrictions. No dependency is added to core.

---

# 2. renet transport

## 2.1 Current releases and selection

I checked the upstream crate documentation on the web during this review.

| Crate | Verified release | Recommendation |
|---|---:|---|
| [renet](https://docs.rs/crate/renet/latest) | 2.0.1 | Use for native connection and channel management |
| [renet_netcode](https://docs.rs/crate/renet_netcode/latest) | 2.0.1 | Use for authenticated and encrypted UDP |
| [renet2](https://docs.rs/crate/renet2/latest) | 1.0.2 | Keep as a separate evaluation option |

The reviewed upstream releases were published on 2026-10-30 for the first two crates and 2026-12-12 for `renet2`.

`renet2` supports an extended transport architecture including browser transports. It is a fork with its own protocol integration. Wire compatibility with upstream `renet` must not be assumed.

**Recommendation:** Implement upstream renet first. Continue using the repository's existing WebSocket transport for browsers. One server can already be built around several underlying transports.

## 2.2 Existing architecture

`M/transport/mod.rs:13-74` defines the transport abstraction, `PeerId`, polling, sending, disconnection, flushing and the per-transport packet limit.

The multiplayer layer already owns:

- Session handshake and game/schema checks.
- Input validation and redundant input bundles.
- Replication.
- Baseline and applied-state acknowledgements.
- Prediction and reconciliation.
- Rooms.
- Interest management.

Relevant implementation locations:

| Responsibility | Existing code |
|---|---|
| Application packet header | `P/header.rs:1-22` |
| Message encoding and decoding | `P/message.rs:66-116,188-205` |
| Packet fragmentation | `P/fragment.rs:49-70` |
| Session framing and queues | `M/link.rs:67-155` |
| Server handshake and progress | `M/server.rs:162-193,220-313,410-476` |
| Client handshake and progress | `M/client.rs:187-203,235-376` |
| Existing UDP transport | `M/transport/udp/mod.rs:1-25,407-479` |
| UDP reliable delivery | `M/transport/udp/reliable.rs:60-79,124-170` |
| WebSocket transport | `M/transport/websocket.rs:1-87,140-150` |
| Room envelope and virtual pipes | `P/room.rs:1-26`, `M/rooms/pipe.rs:9-67` |

The existing UDP implementation has admission and reliability machinery but lacks the desired authenticated encryption.

The integration boundary should remain `Transport`.

```text
Game / ECS
    │
Replication, prediction, rooms, session
    │
EFEN application messages
    │
Transport
    ├── RenetTransport → renet → netcode → UDP
    ├── WebSocketTransport → WSS
    ├── UdpTransport → existing custom UDP
    └── Simulated / local transports
```

## 2.3 Public API and framing capabilities

The current `max_packet_len()` abstraction assumes that the session layer should fragment messages to fit the transport.

That assumption fails for a message-oriented transport which already provides fragmentation.

Add a per-peer framing capability.

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Framing {
    LinkFragments {
        max_packet: usize,
    },
    Whole {
        max_message: usize,
        max_unreliable: usize,
    },
}

pub trait Transport: Send {
    // Existing methods remain.

    fn framing(&self, peer: PeerId) -> Framing {
        Framing::LinkFragments {
            max_packet: self.max_packet_len(),
        }
    }
}
```

Keep the existing `poll`, `send`, `flush` and `disconnect` interface where possible.

The renet module exposes constructors rather than upstream types throughout multiplayer.

```rust
pub struct RenetServerConfig {
    pub bind: SocketAddr,
    pub public_addresses: Vec<SocketAddr>,
    pub protocol_id: u64,
    pub max_clients: usize,
    pub private_key: ServerKey,
    pub limits: RenetLimits,
}

pub struct RenetClientConfig {
    pub bind: SocketAddr,
    pub token: ConnectTokenBytes,
    pub limits: RenetLimits,
}

pub struct RenetLimits {
    pub max_message: usize,
    pub max_unreliable: usize,
    pub channel_memory: usize,
    pub event_queue_bytes: usize,
    pub available_bytes_per_tick: u64,
}

pub struct RenetServerTransport { /* private */ }
pub struct RenetClientTransport { /* private */ }

impl RenetServerTransport {
    pub fn bind(config: RenetServerConfig)
        -> Result<Self, RenetError>;
}

impl RenetClientTransport {
    pub fn connect(config: RenetClientConfig)
        -> Result<Self, RenetError>;
}
```

The exact integer types should be converted safely to the upstream crate's types at construction. The public configuration should validate all size relationships and reject nonsensical combinations.

`ServerKey` must redact its debug representation. `ConnectTokenBytes` must be bounded and treated as a secret credential.

### Platform boundary

Multiplayer is a guarded runtime crate. See `M/lib.rs:8-11`, `docs/PLATFORM.md:117-148` and `clippy.toml:37-38,59,69`.

Upstream netcode takes an owned UDP socket. The repository's ordinary platform UDP API returns a datagram abstraction in `crates/platform/src/net/native.rs:16-33`.

Add a narrow native-only platform adapter if needed.

```rust
#[cfg(not(target_arch = "wasm32"))]
pub fn bind_owned_udp(
    addr: SocketAddr,
) -> Result<(std::net::UdpSocket, SocketAddr)>;
```

The transport passes the owned socket directly into netcode. Ordinary application networking still uses the platform abstractions.

Use platform monotonic timing and platform Unix time. See `crates/platform/src/time/mod.rs:23-38,63`.

## 2.4 Channel mapping

Use explicit symmetric channel configurations in both directions.

| Existing channel | renet ID | renet delivery | Application semantics |
|---|---:|---|---|
| `Control` | 0 | `ReliableOrdered` | Hello, welcome, ready, full state, reliable control, disconnect |
| `State` | 1 | `Unreliable` | Replaceable state deltas |
| `Input` | 2 | `Unreliable` | Tick-stamped input bundles with existing redundancy |

For scheduling priority, configure control first, input next, and state last where supported by the upstream directional channel configuration.

Upstream [ConnectionConfig](https://docs.rs/renet/latest/renet/struct.ConnectionConfig.html) provides separate client and server channel lists and a per-tick byte budget.

Start with a configurable control retransmission interval around 100 ms, then tune using the rough-network tests.

### Exactly one reliability layer

A renet peer must never run through `transport/udp/reliable.rs`.

Native packet flow:

```text
Control EFEN message
    → renet reliable ordered message
    → renet fragmentation when needed
    → netcode encryption
    → UDP
```

State and input are sent as renet unreliable messages.

Retain the protocol's applied-state acknowledgements. These identify which authoritative snapshot was successfully incorporated by the client. Transport delivery acknowledgements cannot answer that question.

Likewise, retain input tick numbers, input redundancy, duplicate rejection and stale-state protection. These implement application semantics.

### Exactly one fragmentation layer

`M/link.rs:67-95` currently applies session fragmentation and promotes sufficiently fragmented payloads to control.

For `Framing::Whole`:

1. Encode the complete EFEN message.
2. Validate its total length using checked arithmetic.
3. For ordinary state, use the unreliable channel while below the configured unreliable threshold.
4. Promote larger state updates to control, preserving the existing intention of the large-update rule.
5. Send the complete encoded message once to renet.
6. Reject inbound EFEN fragment messages on this transport.

Renet already slices large messages. The upstream [packet implementation](https://docs.rs/crate/renet/latest/source/src/packet.rs) uses a 1200-byte slice size. Netcode's [maximum payload constant](https://docs.rs/renetcode/latest/renetcode/constant.NETCODE_MAX_PAYLOAD_BYTES.html) is 1300 bytes.

Neither value is a promise that every encrypted on-wire packet will be at most 1200 bytes. Measure the actual datagrams.

### Application limits

`P/limits.rs:43-65` currently distinguishes the datagram limit, message size, reassembled size, queue size and inbound quotas.

Retain the existing defaults for application data:

- Approximately 1200 bytes for the custom UDP datagram path.
- 64 KiB normal message limit.
- 2 MiB maximum reassembled application payload.
- 256 KiB ordinary outbound queue budget.

For renet, allow a complete bounded EFEN message up to the negotiated reassembled limit, including the applicable application headers.

Avoid globally increasing the message or datagram limits for every transport.

A room envelope adds the existing eight bytes described in `P/room.rs:1-26`. Account for that exactly once when passing limits through the virtual room transport.

### Input size

Inputs cannot become reliable accidentally because an oversized input history was encoded.

Reduce redundancy until the bundle fits `max_unreliable`. If one legal input cannot fit, fail configuration or connection with an explicit error.

## 2.5 Backpressure and transport pumping

There is an existing queue issue worth fixing before integrating renet.

`M/link.rs:97-114` can leave a message at the front of the queue forever when that message exceeds the available flush budget.

A complete baseline larger than 256 KiB would expose this immediately.

### Proposed queue contract

- Maintain separate accounting for queued bytes and per-tick bandwidth.
- Allow one otherwise valid oversized front message per flush opportunity.
- Reserve a bounded large-message slot for an initial baseline.
- Let renet pace the resulting wire traffic over subsequent ticks.
- Never place an unlimited number of large snapshots into a peer queue.
- Prefer replacing stale unsent state where the protocol allows it.
- Never discard ordered control messages silently.

The upstream [RenetServer API](https://docs.rs/renet/latest/renet/struct.RenetServer.html) exposes `can_send_message` and channel memory queries. `send_message` itself does not return an acceptance result.

Check capacity before enqueueing.

The existing transport error convention must remain:

- `Ok(())` means the transport has accepted ownership of that message.
- `WouldBlock` means it has not accepted the message and the caller may retry.
- A permanent size failure returns a distinct terminal error.

Handle a reliable queue exhausted by a slow client through bounded retry and eventual disconnection with a meaningful reason.

### Pump lifecycle

Each logical network update should:

1. Calculate monotonic elapsed time once.
2. Advance upstream renet state.
3. Advance netcode and receive datagrams.
4. Convert connection events into engine transport events.
5. Drain bounded channel messages fairly.
6. Allow the session layer to process events and queue outgoing messages.
7. Send pending netcode packets during `flush`.

The upstream [NetcodeServerTransport](https://docs.rs/renet_netcode/latest/renet_netcode/struct.NetcodeServerTransport.html) supplies its update and send-packets operations.

The implementation must avoid advancing time once for each call in a loop draining `poll()`.

It must also continue pumping when:

- There are no application messages to send.
- A connection is still being established.
- An application message is blocked.
- A keepalive or disconnection is pending.

If the existing polling lifecycle cannot guarantee these properties, add a backward-compatible default `begin_tick` method to `Transport`, invoked once at the session boundary.

```rust
fn begin_tick(&mut self, elapsed: Duration)
    -> Result<(), TransportError> {
    Ok(())
}
```

Prefer this explicit lifecycle if it removes ambiguous per-poll timing.

### Disconnect semantics

A reliable final control message may still be queued when the session decides to close.

Use a bounded closing state:

```text
Connected → Draining → Disconnected
                        ↑
                    timeout/error
```

Flush pending control data until sent or the closing deadline is reached. Then perform the underlying disconnect.

Deliver one terminal event per connection generation. Prevent stale events from a previous connection being attributed to a reused peer identifier.

## 2.6 Connect tokens and identity

### Issuer

The game operator's trusted matchmaking or authentication service issues tokens.

For a self-hosted game, that service may be part of the dedicated server deployment. A separate Internet-facing deployment can use an independent backend sharing the server key through its secret-management system.

The client never receives the server's private key.

### Native flow

```text
Client
  │ authenticated HTTPS request
  ▼
Account / matchmaking service
  │ authorize account, game, target server, room
  │ issue short-lived connect token
  ▼
Client
  │ encrypted netcode connection
  ▼
Native server listener
  │ validate token and admission identity
  ▼
Existing EFEN Hello / Welcome / Ready
```

Use upstream secure authentication on both ends.

- [ServerAuthentication](https://docs.rs/renet_netcode/latest/renet_netcode/enum.ServerAuthentication.html) supports a server private key.
- [ClientAuthentication](https://docs.rs/renet_netcode/latest/renet_netcode/enum.ClientAuthentication.html) supports secure connect tokens.
- [ConnectToken](https://docs.rs/renet_netcode/latest/renet_netcode/struct.ConnectToken.html) provides generation and binary serialization.

The upstream token generation signature includes current time, protocol id, expiry, client id, timeout, server addresses, optional 256-byte user data and the private key.

Proposed issuer API in a separate game/backend crate:

```rust
pub struct Admission {
    pub connection_id: u64,
    pub admission_id: [u8; 16],
    pub account_id: u64,
    pub room_id: u64,
    pub expires_at: u64,
}

pub struct IssuedToken {
    pub token: Vec<u8>,
    pub expires_at: u64,
}

pub fn issue_connect_token(
    config: &IssuerConfig,
    admission: &Admission,
    now: Duration,
) -> Result<IssuedToken, IssueError>;
```

Recommended defaults:

- 30-second token validity.
- A fresh connection id per issuance.
- A cryptographically random admission identifier.
- Public server addresses matching the externally reachable endpoint.
- A deployment-specific, stable netcode protocol id.
- A short connection inactivity timeout independent of credential expiry.

The netcode protocol id is separate from the EFEN protocol version.

### Token user data

Use a fixed, versioned layout inside netcode's user-data area.

```text
offset   size   field
0        4      "EFAD"
4        2      admission layout version
6        2      flags
8        16     admission id
24       8      account id or opaque account reference
32       8      authorized room / matchmaking allocation
40       8      admission expiration
48       208    reserved, zero
```

Use little-endian integers and reject nonzero unsupported flags.

Prefer opaque references when account identity should remain outside the game process.

Maintain a bounded admission ledger until expiry. Redeem an admission when the authorized connection succeeds. Reject concurrent reuse and replay after disconnect. A normal reconnect obtains a fresh credential.

Do not log raw tokens, authorization headers or private keys.

### Identity integration

`PeerId` is a routing handle. It must not become the sole proof of player identity.

Provide a small authenticated association API, accessible to the server's admission and game logic.

```rust
pub struct PeerIdentity {
    pub account_id: u64,
    pub admission_id: [u8; 16],
    pub authorized_room: Option<u64>,
}

pub trait PeerAuthenticator {
    fn identity(&self, peer: PeerId) -> Option<&PeerIdentity>;
}
```

The exact attachment can be a transport event extension or an admission resource owned by the listener. Populate it before exposing the connection to session code.

The game still validates ownership, inputs and gameplay actions after connection establishment.

## 2.7 Browser clients and native clients on one server

### Recommended topology

```text
                       Dedicated game server
                     ┌──────────────────────────┐
Native client ─ UDP ─┤ Renet + netcode          │
                     │            │             │
                     │            ▼             │
                     │       TransportMux       │
                     │            │             │
Browser client ─ WSS ┤ WebSocket + admission    │
                     │            │             │
                     │            ▼             │
                     │  Server / Rooms / World  │
                     └──────────────────────────┘
```

One authoritative simulation serves both populations.

Use a separate UDP port and WSS endpoint. A reverse proxy terminating TLS is acceptable when the backend listener is appropriately isolated.

### Promote and improve the existing mux

`examples/net_game/src/mux.rs:7-62` already combines transports, but uses arithmetic peer-id mapping and the smallest global packet limit.

Move the reusable implementation into multiplayer.

```rust
pub struct TransportMux {
    // Private listeners and routing tables.
}

impl TransportMux {
    pub fn new() -> Self;

    pub fn add(
        &mut self,
        transport: Box<dyn Transport>,
    ) -> ListenerId;
}

impl Transport for TransportMux {
    // Forward each operation to the owning listener.
}
```

Use explicit bidirectional routing maps.

```text
global PeerId → (listener id, local PeerId, generation)
(listener id, local PeerId, generation) → global PeerId
```

Allocate checked, monotonic global ids. Avoid arithmetic encoding that can overflow or collide.

Poll listeners fairly using a rotating starting point and bounded event drain. Flush every listener, including idle listeners.

`framing(peer)` must delegate to the owning transport.

Propagate this through:

- `M/server.rs:220-313`.
- `M/client.rs:187-268`.
- `M/rooms/server.rs:184-188,235-246,346-399,480-509`.
- `M/rooms/client.rs:98-127,236-256,278-292`.
- `M/rooms/pipe.rs:9-67`.

The room backlog should be bounded in bytes as well as item count.

### Browser admission

The existing WebSocket transport has its own channel byte and accepts configured origins. See `M/transport/websocket.rs:1-87`.

Add an authentication wrapper that consumes a short-lived, one-use browser ticket from the same issuer.

Proposed first binary message:

```text
"EFTK" | version:u8 | ticket:[u8;32]
```

The server validates the ticket and sends an admission response before the existing EFEN handshake starts.

Rules:

- Require WSS for public deployments.
- Validate browser origins using an explicit allowlist.
- Reject missing origins on the browser endpoint unless a separate intentional native policy permits them.
- Do not put long-lived credentials into query strings.
- Bound unauthenticated connections, first-message length, rate and timeout.
- Do not expose `Connected` to the session until admission succeeds.
- Apply the same account and room authorization as native clients.

These choices follow the [OWASP WebSocket Security Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html).

Keep WebSocket's existing transport-specific framing where useful. TCP already provides reliable ordered delivery, so browser measurements must separately expose head-of-line blocking.

The newer core window web popups and web input modules do not require changes for this integration. Credential acquisition belongs in the example game's web client or its platform-facing application layer.

## 2.8 Crate and feature layout

Recommended layout:

```text
crates/multiplayer/src/transport/
    mod.rs
    framing.rs
    mux.rs
    admission.rs
    renet/
        mod.rs
        config.rs
        channels.rs
        client.rs
        server.rs
        events.rs
    udp/
    websocket.rs
    simulated.rs

crates/platform/src/net/
    native.rs

examples/net_game/
    src/
        admission.rs
        client.rs
        server.rs
    issuer/
```

Use target-specific optional dependencies.

```toml
[features]
renet = ["dep:renet", "dep:renet_netcode"]

[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
renet = { version = "2.0.1", optional = true }
renet_netcode = { version = "2.0.1", optional = true }
```

Guard module definitions with both the feature and target.

```rust
#[cfg(all(feature = "renet", not(target_arch = "wasm32")))]
pub mod renet;
```

Keep issuer dependencies and secrets outside client builds. Avoid accidentally enabling server authentication services through workspace feature unification.

`net-protocol` must remain independent of renet.

Do not introduce a core dependency on any transport.

## 2.9 Tests

### Transport contract suite

Extract the reusable parts of `crates/multiplayer/tests/udp.rs` into a parameterized transport suite.

The existing tests cover:

- Real datagram disruption, including loss, duplication and reordering, at `:42-54,78-90`.
- Hundreds of ordered messages in both directions at `:165-229`.
- Payload size, idle and close behavior at `:232-285`.
- Large entity populations at `:570-618`.

Keep UDP-cookie tests and exact UDP datagram-size assertions exclusive to the custom UDP implementation.

Run the common suite against:

1. Existing UDP.
2. Secure renet.
3. WebSocket where applicable.
4. The mux with mixed accepted connections.

### Real rough-network tests

`examples/net_game/tests/rough_network.rs:19-23,64-103,154-238` is the relevant end-to-end test.

Keep its existing scenario:

- Two clients.
- 150 ms delay in each direction.
- Approximately ±30 ms jitter.
- 5% packet loss.
- Immediate local prediction response.
- The existing movement-turn and settling phases.
- Final client/server convergence within the existing tolerance.

Run the same scenario through a UDP fault proxy positioned beneath netcode.

The generated token must name the address the client actually connects to. Configure the transport's public addresses consistently with the proxy.

The simulator in `M/transport/simulated.rs:13-24` is useful for deterministic application tests, but it cannot replace actual encrypted-datagram loss testing.

### Security and edge cases

Require tests for:

- Missing, malformed and expired credentials.
- Credentials issued for another protocol or server.
- Incorrect server key.
- Modified encrypted datagrams.
- Unauthorized room.
- Duplicate connection id and admission replay.
- Reconnection with fresh credentials.
- Invalid and missing browser origin.
- Expired or reused browser ticket.
- No automatic fallback to unauthenticated UDP.
- A baseline larger than the normal flush budget.
- Maximum legal and illegal complete-message lengths.
- Slow client with full reliable queue.
- Control-message ordering under loss.
- Mixed renet/WebSocket clients in one world and one room.
- Listener fairness and peer-id collisions.
- Clean shutdown and idle keepalives.

Extend browser testing from `tests/web/run.mjs:128-133,187-200` to a native client and a real Chromium or Firefox client sharing one authoritative server.

## 2.10 Measurements deciding the future of custom UDP

The decision should follow a reproducible comparison.

`crates/multiplayer/examples/bot_load.rs:176-198,220-250` provides an existing load-test starting point. Its application-level counters are insufficient for measuring encryption, packet headers and retransmission overhead.

### Benchmark matrix

| Variable | Values |
|---|---|
| Transport | Existing UDP, secure renet, WSS reference |
| Clients | 2, 16, 50, 100 where hardware permits |
| Tick rate | 30 Hz, 60 Hz |
| Network | Local, 50 ms RTT, 150 ms RTT, existing rough-network profile |
| Packet loss | 0%, 1%, 5%, 20% stress |
| Workload | Idle, movement, frequent state changes, initial full state, reconnect burst |
| World size | Small fixture, existing 400-entity fixture, representative game world |

Use identical world seeds, inputs, interest settings, replication cadence and build profile.

Separate server and bot workloads. Pin or isolate CPU resources where practical. Warm up, measure for at least five minutes, and repeat each important configuration at least five times.

### Collect

| Metric | Measurement |
|---|---|
| Wire bytes per client | Actual UDP packets or wire capture in both directions |
| CPU | Server CPU time and transport-specific processing |
| Tick budget | p50, p95, p99 server tick duration |
| Latency | Input-to-authoritative-effect and snapshot age |
| Prediction quality | Corrections per second, correction distance and visible displacement |
| Join | Time to first usable authoritative state |
| Reliability | Disconnects, retry counts, control completion |
| Memory | Peak and steady queue bytes, transport channel memory |
| Datagram size | Distribution and evidence of IP fragmentation |
| Browser impact | WSS latency and native performance while mixed |

### Proposed decision gate

For the agreed reference machine and a 50-player, 60 Hz fixture:

- All functional and authentication tests must pass.
- The p99 server simulation plus networking time must remain within 16.67 ms.
- No sustained growth in per-peer queues.
- No loss-induced failure to converge in the existing rough-network scenario.
- Renet CPU and wire usage should each be within approximately 20% of the custom UDP baseline for the representative workload.
- The p95 authoritative update delay should increase by no more than one simulation tick under comparable conditions.

These percentages are starting criteria for the owner to approve. They are not expected benchmark results.

**Decision rule:**

- If secure renet passes the gates, make it the default native Internet transport. Deprecate custom UDP and remove it after an agreed migration period unless a concrete use case remains.
- If custom UDP has a material advantage for trusted LAN or constrained deployments, retain it behind an explicit feature with documented limitations.
- If renet misses the performance target, profile and tune it before considering another transport. Keep unauthenticated UDP out of automatic public-network fallback.

**Acceptance:** `examples/net_game` runs encrypted native multiplayer, refuses invalid credentials, passes the existing rough-network requirements and admits browser and native clients to the same simulation.

---

# 3. Physics in multiplayer

## 3.1 Recommended default

**The server simulates authoritative dynamic physics. Clients render authoritative results and optionally predict their own kinematic character.**

This provides a useful default for both existing physics plugins without requiring complete cross-platform determinism.

| Physics feature | Server | Default client |
|---|---|---|
| Dynamic rigid bodies | Simulate | Interpolate authoritative poses |
| Stacks and collisions | Simulate | Present results |
| Joints and breakage | Simulate | Present replicated state and effects |
| Explosions and applied impulses | Simulate | Present confirmed effects |
| Gameplay sensors | Decide events | Receive confirmed outcomes |
| Local kinematic character | Simulate and validate | Optional motor prediction |
| Other characters | Simulate | Interpolate |
| Static collision geometry | Authoritative collision world | Local query representation when predicting |
| Cosmetic debris | Optional | May simulate locally |
| Camera and particles | As needed | Local presentation |

Prediction is enabled per gameplay feature. It is never automatically enabled by adding the physics plugin.

## 3.2 What the current multiplayer runtime can replay

`M/plugin.rs:28-33,122-185,193-264` establishes the network scheduling phases.

Important existing behaviors:

- Network receive occurs early.
- Input simulation uses a dedicated simulation callback.
- Server replication captures state late in the fixed update.
- Clients present interpolated and smoothed state separately.
- Replicated types can be marked predicted.
- Resources can be included in prediction history through cloning.

`M/server.rs:330-356` applies validated input and simulation to avatars.

`M/client.rs:345-403,420-483,559-630` handles authoritative state, comparison against history, restoration and replay.

`M/history.rs:13-79` uses bounded history with a current 128-tick capacity.

The critical architectural fact is that **replay invokes the registered avatar simulation callback**. It does not rerun every fixed-stage engine system.

The Rapier plugins have their own scheduling:

- `P3/plugin.rs:87-158` performs force processing, synchronization, stepping, writeback and event handling.
- `P2/plugin.rs:67-140` performs corresponding 2D work and velocity scheduling.
- `crates/core/src/engine/init.rs:140-151` contains the core fixed-stage velocity systems.

Therefore, marking a rigid-body transform predicted would not reproduce the complete physics evolution during reconciliation.

That shortcut must be explicitly rejected in the API documentation.

## 3.3 Crate architecture

Create an optional integration crate.

```text
crates/net-physics/
    Cargo.toml
    src/
        lib.rs
        config.rs
        authority.rs
        presentation.rs
        replication.rs
        motor/
            mod.rs
            dim2.rs
            dim3.rs
        static_world/
            mod.rs
            dim2.rs
            dim3.rs
        experimental/
            mod.rs
            rollback.rs
```

Dependency graph:

```text
             core
           ↗   ↑   ↖
multiplayer  physics2d  physics3d
        ↖       ↑       ↗
             net-physics
```

The integration crate depends on multiplayer and whichever physics dimensions are enabled.

```toml
[features]
default = []
dim2 = ["dep:efeengine-physics2d"]
dim3 = ["dep:efeengine-physics3d"]
experimental-rollback = []
```

The dependency names above illustrate the intended feature mapping. Use the actual workspace package names when implementing.

No multiplayer dependency in either physics crate. No physics dependency in core or the base multiplayer crate.

## 3.4 Public API

```rust
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PhysicsNetMode {
    #[default]
    Authoritative,
    PredictLocalCharacter,
}

pub struct NetPhysicsConfig {
    pub mode: PhysicsNetMode,
    pub max_extrapolation_ticks: u8,
    pub teleport_distance: f32,
    pub correction_time: Duration,
}

pub struct NetPhysics2dPlugin {
    pub config: NetPhysicsConfig,
}

pub struct NetPhysics3dPlugin {
    pub config: NetPhysicsConfig,
}

pub struct NetworkBody;

pub struct PredictedCharacter;

pub struct CosmeticPhysics;
```

Register these as plugins, resources and components using the repository's existing plugin model.

A game explicitly registers the authoritative pose component for the relevant dimension.

```rust
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetworkPose2d {
    pub x: f32,
    pub y: f32,
    pub angle: f32,
    pub discontinuity: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetworkPose3d {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub discontinuity: u32,
}
```

Implement the existing component and script-type requirements using the established component registration mechanisms.

Expose simple composition functions for predicted character games.

```rust
pub fn predict_character_2d(
    motor: &mut CharacterMotor2d,
    input: CharacterInput2d,
    collision: &StaticCollision2d,
    dt: f32,
) -> MotorResult2d;

pub fn predict_character_3d(
    motor: &mut CharacterMotor3d,
    input: CharacterInput3d,
    collision: &StaticCollision3d,
    dt: f32,
) -> MotorResult3d;
```

The game's existing network simulation callback invokes these functions alongside its other predicted gameplay.

The integration plugin must not silently replace the game's registered simulation callback.

### Interpolation extension

Add an optional typed interpolation function to replication registration.

```rust
impl Replication {
    pub fn set_interpolator<T>(
        &mut self,
        interpolate: fn(T, T, f32) -> T,
    ) -> Result<(), RegistrationError>
    where
        T: Component + ScriptType + Copy;
}
```

The registration type and error should follow the existing replication API convention.

Use this for pose interpolation, and store the erased implementation with the type registry.

`M/replication/mod.rs:14-51,78-107` and `M/interpolation.rs:99-108,144-159` are the relevant integration points.

The normal protocol numeric interpolation in `P/schema.rs:139-163` is insufficient for quaternion interpolation and angle wraparound.

## 3.5 Authoritative body replication

### State representation

Replicate world-space pose after the server physics writeback.

Use the existing network entity identity and replication encoding. Avoid sending:

- Rapier handles.
- Island indices.
- Engine-local entity handles.
- Contact manifolds.
- Pointer-based or platform-specific layouts.

The proposed raw pose component sizes are:

| Component | Raw data size |
|---|---:|
| `NetworkPose2d` | 16 bytes |
| `NetworkPose3d` | 32 bytes |

Actual network usage depends on the existing delta codec, change detection, interest management and packet headers.

Add optional velocity components for games requiring bounded extrapolation. Do not require them for ordinary interpolation.

A `discontinuity` counter changes on teleport, respawn or an authoritative correction that must snap immediately.

### Server order

```text
Receive and validate inputs
    ↓
Simulate gameplay and character motors
    ↓
Synchronize authoritative physics
    ↓
Step Rapier
    ↓
Write back positions and gameplay contacts
    ↓
Capture NetworkPose components
    ↓
Existing network snapshot capture
```

The capture system must run after the physics plugin's writeback and before multiplayer's final capture.

### Client order

```text
Receive authoritative snapshot
    ↓
Update replication mirror and history
    ↓
Interpolate remote NetworkPose values
    ↓
Apply presentation transforms
    ↓
Transform propagation and rendering
```

Do not attach ordinary simulated dynamic-body components to a remotely presented body unless it belongs to an explicitly separate query or cosmetic world.

Otherwise the local physics plugin could overwrite the authoritative presentation each fixed tick.

Coordinate presentation with the engine's transform interpolation and the physics plugins' `PreviousTransform` behavior to avoid applying two smoothing passes.

### Rotation and interpolation

- 2D angles take the shortest wrapped path.
- 3D quaternion interpolation uses normalized shortest-path interpolation.
- A changed discontinuity counter snaps.
- Invalid, nonfinite or near-zero quaternions are rejected or replaced with a documented safe value.
- Interpolation never blends two unrelated respawn generations.

Existing 3D interpolation helpers are in `crates/core/src/engine/components/spatial.rs:64-93`. The 2D physics implementation has corresponding shortest-angle behavior in `P2/components.rs:520-525`.

The current network smoothing implementation is specialized around 2D transforms. See `M/smoothing.rs:61-84,116-129`.

Add dimension-specific presentation offsets for 3D. Apply them to rendering only.

### Local unpredicted bodies

The current interpolation logic excludes an owning client in relevant paths. See `M/replication/mirror.rs:99-146` and `M/interpolation.rs:99-108`.

Ensure an owner whose physics component is **not predicted** still receives authoritative updates. It can use the latest authoritative pose or the normal interpolation buffer according to game configuration.

Ownership alone must not suppress authoritative physics.

### Interest management

The existing default interest facility is oriented around 2D positions. See `M/server.rs:49-56`.

Provide a 3D interest implementation or explicit game callback using replicated world positions. Until then, a 3D game must use an intentional all-visible or game-defined policy.

## 3.6 Predictable character subset

Both physics implementations already expose useful building blocks.

- `P2/world.rs:577-638` and `P3/world.rs:587-645` distinguish pure character movement from movement that can push bodies.
- `P2/query.rs:92-98` and `P3/query.rs:92-98` support fixed-body filtering.
- `P2/sync.rs:22-32` and `P3/sync.rs:29-49` expose synchronization needed for query worlds.
- `P2/character_move.rs:1-9` contains special 2D movement behavior.
- `P3/character.rs:225-260` and `P3/character_cast.rs:1-20` handle parts of 3D character movement.

These make a pure, static-world character prediction path practical.

### Motor state

The motor must contain every mutable value which affects the next predicted tick.

Example 2D layout:

```rust
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CharacterMotor2d {
    pub position: [f32; 2],
    pub velocity: [f32; 2],
    pub grounded: u32,
    pub jumps_left: u32,
    pub coyote_ticks: u32,
    pub jump_buffer_ticks: u32,
    pub flags: u32,
    pub discontinuity: u32,
}
```

This example occupies 40 bytes.

A 3D motor adds the required position and velocity axes, orientation or facing state, and any movement-mode fields used by the game.

Use explicit integer flags and tick counters. Avoid platform-dependent layout and hidden padding in replicated components.

The current character scripting implementations already store movement information such as vertical speed and jump state. See `P2/scripting/character.rs:97-138` and `P3/scripting/character.rs:103-143` from the initial review.

Move the authoritative predicted values into the motor state or provide a direct adapter. Do not run a separate script-side motor which evolves independently.

### Static collision world

Build a read-only collision resource from:

- The same level collision assets.
- Stable, sorted collider identifiers.
- The same collision groups and material settings.
- The same character shape.
- The same scale and gravity.
- The same movement parameters.
- The same game content version.

The 2D unit conversion is particularly important. See `P2/world.rs:28-48`.

Build and synchronize this collision world once per loaded level or geometry epoch. Avoid rebuilding it for every movement query or replayed tick.

Static collision detection should use the same pure character-query implementation on the server and client.

Make these parameters part of the game content compatibility identity checked during connection.

### Supported prediction features

| Feature | Initial support |
|---|---|
| Ground movement | Yes |
| Static slopes | Yes |
| Static stairs | Yes, using the same controller settings |
| Jumping and gravity | Yes |
| Static one-way platforms | Yes, after matching 2D tests |
| Coyote time and jump buffering | Yes, stored in motor state |
| Pushing dynamic bodies | Server only |
| Moving platforms | Server only initially |
| Player-player collision | Server only initially |
| Dynamic elevators, vehicles and ropes | Server only |
| Character impacts causing damage | Server only |
| Deterministic moving platforms | Possible later with tick-addressable replicated trajectories |

The server may maintain a kinematic proxy for interactions with dynamic bodies.

The motor drives that proxy before the authoritative physics step. The proxy must not independently integrate the motor's movement a second time.

## 3.7 Character reconciliation and rollback

Use the existing multiplayer prediction history.

For simulation tick `t`:

```text
motor[t+1] =
    simulate_motor(
        motor[t],
        validated_input[t],
        static_collision,
        fixed_dt
    )
```

On receipt of authoritative state for tick `t`:

1. Find the client's recorded motor state for tick `t`.
2. Compare it to the authoritative motor component.
3. Restore the authoritative motor state.
4. Restore any other required predicted state from the corresponding authoritative snapshot.
5. Replay saved inputs strictly newer than `t`.
6. Write the corrected current motor pose.
7. Preserve a temporary visual correction offset.
8. Suppress repeated gameplay effects during replay.

The existing replay path already distinguishes simulation from replay in `M/sim.rs:9-30`.

### State ownership

`M/client.rs:420-483` restores predicted resources from local history when available. Restoring a locally predicted resource is only valid when its value at the authoritative tick is known to remain correct.

Put authoritative motor state in predicted replicated components. Keep the static query world immutable and outside history.

Use `predict_resource` only for genuinely replayable, bounded state. Ensure absent resources or components can be removed when the historical state requires absence. `M/history.rs:46-79` needs explicit tests for this case.

### Float comparisons

The existing reconciliation compares encoded component state.

A tiny floating-point deviation can therefore cause frequent replay. Start with deterministic canonicalization at the state boundary:

- Reject NaNs and infinities.
- Normalize negative zero where relevant.
- Normalize orientation.
- Quantize position or velocity only when the gameplay tolerances are explicitly defined.

Use the same canonicalization before server replication and history capture.

Do not introduce a global approximate equality rule that hides meaningful divergence in unrelated predicted components.

### Effects

Replay must not duplicate:

- Sounds.
- Visual bursts.
- Score changes.
- Damage.
- Pickup consumption.
- Network messages.
- Script events.

Game effects should use the existing replay-aware simulation context. Confirmed server effects should carry stable identifiers when duplicate suppression is required.

### Missing history

The current 128-tick history represents approximately:

- 2.13 seconds at 60 Hz.
- 4.27 seconds at 30 Hz.

When the authoritative correction is outside the retained history, or the static collision world has changed:

- Perform a hard authoritative reset.
- Drop incompatible predicted history.
- Rebuild the necessary static state.
- Resume prediction from the new valid baseline.

Use the protocol's wrap-safe tick ordering for all comparisons.

### Memory cost

For the example 40-byte motor:

```text
128 ticks × 40 bytes = 5,120 bytes per predicted character
```

This excludes input data, vector allocation overhead, component metadata and the replication mirror.

The important property is that the data volume scales with the local predicted character state, independently of the number of dynamic rigid bodies in the world.

## 3.8 Rapier snapshots and complete-world rollback

### Why the existing snapshot facilities are insufficient

`crates/core/src/engine/scene/snapshot.rs:14-39,90-100,139-173` provides scene reconstruction behavior.

It does not establish a complete rewindable multiplayer physics boundary. Restoring a scene can recreate entities and does not automatically restore every backend resource, pending queue, network history or transient solver state.

Likewise, cloning replicated transforms will not restore Rapier's contact and constraint evolution.

### What a complete physics snapshot would need

The physics wrappers contain significantly more state than public rigid-body components.

See `P2/world.rs:89-123,246-271` and `P3/world.rs:48-92,224-256`.

A useful rollback snapshot needs to cover the following.

| Layer | Required state |
|---|---|
| Rapier bodies | Body arenas, generations, sleeping state, velocities and forces |
| Colliders | Collider arenas, parent relationships and collision filtering |
| Solver | Relevant island, contact, broad-phase and narrow-phase state |
| Constraints | Impulse and multibody joint sets, motors and limits |
| Simulation | Gravity, integration parameters, tick and substep configuration |
| Engine bindings | Entity-to-handle and handle-to-entity mappings |
| Plugin state | Pending impulses, break state, event queues, teleports and one-way-platform state |
| Gameplay | Inputs for every interacting predicted object and relevant mutable gameplay state |
| Identity | Stable entity mapping, spawn/despawn history and generation validity |

Avoid transporting raw Rust memory or assuming that serializing every field in a wrapper produces a valid snapshot.

### Experimental API

Keep capture and restore dimension-specific inside the physics crates, behind an optional feature.

```rust
pub struct PhysicsSnapshot2d {
    // Opaque, same-build physics state.
}

pub struct PhysicsSnapshot3d {
    // Opaque, same-build physics state.
}

pub fn capture_snapshot(
    world: &PhysicsWorld,
) -> Result<PhysicsSnapshot, SnapshotError>;

pub fn restore_snapshot(
    world: &mut PhysicsWorld,
    snapshot: &PhysicsSnapshot,
) -> Result<(), SnapshotError>;
```

Provide corresponding functions in each dimension's module to avoid a core dependency or cross-dimensional type hierarchy.

The integration experiment owns a bounded ring:

```rust
pub struct RollbackFrame<S> {
    pub tick: u32,
    pub geometry_epoch: u32,
    pub physics: S,
    pub gameplay: GameRollbackState,
}
```

Capture at a precise post-step boundary after writeback and relevant queue processing.

### Serialization

Both physics crates use Rapier 0.36.1 in the reviewed checkout. See their `Cargo.toml:8-18` and `Cargo.lock:4508-4531`.

The existing configuration does not establish an engine-wide snapshot serializer.

Rapier provides [serialization support](https://rapier.rs/docs/user_guides/rust/serialization/) through its optional `serde-serialize` feature.

The installed Rapier 0.36.1 source reviewed at `src/pipeline/physics_world.rs:63-95` excludes reconstructible pipeline and CCD-working objects from ordinary serialization. Recreate such scratch state according to the exact backend version and test the restored next-step behavior.

Two experimental implementations are worth measuring:

1. In-memory clones of the required backend state, where supported.
2. Bounded serialization into preallocated ring buffers.

Add an explicit same-build snapshot header for serialized experiments.

```text
magic
snapshot schema version
dimension
Rapier version and feature fingerprint
game build / content fingerprint
geometry epoch
simulation tick
payload length
payload
```

Initially allow trusted local snapshots only. Do not accept a serialized Rapier world supplied by a remote client.

### The missing authoritative seed problem

A client that restores its own old physics snapshot and overlays a few corrected body poses still has incorrect contact caches, impulses and other interacting state.

A genuine full-world rollback architecture would need one of:

- Complete authoritative state checkpoints.
- Deterministic lockstep from a shared valid checkpoint.
- A carefully isolated prediction region with a defined authoritative boundary.

The existing replication system does not provide that complete seed automatically.

This is the main reason to defer full dynamic-world prediction.

### Cost model

For history length `H`, snapshot size `S`, simulation tick rate `F`, and correction depth `D`:

```text
history memory ≈ H × S
capture bandwidth ≈ F × S
replay CPU ≈ D × full_world_step_cost
```

Illustrative examples for 128 snapshots at 60 Hz:

| Snapshot size | History memory | Capture bandwidth |
|---:|---:|---:|
| 256 KiB | 32 MiB | 15 MiB/s |
| 1 MiB | 128 MiB | 60 MiB/s |
| 4 MiB | 512 MiB | 240 MiB/s |

These exclude serialization allocations and other game history.

At a hypothetical 2 ms full-world step, replaying 12 ticks would use about 24 ms before rendering or networking.

Those figures are arithmetic examples. Actual Rapier snapshot sizes and step costs remain unmeasured.

## 3.9 `enhanced-determinism`

`ROADMAP.md:404` says that `enhanced-determinism` excludes SIMD.

That statement should be qualified for the installed dependency versions.

The reviewed Rapier 0.36.1 source at `src/lib.rs:19-22` specifically checks the incompatible `simd8` combination. The reviewed Parry 0.31.1 source at `src/lib.rs:83-109` still contains four-wide floating-point configuration.

A blanket statement that every SIMD optimization disappears is too strong.

Consult the corresponding [Rapier determinism documentation](https://rapier.rs/docs/user_guides/rust/determinism/) alongside the version-pinned source when implementing the benchmark.

`enhanced-determinism` also does not remove nondeterminism introduced by the surrounding game, input order, entity iteration, callbacks, floating-point code outside Rapier or differing simulation settings.

### Benchmark configurations

For both dimensions test:

1. Current default settings.
2. `enhanced-determinism` enabled.
3. Any separately supported SIMD configuration that the project considers enabling.

Record the actual Cargo feature graph for each build. Do not accidentally benchmark a unified set of features.

### Platforms

- Native x86-64.
- Native ARM64 where available.
- wasm32 browser.
- Browser builds with and without supported SIMD options where practical.

Cross-platform results remain unverified until these builds run.

### Fixtures

- Resting and collapsing stacks.
- Contact-heavy dynamic pile.
- Joint chain with motors and breaking.
- Character movement over static slopes and stairs.
- 2D one-way platforms.
- Character interactions with dynamic bodies.
- Sensor and collision event ordering.
- Impulse and explosion fixture.
- Snapshot restore followed by repeated identical inputs.

Fix the following inputs:

- Initial insertion order.
- Collision geometry.
- Timestep and substeps.
- Solver parameters.
- Random seeds.
- Controller parameters.
- Input sequence.
- Stable entity ordering.

Run at least 10,000 ticks per deterministic fixture and compare canonicalized state at each tick.

### Metrics

| Metric | Purpose |
|---|---|
| First diverging tick | Detect deterministic disagreement |
| Exact canonical state hash | Evaluate bit-level repeatability |
| Position and velocity error | Measure gameplay-scale disagreement |
| Character correction rate | Determine practical prediction value |
| p50/p95/p99 step time | Measure CPU cost |
| Snapshot size and restore time | Evaluate rollback viability |
| Browser frame rate and long frames | Measure player-visible impact |
| Binary and Wasm download size | Measure deployment cost |

### Recommended enablement rule

Leave `enhanced-determinism` opt-in initially.

Enable it for a game profile when the controlled benchmark shows a useful decrease in divergence or corrections and an acceptable performance cost.

A reasonable initial review threshold is a 10% increase in representative physics CPU time. The owner should approve a different threshold for games with strict competitive simulation needs.

## 3.10 Physics acceptance

The authoritative default is accepted when:

- Both dimensions can replicate dynamic body poses.
- The browser and native client correctly present stacks, joints and character movement.
- Remote bodies are not accidentally stepped twice.
- Teleports and respawns snap correctly.
- Authoritative sensor outcomes reach Büke once.
- The game can run a headless authoritative physics server.

The optional character mode is accepted when:

- Local movement responds without waiting for the network round trip.
- Replay uses exactly the same motor function on the client and server.
- The existing rough-network convergence scenario passes.
- A static slope, jump and platform fixture converges after deliberate corrections.
- Old history, geometry changes and disconnects recover safely.
- Replay produces no duplicate gameplay events.

Complete-world rollback remains experimental until it demonstrates valid restore-and-replay behavior and measured costs on representative worlds.

---

# 4. Native mods — N0 through N5

## 4.1 Audit of the existing design document

`docs/NATIVE_MODS.md:3-19` describes native libraries as typed providers and says nothing is built yet.

The dynamic native loader and native consent flow are still planned. Several underlying facilities already exist and should be reused.

### Corrections to the document

| Existing document claim or assumption | Current code and recommended correction |
|---|---|
| Nothing is built | Package validation, policy grants, permission presets, typed providers, dependency resolution, interpreter/JIT integration and reload already exist. |
| Permission levels must start from scratch | `S/packages/preset.rs:1-25,79-126` already provides `Restricted`, `Visual`, `Trusted` and explicit namespace allowlists. Add risk descriptions and content-bound consent on top of them. |
| Add `Engine::inspect_mod` and `Engine::load_mod(bytes, grant)` | Existing raw `load_mod` takes module bytes and `ModOptions`. Package loading is a separate path. Use free functions and `Scripting` or extended load-input types. See `S/mods.rs:343-377` and `crates/core/src/engine/mod_api.rs:69-87,102-130`. |
| `Grant` is the complete consent record | Current `Grant` contains namespaces, budgets, memory, component limits, JIT, Büke limits and shaders. It has no package or native-library binding. See `S/types.rs:313-363`. |
| Raw descriptor generation during packing | Loading a library to read its descriptor can execute code before consent. Use an SDK-generated declarative sidecar. |
| Native library plus EFA glue in the same provider namespace | Existing package and interface rules prevent a provider from resolving its own namespace as an ordinary external dependency. Use a provider package and a separate dependent glue package. |
| Native-only package can omit the VM module | `F/package.rs:39-99` currently requires `module.efvm`. Keep a valid module containing the fallback or verified provider stubs. |
| `[[provide]]` example is complete | Provider metadata includes documentation and implementation mapping. Reuse the actual parser and interface rules in `crates/efa/src/mod_folder.rs:195-216` and `crates/efevm/src/module.rs:167-207`. |
| Provide calls charge the caller | Current copied-provider calls calculate units in `S/provides.rs:244-250`. The provider invocation charges the executing provider module in `S/host.rs:780-792`. Native accounting needs an explicit decision. |
| Generated guest header is `efe_guest.h` from `cgen.rs` | The generator in `crates/efescript/src/cgen.rs:1-10` generates API declarations for `efe_api.h`. Keep the native ABI header separate and reuse type-generation logic. |
| Catching Rust panics always prevents process failure | The workspace release configuration uses panic abort. See `Cargo.toml:116-121`. Aborting panics cannot be caught by `catch_unwind`. |
| Unload closes the dynamic library | Unloading foreign code can leave dangling pointers, callbacks, thread-local state and executing threads. Prefer logical unload with the image pinned until process exit. |
| Helper process protects against malicious native code | A child process provides crash isolation. Security isolation also needs OS-enforced restrictions on filesystem, network, handles and privileges. |
| Add a Scripts debug tab | The tab exists in `crates/ui/src/debug_menu.rs:189-207,355-386`. Extend its data and rendering in a separate module. |
| Existing `scripting/native.rs` is a native mod loader | `S/native.rs:1-20` handles existing generated/JIT/AOT machinery. It is not a third-party dynamic-library loader. |

The current `PresetPolicy` also explicitly documents that host filesystem access is unavailable to ordinary engine mods. See `S/packages/preset.rs:21-25`.

A native library runs outside those VM guarantees. A `Trusted` preset must never silently authorize native execution.

## 4.2 Target architecture

Keep native functionality as a typed provider.

```text
Büke / EFA / translated Wasm caller
    │
Typed import fastmath.dot
    │
Existing provider registry and interface validation
    │
Provider implementation
    ├── EFVM fallback
    ├── In-process native library
    └── Isolated helper process
```

A provider's public type signature remains identical in each mode.

Recommended crate structure:

```text
crates/
    efe-native-abi/
    efe-native/
    efe-native-macros/
    efe-native-host/
    efe-native-helper/
```

Responsibilities:

| Crate | Responsibility |
|---|---|
| `efe-native-abi` | Stable format constants, bounded descriptor and call-message definitions |
| `efe-native` | Rust author SDK and generated type support |
| `efe-native-macros` | Export attribute and module descriptor generation |
| `efe-native-host` | Native plugin, target selection, dynamic loading, process supervisor |
| `efe-native-helper` | Small separate executable loading one approved library |

`efe-native-host` may depend on core. Core must not depend on `efe-native-host`, `libloading`, or a sandbox implementation.

Keep unsafe FFI confined to the native host and SDK boundary. `crates/efevm/src/lib.rs:36` and `crates/efemod/src/lib.rs:58` retain their unsafe-code prohibitions.

---

## 4.3 N0 — inspection and content-bound consent

### Existing foundation

`S/packages.rs:47-101` defines `ModRequest`, `ModPolicy` and default policy behavior.

`S/packages.rs:261-310` performs negotiation, namespace checks and component quota checks.

`S/packages.rs:313-327` provides `check_package`, which performs several policy and asset checks but does not resolve all dependencies or link the module.

It is useful for game preflight. It is not a pure package inspection function because it invokes mutable policy and handler machinery.

`S/types.rs:365-385` already stores a BLAKE3 content hash and `user_provided` provenance.

Reuse those mechanisms.

### Public API

Add pure package inspection in `efemod`.

```rust
pub struct ModInspection {
    pub manifest: Manifest,
    pub package_hash: [u8; 32],
    pub imports: Vec<ImportRequest>,
    pub provides: Vec<ProvideSummary>,
    pub systems: Vec<SystemDecl>,
    pub native: Option<NativeInspection>,
    pub warnings: Vec<InspectionWarning>,
}

pub fn inspect_mod(
    bytes: &[u8],
    limits: &ReadLimits,
) -> Result<ModInspection, PackageError>;
```

Inspection performs bounded decoding and validation. It must not:

- Execute EFVM initialization.
- Execute native code.
- Open a dynamic library.
- Invoke a game policy.
- Install assets.
- Register providers.
- Write files.

Add an explicit host-side authorization record.

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeMode {
    Off,
    WasmOnly,
    Helper,
    InProcess,
}

pub struct BoundConsent {
    pub package_hash: [u8; 32],
    pub request_hash: [u8; 32],
    pub game_id: String,
    pub mod_id: String,
    pub grant: Grant,
    pub native_mode: NativeMode,
    pub native_library_hash: Option<[u8; 32]>,
    pub native_target: Option<String>,
    pub dependencies: Vec<ApprovedDependency>,
}
```

A consent builder should create this record from the inspected package and explicit game decisions.

```rust
pub fn approve_mod(
    inspection: &ModInspection,
    decision: ConsentDecision,
) -> Result<BoundConsent, ConsentError>;

pub fn load_approved_mod(
    engine: &mut Engine,
    bytes: &[u8],
    consent: &BoundConsent,
) -> Result<ModuleId, ModError>;
```

The latter is a free function. Implement it through an approved `LoadInput` variant and the existing package-load pipeline, or through the existing scripting access mechanism.

`crates/core/src/engine/mod_api.rs:9-16` already exposes scripting access.

Avoid adding methods to `Engine`.

### Permission model

Preserve the current script `Grant` fields, including the existing rule that user-provided mods cannot enable JIT simply by requesting it.

Add a capability catalog:

```rust
pub enum RiskLevel {
    Normal,
    Dangerous,
    EngineOnly,
}

pub struct CapabilityInfo {
    pub id: String,
    pub risk: RiskLevel,
    pub description: String,
}
```

The catalog supplies engine-written explanations. The game renders those explanations in its own UI.

Keep the current presets:

| Preset | Intended use |
|---|---|
| Restricted | Small, explicitly permitted script surface |
| Visual | Restricted plus approved visual capabilities |
| Trusted | Existing broader gameplay/plugin namespaces and selected shader capabilities |

These presets remain ceilings on script capabilities. A native permission requires an independent decision.

For native mode, use the dedicated capability `native:<package-id>`. Do not implement it through ordinary namespace-prefix matching.

### Consent validation

Recompute and compare:

1. Exact package content hash.
2. Package id and target game.
3. Canonical requested capabilities and interface.
4. Approved dependency identities.
5. Effective grant and limits.
6. Chosen execution mode.
7. Native target and exact selected image hash.
8. Current host policy and availability.

Use the existing BLAKE3 package hash for consistency with `S/types.rs:374-376`.

Any newly requested capability, changed package, changed selected library or changed approved dependency requires renewed approval.

For a consent-based load, required capabilities must be explicitly covered. Keep the current ordinary preset behavior for legacy script-only loading, including its distinction between denied imports and optional shader permissions.

### All load paths

Make approval verification part of the common package negotiation path, covering:

- Direct package bytes.
- Registered mod sources.
- Mod directories and folders.
- Package watcher reload.
- Explicit reload.
- Dependent rebuild.
- Recovery and rollback.
- Retained-package reinstallation.

`S/packages.rs:350-372,428-466,751-774` and `S/load.rs:115-137,172-175` are important paths.

Current source provenance is helpful for enforcing JIT restrictions. It is insufficient as proof that a dynamic library is trusted.

A native load always requires explicit approval or an operator-established shipped-content digest allowlist.

### N0 acceptance

- An application making no load calls executes no mods.
- Inspection does not execute code or install assets.
- A changed byte invalidates approval.
- An expanded permission request invalidates approval.
- An undeclared or changed native implementation cannot be selected.
- A script-only `PresetPolicy::trusted()` does not grant native execution.
- A previously approved package cannot substitute an unapproved dependency.
- Native-disabled builds compile and reject unsupported native execution cleanly.

---

## 4.4 N1 — SDK, descriptor and package format

### Package representation

Introduce package format 3.

```toml
[mod]
id = "fastmath"
version = "1.0.0"

[native]
abi = 1
required = false
fallback = "fastmath.wasm"
descriptor = "fastmath.efnative.json"

[[native.library]]
target = "x86_64-unknown-linux-gnu"
path = "native/x86_64-unknown-linux-gnu/libfastmath.so"
blake3 = "..."

[[native.library]]
target = "x86_64-pc-windows-msvc"
path = "native/x86_64-pc-windows-msvc/fastmath.dll"
blake3 = "..."
```

The `fallback` field is a source build input. The packer translates that Wasm module into `module.efvm` before producing the package.

The package contains:

```text
manifest.json
module.efvm
native/descriptor.json
native/<target>/<library>
assets/...
```

The package manifest records:

- ABI version.
- Native requirement.
- Whether a functioning VM fallback exists.
- Descriptor hash.
- Target triples.
- Canonical paths.
- Library content hashes.

Use BLAKE3 to match the repository's existing content-identity implementation. If an owner requirement demands SHA-256, provide a versioned hash-algorithm identifier and implement that alternative in the native tooling without adding a core dependency.

### Provider package and glue

The provider package owns `fastmath.dot`.

A separate gameplay package depends on `fastmath` and calls it through the normal typed interface.

```text
arena_logic
    └── dependency fastmath
            ├── native implementation
            └── EFVM fallback
```

This respects the existing namespace and dependency graph.

If there is no fallback, generate a validated EFVM provider stub with the exact interface and a deterministic unavailable-provider trap. It preserves the structural role of `module.efvm`.

For version 1 of native support, restrict native provider packages to pure computational providers. Keep gameplay systems and world access in their dependent script packages.

The format can represent systems and native metadata together for future use without requiring the initial native host to permit every combination.

### Descriptor

Use a deterministic descriptor sidecar generated during the SDK build.

```json
{
  "abi": 1,
  "id": "fastmath",
  "version": "1.0.0",
  "functions": [
    {
      "id": 0,
      "name": "dot",
      "doc": "Return the dot product.",
      "params": [
        {"name": "a", "type": "&Vec3"},
        {"name": "b", "type": "&Vec3"}
      ],
      "results": [
        {"name": "result", "type": "f32"}
      ]
    }
  ],
  "layouts": [
    {
      "name": "Vec3",
      "size": 12,
      "alignment": 4,
      "layout_hash": "..."
    }
  ]
}
```

Require canonical function ids and a deterministic layout hash covering field names, types, offsets, sizes and alignment.

The existing provide-interface verifier already contains useful restrictions in `crates/efevm/src/verify.rs:278-330`. The current interface definitions are in `crates/efevm/src/api/types.rs:15-43` and `api/interface.rs:94-106`.

Reuse the existing interface as the canonical script-visible schema.

### ABI recommendation

Use two stable C exports with caller-owned buffers.

```c
uint32_t efe_native_describe_v1(
    uint8_t *out,
    uint32_t capacity,
    uint32_t *written
);

uint32_t efe_native_call_v1(
    uint32_t function_id,
    const uint8_t *input,
    uint32_t input_len,
    uint8_t *output,
    uint32_t output_capacity,
    uint32_t *output_len
);
```

Proposed C-visible descriptor header:

```c
typedef struct {
    uint32_t abi_version;
    uint32_t descriptor_size;
    uint32_t function_count;
    uint32_t flags;
} EfeNativeModule;
```

Use a similarly fixed-width `EfeNativeFn` representation for descriptor entries with offsets into a bounded descriptor buffer.

Avoid pointers to arbitrary library-owned descriptor arrays. IDs and offsets are easier to validate and reuse across a helper-process boundary.

Specify:

- Little-endian wire values.
- C calling convention.
- Fixed-width integers.
- No Rust `String`, `Vec`, references or trait objects crossing the ABI.
- No allocator ownership transfer.
- No exceptions or unwinding through the ABI.
- Explicit input and output limits.
- Explicit error status codes.
- No arbitrary callbacks in ABI version 1.

Suggested limits for the initial implementation:

| Item | Proposed cap |
|---|---:|
| Descriptor | 64 KiB |
| Functions | 256 |
| Individual call input | 1 MiB |
| Individual call output | 1 MiB |
| Native libraries per target | 1 initially |
| Total native package data | Within existing package limits |

The existing archive limits in `F/limits.rs:31-44` should remain effective. Any change needed for large native artifacts requires separate review.

### SDK

Keep the author experience close to the original document.

```rust
#[efe_native::export(doc = "Return the dot product.")]
fn dot(a: &Vec3, b: &Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

efe_native::module!("fastmath", "1.0.0");
```

The SDK generates:

- Portable type definitions from the API index.
- Checked argument decoding.
- Buffer-based result encoding.
- The two exported ABI functions.
- A build-time descriptor sidecar.
- ABI size and alignment assertions.

Provide a C/C++ header with equivalent registration macros and a matching descriptor-generation tool.

Reuse `crates/efescript/src/cgen.rs:1-10` and `rustgen.rs:1-17` for the type-generation logic.

### Packing security

`efescript pack` must read the sidecar and library bytes without loading them.

The [libloading documentation](https://docs.rs/libloading/latest/libloading/struct.Library.html) explains that loading libraries can execute initialization routines.

Reading a descriptor through `dlopen` during inspection or packing could execute arbitrary library code before consent or on a developer's build machine.

After native execution is approved, query the runtime descriptor and compare it exactly against the packaged sidecar and verified EFVM interface.

### N1 acceptance

- Rust and C fixtures produce matching typed descriptors.
- Packing and inspection never execute a test library constructor.
- Descriptor generation is deterministic.
- Duplicate function ids, missing docs, unresolved layouts and incompatible types fail.
- Path traversal, duplicate normalized paths, target mismatches and hash mismatches fail.
- Format 1 and 2 packages remain readable.
- Older runtimes reject format 3.

---

## 4.5 N2 — in-process loader and provider dispatch

### Dependency inversion

Core owns a safe external-provider interface.

```rust
pub trait ExternalProvider: Send {
    fn descriptor(&self) -> &ProviderDescriptor;

    fn call(
        &mut self,
        function: u32,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, ProviderError>;
}

pub trait ExternalProviderFactory: Send + Sync {
    fn prepare(
        &self,
        request: &ApprovedProviderRequest<'_>,
    ) -> Result<Box<dyn ExternalProvider>, ProviderError>;
}
```

Use data types already available to core or add safe value types to its existing `efemod` dependency.

The native host plugin installs the implementation through existing scripting access.

```rust
impl Scripting {
    pub fn set_external_provider_factory(
        &mut self,
        factory: Box<dyn ExternalProviderFactory>,
    );
}
```

This is a method on `Scripting`, permitted by the architectural guardrails.

The host implementation resides in `efe-native-host`. Core never opens a library.

### Preparation order

1. Decode and validate the complete package.
2. Resolve dependencies and policy.
3. Verify content-bound consent.
4. Determine the selected target and execution mode.
5. Check the exact selected library bytes.
6. Stage an immutable copy in a private, host-controlled location.
7. Verify that the image being opened matches the approved content.
8. Load the image.
9. Obtain the runtime descriptor.
10. Compare the complete semantic interface.
11. Construct the provider instance.
12. Commit the provider and the existing registry entries together.

Loading code can already have side effects by step 8. Descriptor comparison is an ABI validation measure. It cannot make an untrusted library safe.

### Native library search and replacement risks

The native host must own extraction and loading policy.

- Reject absolute and parent-relative package paths.
- Reject ambiguous or duplicate filenames.
- Avoid shared writable extraction directories.
- Restrict dynamically loaded dependencies.
- Prefer explicitly resolved absolute paths and platform-supported restricted search modes.
- Avoid reopening a user-controlled path after verification.
- Use a unique content-addressed image path for each approved version.
- Handle Windows DLL dependency search explicitly.

Microsoft's [Dynamic-Link Library Security guidance](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-security) is relevant to the Windows implementation.

The approved image hash alone does not authenticate every transitively loaded system or bundled library. Establish a dependency policy before supporting bundled shared-library dependencies.

### Typed provider registration

Reuse the registry precheck and registration machinery in `S/mods.rs:399-479`.

The execution target becomes a module-local implementation choice.

```rust
pub(crate) enum ProviderBackend {
    Vm,
    External(Box<dyn ExternalProvider>),
}
```

Keep the existing host registry closure associated with provider module and function identity.

This preserves:

- Script import names.
- API-index visibility.
- Existing caller verification.
- Module ownership.
- Dependency closures and scheduling lanes.
- Reload and unload dependency checks.

Strengthen reload signature comparisons to include original types, memory direction and struct layouts. Equivalent lowered VM slots alone are insufficient to prove ABI compatibility.

### Call ABI

`S/provides.rs:59-113,144-250` already builds metadata and handles checked argument copies.

Reuse its scalar and memory validation.

| Value | Native representation |
|---|---|
| `i32`, `i64`, `f32`, `f64` | Fixed-width typed values |
| `str` | Validated UTF-8, input only |
| `bytes` | Bounded copied in/out region |
| `&Struct` | Bounded region with verified layout |
| Scalar return | Fixed-width result |
| VM pointers | Never exposed directly |

For native calls, construct an engine-owned input buffer containing value slots and checked offsets into copied data.

Call the native provider with temporary buffers. Validate the entire result before copying anything back to the caller.

Preserve the current left-to-right argument handling and existing copy-back ordering for overlapping arguments.

A trap or invalid output must result in zero copy-back.

### Budgets

The existing VM provider implementation uses:

```text
units = 1 + floor((bytes_in + bytes_out) / 256)
```

See `S/provides.rs:244-248`.

Retain that provider-side accounting as the initial native accounting baseline and charge a small caller-side host invocation fee if necessary to bound repeated cross-provider requests. Document the distinction and test both counters.

For external providers, additionally track:

- Calls per frame.
- Input and output bytes.
- Rejected calls.
- Elapsed execution time.
- Timeouts for helper mode.

A VM instruction budget cannot preempt an in-process C function running forever. A measured execution-time quota can refuse the next call but cannot safely interrupt an existing one.

### Panics and faults

The Rust SDK can use `catch_unwind` when built with unwinding enabled.

The [Rust `catch_unwind` documentation](https://doc.rust-lang.org/std/panic/fn.catch_unwind.html) explicitly limits what it can recover.

An aborting panic, memory corruption, segmentation fault or hostile library can terminate or compromise the host.

The native SDK must therefore:

- Document panic-strategy requirements.
- Convert recoverable Rust panics into explicit status codes where possible.
- Require C++ exceptions to be caught before crossing the ABI boundary.
- Never advertise panic catching as crash isolation.

### Reload and unload

Use logical unload.

1. Stop dispatching new calls to the old provider.
2. Wait for active calls to finish at a safe phase boundary.
3. Remove the registry's logical provider bindings using existing dependency rules.
4. Drop the module's provider instance.
5. Preserve the loaded image until process exit.

For reload, prepare and validate the new approved image before switching dispatch.

Reject incompatible signatures unless the explicit dependent-reload operation is able to rebuild and validate the full dependency group.

Disallow library-created background threads and callbacks in ABI v1 as an authoring contract. An in-process hostile library can violate that contract, which is another reason to restrict this mode to trusted images.

Track the number and total size of pinned images. After a configured development reload limit, require a process restart.

### N2 acceptance

- Rust and C providers work through ordinary EFA imports.
- Büke callers resolve the same generated interface.
- Interpreter and permitted JIT callers produce identical results.
- Scalar, string, bytes and struct fixtures pass.
- Invalid output length and layout mismatch trap without partial writes.
- A changed hash fails before dynamic loading.
- A constructor-marker fixture confirms that unapproved libraries never execute.
- Reload with the same schema switches implementations safely.
- An incompatible schema is refused before registry replacement.
- Unload cannot leave callable stale pointers.
- Native loading is absent from wasm32 builds.

---

## 4.6 N3 — Wasm fallback

The repository already translates Wasm mods to EFVM. Keep that execution architecture.

### Selection rules

| Environment and decision | Selected implementation |
|---|---|
| Browser with fallback | EFVM fallback |
| Browser without fallback, optional native | Verified unavailable-provider stub |
| Browser without fallback, required native | Refuse package |
| Native host with `WasmOnly` | EFVM fallback or refusal if absent |
| Native host with `Off` | No native execution, use optional fallback when allowed |
| Native host with approved helper | Exact approved helper image |
| Native host with approved in-process mode | Exact approved native image |
| Missing native target | Fallback when package policy permits |
| Changed image hash | Refuse and require new approval |

Define `required = true` precisely in the format specification. I recommend it mean that a working native implementation is mandatory. A portable package should use `required = false` and supply a valid fallback.

A native execution failure after selecting and starting an approved implementation should surface as an error. Avoid silently switching to another implementation mid-session.

### Fallback packing

Compile the Wasm implementation during packing.

```text
source Wasm
    ↓ efe-wasm translator
verified module.efvm
    ↓ packed into format 3
interpreter or permitted JIT
```

This allows browser builds to consume pretranslated modules without runtime native compilation.

Validate that the fallback's exported provider interface exactly matches the packaged descriptor.

A script-only player mod keeps the existing user-provided JIT restriction even when its fallback originated from a native SDK.

### N3 acceptance

- The same example package produces matching outputs in VM, in-process and helper modes where available.
- A real browser loads the packed fallback.
- A missing target selects the documented outcome.
- A missing optional implementation traps deterministically.
- A required native provider fails clearly on unsupported platforms.
- No native host dependency enters the browser build.

---

## 4.7 N4 — helper process

This milestone has two separate goals.

1. Keep the game alive after a native crash or hang.
2. Restrict what a third-party native library can access.

Process separation addresses the first goal. The second requires operating-system security facilities.

### Process model

Run one supervised helper process per loaded native library.

```text
Game process
    │ bounded private pipe
    ▼
efe-native-helper
    │ approved descriptor and native image
    ▼
Third-party native library
```

The helper must start under the intended restrictions before opening the library. Otherwise static constructors execute outside the isolation policy.

### Protocol

Use a versioned, length-prefixed binary protocol.

```text
magic          4 bytes  "EFNH"
version        u16
message_kind   u16
request_id     u64
payload_len    u32
payload        bounded bytes
```

Suggested messages:

| Message | Payload |
|---|---|
| `Hello` | ABI version and expected provider identity |
| `Describe` | Verified descriptor response |
| `Call` | Function id, input bytes, output cap |
| `Result` | Status, output length and output bytes |
| `Error` | Bounded error classification |
| `Shutdown` | Empty or bounded reason |

Reuse the exact N1 input and output layout.

The supervisor checks:

- Message type and length before allocation.
- Request identity.
- Single outstanding synchronous call per provider initially.
- Descriptor fingerprint.
- Output size.
- Protocol state.
- Deadline and process liveness.

### Supervisor API

```rust
pub struct HelperPolicy {
    pub startup_timeout: Duration,
    pub call_timeout: Duration,
    pub max_message_bytes: usize,
    pub max_calls_per_frame: u32,
    pub max_output_bytes_per_frame: usize,
}

pub struct HelperSupervisor {
    // Private process and pipe state.
}

impl HelperSupervisor {
    pub fn start(
        request: &ApprovedProviderRequest<'_>,
        policy: HelperPolicy,
    ) -> Result<Self, ProviderError>;

    pub fn shutdown(&mut self)
        -> Result<(), ProviderError>;
}
```

Use the platform process boundary or extend it narrowly. `crates/platform/src/process.rs:17` is relevant.

A process created through ordinary Rust commands inherits environment configuration by default. See the [Rust process command documentation](https://doc.rust-lang.org/std/process/struct.Command.html).

Explicitly clear the environment, control inherited handles, and set a designated working directory.

### Isolation policy

For third-party native code require:

- A restricted user or equivalent sandbox identity.
- No inherited game secrets or unnecessary handles.
- No network access unless independently approved.
- No arbitrary filesystem access.
- No unrestricted process spawning.
- CPU, memory, output and runtime limits.
- Termination of the helper's process tree on timeout.
- Controlled, bounded and sanitized diagnostics.
- A fail-closed result if the required isolation is unavailable.

Potential platform mechanisms include Linux namespaces and syscall restrictions, Windows restricted tokens and job/process isolation, and the applicable macOS sandboxing facilities.

The exact platform recipes have not been verified or prototyped in this checkout. They require a dedicated security review and platform tests before advertising support for untrusted native mods.

### Failure behavior

On crash, invalid response or timeout:

1. Return a provider failure to the current script call.
2. Do not copy partial results into the VM.
3. Terminate remaining helper processes for that provider.
4. Mark the provider unavailable.
5. Preserve game operation where possible.
6. Require fresh approval before restarting after an unexpected termination.

Avoid automatic restart loops.

Synchronous requests must have bounded waits. A helper that repeatedly approaches its timeout can still harm frame latency. Benchmark its median and tail latency before allowing hot per-frame math workloads.

### N4 acceptance

- Crashing helper leaves the engine operational.
- Hanging helper is terminated within a bounded deadline.
- Oversized, truncated and mismatched replies fail safely.
- No inherited credentials or unnecessary open handles are visible to the test helper.
- Sandbox denial tests cover attempted filesystem, network and child-process access for each supported platform.
- A platform lacking the required confinement refuses untrusted helper execution.
- The independent helper benchmark reports call latencies for scalar, 1 KiB and larger payloads.

---

## 4.8 N5 — game-facing consent and observability

Extend the existing Scripts debug tab and provide an example game consent dialog.

Keep both outside the core loader.

### Consent screen

Display the inspected package data:

- Mod name, identifier and version.
- Source or installation provenance.
- Requested script capabilities.
- Requested dangerous shader capabilities.
- Dependency changes.
- Native library target and abbreviated digest.
- Selected execution mode.
- Whether a VM fallback is available.
- Changes from any previously approved version.

Offer the applicable decisions:

- Deny.
- Run the VM fallback.
- Run in an available isolated helper.
- Explicitly approve trusted in-process execution.

For in-process execution, explain that the library can access the game process and any data available to it.

The game must control the dialog. `inspect_mod` and the loader never open UI.

### Debug API

```rust
pub struct ProviderStats {
    pub module: ModuleId,
    pub mode: NativeMode,
    pub calls: u64,
    pub refused_calls: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub total_time: Duration,
    pub max_call_time: Duration,
    pub last_error: Option<String>,
    pub available: bool,
}

impl Scripting {
    pub fn provider_stats(&self) -> Vec<ProviderStats>;
}
```

Add the statistics to a dedicated UI module consumed by the existing debug menu.

`crates/ui/src/debug_menu.rs` is already well beyond the intended file-size range. Do not add a large native-provider panel directly to that file.

### Revocation

- Prevent future calls immediately after the current safe invocation boundary.
- Terminate an approved helper.
- Remove the package or return it to an approved fallback through a controlled reload.
- Remove any persisted approval.
- Explain that prior in-process native execution cannot be undone and may require restarting the game.

### Multiplayer policy

A server may advertise required content hashes and interfaces.

The client must independently authorize native execution. A server instruction or mod download must never create native consent.

For competitive games, define an allowed authoritative mod set and protocol-compatible client content profile. Native providers affecting server gameplay must be operator-approved.

### N5 acceptance

- The example demonstrates inspection, denial, fallback selection and explicit approval.
- Changing approved content presents a new consent decision.
- Debug data distinguishes VM, in-process and helper execution.
- Sensitive credentials and complete native secrets never appear in diagnostics.
- A headless game can use the same loader without UI dependencies.
- Browser UI offers only supported non-native modes.

---

# 5. Implementation work packages

## 5.1 Coordination rules

Each work package has an owner for its files. Coders can work in parallel when their file ownership and prerequisite contracts are independent.

Shared high-conflict files require ordered changes.

| Shared area | Coordination |
|---|---|
| `crates/efemod/src/manifest.rs` | System format 2 first, native format 3 afterward |
| `S/types.rs` | One scripting integration owner merges changes to shared types |
| `S/host.rs` | System-plan work first, provider backend work after the slot contract stabilizes |
| `S/packages.rs` | Extract smaller modules first, then separate system validation and consent work |
| Workspace `Cargo.toml`, `Cargo.lock` | One integration owner merges dependency changes |
| `M/plugin.rs` | Preserve scheduling constants and coordinate physics extension points |
| `examples/net_game` | Transport and physics changes use separate fixtures or ordered integration |
| Documentation generation | One final integration pass after public APIs stabilize |

The implementation should split large modules by responsibility before exceeding the guardrail.

Recommended early extractions:

- `crates/efa/src/mod_folder.rs` into parsing, build, provider and system modules.
- `S/packages.rs` into inspection, authorization, folder, reload and package lifecycle modules as needed.
- `S/mods.rs` into interface registration, replacement and watch handling.
- `crates/ui/src/debug_menu.rs` into panel modules.
- Physics rollback experiments into separate files from the existing worlds.

No package should introduce a new dependency cycle merely to avoid moving shared data definitions.

## 5.2 Foundation and system sides

| ID | Owned files | Depends on | Parallelism | Acceptance |
|---|---|---|---|---|
| **A0 — contracts and file splits** | `crates/efa/src/mod_folder*`, selected `S/packages*` and `S/mods*`, affected `structure.md` | None | Can run alongside networking and physics investigations | Existing behavior and public API unchanged. Large implementation files have clear ownership boundaries. |
| **A1 — shared side types and format 2** | `F/systems.rs`, `F/manifest.rs`, `F/package.rs`, `F/lib.rs`, `crates/efemod/tests/`, `M/side.rs`, `M/lib.rs` | None | Parallel with A0 and A2 | One `Role` resource type. Format 1 golden bytes preserved. Format 2 validated and round-tripped. |
| **A2 — Büke declaration compiler** | `B/class/`, `B/check/`, `B/codegen/`, `B/compile.rs`, Büke tests | Agreed system declaration contract | Parallel with A0 and A1 | Decorated functions and classes generate valid ordered exports. Invalid usage diagnosed. Existing scripts remain compatible. |
| **A3 — folder and package integration** | Extracted `crates/efa/src/mod_folder/systems.rs`, build adapter, `crates/efescript/src/pack.rs`, CLI inspection | A0, A1, A2 | Parallel with A4 after contracts stabilize | CLI, cached folder and package builds produce equivalent declarations for Büke, EFA and Wasm. |
| **A4 — scheduler and task inheritance** | `S/system.rs`, `S/host.rs`, `S/buke_tasks.rs`, new `S/system_plan.rs`, `crates/buke-rt/src/task.rs`, raw `ModOptions` integration | A1 and A0 boundaries | Parallel with A3 | Role matrix passes. One module budget. No disabled-system task resumes. Existing dependency lanes remain valid. |
| **A5 — reload integration** | `S/packages/` reload and folder adapters, `S/reload.rs`, `S/cache.rs`, `S/buke_meta.rs`, source-watch integration | A3, A4 | Sequential after runtime and packaging | Metadata-only reload works. Old plan survives invalid replacement. Attached scripts rebind safely. |
| **A6 — end-to-end sides tests** | New core integration tests, `crates/efemod/tests/`, example mod fixtures | A5 | Test fixtures can start earlier | Complete role, language, package, runtime and reload matrix passes on native and supported browser paths. |

## 5.3 Networking

| ID | Owned files | Depends on | Parallelism | Acceptance |
|---|---|---|---|---|
| **B0 — transport contract tests** | New `crates/multiplayer/tests/transport_contract/`, extracted proxy and UDP fixtures | None | Independent | Existing UDP passes reusable suite. UDP-only assertions remain separate. |
| **B1 — framing and queue corrections** | `M/transport/mod.rs`, `M/transport/framing.rs`, `M/link.rs`, `M/server.rs`, `M/client.rs`, relevant `P/` decoding limits | B0 contract | Parallel with B3/B4 using agreed signatures | Per-peer framing works. Whole messages avoid EFEN fragmentation. Oversized legal baseline cannot stall permanently. |
| **B2 — room propagation and mux** | `M/transport/mux.rs`, `M/rooms/pipe.rs`, `M/rooms/server.rs`, `M/rooms/client.rs`, existing example mux migration | B1 API | Parallel with B3 | Mixed peer limits preserved. Room headers counted once. Fair polling and collision-free routing. |
| **B3 — secure renet adapter** | `M/transport/renet/`, multiplayer feature definitions, narrow platform socket adapter | B1 contract, dependency approval | Parallel with B2 and B4 | Encrypted bidirectional transport passes contract suite, idle, close, backpressure and large-message tests. |
| **B4 — credential issuer** | Separate backend or `examples/net_game/issuer/`, admission fixtures, token configuration | Agreed admission format | Parallel with B1–B3 | Valid tokens connect. Invalid, expired and replayed admissions fail. No client secret leakage. |
| **B5 — browser admission** | `M/transport/admission.rs`, `M/transport/websocket.rs`, browser example credential acquisition | B4 contract | Parallel with B2/B3 | One-use admission, origin checks, bounded pre-authentication behavior and protected WSS deployment example. |
| **B6 — mixed server integration** | `examples/net_game/src/server.rs`, `client.rs`, configuration and test harness | B2–B5 | Sequential integration | Native and browser clients play in the same authoritative world and room. |
| **B7 — rough network and benchmark** | `examples/net_game/tests/rough_network.rs`, `crates/multiplayer/examples/bot_load.rs`, benchmark tools and report | B6 | Independent testing once integrated | Equivalent scenarios pass, actual wire metrics collected and retention recommendation produced. |

Do not remove the existing UDP implementation during B1–B6. B7 supplies the evidence for that decision.

## 5.4 Physics

| ID | Owned files | Depends on | Parallelism | Acceptance |
|---|---|---|---|---|
| **C0 — prediction and interpolation extension points** | `M/replication/`, `M/interpolation.rs`, `M/history.rs`, targeted reconciliation tests | None, coordinate public API with B1 | Parallel with networking transport adapters | Typed interpolation works, owner without prediction receives state, component/resource absence and history gaps have tests. |
| **C1 — authoritative physics integration** | New `crates/net-physics/src/{lib,config,authority,replication,presentation}.rs` | C0, workspace registration | Parallel with C2/C3 | Both dimensions replicate server poses with correct order, teleport handling and single presentation smoothing. |
| **C2 — predicted 2D character** | `net-physics/src/motor/dim2.rs`, `static_world/dim2.rs`, focused `P2/` query adapter improvements | Motor API and C0 | Parallel with C3 | Static slopes, one-way geometry, jumping, replay and scale consistency pass. |
| **C3 — predicted 3D character** | `net-physics/src/motor/dim3.rs`, `static_world/dim3.rs`, focused `P3/` query adapter improvements | Motor API and C0 | Parallel with C2 | Static stairs, slopes, jumping and replay pass using the same server/client motor. |
| **C4 — physics multiplayer fixture** | Separate multiplayer physics example and integration tests | C1–C3 | Parallel with C5 | Native and browser clients show server physics and predict the local character without duplicate effects. |
| **C5 — determinism benchmark** | Separate `physics2d` and `physics3d` benchmark fixtures, feature configurations, benchmark report | None | Independent of networking and native mods | Reproducible CPU, divergence and browser measurements for enabled and disabled configurations. |
| **C6 — experimental snapshot benchmark** | `P2/snapshot.rs`, `P3/snapshot.rs`, `net-physics/src/experimental/` | C5 baseline and explicit experiment scope | Optional parallel research | Snapshot-restore-next-step equivalence proven for fixtures. Memory, capture and replay costs measured. |

C6 is not a release dependency for ordinary multiplayer physics.

## 5.5 Native mods

| ID | Owned files | Depends on | Parallelism | Acceptance |
|---|---|---|---|---|
| **D0 — N0 inspection and consent** | `F/inspection.rs`, `S/packages/consent.rs`, `S/packages/preset.rs` extensions, `S/types.rs`, package load and policy integration | A0, A1 contract | Can start independently in extracted modules. Shared scripting edits merge after A4/A5. | Pure inspection, bound consent and preflight on every package load path. Presets cannot authorize native execution. |
| **D1 — ABI specification and SDK** | `crates/efe-native-abi/`, `efe-native/`, `efe-native-macros/`, native C SDK and generation tools | Agreed ABI decisions | Parallel with D0 | Rust and C produce matching bounded descriptors and calls. No build-time library execution. |
| **D2 — format 3 and packer** | `F/native.rs`, `F/manifest.rs`, `F/package.rs`, extracted native folder parser, `efescript` packing integration | A3, D1 | Parallel with D0 after metadata contract | Native packages and EFVM fallback/stubs round-trip. Unsafe paths and metadata are rejected. |
| **D3 — external-provider seam** | `S/external_provider.rs`, `S/provides.rs`, `S/host.rs`, interface registration and reload modules | A4/A5, D0, D1 | Parallel with D4 using mock provider | Mock external implementation works through ordinary typed import calls. Copy-back and accounting tests pass. |
| **D4 — N2 native host** | `crates/efe-native-host/src/{plugin,loader,image,ffi}.rs`, platform-specific loader files | D0–D3 APIs | Native implementation can progress alongside D3 tests | Exact image hash, runtime descriptor matching, staged replacement, logical unload and trusted execution tests pass. |
| **D5 — N3 portable fallback** | `efe-wasm` integration fixtures, native package selection module, browser fixtures | D2 and D3 | Parallel with D4 | VM fallback and optional unavailable-provider behavior work on native and wasm32. |
| **D6 — N4 helper protocol** | `crates/efe-native-helper/`, `efe-native-host/src/helper/`, narrow platform process facilities | D1, D3 | Parallel with D4/D5 | Crash, hang, size, corruption and lifecycle tests pass without host termination. |
| **D7 — N4 OS security** | Platform-specific confinement modules, host sandbox policy, security tests | D6 and owner security decisions | Separate coders per OS after common policy stabilizes | Required isolation is enforced before library loading. Unsupported paths fail closed. |
| **D8 — N5 consent and debug UI** | `crates/ui/src/debug_menu/` extracted panel, example consent UI, provider statistics adapter | D0, D3, D5 | UI work can proceed against mock inspection results | Complete consent and revocation examples, correct mode reporting and no engine/UI dependency in server builds. |

D4 should remain disabled by default. D6 completing its crash tests does not authorize enabling third-party libraries before D7.

## 5.6 Final integration and documentation

| ID | Owned files | Depends on | Acceptance |
|---|---|---|---|
| **E0 — integration validation** | Workspace dependency files, platform checks, server dependency checks and CI matrix | Relevant completed work packages | No new core dependency, no cycles, no unsupported browser linkage, no client dependencies in server-only builds. |
| **E1 — documentation** | `ROADMAP.md`, `docs/MULTIPLAYER.md`, `docs/NATIVE_MODS.md`, `docs/MOD_LOADING.md`, `crates/efevm/MOD_PACKAGE.md`, affected `structure.md`, Büke and game wiki notes | Stable implementation APIs | Documents match actual implementation, supported modes, package versions, measured tradeoffs and security limitations. |
| **E2 — generated references** | Game wiki reference generation and architecture graph | E1 | Generated reference checks pass and public types, decorators and examples are discoverable. |

The game wiki update process is specified in `docs/gamewiki/SKILL.md:50-65`.

After implementation, run the documented reference-generation and verification commands, including:

```sh
GAMEWIKI_UPDATE=1 cargo test -p efeengine-gamewiki --test buke_reference
python3 docs/gamewiki/tools/gen_rust_reference.py
python3 docs/gamewiki/tools/gen_rust_reference.py --check
cargo test -p efeengine-gamewiki
```

Run the repository's existing server and platform boundary checks, including `scripts/check_server_deps.sh` and `scripts/check_platform_boundary.sh`. Extend the guarded crate list for new appropriate runtime crates.

Update the architecture graph using the repository's prescribed `graphify --update` workflow.

## 5.7 Suggested execution order

```text
Wave 1
    A0  File boundaries
    A1  Shared sides and package format 2
    A2  Büke compiler support
    B0  Transport contract tests
    C0  Replication extension points
    C5  Physics determinism benchmarks
    D1  Native ABI specification

Wave 2
    A3  Packaging
    A4  Scripting dispatch
    B1  Framing and queues
    B3  Renet adapter preparation
    B4  Issuer
    C1  Authoritative physics
    C2  2D character
    C3  3D character
    D0  Consent modules

Wave 3
    A5  Reload
    A6  System-side acceptance suite
    B2  Mux and rooms
    B3  Renet completion
    B5  Browser admission
    C4  Physics integration fixture
    D2  Native format 3
    D3  External-provider integration

Wave 4
    B6  Mixed native and browser server
    B7  Transport benchmark
    C6  Optional snapshot experiment
    D4  Trusted native host
    D5  Wasm fallback
    D6  Helper process

Wave 5
    D7  Operating-system confinement
    D8  Consent and diagnostics
    E0  Integration validation
    E1  Documentation
    E2  Generated references
```

The waves describe dependency order. Independent completed features can be merged and released earlier.

In particular, system sides, secure multiplayer, authoritative physics and VM-only consent need not wait for the native helper sandbox.

---

# Owner decisions (2026-12-31)

These override the recommendations below and in section 4.

1. Native mods are allowed through the permission system, in the game's process, on the native platforms. The owner accepts the risk. This includes mods by third parties: OS isolation (D6, D7) is no longer a precondition, only a later option.
2. How it is opened (derived from decision 1): native code is an own permission. No preset contains it, `trusted()` included; the game adds it in its policy. The approval is bound to the content hash, so a changed library asks again. Neither a server nor the mod itself can grant it. The message to the player says that the mod gets the same access to the computer as the game.
3. The native libraries and their symbol table (exports with typed signatures, one entry per platform) are stored in the `.efmod`.
   Per platform the library itself is either embedded in the `.efmod`, or it stays a separate `.dll` / `.so` / `.dylib` and the `.efmod` holds only its hash (the mod author chooses). In both cases the symbol table and the hash are in the `.efmod`. Derived rules for the separate file: it is looked for only beside the `.efmod`, by a plain file name without a path; the bytes that were hashed are the bytes that are loaded (a private copy, so nobody can swap the file in between); a missing file or a wrong hash is an error that names the file and both hashes, never a silent fallback to another library.
4. Büke can be the glue: a mod's script loads and unloads its own native part by function calls and calls its symbols. Unloading ends the calls and frees the mod's native state; the library image stays mapped until the game exits (S9).
5. Web: wanted if it proves practical, not promised: the mod ships a `.wasm` which the browser's own engine runs, instead of the translation to EFVM. Fallback stays EFVM.

# 6. Open decisions for the owner

## 6.1 Product and architecture decisions

| ID | Decision | Recommendation |
|---|---|---|
| **O1** | Shared home for `Role` and `Side` | Move the neutral values to `efemod::systems` and re-export the current multiplayer paths. |
| **O2** | Büke annotation spelling | Use `@server_system`, `@client_system`, `@hybrid_system`. Keep manifest sides spelled `Server`, `Client`, `Hybrid`. |
| **O3** | Module initialization | Keep shared initialization. Delay explicit per-side startup hooks until a game demonstrates the need. |
| **O4** | Mixed-side imports on headless hosts | Require linkable whole-module imports initially. Use portable game APIs for client-only operations. |
| **O5** | Package version progression | Use v1 for legacy, v2 for system declarations, v3 for native metadata. Fail closed on unsupported versions. |
| **O6** | Native network implementation | Select upstream renet 2.0.1 with renet_netcode 2.0.1. Preserve working WebSocket browser support. |
| **O7** | Browser transport redesign | Defer `renet2` until mixed-transport benchmark evidence demonstrates a reason to migrate. |
| **O8** | Custom UDP retention | Keep through the measured comparison. Remove or make explicitly opt-in after successful secure-renet adoption. |
| **O9** | Network performance thresholds | Start with the 50-client, 60 Hz reference fixture and approximately 20% transport overhead tolerance. |
| **O10** | Physics default | Authoritative dynamic physics and opt-in local static-world character prediction. |
| **O11** | Full Rapier rollback | Fund only the snapshot feasibility benchmark initially. Require a demonstrated gameplay need before production implementation. |
| **O12** | `enhanced-determinism` | Keep opt-in pending measured platform divergence and CPU results. |
| **O13** | Native package structure | Use a dedicated typed provider package with separate script glue. Preserve a valid EFVM module or stub in every package. |

## 6.2 Security decisions requiring explicit owner approval

These decisions affect the trust model of the engine and shipped games.

| ID | Risk | Recommendation |
|---|---|---|
| **S1** | An in-process native mod has the host process's privileges and memory access. | Permit only explicitly approved shipped or developer-controlled images. Disable by default. |
| **S2** | Package hashes establish content identity without proving publisher identity. | Use an operator-maintained digest allowlist initially. Require publisher signing before building a broadly distributed native-mod ecosystem. |
| **S3** | `PresetPolicy::trusted()` could be mistaken for native authorization. | Keep native approval separate and mandatory. Never infer it from a script preset. |
| **S4** | Dynamic-library constructors run during loading. | Prohibit loading during inspection and packing. Read declarative SDK sidecars instead. |
| **S5** | Native dependencies and DLL search may substitute unapproved code. | Restrict the first release to a single approved image with documented system dependencies. Add bundled dependency support only after the loader policy is reviewed. |
| **S6** | In-process faults, infinite loops and memory corruption cannot be contained by VM budgets. | Expose this limitation clearly. Keep third-party native code out of this mode. |
| **S7** | A plain helper has access to host resources under its process identity. | Require OS-backed sandboxing for untrusted providers. Fall back to the VM or refuse execution when unavailable. |
| **S8** | Sandbox implementation differs between operating systems. | Establish an explicit supported-platform matrix and independently validate each platform. Start with one supported native OS if necessary. |
| **S9** | Background threads and retained callbacks make native unload dangerous. | Prohibit callbacks and library-owned background threads in ABI v1. Pin loaded images until exit. |
| **S10** | A native mod update changes executable content. | Bind approval to exact package, library, target, dependency and mode identities. Require new approval after any relevant change. |
| **S11** | Multiplayer servers could induce players to execute downloaded native code. | Let servers advertise required content identities. Never permit automatic client-side native authorization. |
| **S12** | Compromise of a netcode private key permits unauthorized credential issuance. | Keep keys in server/backend secret storage. Separate development and production keys. Establish issuance, expiry, rotation and revocation procedures. |
| **S13** | Browser authentication may be weakened by permissive origin handling or shared credentials. | Require WSS, explicit browser origins and single-use admission tickets. Use the same account authorization as native players. |
| **S14** | Unloading a trusted native image cannot reverse its previous process-wide effects. | Make revocation stop future calls and communicate when a game restart is required. |
| **S15** | Native-call latency or helper failure could block the simulation. | Set explicit call limits and deadlines, measure tail latency and keep high-frequency gameplay logic in the VM or ordinary engine code unless the benchmark supports another choice. |

## 6.3 Recommended release boundaries

**Release 1 — portable multiplayer foundation**

- Per-system mod sides.
- Package format 2.
- Reliable metadata-aware hot reload.
- Secure native renet connections.
- Browser WSS admission on the same server.
- Authoritative physics replication.

**Release 2 — prediction and measured transport decisions**

- Opt-in predicted 2D and 3D characters.
- Determinism and correction measurements.
- A documented decision on custom UDP retention.
- Content-bound mod inspection and consent.

**Release 3 — explicitly trusted native providers**

- SDK and format 3.
- VM fallback.
- Approved in-process provider loading.
- Consent and diagnostic UI.

**Release 4 — third-party native support, conditional on security validation**

- Supervised helper process.
- Verified OS confinement on supported targets.
- A reviewed signing, publisher-trust and update policy.

The first two releases address the multiplayer and physics roadmap without making them dependent on native-code execution. Third-party native support remains gated by a demonstrated security boundary and an explicit owner decision.