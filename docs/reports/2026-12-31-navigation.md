# Navigation for efeengine

**Design proposal for roadmap issues [#19](https://github.com/efex50/efeengine/issues/19) and [#20](https://github.com/efex50/efeengine/issues/20)**

Repository revision reviewed: `37070ed48da8de46ed2ee4edb1e7d7f9737a2401`  
Design date: 31 December 2026  
Status: Proposed for implementation. The checkout remains unchanged.

## 1. Executive decision

Build **`efeengine-navigation`**, an opt-in plugin crate containing one navigation runtime and three geometry builders.

| Mode | Navigation representation | Geometry source |
|---|---|---|
| 3D ground navigation | Convex surface regions, portals and explicit traversal links | Static triangles, scene meshes or physics3d colliders |
| 2D top-down | Convex regions and portals | Authored polygons with holes, optionally physics2d obstacles |
| 2D platformer | Walkable surface intervals and directed traversal links | Physics2d colliders or authored surfaces and zones |

All three use the same graph, spatial lookup, agent filters, weighted A*, request scheduler, path representation, asset format, handles and diagnostics.

My recommendations are:

- Own the query runtime, including incremental A* and funnel smoothing.
- Own a conservative, tiled, incrementally executable geometry baker. Use `rerecast` as a comparison implementation during development.
- Keep physics, rendering, scripting and baking independently selectable.
- Bake separate meshes for materially different agent dimensions and movement abilities.
- Make fixed-tick work budgets deterministic. Keep asset loading and baking asynchronous.
- Return movement instructions to the game. The game retains control of characters, animation, combat and recovery.
- Defer crowd avoidance until the navigation and movement contracts are reliable.
- Ship authored graphs and convex meshes first, including both Rust and Büke queries. This gives existing games something useful before automatic baking is finished.

The main cost of this recommendation is ownership of geometry algorithms and their regression tests. The benefits are bounded execution on single-threaded wasm, predictable asset validation, and a common representation for all three modes.

---

## 2. Repository findings and constraints

### 2.1 Architectural requirements

The relevant guardrails are explicit in `CLAUDE.md:12-20`.

| Requirement | Design consequence |
|---|---|
| No new `Engine` fields or methods | Install navigation through `Plugin::build`, resources and scheduled systems. |
| Keep files under approximately 800–1,000 lines | Target 400–650 lines per module, with 800 as the review threshold. |
| No bidirectional module imports | Separate data, algorithms, adapters, orchestration and installation. |
| No new dependencies in core | Navigation owns all its dependencies and optional integrations. |
| Update the dependency graph after major refactoring | Include `graphify --update` and cycle review in final integration. |

`ROADMAP.md:416-420` specifically requests shared graph, A*, funnel and path design across the two dimensions, alongside optional 3D geometry baking, moving obstacles and platform traversal.

### 2.2 Existing engine integration points

| Existing behavior | Evidence | Navigation consequence |
|---|---|---|
| Plugins register systems and resources in `build` | `crates/core/src/engine/plugin.rs:11-23` | Standard plugin installation. |
| Plugin dependencies and duplicate names are checked | `crates/core/src/engine/systems.rs:21-39` | Optional adapters can declare required plugins. |
| Engine resources must be `Send + Sync + 'static` | `crates/core/src/engine/access.rs:32-36` | Keep non-`Sync` loading state in exclusive system closures or synchronized containers. |
| API registration closes when execution starts | `crates/core/src/engine/registration.rs:49-63` | Register components and `nav` during setup. |
| The engine runs PreUpdate, zero or more FixedUpdates, Update, PostUpdate, then RenderExtract | `crates/core/src/engine/frame.rs:82-106` | Separate simulation work from per-frame loading. |
| Maximum eight fixed steps per frame, default 60 Hz | `crates/core/src/engine/time.rs:6-13,125-144` | Bound catch-up work explicitly. |
| Default system ordering has intentional gaps | `crates/core/src/engine/order.rs:1-20` | Navigation can fit without modifying existing stages. |
| Physics crates disable core default features | `crates/physics2d/Cargo.toml:8-22`, `crates/physics3d/Cargo.toml:8-22` | Follow the same headless arrangement. |
| `client` enables SDL and GPU dependencies | `crates/core/Cargo.toml:69-78` | Rendering adapters must remain optional. |
| `MeshHandle` is client-only | `crates/core/src/engine/components.rs:52-60` | A dedicated server must be able to load navigation without visual meshes. |
| Runtime host access goes through the platform crate | `scripts/check_platform_boundary.sh:1-26` | Use platform files, time and workers. |

Neither physics crate nor render3d needs a dependency on navigation.

### 2.3 What Adana currently does

Adana is a valuable migration case because it already has a substantial game-specific AI and movement implementation.

- `ActiveMap` contains collision boxes, decorative geometry, spawn points, sites and waypoints. See `examples/adana1.6/src/map/mod.rs:184-234`.
- A waypoint contains a position, neighbors and tactical zone. Edges are inserted in both directions at `map/mod.rs:769-780`.
- Dust2 authors its waypoints and edges at `map/dust2.rs:322-359`. Assault does so at `map/assault.rs:258-292`.
- Nearest waypoint selection scans all waypoints by squared 3D distance, without checking physical reachability, at `map/mod.rs:606-617`.
- Bots select tactical destinations separately from pathfinding at `sim/bots.rs:374-416`.
- They calculate a path when empty or every 90 ticks, remove reached waypoints and steer toward the next one at `sim/bots.rs:266-295`.
- The search is unweighted BFS with fresh predecessor, visited and queue allocations. An unreachable goal produces `vec![goal]`. See `sim/bots.rs:418-453`.
- Stuck recovery starts strafing after 16 ticks without sufficient movement, attempts jumps every 20 ticks, and clears the path after 55 ticks. See `sim/bots.rs:297-313`.

I evaluated the authored graphs in memory using their existing positions and edge order.

| Scene | Vertices | Undirected edges | Connected vertices |
|---|---:|---:|---:|
| Dust2 | 23 | 27 | 23 |
| Assault | 19 | 26 | 19 |

Two examples demonstrate why weighted search is useful even before mesh generation.

| Scene and endpoints | Current BFS route | Length | Shortest geometric graph route | Length |
|---|---|---:|---|---:|
| Assault 13 → 11 | 13, 1, 10, 11 | 70.15 | 13, 14, 12, 11 | 29.18 |
| Dust2 3 → 9 | 3, 1, 0, 15, 13, 10, 9 | 108.73 | 3, 4, 5, 6, 7, 8, 9 | 55.83 |

These are measurements of the authored graphs. They do not establish that every edge is physically traversable.

The current graph test checks for isolated waypoints at `examples/adana1.6/tests/gameplay.rs:18-34`. The proposed tests will additionally check connectivity, optimal cost and physical traversal.

**Preserve tactical destination selection, aiming, combat, movement and recovery in Adana. Replace the route search and waypoint consumption logic when the game owner elects to migrate.**

---

## 3. Crate architecture

### 3.1 Packages

Create one runtime plugin crate and one optional native asset tool.

```text
crates/navigation/       efeengine-navigation
crates/nav-bake/         efe-nav-bake
examples/navigation/     demonstration and browser tests
```

The runtime crate includes lower-level APIs that can be used without installing its plugin. This permits tools and deterministic unit tests to operate directly on navigation data.

The asset tool can be built separately. It need not be compiled as part of ordinary game builds.

### 3.2 Cargo features

Proposed `crates/navigation/Cargo.toml` excerpt:

```toml
[package]
name = "efeengine-navigation"
version = "0.1.0"
edition = "2024"
license = "MIT"

[features]
default = []

assets = ["dep:blake3", "dep:efeengine-platform"]

bake = ["assets"]
bake3d = ["bake"]
top-down = ["bake"]
platformer = ["bake"]

physics2d = ["dep:efeengine-physics2d"]
physics3d = ["dep:efeengine-physics3d"]

scripts = []
debug-draw = []

draw2d = ["debug-draw", "efeengine-core/client"]
render3d = ["dep:efeengine-render3d"]
draw3d = ["debug-draw", "render3d"]
scene3d = ["bake3d", "render3d"]

[dependencies]
efeengine-core = { path = "../core", default-features = false }
efeengine-platform = { path = "../platform", optional = true }
efeengine-physics2d = { path = "../physics2d", optional = true }
efeengine-physics3d = { path = "../physics3d", optional = true }
efeengine-render3d = {
    path = "../render3d",
    optional = true,
    default-features = false
}
blake3 = {
    version = "1.8.7",
    default-features = false,
    features = ["std"],
    optional = true
}
thiserror = "2"

[lints]
workspace = true
```

The `scripts` feature registers the host namespace. Games select core's `buke` feature when they need the language runtime.

The physics adapters require the corresponding builder feature when used for geometry extraction. Enforce that at the adapter API boundary with `cfg` combinations.

BLAKE3 is already in this checkout at `Cargo.lock:493-501` and `crates/core/Cargo.toml:52-53`. Navigation declares its own dependency when needed.

### 3.3 Dependency graph

```text
game
 ├── efeengine-core
 ├── efeengine-navigation
 │    ├── efeengine-core (default-features = false)
 │    ├── efeengine-platform             optional
 │    ├── efeengine-physics2d            optional
 │    ├── efeengine-physics3d            optional
 │    └── efeengine-render3d             optional, client
 └── other existing plugins

efe-nav-bake
 └── efeengine-navigation
```

A game that has no navigation dependency gains no navigation systems, resources, component registrations, script functions, allocations or binary code.

A game that only loads a prebaked 3D map can use `features = ["assets"]`. It does not need the 3D baker, physics3d or render3d.

### 3.4 Internal layout

```text
crates/navigation/src/
├── lib.rs
├── error.rs
├── ids.rs
├── units.rs
├── config.rs
├── geometry/
│   ├── mod.rs
│   ├── predicates.rs
│   ├── projection.rs
│   ├── clipping.rs
│   ├── distance.rs
│   └── sweep2.rs
├── graph/
│   ├── mod.rs
│   ├── region.rs
│   ├── portal.rs
│   ├── link.rs
│   ├── builder.rs
│   ├── validate.rs
│   └── spatial.rs
├── query/
│   ├── mod.rs
│   ├── filter.rs
│   ├── heap.rs
│   ├── scratch.rs
│   ├── nearest.rs
│   ├── astar.rs
│   ├── corridor.rs
│   ├── funnel.rs
│   └── path.rs
├── bake/
│   ├── mod.rs
│   ├── input.rs
│   ├── canonical.rs
│   ├── jobs.rs
│   ├── tiles.rs
│   ├── ground3d/
│   │   ├── raster.rs
│   │   ├── spans.rs
│   │   ├── clearance.rs
│   │   ├── regions.rs
│   │   ├── polygons.rs
│   │   └── seams.rs
│   ├── topdown/
│   │   ├── rings.rs
│   │   ├── clearance.rs
│   │   └── regions.rs
│   └── platformer/
│       ├── surfaces.rs
│       ├── candidates.rs
│       ├── trajectory.rs
│       ├── clearance.rs
│       └── links.rs
├── asset/
│   ├── mod.rs
│   ├── format.rs
│   ├── decode.rs
│   ├── encode.rs
│   ├── validate.rs
│   └── stream.rs
├── runtime/
│   ├── mod.rs
│   ├── maps.rs
│   ├── requests.rs
│   ├── scheduler.rs
│   ├── obstacles.rs
│   ├── changes.rs
│   └── stats.rs
├── components.rs
├── agents.rs
├── adapters/
│   ├── physics2d.rs
│   ├── physics3d.rs
│   └── scene3d.rs
├── scripting/
│   ├── mod.rs
│   ├── state.rs
│   ├── handles.rs
│   ├── queries.rs
│   └── wire.rs
├── debug/
│   ├── mod.rs
│   ├── extract.rs
│   ├── draw2d.rs
│   └── draw3d.rs
└── plugin.rs
```

The import hierarchy, from lower to higher, is:

1. IDs, units, errors and configuration.
2. Geometry and immutable graph data.
3. Search, path data and builders.
4. Asset codecs and source adapters.
5. Runtime scheduling, map publication and obstacle changes.
6. ECS agents, scripting and debug bridges.
7. Plugin installation.

The graph module knows nothing about physics, assets, ECS or scripts. Builders produce graphs. They never call systems or mutate `Navigation`.

---

## 4. Existing navigation crates

I checked upstream documentation, manifests, release records and package metadata. The following comparison distinguishes published package size from linked game size.

### 4.1 Evaluation

| Candidate | Licence and maintenance evidence | Dependencies and scope | wasm32 evidence | Published size |
|---|---|---|---|---|
| **rerecast 1.0.0** | MIT OR Apache-2.0. Released 15 Nov 2026, following several releases in 2026. | Pure Rust Recast generation. The raw crate uses glam, bitflags, slotmap and thiserror. Bevy integration is separate. | `no_std` and `libm` options. Upstream considers 32-bit targets. Exact efeengine wasm builds unverified. | 79.8 KiB package, 357.9 kB unpacked source. |
| **recast-rs 0.1.0**, andriyDev | MIT bindings. Sparse release history. Its underlying sys crate 1.0.3 dates to Jan 2024. | Wraps C++ Recast through `recastnavigation-sys`, which uses bindgen, cc and CMake. Upstream Recast is Zlib. | Browser target build unverified. Cross-compiling the C++ library adds integration work. | Approximately 20 KB wrapper by secondary metadata, plus 1.24 MiB sys package. |
| **landmark 0.1.0**, wowemulation-dev/recast-rs | MIT OR Apache-2.0. Published 23 Feb 2026. Developing Rust port with additional workspace crates. | Pure Rust generator, glam, landmark-common, log, thiserror, web-time. No other engine required. | Explicit upstream `wasm32-unknown-unknown` instructions. Integration unverified. | 576.72 kB unpacked source. |
| **polyanya 0.18.0** | MIT OR Apache-2.0. October 2026 release. | Any-angle polygon search, layers and constrained triangulation. Uses geo, spade, glam, rstar and others. Default features include Recast integration. | Upstream advertises working wasm demos. | 1.89 MiB package. |
| **landmass 0.9.4** | MIT OR Apache-2.0. Released 12 Dec 2026. | Complete agent runtime with navigation islands, paths, animation links, steering and avoidance. Uses geo, dodgy_2d, kdtree, glam and slotmap. | Direct wasm32 support for this version unverified. | 102 KiB package, 626.9 kB unpacked source. |
| **vleue_navigator 0.17.0** | MIT OR Apache-2.0. Current manifest tracks Bevy 0.20. | Bevy plugin with Polyanya and optional Avian integrations. Requires Bevy mesh, camera, asset and logging features. | Upstream browser demos available. | 2 MiB package. |
| **Owned implementation** | MIT, maintained by efeengine. | Existing engine math, optional platform and existing workspace dependencies. | Both wasm variants become mandatory project tests. | Unknown until implemented and linked. |

Sources for the comparison:

- [rerecast package and release history](https://docs.rs/crate/rerecast/latest), [published package metadata](https://crates.io/crates/rerecast), [raw crate manifest](https://raw.githubusercontent.com/janhohenheim/rerecast/main/crates/rerecast/Cargo.toml), [workspace licence](https://raw.githubusercontent.com/janhohenheim/rerecast/main/Cargo.toml).
- [andriyDev/recast-rs](https://github.com/andriyDev/recast-rs), [binding manifest](https://raw.githubusercontent.com/andriyDev/recast-rs/main/Cargo.toml), [sys crate build dependencies](https://docs.rs/crate/recastnavigation-sys/latest), [sys package size](https://crates.io/crates/recastnavigation-sys), [wrapper size estimate](https://www.rustio.net/crate/recast-rs), [original Recast licence](https://github.com/recastnavigation/recastnavigation).
- [landmark package, dependencies and wasm instructions](https://docs.rs/crate/landmark/latest), [Rust port project documentation](https://recast-rs.readthedocs.io/en/latest/).
- [Polyanya features](https://docs.rs/polyanya/latest/polyanya/), [manifest](https://raw.githubusercontent.com/vleue/polyanya/main/Cargo.toml), [releases](https://github.com/vleue/polyanya/releases), [package size](https://crates.io/crates/polyanya).
- [landmass releases and dependencies](https://docs.rs/crate/landmass/latest), [runtime design](https://docs.rs/landmass/latest/landmass/), [package size](https://crates.io/crates/landmass).
- [vleue_navigator manifest](https://raw.githubusercontent.com/vleue/vleue_navigator/main/Cargo.toml), [features and demos](https://docs.rs/vleue_navigator/latest/vleue_navigator/), [package metadata](https://crates.io/crates/vleue_navigator).

**No candidate was compiled or benchmarked during this read-only review.** Package sizes include varying quantities of supporting material. They provide no reliable estimate of the final compressed wasm or native executable increase.

### 4.2 Selection

#### Shared runtime

Own it.

The required path model includes ordinary navigation, explicit directed actions, executable platform jumps, partial results, deterministic scheduling, script ownership and reusable request storage. These requirements are sufficiently specific to justify a small dedicated runtime.

Polyanya is attractive for optimal planar paths. Its search model would complicate a unified implementation with platformer actions, fixed work accounting and general link costs.

Landmass is attractive if crowd simulation becomes a priority. Adana already owns its movement and AI, and the proposed first release does not need a second agent simulation.

Vleue Navigator introduces an unnecessary engine dependency.

#### 3D generation

**Use `rerecast` as the principal reference and comparison implementation.**

Its lower-level APIs include heightfields, compact heightfields, erosion, region building, area marking and polygon output. See [rerecast's configuration](https://docs.rs/rerecast/latest/rerecast/struct.Config.html), [compact heightfield API](https://docs.rs/rerecast/latest/rerecast/struct.CompactHeightfield.html) and [polygon representation](https://docs.rs/rerecast/latest/rerecast/struct.PolygonNavmesh.html).

A small evaluation package should establish:

1. Whether a pinned raw `rerecast` builds in both wasm variants.
2. Its largest indivisible operation on pathological tiles.
3. Its generation cost and output quality for the fixed scenes below.
4. Whether its output can be normalized into the proposed graph without losing layer and seam information.
5. Whether a practical upstream contribution could provide resumable operations.

The default implementation proposed here is an owned, steppable span-based baker. A synchronous third-party stage that occasionally runs for 20 ms would violate the frame requirement even if the average tile time were excellent.

If the evaluation establishes that a pinned Rust implementation meets the same execution, validation and quality requirements, adopt it behind the builder interface and remove the corresponding owned implementation work. Keep the runtime and file format unchanged.

#### 2D geometry

The first builder uses conservative clearance testing and convex decomposition on a configurable grid.

For a later exact-vector backend, evaluate [i_overlay](https://github.com/iShape-Rust/iOverlay) for polygon operations and [spade](https://docs.rs/crate/spade/2.15.1) for constrained triangulation. Spade 2.15.1 is already present at `Cargo.lock:5393-5404`.

Spade's [constraint documentation](https://docs.rs/spade/latest/spade/struct.ConstrainedDelaunayTriangulation.html) requires constraints to avoid interior crossings. Input cleaning and intersection splitting would still belong to navigation.

---

## 5. Shared data model

### 5.1 Coordinates and units

Use the engine's `Vec2` and `Vec3` types at the Rust API boundary.

Internally, use quantized coordinates for topology, costs and deterministic queries.

| Mode | Navigation plane | Vertical coordinate | Position convention |
|---|---|---|---|
| Ground3D | XZ | Y | Feet |
| TopDown2D | XY | None | Agent center |
| Platform2D | X for walking intervals | Y | Feet |

For 2D asset records, store `z = 0`.

The initial 3D builder supports `+Y` up. Rotated gravity is a future extension. Physics3d itself has configurable up direction at `crates/physics3d/src/character.rs:23-54`.

Suggested precision:

- Metre-scale maps use a quantum of `1/1024` world unit.
- Pixel-scale maps use `1/32` world unit.
- Store a power-of-two quantum and map origin in the asset.
- Reject non-finite positions, invalid transforms and coordinates beyond the configured representable range.
- Use signed integer coordinates, checked wide arithmetic for predicates and squared distances, and explicitly defined rounding.

Quantization must happen once at source normalization. A loaded asset should use its stored integer coordinates directly.

`Physics2DConfig::length_unit` defaults to 32 world units per metre and its default gravity is `(0, -313.92)`. See `crates/physics2d/src/world.rs:27-69`. Navigation takes movement values in the game's world units and never assumes that one pixel is one metre.

### 5.2 Maps, profiles and revisions

A map represents one mode and one bake profile. Multiple profiles may share a logical level name.

```text
warehouse
 ├── infantry-standing
 ├── infantry-crouched
 └── heavy-unit
```

A profile contains the physical characteristics baked into the geometry.

A query filter contains the permissions, costs and actions allowed for an individual request.

Changing a faction's access to a door is a filter change. Increasing agent radius requires a compatible baked profile.

Initially require an exact profile match. Later, permit reuse of a more conservative profile when the containment relationship has been proved.

### 5.3 Graph representation

Use immutable, compact arrays.

```text
NavMesh
 ├── metadata
 ├── profile
 ├── tiles[]
 ├── vertices[]
 ├── regions[]
 ├── directed transitions[]
 ├── action records[]
 ├── detail surfaces[]
 ├── spatial index
 └── connectivity metadata
```

A region is one of:

- Convex polygon.
- Platform surface interval.
- Authored waypoint.

A transition is one of:

- Shared walkable portal.
- Step.
- Explicit directed link.
- Jump, drop, drop-through or ladder traversal.
- Authored graph edge.

Regions have stable indices and contiguous ranges of outgoing transitions. Store transitions in deterministic order.

A region's maximum vertex count is eight. Split larger convex polygons.

Do not store neighbor pointers, ECS entities, Rapier handles or GPU handles in serialized navigation data.

### 5.4 Areas and capabilities

Use up to 32 area types per map.

Suggested default assignments:

| ID | Meaning |
|---:|---|
| 0 | Ordinary ground |
| 1 | Mud |
| 2 | Water |
| 3 | Hazard |
| 4 | Crouch-only ground |
| 5 | Restricted ground |
| 6–31 | Game-defined |

An area can be excluded entirely or assigned a positive traversal multiplier.

Capabilities are a separate bitmask. Examples include jumping, dropping, climbing, crouching, opening doors and using lifts.

```rust
pub struct NavFilter {
    pub allowed_areas: u32,
    pub capabilities: u32,
    pub area_cost_q8: [u16; 32],
    pub max_link_cost: u64,
}
```

`256` represents cost `1.0`, `512` represents `2.0`.

For a permitted area, reject a zero multiplier. Use the allowed-area mask for impassable ground.

Avoid hard-coded game concepts such as counter-terrorist or merchant in the plugin. Games assign their own area and capability bits.

### 5.5 Generational references

Use opaque, generational IDs for mutable runtime objects.

```rust
pub struct MapId(/* private */);
pub struct RequestId(/* private */);
pub struct BakeId(/* private */);
pub struct ObstacleId(/* private */);
pub struct FilterId(/* private */);

pub struct RegionRef {
    pub map: MapId,
    pub tile: u32,
    pub tile_revision: u32,
    pub region: u32,
}
```

An ID contains a slot and generation. Removing a map or releasing a request invalidates the previous generation.

Never wrap a generation into a previously valid handle. Retire the slot on exhaustion.

Separate persistent authored identifiers from runtime handles. Authored links and zones use stable numeric IDs that can appear in assets, save-state descriptions and network messages.

---

## 6. Path queries

### 6.1 Nearest point

Nearest-point lookup is part of the shared API.

Build a deterministic spatial index over tiles and regions. A flat bounding-volume hierarchy per tile plus a coarse tile index is sufficient.

Procedure:

1. Reject malformed input.
2. Enumerate candidate tiles inside the caller's search extents.
3. Reject incompatible or blocked regions.
4. Project onto candidate regions.
5. Choose the closest valid projection, breaking ties by stable region ID.
6. Return the projected point and region reference.

Projection differs by representation.

| Representation | Projection |
|---|---|
| Top-down polygon | Point itself if inside, otherwise closest point on an edge |
| 3D surface | Closest point on the relevant surface triangles within the supplied horizontal and vertical extents |
| Platform interval | Closest supported foot position along the segment |
| Waypoint | Waypoint position |

Use explicit search extents. Never perform an unbounded nearest search as a side effect of an ordinary game query.

For stacked 3D floors, support an optional existing region hint and vertical limits. A character standing beneath a bridge must not silently jump to its upper surface.

For platformers, provide a downward-only projection policy when locating ground beneath an airborne actor.

### 6.2 Search states

A graph node alone is insufficient to give meaningful geometric costs when a large room has several entry and exit portals.

Use search states consisting of:

```text
(region, incoming transition)
```

An incoming portal supplies a representative entry point, initially its midpoint. A link supplies its landing point. The start has a synthetic entry point at the projected start.

For each outgoing transition:

1. Compute the distance across the current region from entry to exit.
2. Apply the current area's multiplier.
3. Add the traversal cost of the transition.
4. Enter the destination region at the transition's arrival point.

The goal has a synthetic final transition from the arrival point to the projected goal.

This makes path cost depend on the distance actually crossed in each region. It also handles alternative entrances into the same polygon.

Waypoint graphs use their authored endpoints directly.

The resulting search is optimal for this discrete cost graph. A smoothed geometric path may have a different continuous length, especially across multiple area types. Document that distinction.

### 6.3 A* cost model

Use integer costs.

For ordinary motion:

\[
C(a,b)=\left\lceil\|a-b\|\right\rceil \times w_{\text{area}}
\]

Distances are evaluated in doubled coordinate quanta so portal midpoints have exact integer representations. Use a deterministic integer square root.

For a link:

\[
C_{\text{link}}=C_{\text{traversal}}+C_{\text{penalty}}
\]

The traversal cost can represent distance-equivalent time, using a profile's reference walking speed.

All additions and multiplications are checked. Reject overflow rather than allowing wrapped costs.

The default heuristic is:

\[
h(n)=\left\lfloor\|p_n-p_g\|\right\rfloor
\times \min(w_{\text{allowed}})
\]

This heuristic is valid only when enabled transitions respect the lower bound on displacement cost.

A teleporter, discounted lift or other shortcut may violate that condition. If the map contains an enabled link cheaper than the geometric lower bound, use `h = 0` for that query until a stronger admissible heuristic is implemented.

That fallback is Dijkstra's algorithm and preserves correctness.

### 6.4 Deterministic heap

Use an indexed binary min-heap with a total key.

```text
(f_cost, h_cost, g_cost, region_id, incoming_transition_id)
```

Rules:

- Incoming and outgoing transitions have canonical order.
- Relax a state only when the new cost is strictly lower.
- Keep the original predecessor for equal costs.
- Support reopening a state on a genuinely lower cost.
- Never use hash-map iteration order to break ties.
- Search order must be independent of worker count.

Search scratch storage contains the heap, predecessor records, best costs, visit stamps and reconstruction buffers. Reuse it across requests.

### 6.5 Search outcomes and partial paths

Distinguish completion status from failure reasons.

```rust
pub enum PathOutcome {
    Complete,
    Partial(PartialReason),
}

pub enum PartialReason {
    Unreachable,
    GoalOutside,
    SearchLimit,
}

pub enum NavError {
    InvalidArgument,
    InvalidHandle,
    WrongDimension,
    ProfileMismatch,
    StartOutside,
    GoalOutside,
    NoPath,
    SearchLimit,
    QueueFull,
    NotReady,
    Cancelled,
    Stale,
    Denied,
    Limit,
    InvalidAsset,
    UnsupportedVersion,
    InputHashMismatch,
    UnsupportedGeometry,
}
```

For partial queries, keep the best reachable candidate found so far.

Rank candidates by:

1. Distance from the requested goal to the closest reachable position in the candidate region.
2. Accumulated traversal cost.
3. Stable region and transition indices.

The partial endpoint is a valid projection inside the reachable region.

A query may return a partial result when:

- The goal is disconnected.
- The goal lies outside permissible projection extents and partial-goal behavior was requested.
- The request exhausts its total search limit.

Exhausting the current frame's work allowance leaves the request pending.

If the start itself cannot be projected, fail with `StartOutside`. If no movement beyond the start is possible, return `NoPath` unless the caller explicitly allows zero-progress partial results.

Never append an unreachable requested goal to a partial path.

### 6.6 Funnel smoothing

Run the funnel over continuous polygon corridors.

The implementation can follow the well-known apex, left and right boundary method described by [Mikko Mononen's funnel algorithm](https://digestingduck.blogspot.com/2010/03/simple-stupid-funnel-algorithm.html).

Procedure:

1. Recover the sequence of directed portals.
2. Normalize each portal's left and right endpoints relative to traversal direction.
3. Add degenerate start and destination portals.
4. Narrow the funnel using integer orientation tests.
5. Emit a corner when the funnel crosses.
6. Restart from the emitted apex.
7. Resume at the next corridor segment after each mandatory action.

Special handling:

- For 3D, evaluate orientation in XZ and restore height from the underlying surface.
- For top-down 2D, evaluate orientation in XY.
- Keep height transitions where the straight segment would leave the supported surface.
- Preserve step boundaries, traversal actions and area-cost boundaries.
- Split the funnel at jumps, drops, ladders, teleports and doors that require an action.
- Skip duplicate portals and zero-length segments.
- Reject inconsistent portal winding during graph validation.
- Treat a zero-width connection as an explicit action or blocked boundary.
- Preserve the original corridor for validity checks after smoothing.

For platform surfaces, merge contiguous collinear walking instructions. Do not run a polygon funnel across an airborne action.

As a final check, walk each smoothed segment through its corridor, verifying that it crosses the expected portals in order. If a degenerate corridor prevents reliable smoothing, use the validated portal-midpoint path for that section.

This fallback must remain valid even if it contains extra corners.

### 6.7 Path representation

```rust
pub struct NavPath {
    pub map: MapId,
    pub revision: u64,
    pub outcome: PathOutcome,
    pub requested_goal: NavPoint,
    pub reached_goal: NavPoint,
    pub graph_cost: u64,
    pub length: f32,
    // Private reusable storage.
}

impl NavPath {
    pub fn points(&self) -> &[PathPoint];
    pub fn corridor(&self) -> &[RegionRef];
    pub fn actions(&self) -> &[PathAction];
}

pub struct PathPoint {
    pub position: NavPoint,
    pub area: u8,
    pub action: Option<u32>,
}

pub struct PathAction {
    pub kind: ActionKind,
    pub link_id: u64,
    pub takeoff: NavPoint,
    pub landing: NavPoint,
    pub initial_velocity: Option<NavPoint>,
    pub duration_ticks: u32,
    pub user_tag: u32,
}

pub enum ActionKind {
    Step,
    Jump,
    Drop,
    DropThrough,
    Ladder,
    Door,
    Lift,
    Teleport,
    Custom,
}
```

An action reference on a point means that the action begins at that point. Its landing position must also appear in the path.

The path also retains private references to traversed tiles and links for selective invalidation.

---

## 7. Scheduling, many agents and determinism

### 7.1 Scheduling model

Use cooperative, incremental search for authoritative navigation.

Each request progresses through a state machine:

```text
Queued
  → ProjectStart
  → ProjectGoal
  → Searching
  → Reconstructing
  → Smoothing
  → Validating
  → Complete / Partial / Failed
```

Each state can suspend after a bounded operation.

Account for spatial-index visits, heap operations, edge evaluation, corridor reconstruction and funnel processing. Counting only expanded graph nodes would leave expensive projection and smoothing phases unbounded.

### 7.2 Proposed initial budgets

| Setting | Default |
|---|---:|
| Total active request slots | 1,024 |
| Concurrent searches with allocated scratch | 16 |
| Search work units per fixed tick | 8,192 |
| Maximum search work per engine frame | 65,536 |
| Work units per request per turn | 128 |
| Maximum discovered states per request | 8,192 |
| Maximum path points | 2,048 |
| Maximum corridor transitions | 4,096 |
| Maximum bake jobs | 2 |
| Maximum queued bake jobs | 16 |
| Single-threaded bake allowance | 1 ms per frame |
| Maximum individual cooperative operation target | 100 µs |

These are proposed starting values. Benchmarks should determine shipping defaults.

A work unit is a documented amount of bounded work. For example, a candidate edge evaluation costs one unit, while a heap operation can be charged several units according to its bounded depth.

Use the same accounting on every architecture.

### 7.3 Fairness

Maintain:

- A bounded FIFO admission queue.
- A deterministic round-robin list of active searches.
- Reserved capacity for urgent replans.
- Per-owner quotas.
- An independently bounded queue for building assets.

Give each active search one quantum before granting another turn. Within a priority category, use submission sequence and stable owner ID.

For repeated requests from the same agent, replace a pending request for an obsolete destination. Do not enqueue one new query per frame for a moving target.

### 7.4 Many-agent behavior

A follower normally performs:

1. A path validity check.
2. A distance check against its next point.
3. A possible cursor advance.
4. A movement or action instruction.

It does not perform A* every frame.

Suggested replanning triggers:

- The destination moved beyond a threshold.
- The remaining corridor became invalid.
- The agent moved outside its corridor.
- A traversal action failed.
- The game reported that the character is stuck.

Use hysteresis and cooldowns. Stagger optional periodic replans by stable agent ID.

A 90-tick maintenance interval could become:

```rust
(tick + stable_agent_id % 90) % 90 == 0
```

For large groups heading to the same destination, later add a reverse shortest-path tree cache keyed by map revision, goal region and filter. Defer that optimization until the baseline scheduler has measurements.

### 7.5 Deterministic execution

The authoritative contract is:

> The same validated asset, profiles, request sequence, tick-stamped changes and work budgets produce the same path statuses, completion ticks, region sequences, actions and quantized path points.

To achieve it:

- Use fixed-tick scheduling.
- Use canonical region, tile and transition ordering.
- Use integer predicates and cost calculations.
- Sort submissions from ECS systems by an explicit stable agent ID.
- Use deterministic request sequence numbers.
- Keep worker completion order out of authoritative search decisions.
- Never use elapsed milliseconds to decide which authoritative request finishes.
- Apply changes only at a fixed-step publication boundary.

The engine can run eight fixed steps in a single frame. With the proposed defaults, the per-frame maximum is eight times the fixed-tick allowance.

Do not dynamically reduce authoritative search work based on render frame rate. Doing so would change completion ticks between 30 Hz and 144 Hz clients.

Baking may use elapsed time for yielding. A server starts a deterministic match only after the required initial navigation snapshot is available. Runtime rebake publications are recorded as tick-stamped changes when replay determinism is required.

Cross-platform identical **querying of the same asset** is a release requirement. Independently baking arbitrary floating-point scene geometry on different architectures requires a separate verification gate.

---

## 8. 3D navigation

### 8.1 Agent profile

```rust
pub struct GroundProfile {
    pub radius: f32,
    pub height: f32,
    pub max_step: f32,
    pub min_step_width: f32,
    pub max_slope_radians: f32,
    pub max_drop: f32,
    pub skin: f32,
}

pub struct GroundBakeSettings {
    pub cell_size: f32,
    pub cell_height: f32,
    pub tile_cells: u16,
    pub max_spans_per_column: u16,
    pub min_region_cells: u32,
    pub max_vertices_per_region: u8,
}
```

Suggested starting settings for human-scale geometry:

```text
radius              0.35
height              1.80
max_step            0.35
min_step_width      0.15
max_slope           45 degrees
skin                0.01
cell_size           0.125
cell_height         0.03125
tile_cells          64
```

These align with physics3d's default controller shape and step settings at `crates/physics3d/src/character.rs:23-75`.

Validate:

- `radius > 0`
- `height >= 2 * radius`
- `max_step >= 0`
- `min_step_width >= 0`
- `0 <= slope < π/2`
- positive finite cell dimensions
- bounded tile and vertical span counts

Use conservative conversions:

```text
clearance_cells = ceil((height + skin) / cell_height)
radius_cells    = ceil((radius + skin) / cell_size)
climb_cells     = floor(max_step / cell_height)
```

Record effective values in the bake report. A designer must be able to see when resolution reduces the effective climb height.

### 8.2 Source geometry

Provide a renderer-independent triangle interface.

```rust
pub struct Triangle3 {
    pub a: Vec3,
    pub b: Vec3,
    pub c: Vec3,
    pub area: u8,
    pub flags: SourceFlags,
    pub source_id: u64,
}

pub struct GroundInput {
    pub triangles: Vec<Triangle3>,
    pub zones: Vec<Zone3>,
    pub links: Vec<LinkSpec>,
}

pub enum SurfaceRole {
    Walkable,
    Obstacle,
    Automatic,
    Excluded,
}
```

Source roles distinguish a non-walkable obstacle from completely excluded geometry. A steep wall remains important for clearance even though it cannot support an agent.

Support inputs from:

- Procedural triangle meshes.
- Static collision meshes.
- Boxes, ramps and authored primitive solids.
- Heightfields.
- Explicit static model instances.
- Physics3d collider snapshots.

### 8.3 Scene extraction

The renderer already exposes CPU-side mesh data.

- Vertex positions and geometry indices are at `crates/render3d/src/contract.rs:50-89`.
- Nodes and parts are defined at `contract.rs:110-121`.
- Published models include precomputed node-global transforms at `contract.rs:198-223`.
- `Assets3D::snapshot()` returns an `Arc<AssetSnapshot>` at `crates/render3d/src/assets/mod.rs:368-371`.
- Core's mesh extraction resolves world transforms at `crates/core/src/engine/render/extract.rs:244-265`.

An optional scene adapter should:

1. Select entities explicitly marked `NavStatic`.
2. Resolve `MeshHandle.id` against a stable asset snapshot.
3. Require the expected asset revision.
4. For every model part, obtain its geometry and node-global matrix.
5. Apply `entity_world × node_global × local_vertex`.
6. Reverse winding for mirrored transforms.
7. Reject singular and non-finite transforms.
8. Ignore skinned or animated geometry unless the author supplies a frozen collision proxy.

Take static transforms after hierarchy propagation. Core computes global transforms in `PostUpdate`, with interpolation support at `crates/core/src/engine/transform.rs:161-197`.

For deterministic source collection, explicitly static geometry must have a stable, non-interpolated transform. Reject moving or interpolated ancestors unless the caller supplies the intended world matrix.

Visibility alone has no navigation meaning. An invisible wall may still block travel, and visible grass should not create thousands of obstacles.

Server builds use neutral triangle data, physics colliders or `.efnav` files. They never need `MeshHandle`.

### 8.4 Physics3d adapter

The current collider shapes are defined in `crates/physics3d/src/components.rs:260-280`.

The adapter should support:

| Collider | Extraction |
|---|---|
| Box | Transformed faces with correct winding |
| Ball | Conservative circumscribed approximation |
| Capsule | Conservative cylindrical and end-cap approximation |
| Cylinder | Circumscribed radial polygon and caps |
| Convex hull | Triangulated hull faces |
| TriMesh | Indexed triangles |
| HeightField | Actual heightfield triangles |

The recommended extraction path is through the synchronized physics world.

`Physics3D::collider_handle`, `bodies()` and `colliders()` are public at `crates/physics3d/src/world.rs:691-721`. `Physics3D::sync` updates the spatial state at `crates/physics3d/src/sync.rs:29-44`.

For every selected ECS collider:

1. Resolve its synchronized collider handle.
2. Read its effective world pose and already-scaled shape.
3. Determine whether its owning rigid body is fixed.
4. Include standalone colliders.
5. Exclude sensors and disabled colliders.
6. Apply the requested collision groups.
7. Extract an owned snapshot for the baker.

This handles compound colliders correctly. An entity without its own body may belong to an ancestor body, as described in `crates/physics3d/src/components.rs:325-330`.

Avoid applying scale twice. Physics already constructs scaled shapes, including special radial scaling for balls, cylinders and capsules, at `crates/physics3d/src/shapes.rs:15-48`.

For heightfields, note that the public API is row-major with rows along `+Z`, while Parry uses a different internal arrangement. See `crates/physics3d/src/shapes.rs:115-139`. Extract the actual triangles where possible.

Use separate conversion code for Rapier math. The engine and Rapier currently use different glam versions, documented at `crates/physics3d/src/convert.rs:1-28`.

A missing or invalid collider marked as required static geometry causes a bake error. Silently dropping an essential obstacle can produce an unsafe route.

### 8.5 Tiled generation algorithm

Use the established Recast heightfield approach as a starting point. Its standard configuration includes slope, walkable height, climb and erosion radius, documented in the [Recast configuration reference](https://recastnav.com/structrcConfig.html).

#### Stage A — Normalize and partition

- Validate indices, positions, dimensions and transforms.
- Quantize source vertices.
- Remove degenerate triangles with diagnostics.
- Canonically sort source primitives.
- Bin primitives into tiles.
- Include a border of at least `radius_cells + 3` cells around every tile, enlarged where stair checks require it.

All tiles share one global grid origin.

#### Stage B — Rasterize vertical spans

Project triangles into the XZ grid and conservatively clip them against each intersected cell.

For each cell, compute the occupied vertical interval of the clipped triangle.

- Round the lower occupied bound down.
- Round the upper occupied bound up.
- Retain source surface height, normal and area information.
- Merge overlapping solid spans in stable order.

Classify candidate walking surfaces using the surface normal:

\[
n_y \geq \cos(\theta_{\max})
\]

Use a consistently wound mesh. Support an explicit two-sided source flag for collision geometry whose face orientation is unavailable.

A column can contain multiple floors, ceilings and tunnels. Never collapse it into a single maximum height.

#### Stage C — Build walkable spans

For each upward-facing candidate surface:

- Calculate clearance to the next solid span.
- Reject insufficient headroom.
- Reject unsupported ledges where the profile cannot safely stand.
- Determine neighboring spans with sufficient shared vertical clearance.
- Check elevation changes against the step and drop rules.

Slope continuity and genuine discontinuous steps are different cases.

A sloped surface can rise continuously across neighboring cells. A step requires sufficient space for the controller to move up, forward and down onto the new support.

#### Stage D — Radius and step clearance

Construct clearance in the horizontal plane around obstacles, walls and unsupported boundaries.

Use an exact squared-distance transform or an equivalent conservative distance calculation over the span grid.

For a candidate walking cell, ensure the agent's swept footprint has adequate clearance throughout its required vertical interval.

For a step transition, verify:

- Rise is within the effective maximum step.
- The landing provides the required minimum depth.
- The upward movement has headroom.
- The forward movement clears the riser and overhead geometry.
- The downward movement reaches supported ground.
- The landing slope is permissible.

The physics3d tests already provide relevant counterexamples, including a 0.45 m ledge against a 0.35 m step limit and a curb narrower than `step_min_width`. See `crates/physics3d/tests/character.rs:19-65`.

Do not erode a valid internal connection between two continuous floors as if it were an exterior wall.

#### Stage E — Regions

Flood-fill connected walkable spans using deterministic neighbor ordering.

Split regions at:

- Area changes.
- Changes in movement requirements.
- Unbridgeable elevation discontinuities.
- Tile interiors where a boundary needs to be preserved.

Keep small islands by default. An isolated platform can be valid gameplay geometry.

`min_region_cells` may remove small unreferenced islands when explicitly enabled.

#### Stage F — Convex polygons

For the first implementation:

1. Merge compatible adjacent cells into rectangular runs.
2. Join runs into larger convex polygons where legal.
3. Preserve height detail and mandatory boundaries.
4. Split polygons with more than eight vertices.
5. Construct matching shared-edge portals.
6. Build detail triangles for surface height recovery.

This gives predictable work limits and relatively simple topology validation.

A later contour-tracing and constrained-triangulation backend can improve diagonal boundaries and reduce polygon count. Both emit the same runtime graph.

#### Stage G — Tile seams

Bake overlapping borders, then publish only interior-owned polygons.

Match adjacent tile boundary intervals using canonical integer coordinates and compatible vertical spans.

Where one long edge meets several short edges, split the portal intervals at all shared endpoints.

Require positive overlap and valid clearance. Never connect surfaces using horizontal proximity alone.

Validate that every ordinary portal has a reciprocal portal with reversed orientation and equivalent geometry.

An unresolved seam is reported and remains closed.

### 8.6 Accuracy and limitations

This is a conservative rasterized navigation mesh.

A passage near the agent's theoretical minimum width may be excluded at coarse resolution. The bake report should show the requested and effective clearance.

The first version does not promise:

- Exact continuous-space shortest paths.
- Arbitrarily thin walkable ledges.
- Perfect preservation of every curved boundary.
- Navigation on arbitrary gravity surfaces.
- Climbing, swimming or flight without explicit links.

These limitations are acceptable provided the baker does not create routes through known solid obstacles.

---

## 9. Off-mesh links and moving obstacles

### 9.1 Links

```rust
pub struct LinkSpec {
    pub id: u64,
    pub from: NavPoint,
    pub to: NavPoint,
    pub snap_extent: NavExtent,
    pub direction: LinkDirection,
    pub kind: ActionKind,
    pub required_capabilities: u32,
    pub area: u8,
    pub traversal_cost: u64,
    pub user_tag: u32,
    pub enabled: bool,
}

pub enum LinkDirection {
    Forward,
    Both,
}
```

Examples include doors, ladders, jumps across a trench, lifts and teleports.

Resolve both endpoints during baking using bounded nearest-point projection.

Author-defined links may specify a required source or destination layer to disambiguate stacked floors.

Reject:

- Duplicate IDs.
- Unresolvable endpoints.
- Invalid directions or costs.
- Absent capabilities or profile requirements.
- Geometrically impossible physical traversals when validation is requested.

A bidirectional link is represented by two directed transitions. For physical actions, validate each direction independently.

A path that reaches an action returns control to the game. The game starts the animation, movement or interaction, then confirms completion or failure.

### 9.2 Runtime link changes

Opening a door can enable an existing link at a fixed tick.

```rust
nav.set_link_enabled(map, door_id, true)?;
```

Disabling a link invalidates paths whose remaining corridor uses it.

For lifts, maintain boarding and exit links associated with the lift state. The game's lift system controls availability, waiting and movement. The initial navigation implementation has no general time-dependent search.

### 9.3 Moving obstacles

Support two levels of updates.

**Immediate conservative overlay**

A dynamic blocker has a shape and vertical interval.

```rust
pub enum ObstacleShape {
    Disc2 { center: Vec2, radius: f32 },
    Box2 { center: Vec2, half: Vec2, angle: f32 },
    Cylinder3 { base: Vec3, radius: f32, height: f32 },
    Box3 { center: Vec3, half: Vec3, rotation: Quat },
}
```

When a blocker changes:

1. Compute the union of its old and new bounds.
2. Expand the affected region by the agent clearance.
3. Find affected tiles, regions and links.
4. Immediately invalidate unsafe portions through the overlay.
5. Mark the tiles dirty for optional refinement.

A conservative overlay may temporarily close a whole region. This is safe but can block a wider area than necessary.

**Background tile rebuilding**

For a persistent obstacle:

- Debounce repeated updates.
- Rebuild affected tiles and their seam borders from the immutable source snapshot.
- Validate all new seams.
- Publish the replacement as one transaction.
- Remove the temporary overlay once the new mesh accounts for it.

Every rebuild carries a source revision. Discard results for an older revision if the obstacle moved again.

If only a prebaked asset is available and source geometry was discarded, continue using conservative overlays. Precise tile rebuilding requires retained sources or an optional companion tile-source asset.

### 9.4 Local avoidance

Defer full crowd avoidance.

The initial release provides:

- Desired steering direction.
- Remaining distance.
- Corridor boundaries.
- Next action.
- Obstacle overlays.
- Stuck and replan hooks.

Do not continuously carve every moving character into the static map. That would generate excessive rebuilds and unstable paths.

If group movement becomes a priority, evaluate a separately enabled avoidance module based on spatial hashing and reciprocal velocity constraints. It should produce a desired velocity for the game's controller.

---

## 10. Top-down 2D navigation

### 10.1 Input

```rust
pub struct Polygon2 {
    pub outer: Vec<Vec2>,
    pub holes: Vec<Vec<Vec2>>,
    pub area: u8,
    pub source_id: u64,
}

pub struct TopDownInput {
    pub walkable: Vec<Polygon2>,
    pub obstacles: Vec<Polygon2>,
    pub zones: Vec<Zone2>,
    pub links: Vec<LinkSpec>,
}

pub struct TopDownProfile {
    pub radius: f32,
    pub skin: f32,
}
```

An authored walkable polygon describes the accessible interior. Holes describe excluded interiors such as walls, lakes or buildings.

### 10.2 Validation

For every ring:

- Require at least three distinct vertices.
- Reject non-finite coordinates.
- Remove a repeated closing vertex.
- Remove consecutive duplicate vertices.
- Normalize winding.
- Reject self-intersections.
- Reject holes outside their outer ring.
- Reject intersecting or touching hole boundaries in the first version.
- Reject rings collapsed by quantization.

Support multiple disconnected walkable polygons.

Permit overlapping authored areas only when their precedence is explicitly defined. The first implementation can require disjoint primary walkable rings and use separate zone overlays.

### 10.3 Radius-aware construction

Use the geometric definition of available center positions:

\[
F_r = (W \ominus D_r) \setminus (O \oplus D_r)
\]

Here, `W` is walkable space, `O` is excluded geometry, and the disc radius includes the agent's skin.

The first implementation approximates this set conservatively.

1. Build a spatial index of ring edges and solid obstacles.
2. Partition the level into tiles and adaptive square cells.
3. Classify each cell against the polygon interior and holes.
4. Reject cells that cross an exterior boundary.
5. Determine the minimum distance between the whole cell and relevant excluded edges.
6. Accept only cells proven to have the required clearance.
7. Refine ambiguous cells down to the configured resolution.
8. Omit unresolved cells.
9. Merge accepted cells into compatible convex regions.
10. Construct portals and area boundaries.

Testing the whole cell prevents a narrow corner from being declared walkable merely because its center is clear.

Use exact or conservative integer segment-distance predicates. In particular, check segment intersections before computing endpoint distances.

The radius is applied once during baking. The funnel must not shrink these already-eroded portals a second time.

### 10.4 Edge cases

- A passage narrower than the diameter closes.
- A passage exactly equal to the diameter is closed when positive skin is required.
- Cells that touch only at a corner are disconnected.
- A hole that expands to an outer boundary may split the map.
- Negative coordinates and tile boundaries use mathematical floor division.
- Extremely narrow polygon features may disappear at coarse resolution.
- A radius larger than a room produces an empty walkable region with a clear diagnostic.

A higher-precision vector builder can later produce smaller meshes for diagonal and curved levels without changing the query interface.

---

## 11. Platformer navigation

Platformer navigation should model supported movement and state transitions. A free-space polygon mesh alone cannot represent gravity, jumping or one-way platforms correctly.

### 11.1 Movement profile

```rust
pub struct PlatformProfile {
    pub radius: f32,
    pub height: f32,
    pub max_walk_speed: f32,
    pub max_air_speed: f32,
    pub jump_height: f32,
    pub gravity: f32,
    pub safe_fall: f32,
    pub max_step: f32,
    pub min_step_width: f32,
    pub max_slope_radians: f32,
    pub skin: f32,
    pub fixed_dt: f32,
    pub allow_drop_through: bool,
    pub ladder_speed: f32,
}
```

`gravity` is its positive downward magnitude.

Initially assume:

- `+Y` is up.
- Gravity is constant.
- Horizontal airborne velocity can be selected within the specified range.
- Jump speed is fixed for a full jump.
- The controller uses gravity-before-position integration.

A game with acceleration, variable-height jumps or limited air control can supply a different movement model later.

### 11.2 Physics2d extraction

The supported physics shapes are listed at `crates/physics2d/src/components.rs:270-290`.

| Shape | Surface extraction |
|---|---|
| Box | Upward-facing edges |
| Segment | Supported side of segment |
| Polyline | Supported connected segments |
| Convex hull | Upward-facing hull edges |
| TriMesh | Exposed boundary edges after cancellation of internal edges |
| HeightField | Actual heightfield segments |
| Ball and capsule | Conservative approximation over walkable upper arcs |

Physics2d's public synchronized accessors are at `crates/physics2d/src/world.rs:686-716`.

As in 3D, resolve actual collider poses and owner bodies. Preserve sensor, collision group and one-way information.

The one-way flag is particularly important. `Collider2D::one_way` acts relative to the collider's rotated local positive Y direction, documented at `crates/physics2d/src/components.rs:357-364`.

### 11.3 Walkable intervals

For each exposed surface:

1. Compute its outward normal.
2. Reject slopes above the profile limit.
3. Determine foot positions where the complete character capsule can stand.
4. Remove positions lacking body or head clearance.
5. Split at obstacle boundaries, area boundaries, ladder positions and explicit action zones.
6. Merge adjacent compatible intervals.
7. Connect walkable neighbors after testing step geometry.

Represent intervals using quantized endpoints and a support identifier.

A platform interval is an actual range of valid standing positions. A long platform does not require a dense permanent waypoint grid.

Create graph entry and exit anchors only where a transition or query requires one.

### 11.4 Jump candidate generation

A jump link has a takeoff point, a valid landing interval, an initial velocity and a duration.

For a full jump of height \(H\) under gravity \(g\):

\[
v_y = \sqrt{2gH}
\]

The continuous trajectory is:

\[
x(t)=x_0+v_xt
\]

\[
y(t)=y_0+v_yt-\frac{1}{2}gt^2
\]

For a candidate landing surface at height difference \(\Delta y\):

\[
D=v_y^2-2g\Delta y
\]

Reject the candidate when \(D<0\).

Use the descending root:

\[
t_{\text{land}}=\frac{v_y+\sqrt D}{g}
\]

For a horizontal landing interval, determine whether the possible horizontal displacement satisfies:

\[
|x_{\text{land}}-x_0|
\leq v_{\text{air,max}}t_{\text{land}}
\]

For a sloped landing, solve the trajectory against the surface line and verify that the intersection lies within the supported interval.

The continuous formula is a candidate filter. Final acceptance uses the game's fixed-step integration.

### 11.5 Fixed-step verification

The existing physics2d script character system applies a pending jump, adds gravity to vertical velocity, then moves by the resulting velocity times `dt`. See `crates/physics2d/src/scripting/character.rs:97-125`.

For this integration rule:

\[
v_{y,n}=v_{y,0}-ng\Delta t
\]

\[
y_n=y_0+nv_{y,0}\Delta t
-\frac{g\Delta t^2n(n+1)}{2}
\]

The continuous trajectory can predict a landing or clearance that the discrete controller does not reproduce.

For each promising candidate:

1. Select a deterministic takeoff position.
2. Enumerate bounded candidate landing ticks around the continuous estimate.
3. Compute a feasible horizontal velocity.
4. Replay the fixed-step motion.
5. Sweep the entire capsule over each step.
6. Require a descending contact with the intended platform.
7. Verify a supported landing and head clearance.
8. Store the successful velocity and landing tick count as the action.

With the physics2d adapter enabled, cross-check against `CharacterController2D::move_pure`, which is public at `crates/physics2d/src/world.rs:764-775`.

The steppable geometry builder must also have an independent swept-capsule implementation over its normalized source snapshot. A game loading or generating navigation without physics can use this implementation.

### 11.6 Arc collision checking

A point sampled along the center of a jump is insufficient.

The swept volume must account for:

- Character radius.
- Full standing height.
- Controller skin.
- Thin ceilings.
- Vertical obstacles.
- The beginning and end of the arc.
- Rotated one-way surfaces.

Use broad-phase bounds over each trajectory segment to find potential obstacles.

For each candidate, sweep the vertical capsule against relevant solid edges and polygons. Subdivide trajectory segments further when the parabola's deviation from its chord exceeds the permitted tolerance.

For continuous-time subdivision, the maximum vertical chord error over a segment of duration \(\delta t\) is:

\[
\frac{g\delta t^2}{8}
\]

Inflate the conservative sweep by this error where appropriate.

Only ignore the takeoff support while the actor is separating from it. Do not ignore it for the complete trajectory.

Stop on the first blocking contact. A trajectory that hits an unintended platform is rejected or emitted as a separate validated link to that platform.

### 11.7 Sampling and computational limits

Avoid comparing every point on every platform.

For each takeoff interval:

- Find potentially reachable surfaces using a spatial index.
- Restrict candidates by maximum height, safe fall and horizontal range.
- Start with interval endpoints, inset endpoints, landing projections and author-defined anchors.
- Refine candidate intervals where clearance or reachability changes.
- Use a deterministic bounded sampling resolution.
- Retain the best few valid links for each source/destination pair.

Expose sampling resolution in the bake settings.

A conservative first implementation may miss a valid jump when the takeoff window is extremely small. It must never create an unverified jump.

### 11.8 Drop links

A normal drop starts with zero upward velocity.

For a vertical distance \(d\):

\[
t=\sqrt{\frac{2d}{g}}
\]

Reject any landing below `safe_fall`.

Test the actual movement from supported ground over the ledge. The character capsule must clear the originating platform edge before descending beside it.

Use the same trajectory sweep and fixed-step validation as jumps.

Store drops as directed transitions.

### 11.9 One-way platforms

Match physics2d's existing semantics.

Its character movement checks approach direction, the rotated platform normal and the position of the character's feet at `crates/physics2d/src/character_move.rs:60-73`.

The navigation rules are:

- Upward travel from below is allowed.
- Downward landing on the supported side is allowed.
- Horizontal side contact must respect the controller's one-way rules.
- Drop-through requires explicit capability and a controller that supports temporary exclusion.

The existing test performs a drop-through by excluding the platform entity from `QueryFilter2D` at `crates/physics2d/tests/one_way.rs:50-93`.

Expose the stable support ID in a drop-through action. The game resolves that ID to its current collider and temporarily excludes only that platform until the character clears it.

The current Büke character controller does not expose this complete exclusion lifecycle. A game using that controller must leave the drop-through capability disabled until a corresponding controller operation is implemented.

### 11.10 Ladders

Ladders require explicit authoring.

```rust
pub struct LadderZone {
    pub id: u64,
    pub bottom: Vec2,
    pub top: Vec2,
    pub half_width: f32,
    pub direction: LinkDirection,
    pub required_capabilities: u32,
}
```

Generation projects the bottom and top onto compatible standing intervals, checks entry and exit clearance, and validates the climbing volume.

Traversal cost derives from ladder length and climbing speed.

A ladder action asks the game to switch to ladder movement. The game handles gravity changes, animation and input until it confirms the exit.

### 11.11 Explicit zones

Support author-defined zones in all modes.

```rust
pub enum ZoneEffect {
    Area(u8),
    Block,
    RequireCapabilities(u32),
    PreferredTakeoff,
    ForbiddenTakeoff,
    PreferredLanding,
    ForbiddenLanding,
    NoDrop,
    Ladder(LadderZone),
    Custom(u32),
}
```

Each zone has an ID, bounds, priority and effect.

Resolve overlaps deterministically by priority and then stable ID. A blocking zone wins against an ordinary area override.

Provide explicit jump links for unusual mechanics such as jump pads, scripted movement, wall jumps and double jumps.

Author-defined physical links should still be validated against the declared movement model unless explicitly marked as game-controlled actions.

---

## 12. Baking and asset loading

### 12.1 One builder implementation

Both load-time baking and offline baking use the same state machine.

```rust
pub enum BakeInput {
    Ground3D(GroundInput),
    TopDown2D(TopDownInput),
    Platform2D(PlatformInput),
}

pub struct BakeJob {
    // Private normalized source and current stage.
}

pub enum BakeProgress {
    Pending(BakeStats),
    Complete(BakedMap),
}

impl BakeJob {
    pub fn new(
        input: BakeInput,
        config: BakeConfig,
        limits: BakeLimits,
    ) -> Result<Self, BakeError>;

    pub fn step(
        &mut self,
        budget: BakeBudget,
    ) -> Result<BakeProgress, BakeError>;

    pub fn cancel(&mut self);
    pub fn stats(&self) -> BakeStats;
}
```

The native command-line tool repeatedly calls `step` until completion.

The game advances the same job in the background.

### 12.2 Input snapshot

Do not give a worker access to `World`, `Ctx`, mutable engine resources or a borrowed physics world.

Prepare immutable source snapshots.

Suitable representations include:

- An `Arc` to a published static model with its revision.
- Shared immutable shape data and a copied world pose.
- An `Arc` to an authored triangle buffer.
- Quantized primitive records.
- Authored zone and link descriptions.

Large source extraction must itself be incremental. Copying a million vertices synchronously before starting a worker would defeat asynchronous baking.

Record a source generation for the snapshot. If a relevant source changes before completion, discard or supersede the affected result.

### 12.3 Threaded execution

Use:

- `efeengine_platform::thread::can_spawn()`
- `efeengine_platform::thread::spawn(...)`
- `Request::try_take()`

These APIs exist at `crates/platform/src/thread/mod.rs:22-34`, `crates/platform/src/thread/pool.rs:304-323` and `crates/platform/src/request.rs:46-86`.

The existing render3d loader uses a worker-or-stepped model at `crates/render3d/src/assets/loading.rs:19-34,99-154`. Follow that pattern with stricter per-operation limits.

Rules:

- Use the shared platform pool.
- Limit concurrent jobs.
- Poll requests without waiting.
- Fall back to cooperative execution if spawning fails.
- Do not publish individual worker results directly.
- Keep cancelled worker jobs counted against capacity until they actually exit.
- Check cancellation inside expensive stages.

`crates/render3d/src/assets/loading.rs:175-224` already demonstrates the importance of retaining cancelled worker slots.

### 12.4 Single-threaded wasm

The checkout supports separate threaded and single-threaded web builds at `xtask/src/web.rs:1-36,114` and `xtask/src/main.rs:639-647`.

Every substantial bake phase needs resumable state.

| Phase | Yield boundary |
|---|---|
| Geometry capture | Bounded number of primitives or copied bytes |
| Validation and normalization | Fixed number of records |
| Hashing | Bounded byte span |
| Triangle rasterization | Bounded number of triangle-cell intersections |
| Span assembly | Bounded number of spans |
| Clearance | Bounded number of cells |
| Flood fill | Bounded queue operations |
| Polygon generation | Bounded merges or contour operations |
| Platform link generation | Bounded candidate and sweep steps |
| Spatial index construction | Bounded node or partition operations |
| Serialization and decoding | Bounded record or byte count |

A single triangle covering a large level must be resumable inside its raster loop.

Use both a work allowance and a platform monotonic clock. Check elapsed time every small group of operations.

An initial 1 ms budget is a target. A cooperative operation cannot be preempted, so testing must also bound worst-case operation duration.

No loading path may call `wait`, join a worker, busy-wait for a result or run an entire uncontrolled geometry operation on the browser frame thread.

### 12.5 Native and browser asset I/O

`AssetStore::stream` and `ByteStream::try_next` are defined at `crates/platform/src/fs/mod.rs:78-97`.

There is an important implementation difference.

Native `stream` opens a file synchronously, and its `try_next` reads the file directly at `crates/platform/src/fs/native.rs:292-311`. Browser streaming uses asynchronous downloads and a queue at `crates/platform/src/fs/browser.rs:249-296`.

Therefore:

- Native disk access belongs on a platform worker or an asynchronous platform I/O facility.
- Browser code may poll the stream and process a bounded portion of each returned chunk.
- When using a memory-backed stream, retain an offset into a large chunk instead of processing it all at once.
- Keep loading state containing `Box<dyn ByteStream>` in an exclusive system closure, since the stream trait only promises `Send`.

### 12.6 Publication

Completed maps are immutable.

The publication process:

1. Check source revision and cancellation.
2. Validate graph and seam invariants.
3. Prepare any replacement indexes.
4. Queue a publication record.
5. Swap the active snapshot at a fixed-tick boundary.
6. Increment revisions and notify affected agents.
7. Retire old data after outstanding references disappear.

Keep the old map usable during a full rebuild wherever its geometry is still valid. Apply immediate blocking overlays for unsafe changes.

Limit the number and byte size of snapshots retained by unfinished searches.

---

## 13. The `.efnav` asset format

### 13.1 Design

Use a compact, little-endian, explicitly versioned binary format.

Do not serialize Rust structs directly. Struct layout, enum representation and dependency-specific serialization must not become the asset ABI.

One file stores one navigation mode and one profile.

Suggested paths:

```text
assets/navigation/warehouse-standing.efnav
assets/navigation/warehouse-crouched.efnav
assets/navigation/market-topdown.efnav
assets/navigation/caves-platformer.efnav
```

### 13.2 Header

Proposed version 1 header, 128 bytes.

| Offset | Type | Field |
|---:|---|---|
| 0 | `[u8; 4]` | Magic `EFNV` |
| 4 | `u16` | Major version, initially 1 |
| 6 | `u16` | Minor version, initially 0 |
| 8 | `u32` | Format flags |
| 12 | `u8` | Navigation mode |
| 13 | `i8` | Coordinate quantum exponent |
| 14 | `u16` | Reserved |
| 16 | `u64` | Exact file length |
| 24 | `u32` | Baker algorithm revision |
| 28 | `u32` | Section count |
| 32 | `[u8; 32]` | Canonical input hash |
| 64 | `[u8; 32]` | File integrity hash |
| 96 | `u32` | Tile side in coordinate quanta |
| 100 | `[i32; 3]` | Map origin in world units |
| 112 | `[u8; 16]` | Reserved, zero |

Coordinates decode as:

\[
p_{\text{world}} = p_{\text{origin}} + p_q \cdot 2^{\text{exponent}}
\]

The directory begins at byte 128.

### 13.3 Section directory

Each entry occupies 32 bytes.

| Field | Type |
|---|---|
| Tag | `[u8; 4]` |
| Record count | `u32` |
| Record stride | `u32` |
| Reserved flags | `u32` |
| Byte offset | `u64` |
| Byte length | `u64` |

Sections are unique, sorted by tag and 8-byte aligned. Reserved bytes and alignment padding are zero.

### 13.4 Sections

| Tag | Contents |
|---|---|
| `PROF` | Physical profile, movement parameters and effective bake settings |
| `TILE` | Tile coordinates, region ranges and bounds |
| `VERT` | Quantized positions, three signed 32-bit coordinates per vertex |
| `REGN` | Region kind, vertex range, area, capability mask, tile and support metadata |
| `EDGE` | Directed transitions, endpoint references, action index and cost |
| `ACTN` | Action descriptors, authored IDs, velocities, durations and user tags |
| `DETL` | Optional 3D surface detail triangles |
| `ZONE` | Optional persistent zone IDs and metadata |
| `SRCE` | Optional references to separately stored rebuild source tiles |

Version 1 should avoid compression inside the file. Distribution can use the existing browser transport compression or asset packaging.

Keep the spatial index derived. Rebuild it incrementally from validated geometry, avoiding reliance on untrusted tree pointers.

Before implementing the codec, freeze an exact record specification for each section, including strides and sentinel values, in `docs/NAVIGATION_FORMAT.md`. Golden byte fixtures must accompany it.

### 13.5 Input hash

Use BLAKE3 with domain separation. Its Rust interface supports incremental hashing and 32-byte outputs through `Hasher`, documented in the [BLAKE3 API](https://docs.rs/blake3/latest/blake3/).

Hash the canonical input stream:

```text
"efeengine-navigation-input-v1"
algorithm revision
mode
coordinate quantum and origin
normalized profile
bake settings
normalized source geometry
surface roles and area assignments
zones
authored links
movement model revision
```

Sort all records by canonical source identifiers and geometry keys.

Include all physical transforms and relevant source data. Exclude transient entity IDs, pointers, object addresses, timestamps, iteration order and worker count.

A geometry-equivalent source with different visual materials should reuse its navigation asset.

The file integrity hash covers the entire file with its own 32-byte field set to zero.

The input hash detects stale assets. The integrity hash detects corruption. Authenticity and permission to influence gameplay require the game's trusted content policy.

### 13.6 Limits

Proposed defaults for version 1:

| Resource | Default limit |
|---|---:|
| File size | 64 MiB |
| Section count | 16 |
| Tiles | 4,096 |
| Vertices | 1,000,000 |
| Regions | 250,000 |
| Directed transitions | 1,000,000 |
| Action records | 65,536 |
| Vertices per convex polygon | 8 |
| Outgoing transitions per region | 64 |
| Source triangles per bake | 1,000,000 |
| Spans per grid column | 64 |
| Total live navigation memory | 128 MiB |
| Per-bake scratch memory | 32 MiB |

The file-size and memory limits apply together. A file can satisfy individual record-count limits and still exceed the overall allocation allowance.

Large projects can override configurable limits within implementation hard caps.

### 13.7 Untrusted-file validation

Process all files in bounded stages.

1. Verify magic, version, flags, exact file length and section count.
2. Check all offset and length calculations using checked arithmetic.
3. Reject overlaps, duplicate sections, missing required sections and unknown mandatory sections.
4. Verify record counts against section lengths and global limits before allocation.
5. Use `try_reserve` or equivalent fallible allocation.
6. Verify the file digest.
7. Validate mode, profile parameters and coordinate bounds.
8. Check vertex ranges and all transition references.
9. Reject degenerate intervals and non-convex polygons.
10. Verify winding, edge membership, reciprocal portals and valid cross-tile seams.
11. Verify action types, duration, velocity and endpoint constraints.
12. Check source hash against the caller's expected level input hash when available.
13. Construct the spatial index under its own limits.
14. Publish only after the entire graph passes validation.

Use bounded algorithms for validation itself. Avoid quadratic all-pairs checks on hostile inputs.

Untrusted mod content must never acquire permission to replace the server's authoritative navigation map merely because its file parses successfully.

A game may require a trusted manifest digest or rebake from accepted geometry before using supplied navigation for authoritative gameplay.

### 13.8 Native asset tool

Proposed command interface:

```sh
cargo run -p efe-nav-bake -- \
  bake assets/navigation/warehouse.navsrc \
  --output assets/navigation/warehouse-standing.efnav

cargo run -p efe-nav-bake -- \
  inspect assets/navigation/warehouse-standing.efnav

cargo run -p efe-nav-bake -- \
  validate assets/navigation/warehouse-standing.efnav

cargo run -p efe-nav-bake -- \
  check assets/navigation/warehouse.navsrc \
  --asset assets/navigation/warehouse-standing.efnav
```

Provide a versioned, human-readable `.navsrc` manifest using RON for initial authoring.

It contains:

- Mode and physical profile.
- Quantization and tile settings.
- Primitive geometry or neutral indexed triangle sources.
- Polygon rings.
- Platform surfaces.
- Areas, zones and links.
- Stable source identifiers.

The `check` operation compares canonical source hashes and exits unsuccessfully when regeneration is necessary.

Games that procedurally construct levels can feed the exact same Rust bake input to an offline game-specific exporter.

---

## 14. Rust public API

The following signatures describe the proposed public contract. They are design declarations, not existing compiled code.

### 14.1 Positions and queries

```rust
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NavPoint {
    Two(Vec2),
    Three(Vec3),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NavMode {
    Ground3D,
    TopDown2D,
    Platform2D,
}

#[derive(Clone, Copy, Debug)]
pub struct NavExtent {
    pub horizontal: f32,
    pub up: f32,
    pub down: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct NavLocation {
    pub point: NavPoint,
    pub region: RegionRef,
    pub area: u8,
    pub distance: f32,
}

pub struct PathQuery {
    pub map: MapId,
    pub start: NavPoint,
    pub goal: NavPoint,
    pub filter: FilterId,
    pub start_extent: NavExtent,
    pub goal_extent: NavExtent,
    pub allow_partial: bool,
    pub max_states: u32,
    pub priority: RequestPriority,
    pub owner: u64,
}
```

`NavPoint::Two` is interpreted according to the selected map mode.

Passing a 3D position to a 2D map, or vice versa, returns `WrongDimension`.

### 14.2 Low-level queries

```rust
pub struct NavMesh {
    // Immutable validated topology.
}

impl NavMesh {
    pub fn mode(&self) -> NavMode;
    pub fn profile(&self) -> &AgentProfile;
    pub fn region_count(&self) -> usize;
    pub fn transition_count(&self) -> usize;
    pub fn bounds(&self) -> NavBounds;
}

pub struct SearchScratch {
    // Reusable search and reconstruction storage.
}

impl SearchScratch {
    pub fn with_capacity(states: usize, points: usize)
        -> Result<Self, NavError>;

    pub fn clear(&mut self);
}

pub struct NavSearch {
    // Incremental search state.
}

impl NavSearch {
    pub fn begin(
        snapshot: NavSnapshot,
        query: PathQuery,
        filter: NavFilter,
        scratch: SearchScratch,
    ) -> Result<Self, NavError>;

    pub fn advance(
        &mut self,
        work: &mut WorkBudget,
    ) -> Result<SearchProgress, NavError>;

    pub fn finish(
        self,
    ) -> Result<(NavPath, SearchScratch), NavError>;

    pub fn cancel(self) -> SearchScratch;
}
```

The low-level API is useful for tools, unit tests and games that want to control when a query executes.

An explicitly named blocking helper may be provided for offline tools and tests. The scheduled systems must not use it.

### 14.3 Building authored graphs

```rust
pub struct NavGraphBuilder {
    // Builder state.
}

impl NavGraphBuilder {
    pub fn new(mode: NavMode, profile: AgentProfile) -> Self;

    pub fn add_waypoint(
        &mut self,
        position: NavPoint,
        area: u8,
    ) -> Result<RegionId, NavError>;

    pub fn add_polygon(
        &mut self,
        vertices: &[NavPoint],
        area: u8,
    ) -> Result<RegionId, NavError>;

    pub fn add_surface(
        &mut self,
        a: Vec2,
        b: Vec2,
        support: u64,
        area: u8,
    ) -> Result<RegionId, NavError>;

    pub fn connect(
        &mut self,
        from: RegionId,
        to: RegionId,
        transition: TransitionSpec,
    ) -> Result<(), NavError>;

    pub fn add_link(
        &mut self,
        link: LinkSpec,
    ) -> Result<(), NavError>;

    pub fn build(self) -> Result<NavMesh, NavError>;
}
```

`build()` validates topology and is intended for bounded authored graphs and offline construction. Large automatic geometry uses `BakeJob`.

### 14.4 Runtime resource

```rust
pub struct Navigation {
    // Runtime maps, filters, queue and request storage.
}

impl Navigation {
    pub fn new(config: NavConfig) -> Self;

    pub fn insert_map(
        &mut self,
        name: &str,
        mesh: NavMesh,
    ) -> Result<MapId, NavError>;

    pub fn remove_map(&mut self, map: MapId)
        -> Result<(), NavError>;

    pub fn map(&self, name: &str) -> Option<MapId>;

    pub fn snapshot(&self, map: MapId)
        -> Result<NavSnapshot, NavError>;

    pub fn register_filter(
        &mut self,
        name: &str,
        filter: NavFilter,
    ) -> Result<FilterId, NavError>;

    pub fn filter(&self, name: &str) -> Option<FilterId>;

    pub fn nearest(
        &self,
        map: MapId,
        point: NavPoint,
        extent: NavExtent,
        filter: FilterId,
        work: &mut WorkBudget,
    ) -> Result<Option<NavLocation>, NavError>;

    pub fn request_path(&mut self, query: PathQuery)
        -> Result<RequestId, NavError>;

    pub fn request_nearest(&mut self, query: NearestQuery)
        -> Result<RequestId, NavError>;

    pub fn status(&self, request: RequestId)
        -> Result<RequestStatus, NavError>;

    pub fn path(&self, request: RequestId)
        -> Result<&NavPath, NavError>;

    pub fn location(&self, request: RequestId)
        -> Result<Option<NavLocation>, NavError>;

    pub fn cancel(&mut self, request: RequestId)
        -> Result<(), NavError>;

    pub fn release(&mut self, request: RequestId)
        -> Result<(), NavError>;

    pub fn validate_path(
        &self,
        path: &NavPath,
        cursor: usize,
    ) -> PathValidity;

    pub fn set_link_enabled(
        &mut self,
        map: MapId,
        link: u64,
        enabled: bool,
    ) -> Result<(), NavError>;

    pub fn add_obstacle(
        &mut self,
        map: MapId,
        shape: ObstacleShape,
    ) -> Result<ObstacleId, NavError>;

    pub fn update_obstacle(
        &mut self,
        obstacle: ObstacleId,
        shape: ObstacleShape,
    ) -> Result<(), NavError>;

    pub fn remove_obstacle(
        &mut self,
        obstacle: ObstacleId,
    ) -> Result<(), NavError>;

    pub fn stats(&self) -> &NavStats;
}
```

Immediate `nearest` is deliberately bounded. A caller can use `request_nearest` for extensive searches.

Completed requests retain their paths until released or expired according to an explicit retention policy. Borrowed slices allow consumption without copying the path.

### 14.5 Asset and bake API

```rust
pub struct NavBuilds {
    // Private loading and baking queue.
}

impl NavBuilds {
    pub fn request_bake(
        &mut self,
        name: &str,
        input: BakeInput,
        config: BakeConfig,
    ) -> Result<BakeId, BakeError>;

    pub fn request_asset(
        &mut self,
        name: &str,
        store: Arc<dyn AssetStore>,
        key: Key,
        expected_hash: Option<[u8; 32]>,
    ) -> Result<BakeId, BakeError>;

    pub fn status(&self, id: BakeId)
        -> Result<BuildStatus, BakeError>;

    pub fn cancel(&mut self, id: BakeId)
        -> Result<(), BakeError>;

    pub fn release(&mut self, id: BakeId)
        -> Result<(), BakeError>;
}

pub fn encode_navmesh(
    map: &BakedMap,
    limits: &AssetLimits,
) -> Result<Vec<u8>, AssetError>;

pub fn decode_navmesh(
    bytes: &[u8],
    limits: &AssetLimits,
) -> Result<BakedMap, AssetError>;
```

The synchronous codec functions are for bounded data, offline tools and tests. The game-facing loader uses the incremental decoder.

### 14.6 Components

Initial components should be Rust-only `#[derive(Component)]` types.

```rust
#[derive(Component, Clone, Copy, Debug)]
pub struct NavAgent {
    pub stable_id: u64,
    pub map: MapId,
    pub filter: FilterId,
    pub arrival_radius: f32,
    pub replan_distance: f32,
    pub replan_cooldown_ticks: u32,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct NavPosition {
    pub feet: NavPoint,
    pub grounded: bool,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct NavGoal {
    pub position: NavPoint,
    pub allow_partial: bool,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct NavFollower {
    pub request: Option<RequestId>,
    pub cursor: u32,
    pub state: FollowerState,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct NavSteering {
    pub target: NavPoint,
    pub action: Option<ActionRef>,
    pub remaining_distance: f32,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct NavStatic {
    pub source_id: u64,
    pub role: SurfaceRole,
    pub area: u8,
}
```

`NavPosition` permits games with their own character representation, including Adana's `PlayerBody`.

The game supplies current positions and consumes `NavSteering`. Optional convenience systems can translate ordinary transforms to foot positions for simpler examples.

Do not expose runtime handles as serializable scene component fields. Resolve persistent map names and profile identifiers on level load.

### 14.7 Plugin

```rust
pub struct NavigationPlugin {
    pub config: NavConfig,
    pub agents: bool,
    pub scripts: bool,
    pub debug: bool,
}

impl NavigationPlugin {
    pub fn new() -> Self;
    pub fn with_config(config: NavConfig) -> Self;
    pub fn with_agents(self) -> Self;
    pub fn with_scripts(self) -> Self;
    pub fn with_debug(self) -> Self;
}

impl Plugin for NavigationPlugin {
    fn name(&self) -> &str;
    fn build(&self, engine: &mut Engine);
}
```

Feature-dependent methods are compiled only when their supporting feature exists.

Suggested installation:

```rust
engine.add_plugin(
    NavigationPlugin::new()
        .with_agents()
        .with_scripts()
)?;
```

Follow physics2d's component, event, resource and system registration pattern at `crates/physics2d/src/plugin.rs:51-75,129-153`.

### 14.8 Systems

| Stage | Order | System | Purpose |
|---|---:|---|---|
| PreUpdate | `order::INPUT + 30` | `nav_script_pump` | Clean stale handles and admit script requests after reload processing |
| PreUpdate | `order::PHYSICS + 10` | `nav_capture_sources` | Capture explicitly requested, synchronized physics sources |
| FixedUpdate | `order::EARLY + 10` | `nav_publish` | Apply pending map and obstacle transactions |
| FixedUpdate | `order::EARLY + 20` | `nav_agent_requests` | Collect goals, positions and replan requests |
| FixedUpdate | `order::EARLY + 30` | `nav_search` | Advance scheduled searches |
| FixedUpdate | `order::EARLY + 40` | `nav_follow` | Update cursors and movement instructions |
| Update | `order::SCRIPTS - 1` | `nav_script_begin` | Publish script-visible read snapshots |
| Update | `order::SCRIPTS + 1` | `nav_script_end` | Finalize script submissions and release snapshots |
| Update | `order::LATE` | `nav_build_jobs` | Poll workers and advance cooperative jobs |
| PostUpdate | `order::TRANSFORM + 20` | `nav_capture_scene` | Capture static scene geometry when requested |
| PostUpdate | `order::LATE` | `nav_debug` | Emit debug lines |

Only install the applicable systems.

Core's normal user order is zero, and physics order is 500. These placements allow ordinary fixed game logic to read navigation instructions before movement. Physics2d's script character movement runs at `PHYSICS - 3`, as shown in `crates/physics2d/src/plugin.rs:136-140`.

### 14.9 Scene lifetime

Use the existing scene lifetime information.

`SceneLoaded`, `SceneUnloaded` and their shared sequence ordering are defined at `crates/core/src/engine/scene/state.rs:29-66`.

For scene-bound maps:

- Associate each map and build job with a scene generation.
- Cancel jobs on unload.
- Release scene-owned requests.
- Remove obsolete obstacles and link bindings.
- Reject results published for an older generation.
- Process a same-frame unload and load in event sequence order.

For procedural levels such as Adana, give the game an explicit equivalent lifetime token.

---

## 15. Büke API

### 15.1 Namespace

Use a single namespace:

```buke
import nav
```

All modes share handles, lifecycle, errors and polling.

The engine supports scalar host values, guest bytes and registered struct references at `crates/efevm/src/api/types.rs:10-49`.

The requested script API form list in `docs/NATIVE_MODS.md:70-71` is consistent with using scalar results and fixed-layout data.

Büke recognizes trailing `__buke_out_struct` parameters at `crates/buke/src/structs.rs:247-297`. Its existing copy bridge uses aligned scratch memory and loads returned structs into registers at `crates/buke/src/codegen/bridge.rs:1-10,310-328,362-377`.

Use these existing mechanisms.

### 15.2 Logical signatures

The script-visible API should be approximately:

```text
nav.map(name: str) -> int
nav.filter(name: str) -> int
nav.mode(map: int) -> int
nav.revision(map: int) -> int

nav.nearest2(
    map: int,
    position: Vec2,
    horizontal: float,
    up: float,
    down: float,
    filter: int
) -> int

nav.nearest3(
    map: int,
    position: Vec3,
    horizontal: float,
    up: float,
    down: float,
    filter: int
) -> int

nav.path2(
    map: int,
    start: Vec2,
    goal: Vec2,
    filter: int,
    partial: bool
) -> int

nav.path3(
    map: int,
    start: Vec3,
    goal: Vec3,
    filter: int,
    partial: bool
) -> int

nav.status(request: int) -> int
nav.reason(request: int) -> int
nav.count(request: int) -> int
nav.cost(request: int) -> float

nav.point2(request: int, index: int) -> NavPoint2
nav.point3(request: int, index: int) -> NavPoint3

nav.action2(request: int, index: int) -> NavAction2
nav.action3(request: int, index: int) -> NavAction3

nav.valid(request: int, cursor: int) -> int
nav.cancel(request: int) -> int
nav.release(request: int) -> int
```

The nearest functions return request handles. A completed nearest request has zero or one result, accessible through `count` and `point2` or `point3`.

The game registers projection defaults and permitted filters. Mods cannot request unbounded search extents or arbitrary elevated capabilities.

Optional game-authorized operations:

```text
nav.set_link(map: int, link: int, enabled: bool) -> int

nav.debug_path(request: int, enabled: bool) -> int
```

Do not expose arbitrary mesh loading, collider mutation or unrestricted baking to untrusted scripts.

### 15.3 Handle format

Büke integers are signed 64-bit values, documented at `docs/buke/syntax.md:22-29`.

Use positive opaque integers for valid handles.

Suggested encoding:

| Field | Bits |
|---|---:|
| Handle kind | 3 |
| Owner lease | 20 |
| Slot | 12 |
| Generation | 28 |
| Total | 63 |

Reserve zero for an empty handle.

Validate every operation against:

- Handle kind.
- Slot occupancy.
- Generation.
- Calling module ID.
- Calling module generation.
- Current owner lease.
- Map and request state.

A numeric handle received from another mod must fail validation.

Use `ScriptHost::current_module`, `module_generation` and `is_mod` in the same way that physics2d identifies callers at `crates/physics2d/src/scripting/state.rs:321-327`.

### 15.4 Status codes

Functions creating handles return a positive handle or a negative error.

Operations return zero on success or a negative error.

`nav.status` returns:

| Value | Meaning |
|---:|---|
| 0 | Pending |
| 1 | Complete |
| 2 | Partial |
| 3 | No path |
| 4 | Cancelled |
| 5 | Stale |
| 6 | Failed |

Common negative errors:

| Value | Meaning |
|---:|---|
| -1 | Invalid or expired handle |
| -2 | Index outside result |
| -3 | Quota or resource limit |
| -4 | Permission denied |
| -5 | Invalid argument |
| -6 | Unavailable |
| -7 | Wrong dimension |
| -8 | Start outside navigation |
| -9 | Goal outside navigation |
| -10 | Search limit |
| -11 | Map not ready |
| -12 | Incompatible profile |

`nav.reason` returns the specific terminal reason, including a partial-path reason.

Expected gameplay failures return codes. Guest memory violations remain VM traps.

### 15.5 Wire structs

Proposed `NavPoint3` wire layout:

| Offset | Field | Type |
|---:|---|---|
| 0 | `position` | `f32[3]` |
| 12 | `area` | `i32` |
| 16 | `action` | `i32` |
| 20 | `status` | `i32` |
| 24 | `link_id` | `i64` |

Size 32, alignment 8.

Use an equivalent `NavPoint2` with explicit zero padding.

`NavAction2` and `NavAction3` carry the takeoff point, landing point, initial velocity, action kind, duration, link ID, tag and status.

For ordinary points, `action = -1`.

Encode and decode fields individually with explicit little-endian conversions. Zero unused bytes.

Physics2d already implements this pattern for ray results at `crates/physics2d/src/scripting/queries.rs:18-66,246-265`.

Register canonical vector types only when absent, and verify an existing registration's binary layout. Physics2d and physics3d register these types at `crates/physics2d/src/scripting/mod.rs:50-61` and `crates/physics3d/src/scripting/mod.rs:81-93`.

### 15.6 Example usage

Illustrative Büke code for the proposed API:

```buke
import nav

var request: int = 0
var cursor: int = 0

func find_route(start: Vec3, goal: Vec3):
    if request > 0:
        nav.release(request)

    var level := nav.map("warehouse")
    var filter := nav.filter("infantry")

    if level <= 0 or filter <= 0:
        request = 0
        return

    request = nav.path3(level, start, goal, filter, true)
    cursor = 0

func frame(dt: float):
    if request <= 0:
        return

    var state := nav.status(request)

    if state == 0:
        return

    if state != 1 and state != 2:
        nav.release(request)
        request = 0
        return

    if cursor >= nav.count(request):
        nav.release(request)
        request = 0
        return

    var point := nav.point3(request, cursor)

    if point.status != 0:
        return

    # The game steers toward point.position.
    # Advance cursor after reaching it.
```

This illustrates the proposed contract. It cannot be compiled against the current checkout because the namespace has not been implemented.

### 15.7 Allocation and concurrency

The hot path should allocate no result lists or dictionaries.

- Store result arrays in reusable host-side slots.
- Return borrowed data through fixed wire structs.
- Cache map and filter handles in script variables.
- Reserve all buffers when a module first uses navigation.
- Cache module metadata instead of cloning its name on every successful call.
- Use fixed-size stack buffers for individual result copies.
- Pool request and search storage.

The script bridge should own an `Arc` to shared command and read state. It need not lend the complete mutable `Navigation` resource to scripts.

At script begin, publish immutable result views. During execution, jobs are queued by owner module. At the next pump, drain commands in stable `(module_id, generation, local_sequence)` order.

Physics2d already sorts operations and removes stale module state at `crates/physics2d/src/scripting/ops.rs:196-238`.

Core can execute separate script lanes in parallel, documented at `crates/core/src/engine/scripting/system.rs:40-74`. A shared mutex acquisition order must never determine the navigation request order.

Use per-module admission capacity assigned deterministically before the script window. A global queue race must not decide which mod gets the last available ticket.

Suggested initial mod quotas:

| Resource | Limit per module |
|---|---:|
| Outstanding requests | 32 |
| New searches per frame | 16 |
| Result reads per frame | 1,024 |
| Retained result bytes | 256 KiB |
| Search states per request | 4,096 |
| Diagnostic records | 64 |

Reclaim all module resources after unload or hot reload, including outstanding jobs.

---

## 16. Debug drawing and diagnostics

### 16.1 Headless extraction

The debug feature produces engine-math line records or writes them into a caller-provided sink.

```rust
pub struct NavDebugLine {
    pub start: NavPoint,
    pub end: NavPoint,
    pub color: [f32; 4],
}

pub trait NavDebugSink {
    fn line(&mut self, line: NavDebugLine);
}

impl Navigation {
    pub fn debug_draw(
        &self,
        map: MapId,
        options: &NavDebugOptions,
        sink: &mut dyn NavDebugSink,
    ) -> Result<DebugStats, NavError>;
}
```

This follows the headless debug extraction model in `crates/physics2d/src/debug_draw.rs:1-21,82-97` and `crates/physics3d/src/debug_draw.rs:1-21`.

A server can collect lines in a diagnostic buffer for tests or send selected information to an authorized development tool.

### 16.2 Debug layers

| Layer | Suggested color |
|---|---|
| Walkable polygon outlines | Green |
| Area boundaries | Area-specific colors |
| Portals | Cyan |
| Blocked boundaries | Red |
| Tile bounds | Gray |
| Selected region | Yellow |
| Current search frontier | Blue |
| Closed search states | Muted blue |
| Raw corridor | Orange |
| Smoothed path | White |
| Partial endpoint | Amber |
| Jump arcs | Magenta |
| Drops | Orange |
| Ladders | Cyan |
| Dynamic blockers | Red |
| Dirty tiles | Purple |
| Rejected links | Dashed red |

Provide layer flags and optional filters for map, agent, request, tile range and camera bounds.

### 16.3 3D rendering

Use `DebugLines3D::line` or `Extend`.

The existing buffer:

- Accepts world-space endpoints and linear RGBA.
- Ignores non-finite values.
- Caps output at 131,072 segments.
- Supports depth testing and `on_top`.

See `crates/render3d/src/lines.rs:7-42,49-85`.

Extraction copies and clears the lines at `crates/render3d/src/extract.rs:35-43,77-83`.

Emit navigation lines during `PostUpdate`, with a configurable small surface offset to prevent depth fighting.

Use a separate navigation budget of 10,000 segments by default. Leave capacity for physics and game diagnostics.

Do not globally change `on_top` without a game-level choice.

### 16.4 2D rendering

Feed world-space line records to `DebugDraw2D::line`.

The resource is installed under the client feature at `crates/core/src/engine/init.rs:115-120`. Its world coordinates use positive Y upward and colors are sRGB at `crates/core/src/engine/render/debug_draw.rs:1-17,91-94`.

Convert linear color definitions to sRGB in the 2D bridge.

The physics2d example already demonstrates bridging collider lines at `examples/physics2d/src/lib.rs:186-190`.

### 16.5 Runtime statistics

Expose:

```rust
pub struct NavStats {
    pub maps: u32,
    pub regions: u32,
    pub transitions: u32,
    pub queued_requests: u32,
    pub active_searches: u32,
    pub completed_this_tick: u32,
    pub work_used: u32,
    pub work_deferred: u32,
    pub partial_paths: u64,
    pub failed_paths: u64,
    pub stale_paths: u64,
    pub replans: u64,
    pub dirty_tiles: u32,
    pub live_bytes: u64,
    pub peak_bytes: u64,
}
```

Keep wall-clock timing instrumentation separately gated. Deterministic counters are inexpensive enough for ordinary debugging.

---

## 17. Multiplayer and Adana migration

### 17.1 Authority

The server owns:

- Bot goals and strategic decisions.
- Navigation meshes used by authoritative AI.
- Access permissions and filter selection.
- Path requests.
- Link availability.
- Moving obstacle updates.
- Actor movement and action confirmation.
- Replanning and recovery.

Clients send player inputs or authorized interaction requests. A client-supplied path is never authoritative.

The existing multiplayer plugin receives messages in PreUpdate, simulates at `order::EARLY`, and captures state at the end of FixedUpdate. See `crates/multiplayer/src/plugin.rs:28-33,124-149`.

The proposed navigation systems fit between simulation input processing and ordinary game movement.

### 17.2 What clients need

| Client behavior | Required navigation data |
|---|---|
| Rendering remote bots | Replicated actor positions and movement state |
| Showing action animations | Action kind, start tick and relevant animation parameters |
| Local click-to-move preview | Optional matching navigation asset |
| Predicting a navigation-driven player | Matching profile, asset and relevant dynamic changes |
| Development debugging | Authorized path or mesh diagnostics |

Ordinary clients do not need the server's search queues, visited nodes or complete bot paths.

When client prediction requires identical assets, include the navigation digest in the existing required-content list. `Config::content` accepts content hashes at `crates/multiplayer/src/plugin.rs:35-42`.

If prediction does not require navigation data, avoid forcing clients to download it.

Use existing game replication for action state. Introduce new network protocol messages only if measurements justify them.

### 17.3 Adana migration proposal

No changes to `examples/adana1.6` are part of this design task.

A future migration can proceed in three stages.

#### Stage 1 — Existing waypoint graph

Convert `ActiveMap::waypoints` into `NavGraphBuilder` waypoints.

- Retain authored zone information.
- Preserve edge direction as currently authored.
- Charge geometric edge distance.
- Use a cursor instead of `Vec::remove(0)`.
- Preserve the current game-specific stuck detector.
- Handle `NoPath` by selecting a different goal or entering recovery.

This immediately addresses the unnecessary long routes measured earlier.

#### Stage 2 — Collision-derived ground mesh

Adana already converts each collision box into a fixed cuboid while creating barrels as dynamic bodies at `examples/adana1.6/src/map/mod.rs:33-75`.

Its dimensions are:

| Parameter | Value |
|---|---:|
| Radius | 0.42 |
| Standing height | 1.80 |
| Crouched height | 1.24 |
| Maximum step | 0.48 |
| Maximum climb angle | 48° |
| Snap distance | 0.25 |

Sources are `examples/adana1.6/src/map/mod.rs:81-86` and `examples/adana1.6/src/protocol.rs:420-451`.

The ground builder should consume `ActiveMap::boxes` directly or extract the synchronized fixed colliders.

Exclude decorative boxes and dynamic barrels from the initial static bake.

Adana's ramps are already represented as small steps of approximately 0.25 m at `map/mod.rs:652-695`. This is a useful stair regression scene.

Generate standing and crouched maps separately. Initially route using the standing map. Later add explicit crouch and stand transitions with headroom checks.

Retain the waypoint zones as tactical destinations even after movement uses polygons.

#### Stage 3 — Follower and actions

`bots::think` currently returns `PlayerInput`, and the authoritative simulation then performs movement at `examples/adana1.6/src/sim/mod.rs:318-359`.

Continue that arrangement.

The follower supplies the target, desired heading and action. The bot constructs its own `PlayerInput`.

Use the actual jump and gravity parameters when validating Adana-specific jump links. Its movement currently uses upward speed 7.4 and gravity magnitude 20.5 at `examples/adana1.6/src/protocol.rs:511-532`.

The dedicated server and offline simulation already share the simulation function. The server calls it at `examples/adana1.6/src/server.rs:142-151`, while offline play schedules its fixed system at `examples/adana1.6/src/client/mod.rs:231-233`.

Navigation should follow that same authority boundary.

Existing network replication of `PlayerBody` and `NetPlayer` is registered at `examples/adana1.6/src/lib.rs:88-95`. Ordinary route changes should require no additional path replication.

---

## 18. Tests and fixed scenes

All procedural test scenes should use explicit coordinates, fixed profiles and fixed seeds. Store canonical expected paths and geometry summaries where appropriate.

### 18.1 Shared query fixtures

| Test | Scene | Expected result |
|---|---|---|
| Q01 | Single convex square, start `(1,1)`, goal `(9,9)` | Direct path with two points |
| Q02 | Same start and destination | Complete, zero length, one point |
| Q03 | Two disconnected rooms | `NoPath` |
| Q04 | Same disconnected rooms with partial enabled | Endpoint on reachable boundary |
| Q05 | Two equally priced symmetric routes | Same chosen route on every run |
| Q06 | Short expensive route and longer ordinary route | Lowest weighted cost |
| Q07 | Required capability missing | Restricted transition excluded |
| Q08 | Low-cost teleporter | Correct result with admissible heuristic fallback |
| Q09 | Start outside snap range | `StartOutside` |
| Q10 | One-way graph connection | Forward succeeds, reverse fails |
| Q11 | Search budget of one unit per advance | Same terminal path as unlimited execution |
| Q12 | Hard total search limit | Explicit limit error or permitted partial result |

Add a reference Dijkstra implementation in test code. Compare A* with it across generated directed graphs, area masks, costs and capabilities.

### 18.2 Adana graph fixtures

Use independent test fixtures derived from the existing authored graph data. Keep Adana unchanged and avoid introducing an example dependency into the navigation crate.

At the proposed metre quantum and geometric cost model:

| Fixture | Expected vertex sequence | Expected raw cost |
|---|---|---:|
| Assault 13 → 11 | `[13, 14, 12, 11]` | 15,300,352 |
| Dust2 3 → 9 | `[3, 4, 5, 6, 7, 8, 9]` | 29,273,600 |

I calculated these values in memory by rounding the waypoint coordinates to `1/1024`, using doubled coordinates for distance evaluation, rounding each edge length upward, and applying area multiplier 256.

Additional checks:

- Every ordered pair on both authored graphs has a finite path.
- Removing an essential edge or isolating a waypoint produces the appropriate failure.
- A complete path never crosses an absent directed edge.

### 18.3 3D fixtures

Use a default standing profile of radius 0.35, height 1.80, step 0.35 and slope 45°.

| Test | Fixed scene | Acceptance |
|---|---|---|
| G01 | Flat 20 × 20 floor | All interior routes valid |
| G02 | Parallel walls with 0.60 m opening | Closed |
| G03 | Parallel walls with 1.20 m opening | Open at recommended resolution |
| G04 | Doorway with 1.60 m headroom | Standing rejected, compatible crouching accepted |
| G05 | 30° and 55° ramps | First accepted, second blocked |
| G06 | 0.25 m and 0.45 m steps | First accepted, second blocked |
| G07 | Narrow 0.05 m curb | Rejected as a standing step |
| G08 | Bridge at Y=4 over floor at Y=0 | Distinct layers, no unintended connection |
| G09 | 20-step staircase with 0.25 m rise and sufficient tread | Continuous route |
| G10 | Parent transform with scaled child collider | Same output as equivalent world geometry |
| G11 | Rotated and mirrored static model | Correct world-space geometry and winding |
| G12 | Heightfield increasing along +Z | Correct orientation |
| G13 | Tile boundary crossing a diagonal corridor | Connected portals without cracks |
| G14 | Sensor, dynamic and fixed colliders | Only eligible static solids baked |
| G15 | Moving crate crossing a corridor | Unsafe path invalidated before reuse |
| G16 | Enabled and disabled door link | Changes visible at configured tick |

For physical fixtures, replay paths against the actual physics3d controller.

Test goals, collision contacts, final supported position and bounded traversal time. A successful graph search alone is insufficient.

### 18.4 Top-down fixtures

| Test | Fixed scene | Acceptance |
|---|---|---|
| T01 | Outer square `(0,0)–(20,20)` with hole `(8,8)–(12,12)` | Path avoids hole |
| T02 | Same shape, agent radius 1 | Path center stays at least one unit from excluded boundary, within tolerance |
| T03 | Corridor 1.5 units wide, radii 0.4 and 0.8 | Small agent passes, large agent blocked |
| T04 | Concave U-shaped room | Funnel follows the valid corridor |
| T05 | Two polygons touching at one vertex | Disconnected |
| T06 | Bow-tie polygon | Validation error |
| T07 | Hole touches outer ring | Explicit validation error |
| T08 | Large negative world coordinates | Stable tile selection and projection |
| T09 | Hole expansion splits a room | Two connected components |
| T10 | Weighted hazard zone | Correct weighted route and preserved boundary |

### 18.5 Platformer fixtures

Use:

```text
radius           0.20
height           1.00
jump height      2.50
gravity         20.00
max air speed    4.00
safe fall        4.00
fixed dt         1 / 60
```

The jump speed is 10 units/s.

The continuous equal-height flight time is one second. Under the engine-style discrete integrator, the ideal foot displacement returns to zero after 59 ticks, and the maximum displacement is approximately 2.4167 units.

These values were independently calculated during this review.

| Test | Fixed scene | Acceptance |
|---|---|---|
| P01 | Gap 2.5 units, equal floor heights, adequate launch and landing room | Valid jump |
| P02 | Gap 5 units with no intermediate support | No jump |
| P03 | Platform 2 units above start with reachable horizontal position | Valid ascending jump with descending landing |
| P04 | Platform 2.6 units above start | No ordinary jump |
| P05 | Mandatory launch anchor at `x=-0.5`, low ceiling across the apex | Corresponding jump rejected |
| P06 | Thin vertical wall crossing the trajectory | Swept collision detects wall |
| P07 | Drop 3.5 units | Accepted |
| P08 | Drop 4.5 units | Rejected |
| P09 | One-way platform above actor | Ascending pass and descending landing |
| P10 | Drop-through permission disabled | No drop-through link |
| P11 | Same platform, permission enabled | Directed drop-through with support ID |
| P12 | Ladder with clear top and bottom | Climb transition |
| P13 | Ladder exit blocked by ceiling | No usable exit |
| P14 | Explicit forbidden takeoff zone | No generated jump from zone |
| P15 | Equivalent metre and 32-pixel scenes | Equivalent normalized reachability |

Run the accepted trajectories through `CharacterController2D::move_pure`.

Use the existing one-way test at `crates/physics2d/tests/one_way.rs:50-93` as the behavioral reference.

### 18.6 Asset and hostile-input tests

Required cases:

- Truncated header and directory.
- Wrong magic and unsupported major version.
- Overflowing `count × stride`.
- Overlapping sections.
- Out-of-range vertex indices.
- Invalid area IDs.
- Non-convex regions.
- Dangling action references.
- Inconsistent reciprocal portals.
- Invalid profile dimensions.
- Excessive spans and transition counts.
- Huge but syntactically valid geometry.
- Hash mismatch.
- Cancel during read, decode, validation and publication.
- Scene unload during worker execution.
- Repeated replacement of the same map.

Add a fuzz target for the decoder and graph validator, and a separate fuzz target for normalized builder input.

Acceptance requires bounded memory use, no panics, no infinite loops and no publication of a partially decoded map.

### 18.7 Script tests

Follow the end-to-end approach already used in `crates/physics2d/tests/scripting.rs:12-39,204-252`.

Test real Büke scripts and mods for:

- All three navigation modes.
- Physics2d, physics3d and navigation namespaces in one engine.
- Correct vector and result layouts.
- Zero-step and multi-step frames.
- Stale handles.
- Cross-module handle use.
- Hot reload and unload.
- Quota exhaustion.
- Permission denial.
- Cancellation and slot reuse.
- Trapping script cleanup.
- Large repeated result reads without growth in per-module retained memory.

### 18.8 Determinism matrix

Run the same recorded requests and changes under:

| Configuration | Variation |
|---|---|
| Native headless | One worker, several workers |
| Native client | 30, 60 and 144 render frames per second |
| wasm32 threaded | Browser workers enabled |
| wasm32 single-threaded | No atomics or shared memory |
| Repeated executions | At least 100 runs for tie and scheduling fixtures |
| Search budgets | Very small, normal and large |

Compare:

- Quantized path points.
- Region and link sequences.
- Costs.
- Terminal reasons.
- Completion ticks under identical authoritative budgets.
- Published map digest when loading identical assets.

When changing search budgets, completion ticks may differ. Final paths and statuses should remain the same unless a hard query limit is deliberately changed.

---

## 19. Performance targets and measurement

These are acceptance targets for implementation. No navigation performance benchmark has been run because the subsystem does not exist yet.

### 19.1 Initial targets

Measure release builds on a recorded reference desktop and at least one representative browser device. Publish hardware, browser, compiler, feature set and build revision with results.

| Metric | Native target | Browser target |
|---|---:|---:|
| Game without navigation | Zero navigation work and dependencies | Same |
| Installed plugin with empty queues | Under 10 µs per frame | Under 30 µs per frame |
| 1,000 agents following existing paths | Under 0.5 ms p95 per tick | Under 1.5 ms p95 |
| Scheduled search work at default budget | Under 1.5 ms p95 per tick | Under 3 ms p95 |
| Single-threaded bake advancement | Under 1.25 ms p95 | Under 1.5 ms p95 |
| Largest individual cooperative bake operation | Under 100 µs target | Under 250 µs target |
| 128 short requests submitted simultaneously | 95% complete within 8 ticks | Same deterministic work allowance |
| Hot follower path | Zero heap allocations after warm-up | Same |
| Loaded 10,000-region graph | Under 8 MiB resident graph memory | Same |

Measure the largest frame and p99 as well as p95. An average can conceal a severe loading hitch.

For a 256 × 256 m 3D test level at 0.25 m resolution and moderate geometry complexity, set an initial native offline baking target of five seconds and a peak working-memory target of 128 MiB. Establish a browser target after the geometry prototype confirms its computational profile.

### 19.2 Benchmark scenes

1. **Straight corridors**  
   32 independent 16-region chains, 128 simultaneous queries of eight transitions.

2. **Open floor**  
   100 × 100 m, multiple tile boundaries, 1,000 following agents.

3. **Maze**  
   10,000 regions, seeded obstacles, short and long requests including unreachable destinations.

4. **Stacked warehouse**  
   Five floors, ramps, stairs, mezzanines and low ceilings.

5. **Platform tower**  
   500 walkable intervals, 100 ladders, several jump profiles and blocked arcs.

6. **Door churn**  
   Toggle 50 doors and move 20 blockers while 256 agents follow existing routes.

7. **Pathological bake**  
   A huge triangle, highly overlapping geometry, dense narrow spans and long ring edges.

8. **Scripting workload**  
   Multiple modules polling 100 completed paths and reading points over 10,000 frames.

### 19.3 Measurement methodology

Create ignored release benchmarks and browser harnesses.

```sh
cargo test -p efeengine-navigation --release \
  --test perf -- --ignored --nocapture

cargo test -p efeengine-navigation --release \
  --features bake3d,top-down,platformer,physics2d,physics3d \
  --test bake_perf -- --ignored --nocapture
```

For each measurement:

- Warm up for at least 300 frames.
- Measure at least 3,000 frames.
- Record median, p95, p99 and maximum.
- Record work units and queue lengths.
- Record bytes and allocations.
- Record the number of rejected or partial queries.
- Measure identical workloads with the plugin disabled.
- Record separate capture, generation, validation and publication times.

Use platform time for runtime timing. A counting allocator can be used in native test binaries.

For binary size, compare otherwise identical builds with:

- No navigation dependency.
- Runtime queries only.
- Runtime and assets.
- All owned builders.
- Optional renderer and physics integrations.
- A separate `rerecast` evaluation build.

Measure stripped native executable size, wasm module size and compressed wasm transfer size. Report the delta for each feature combination.

### 19.4 Build gates

The project's existing server dependency test intentionally isolates package feature resolution at `scripts/check_server_deps.sh:1-21`.

Extend that approach:

```sh
cargo test -p efeengine-navigation --no-default-features

cargo test -p efeengine-navigation \
  --features assets,bake3d,top-down,platformer,scripts

cargo test -p efeengine-navigation \
  --features physics2d,physics3d,platformer,bake3d

cargo tree -p efeengine-navigation \
  --no-default-features -e normal --target all
```

The default navigation package must have no Rapier, SDL, wgpu, Bevy or render3d dependency.

Check headless builds with asset loading, scripts and the optional physics adapters separately.

For wasm:

```sh
cargo +nightly check -p efeengine-navigation \
  --target wasm32-unknown-unknown \
  -Z build-std=panic_abort,std \
  --features assets,bake3d,top-down,platformer,scripts
```

For the genuine single-threaded variant, use the same encoded rustflags override and separate target directory as `xtask/src/main.rs:643-647`.

Add browser execution tests for both variants. A successful `cargo check` does not establish working browser scheduling.

Extend the platform boundary scan's guarded crate list at `scripts/check_platform_boundary.sh:14`.

---

## 20. Acceptance criteria

### 20.1 Architecture

- [ ] No new fields or methods on `Engine`.
- [ ] No new dependency in `crates/core`.
- [ ] Games without navigation have unchanged runtime scheduling and dependency trees.
- [ ] Runtime queries and asset loading work without physics.
- [ ] Default navigation works headlessly.
- [ ] Renderer integration remains optional.
- [ ] No cyclic crate or module dependencies.
- [ ] New source files stay below approximately 800 lines.
- [ ] Platform boundary and server dependency checks pass.

### 20.2 Runtime

- [ ] All three navigation modes use the same request, path and filter API.
- [ ] A* matches reference Dijkstra costs on the graph test corpus.
- [ ] Portal smoothing never crosses blocked geometry in the validated fixtures.
- [ ] Partial paths always terminate on reachable geometry.
- [ ] Requests obey the fixed-tick and total search limits.
- [ ] Request fairness prevents indefinite starvation.
- [ ] Released and stale handles fail safely.
- [ ] Path following requires no per-frame heap allocations after warm-up.
- [ ] Identical authoritative inputs produce identical query outputs across targets.

### 20.3 Builders

- [ ] Static geometry and synchronized physics3d colliders both produce usable 3D meshes.
- [ ] Radius, headroom, steps, slopes and stacked floors pass the fixed fixtures.
- [ ] Top-down polygons, holes and clearance pass the fixed fixtures.
- [ ] Platform jump, drop, one-way and ladder transitions pass controller replay.
- [ ] Explicit zones control generation deterministically.
- [ ] Moving blockers invalidate affected routes immediately.
- [ ] Tile replacement cannot publish an obsolete generation.

### 20.4 Assets and scripts

- [ ] Offline and runtime baking use the same normalized inputs and builder.
- [ ] `.efnav` files have version, source hash and integrity validation.
- [ ] Hostile inputs cannot exceed configured resource limits.
- [ ] Threaded and cooperative loading both work.
- [ ] Browser tests include a genuine single-threaded build.
- [ ] Büke scripts can submit, poll, read and release queries.
- [ ] Mods cannot access another module's handles.
- [ ] Reloads and traps leave no permanent navigation resource leak.

### 20.5 Documentation

- [ ] Root and crate `structure.md` documents are updated.
- [ ] Rust and Büke navigation notes are added.
- [ ] The demonstration runs in native, headless and browser configurations.
- [ ] Generated API references agree with the actual plugin.
- [ ] Benchmark reports and known geometry limitations are published.

The existing public API documentation procedure is at `docs/gamewiki/SKILL.md:50-65`.

After implementation, add navigation to:

- `crates/gamewiki/Cargo.toml`
- `crates/gamewiki/src/lib.rs`
- `crates/gamewiki/tests/common/mod.rs`
- `docs/gamewiki/tools/gen_rust_reference.py`

The current headless namespace registration example is at `crates/gamewiki/tests/common/mod.rs:10-19`.

Run:

```sh
GAMEWIKI_UPDATE=1 cargo test -p efeengine-gamewiki --test buke_reference
python3 docs/gamewiki/tools/gen_rust_reference.py
cargo test -p efeengine-gamewiki
graphify --update
```

---

## 21. Implementation work packages

These packages are designed to be assigned to separate coders. Freeze the public data contract and fixture conventions before parallel implementation.

Paths below are relative to `crates/navigation/` unless otherwise stated.

### WP0 — Architecture and contracts

**Owner:** Integration lead  
**Depends on:** Nothing  
**Parallel:** First package

Owned files:

```text
Cargo.toml                       workspace
crates/navigation/Cargo.toml
crates/navigation/src/lib.rs
crates/navigation/src/error.rs
crates/navigation/src/ids.rs
crates/navigation/src/units.rs
crates/navigation/src/config.rs
crates/navigation/structure.md
docs/NAVIGATION.md
```

Deliver:

- Package and feature declarations.
- Coordinate, ID, profile and budget contracts.
- Error enums.
- Module import rules.
- Shared test fixture conventions.
- Compilation without optional features.

The integration lead retains ownership of root manifests, `lib.rs` exports and workspace-wide configuration.

### WP1 — Geometry and graph foundation

**Depends on:** WP0  
**Parallel with:** WP2 evaluation and WP3 API scaffolding

Owned files:

```text
src/geometry/
src/graph/
tests/graph.rs
tests/geometry.rs
tests/fixtures/graph/
```

Deliver:

- Quantized predicates and projections.
- Convex polygon, interval and waypoint representation.
- Directed transitions and action data.
- Stable graph construction.
- Spatial lookup.
- Graph validation.
- Adana graph fixtures.

Acceptance includes indexing correctness, graph connectivity and malformed topology rejection.

### WP2 — Third-party baker evaluation

**Depends on:** WP0  
**Parallel with:** WP1 and WP3

Owned files:

```text
tools/nav-eval/
docs/reports/navigation-baker-evaluation.md
```

Deliver:

- Isolated pinned `rerecast` evaluation.
- Optional `landmark` comparison.
- Both wasm build results.
- Small, large and pathological bake measurements.
- Maximum indivisible operation time.
- Dependency and binary-size measurements.
- Recommendation on adopting or retaining the owned baker.

This package must not introduce evaluation dependencies into the production runtime.

### WP3 — Plugin, scheduling and request storage

**Depends on:** WP0 for scaffolding, WP1 and WP4 for completion

Owned files:

```text
src/plugin.rs
src/runtime/maps.rs
src/runtime/requests.rs
src/runtime/scheduler.rs
src/runtime/stats.rs
tests/scheduler.rs
tests/plugin.rs
```

Deliver:

- `Navigation` resource.
- Plugin installation.
- Generational request storage.
- Search scratch pool.
- Deterministic queue and fairness.
- Fixed-tick work accounting.
- Result lifetime and cancellation.
- Empty-plugin benchmarks.

### WP4 — Search and smoothing

**Depends on:** WP1  
**Parallel with:** WP5, WP6 and WP7 after graph contracts are frozen

Owned files:

```text
src/query/
tests/search.rs
tests/partial.rs
tests/funnel.rs
tests/determinism.rs
```

Deliver:

- Nearest-point query.
- Weighted A*.
- Filter handling.
- Partial-path selection.
- Incremental reconstruction.
- Funnel and corridor validation.
- Reference Dijkstra comparison.

This is the main runtime correctness package.

### WP5 — Asset format and validation

**Depends on:** WP1  
**Parallel with:** WP4 and builders

Owned files:

```text
src/asset/
tests/asset.rs
tests/asset_hostile.rs
tests/fixtures/assets/
fuzz/
docs/NAVIGATION_FORMAT.md
```

Deliver:

- Frozen binary specification.
- Checked encoder and decoder.
- Canonical hashes.
- Stepped validation.
- Platform streaming.
- Golden fixtures and fuzz targets.

### WP6 — 3D generation

**Depends on:** WP1, WP2 decision, WP8 job contract  
**Parallel with:** WP7, WP9 and WP10

Owned files:

```text
src/bake/ground3d/
tests/ground3d.rs
tests/ground3d_seams.rs
tests/fixtures/ground3d/
```

Deliver:

- Triangle rasterization.
- Layered spans.
- Clearance, slope and stair tests.
- Radius erosion.
- Convex regions.
- Surface detail.
- Tile seams.
- Resumable generation.

If `rerecast` wins the evaluation, this package owns the adapter and normalization layer instead of duplicating accepted functionality.

### WP7 — Top-down generation

**Depends on:** WP1, WP8 job contract

Owned files:

```text
src/bake/topdown/
tests/topdown.rs
tests/fixtures/topdown/
```

Deliver:

- Ring validation.
- Hole handling.
- Conservative radius clearance.
- Adaptive subdivision.
- Convex decomposition.
- Area and zone overlays.
- Steppable generation.

### WP8 — Build jobs and publication

**Depends on:** WP0 and WP1  
**Parallel with:** WP4 and WP5

Owned files:

```text
src/bake/mod.rs
src/bake/input.rs
src/bake/canonical.rs
src/bake/jobs.rs
src/bake/tiles.rs
src/runtime/changes.rs
tests/jobs.rs
tests/publication.rs
```

Deliver:

- Immutable normalized inputs.
- Shared builder state-machine contract.
- Worker submission and fallback.
- Cooperative frame budgets.
- Cancellation.
- Input revision checks.
- Transactional map publication.

Publish the `BakeJob` step interface early so builder coders can proceed independently.

### WP9 — Physics and scene adapters

**Depends on:** WP1, WP8 input contracts  
**Parallel with:** All geometry builders

Owned files:

```text
src/adapters/physics2d.rs
src/adapters/physics3d.rs
src/adapters/scene3d.rs
tests/physics2d_adapter.rs
tests/physics3d_adapter.rs
tests/scene3d_adapter.rs
```

Deliver:

- Synchronized collider extraction.
- Shape conversion.
- Compound and scaled collider handling.
- Sensor and group filtering.
- Static model extraction.
- Snapshot timing and revision handling.
- Source equivalence fixtures.

Split ownership by dimension if there are enough coders.

### WP10 — Platformer generation

**Depends on:** WP1, WP8, with WP9 for physical integration

Owned files:

```text
src/bake/platformer/
tests/platformer.rs
tests/platformer_replay.rs
tests/fixtures/platformer/
```

Deliver:

- Surface extraction and interval splitting.
- Jump candidate generation.
- Fixed-step arc verification.
- Swept capsule collision.
- Drop and drop-through links.
- Ladders and explicit zones.
- Physical controller replay.

This package deserves its own coder because its movement correctness is independent of ordinary polygon generation.

### WP11 — Büke bridge

**Depends on:** WP0, WP3 and WP4 contracts  
**Parallel with:** Builders and assets

Owned files:

```text
src/scripting/
tests/scripting.rs
tests/scripting_limits.rs
```

Deliver:

- `nav` namespace.
- Canonical vector registration.
- Script handle ownership.
- Fixed-size result structs.
- Stable command pumping.
- Script limits.
- Hot reload and trap tests.
- Coexistence with physics plugins.

### WP12 — Agent following and dynamic changes

**Depends on:** WP3, WP4, WP8

Owned files:

```text
src/components.rs
src/agents.rs
src/runtime/obstacles.rs
tests/agents.rs
tests/obstacles.rs
```

Deliver:

- Agent and goal components.
- Replanning policy.
- Cursor and steering behavior.
- Action acknowledgement.
- Immediate blocking overlays.
- Dirty tile scheduling.
- Selective path invalidation.

Keep all movement and character application outside the navigation crate.

### WP13 — Debug drawing and demonstration

**Depends on:** WP1, WP3, WP4  
**Parallel with:** Builders and script integration

Owned files:

```text
src/debug/
tests/debug.rs
examples/navigation/
```

Deliver:

- Headless debug extraction.
- 2D and 3D rendering bridges.
- Interactive query inspection.
- Three demonstration modes.
- Budget and generation overlays.
- Native and browser smoke tests.

The demo should initially work with authored graphs, then gain each automatic generator as it becomes available.

### WP14 — Native tool and integration

**Depends on:** WP5, WP6, WP7, WP8, WP10

Owned files:

```text
crates/nav-bake/
docs/NAVIGATION_ASSETS.md
tests/asset_roundtrip.rs
```

Deliver:

- `.navsrc` manifest.
- Native bake, inspect, validate and check commands.
- Normalized offline generation.
- Stale-data detection.
- Offline and runtime graph equivalence tests.

### WP15 — Performance, documentation and release gates

**Depends on:** All applicable implementation packages  
**Owner:** Integration lead plus dedicated test owner

Owned files:

```text
crates/navigation/tests/perf.rs
crates/navigation/tests/bake_perf.rs
scripts/check_platform_boundary.sh
scripts/check_server_deps.sh
crates/gamewiki/
docs/gamewiki/
structure.md
ROADMAP.md
```

Deliver:

- Benchmark results.
- Dependency and binary-size reports.
- Both wasm build variants and browser execution.
- Native and headless acceptance.
- Generated API references.
- Guardrail and module dependency review.
- Final acceptance report.

### 21.1 Implementation order

```text
WP0
 ├── WP1 ──┬── WP4 ──────────────┬── WP3 completion
 │         ├── WP5               ├── WP11
 │         └── WP8 ──────────────┼── WP12
 │                               ├── WP9
 ├── WP2 ────────────────────────┼── WP6
 └── WP3 scaffolding             ├── WP7
                                 ├── WP10
                                 └── WP13

WP5 + builders + WP8 ─────────────── WP14

All packages ─────────────────────── WP15
```

WP2's selection decision gates the production 3D baker. It should not block authored graphs, querying, scripts or 2D work.

### 21.2 Suggested staffing with four coders

| Phase | Coder A | Coder B | Coder C | Coder D |
|---|---|---|---|---|
| Foundation | WP0, WP3 | WP1 | WP2 | Shared fixtures and test harness |
| Runtime | WP3 | WP4 | WP8 | WP5 |
| Geometry | WP6 | WP7 | WP9 | WP10 |
| Integration | WP12 | WP11 | WP13 | WP14 |
| Release | WP15 integration | Search and perf review | Browser validation | Asset and fuzz review |

This assignment avoids having multiple coders edit the same module simultaneously.

---

## 22. Smallest useful first release

### Version 0.1 — Authored navigation

Ship:

- Authored waypoint graphs.
- Authored convex polygon meshes.
- Shared directed transitions.
- Nearest point.
- Weighted A*.
- Areas and capability filtering.
- Partial paths.
- Funnel smoothing.
- Bounded fixed-tick request scheduling.
- Rust runtime API.
- Büke handles and result access.
- Headless debug extraction.
- Basic 2D and 3D debug bridges.
- Adana-derived graph regression fixtures.

No automatic geometry generation is necessary for this milestone.

A game can immediately replace an unweighted waypoint search, author navigation polygons and issue deterministic, bounded queries.

The acceptance demonstration should include both Adana graph examples and a manually authored polygon room with a hole represented by connected convex regions.

### Version 0.2 — Assets and top-down navigation

Add:

- `.efnav` files.
- Cooperative jobs.
- Offline asset tool.
- Top-down polygon and radius generation.
- Script and browser integration.
- Version and source hash checks.

This milestone proves asynchronous generation and asset handling before the more expensive 3D builder arrives.

### Version 0.3 — 3D ground navigation

Add:

- Static triangle extraction.
- Physics3d and scene adapters.
- Layered ground generation.
- Steps, slopes, radius and headroom.
- Tile seams.
- Dynamic blockers and rebuilds.
- Explicit traversal actions.

### Version 0.4 — Platformer navigation

Add:

- Physics2d surface extraction.
- Jump and drop generation.
- Arc verification.
- One-way platforms.
- Ladders.
- Author-defined traversal zones.
- Controller replay and movement-specific tests.

### Later versions

Consider:

- Exact-vector polygon generation.
- Hierarchical search across large worlds.
- Reverse searches and shared goal caches.
- Crowd avoidance.
- Dynamic platforms and time-dependent links.
- Editor visual authoring.
- Incremental source editing and partial asset streaming.

---

## 23. Decisions for the owner

These decisions can remain open while the shared runtime is implemented.

| Decision | Recommendation | Consequence |
|---|---|---|
| One navigation crate or separate crates per dimension | One plugin crate with independent Cargo features | One API, one scheduler and less duplication |
| Own the query algorithm or use a navigation runtime | Own the query runtime | Direct control over budgets, actions and determinism |
| Own the 3D baker or adopt `rerecast` | Evaluate `rerecast` first, retain the steppable owned design as the baseline | More engineering if upstream stages cannot meet wasm frame limits |
| Accuracy of the first top-down builder | Conservative grid-based convex mesh | Configurable precision and predictable execution, with possible loss of narrow features |
| Agent radius support | Separate baked profiles | More asset storage and reliable clearance |
| Arbitrary gravity | `+Y` up initially | Smaller, testable implementation |
| Partial paths | Explicit opt-in per request | Games decide whether partial progress is useful |
| Dynamic obstacles | Immediate safe overlay followed by optional tile rebuilding | Responsive invalidation with bounded background work |
| Crowd avoidance | Separate later feature | Avoids coupling search to a second character simulation |
| Script permissions | Read/query by grant, mutations explicitly authorized | Predictable mod ownership and resource use |
| Server determinism | Identical queries from identical assets, tick-stamped publications | Practical replay and multiplayer testing |
| Client navigation | Optional for previews or prediction | Smaller ordinary multiplayer clients |
| Asset storage | Versioned `.efnav`, one profile per file | Simple cache keys, limits and independent loading |
| Adana adoption | Separate follow-up migration after version 0.1 | Existing gameplay stays stable while the generic runtime matures |
| Compatibility policy | Permit API changes during 0.x, version the asset format independently | Early corrections remain affordable |

The most consequential decision is the automatic 3D generation backend. Its evaluation should begin early, alongside development of the shared graph.

---

## 24. Final recommendation

Start with **WP0, WP1, WP2 and WP3**, followed by the shared search implementation in WP4.

The first useful deliverable is a small, deterministic navigation runtime that can answer real route queries from authored data. The automatic builders, physics adapters, rendering integrations and asset pipeline can then be developed against a stable contract.

This approach satisfies the repository's plugin architecture, supports native games and headless servers, gives single-threaded wasm an explicit execution strategy, and leaves room to adopt a better upstream geometry implementation without changing the game-facing navigation API.

**Verification boundary:** I reviewed the checkout, verified the existing integration points, checked upstream crate documentation and calculated the Adana graph and jump fixtures in memory. I made no file changes. The proposed APIs, performance budgets, geometry algorithms and acceptance thresholds remain implementation specifications requiring compilation, browser execution and measurement.