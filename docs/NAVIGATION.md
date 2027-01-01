# Navigation (`efeengine-navigation`)

`efeengine-navigation` is an opt-in, headless navigation crate providing quantized integer
geometry, authored navigation graphs and convex polygon meshes, top-down 2D outline generation,
cooperative/worker build jobs with transactional publication, bounded nearest-point queries,
incremental weighted A* search, funnel smoothing, the runtime `Navigation` scheduler plugin,
debug line extraction and an optional `nav` Büke scripting namespace.

It depends on `efeengine-core` (`default-features = false`, using its re-exported `Vec2` and
`Vec3` plus plugin/scripting traits), `efeengine-platform` (worker pool, `Request` handles and
monotonic clock), `blake3` (`default-features = false, features = ["std"]`, already in the
workspace lockfile for canonical input hashing) and `thiserror`. Optional Cargo features are
`scripts` (`src/scripting/` and `NavigationPlugin::with_scripts`), `draw2d` (`DebugDraw2D` bridge,
enabling `efeengine-core/client`) and `draw3d` (`DebugLines3D` bridge, adding
`efeengine-render3d`). It compiles natively and for `wasm32-unknown-unknown`.

## What exists now

- Contracts: `NavMode`, `NavPoint`, `NavExtent`, `NavBounds`, `Quantizer`, `QPoint`, `Q2Point`,
  `AabbQ`, `AgentProfile`, `NavConfig`, `WorkBudget`, `RequestPriority`, generational handles
  (`MapId`, `RequestId`, `BakeId`, `ObstacleId`, `FilterId`), `RegionId`, `TransitionId`,
  `RegionRef`, `NavError` and `TopologyError`.
- Geometry (`geometry`): exact integer `isqrt_floor_u128`/`isqrt_ceil_u128`, squared distances,
  `orient2d`, closed segment intersection, CCW convexity validation, directed edge alignment,
  segment intersection rounding and projections onto segments, 2D/3D convex polygons and platformer
  surface intervals.
- Graph (`graph`): `NavGraphBuilder`, immutable `NavMesh` and `NavSnapshot`, `Region`
  (`ConvexPolygon` with 3–8 vertices, `SurfaceInterval`, `Waypoint`), `Transition` (`Portal`,
  `WaypointEdge`, `Link`), `PortalEdge`, `ActionRecord`, `ActionKind`, `LinkSpec`,
  `LinkDirection`, `TransitionSpec`, flat deterministic BVH `SpatialIndex` and `validate_mesh`.
- Query (`query`): `NavFilter`, `nearest_point` / `NearestQuery` / `NavLocation`, `IndexedMinHeap`,
  `SearchScratch`, `NavPath` / `PathPoint` / `PathAction` / `PathOutcome` / `PartialReason`,
  incremental `NavSearch`, `find_path_blocking`, corridor validation with portal-midpoint fallback,
  and integer-predicate funnel smoothing.

- Runtime plugin and scheduler (`plugin`, `runtime`): `Navigation` resource, `NavigationPlugin`,
  generational `MapId`/`FilterId`/`RequestId` tables, staged map publication (`queue_replace_map`,
  `queue_remove_map`, `publish_pending`) while in-flight requests finish on old `NavSnapshot`s,
  scene-unload cleanup (`insert_map_for_scene`, `handle_scene_unloaded`, `SceneUnloaded` capture),
  lazy `SearchScratch` and `NavPath` pooling (scratch always returned on failure via `try_begin` /
  `try_finish_into` / `cancel`), fixed-tick work accounting, priority tiers with reserved `Urgent`
  slots, owner-fair admission, anti-starvation aging, optional `result_ttl_ticks` expiry, and
  `validate_path`.
- Büke scripting bridge (`scripting`, feature `scripts`): `nav` namespace (version 1, owner
  `efeengine-navigation`), `NavScripts` resource, canonical `BukeVec2`/`BukeVec3` registration,
  63-bit owner-leased handles, fixed-layout `NavPoint2`, `NavPoint3`, `NavAction2` and `NavAction3`
  structs, game map/filter lookup, mod-owned waypoint/polygon/surface/link authoring, deterministic
  command pumping ordered by `(module_id, generation, local_seq)`, immutable read snapshots,
  per-mod quotas, and cleanup on unload/reload/trap.

- Build jobs and publication (`bake`, `runtime::changes`): `BakeKernel`, `BakeJob`, `BakeInput`,
  `BakeConfig`, `BakeLimits`, `BakeBudget`, `BakeStats`, `BakeStage`, `BakeProgress`, `BakedMap`,
  `BakeDiagnostic`, `BakeError`, domain-separated BLAKE3 `InputHasher` / `hash_normalized_topdown`
  (`"efeengine-navigation-input-v1"`), floor-division tile math (`TileCoord`, `div_floor_i32`,
  `div_floor_i64`), iterative `SpatialBuildJob`, `NavBuilds` resource (`BakeRequest`,
  `BakeTarget`, `BakeSchedulerConfig`, `BakeBackend`, `BuildStatus`), and transactional batch
  publication (`PublishOp`, `PublishBatch`, `PublishTarget`, `PublishOutcome`,
  `PublishDiscardReason`, `MapSourceKey`).
- `.efnav` v1.0 assets (`asset`, WP5; spec in `docs/NAVIGATION_FORMAT.md`): deterministic
  `encode_navmesh`, checked `decode_navmesh` / `decode_navmesh_checked`, `parse_header`,
  `parse_directory`, `AssetLimits`, `AssetError`, steppable `AssetValidator`, streaming
  `AssetLoadJob` (`BakeKernel`) and `NavBuilds::request_asset(AssetLoadRequest)`. Native disk I/O
  runs on worker threads when enabled; browser streams poll `ByteStream::try_next` and slice large
  chunks in bounded steps. Hash mismatches fail with `NavError::InputHashMismatch` without
  publishing. Offline CLI tool: `crates/nav-bake` (`efe-nav-bake`).
- Top-down 2D generation (`bake::topdown`): `TopDownInput`, `Polygon2`, `Zone2`, `TopDownProfile`,
  `TopDownBakeConfig`, `TopDownSettingsQ`, `NormalizedTopDown`, `TopDownInputError`, `RingKind`,
  `TopDownJob` (steppable validation, hole/obstacle handling, exact integer radius erosion,
  adaptive quadtree subdivision, deterministic rectangle merging, O(n log n) sweep portal
  generation, zone overlays, authored link snapping, incremental BVH and validation).

## Not implemented yet

This crate ships version 0.1 (WP0, WP1, WP3, WP4, WP11 and WP13) plus WP7 (top-down 2D generation)
and WP8 (build jobs and transactional publication) of `docs/reports/2026-12-31-navigation.md`.
The `.efnav` asset format (WP5), automatic 3D ground baking (WP6), physics/scene adapters (WP9),
platformer baking (WP10), and ECS agent following / dynamic obstacles / runtime link toggling
(WP12) are not implemented yet.

## Coordinate conventions

| Mode | Navigation plane | Vertical axis | Position convention |
|---|---|---|---|
| `NavMode::Ground3D` | XZ (`(x, -z)` for CCW) | Y (`+Y` up) | Feet |
| `NavMode::TopDown2D` | XY | None (`z = 0`) | Agent center |
| `NavMode::Platform2D` | X walking intervals | Y (`+Y` up, `z = 0`) | Feet |

Convex polygons must be wound counter-clockwise: in XY for `TopDown2D`, and viewed down from `+Y`
(normal `+Y`) for `Ground3D`.

Coordinates are quantized once when authored using `Quantizer` (power-of-two `quanta_per_unit`,
default `QUANTUM_METERS = 1024`; `QUANTUM_PIXELS = 32` is provided for pixel-scale maps). Rounding
uses `f64::round` (half away from zero). Coordinates must lie inside `[-MAX_COORD_Q, MAX_COORD_Q]`
(`MAX_COORD_Q = 1 << 28`) so doubled coordinates, squared distances and cross products stay inside
`i128` without overflow.

## Authoring graphs and meshes

Use `NavGraphBuilder`:

- `add_waypoint(position, area)` — adds a waypoint node (`area` in `0..32`).
- `add_polygon(vertices, area)` — adds a strictly convex CCW polygon with `3..=8` vertices.
- `add_surface(a, b, support, area)` — adds a `Platform2D` surface interval (`a.x != b.x`).
- `connect(from, to, spec)` / `connect_both(a, b, spec)` — adds directed or symmetric portals,
  shared edges, waypoint edges or explicit action links.
- `connect_shared_edges()` — automatically connects collinear overlapping boundary edges of
  positive length with matching heights and opposite winding (single-vertex touches and stacked
  floors at different `Y` heights stay disconnected).
- `add_link(spec)` — snaps `from` and `to` onto existing regions using `spec.snap_extent` and emits
  a `Forward` or `Both` link carrying an `ActionRecord`.
- `build()` — canonically sorts outgoing transitions per region, pairs reciprocal portals, builds
  the flat BVH, runs `validate_mesh` and returns `NavMesh`.

Non-zero persistent `link_id` values must be unique per link (a single `LinkDirection::Both` pair
may share its ID between `u -> v` and `v -> u`).

## Filtering, costs and determinism

- `NavFilter` carries `allowed_areas: u32`, `capabilities: u32`, `area_cost_q8: [u16; 32]`
  (`256` = `1.0`, `512` = `2.0`) and `max_link_cost: u64`. Permitted areas must have a non-zero
  cost multiplier.
- Search states are `(region, incoming_transition)`. Transition cost across a region is
  `ceil(‖entry - exit‖) × area_cost_q8[area]` evaluated in doubled integer quanta (so portal
  midpoints are exact integers) using `isqrt_ceil_u128`, plus any `traversal_cost` on the
  transition. All additions and multiplications are checked and return `NavError::Limit` on
  overflow.
- The heuristic is `floor(‖p - goal‖) × min(area_cost_q8)` across allowed areas present in the
  mesh. If any enabled, permitted link transition has `traversal_cost < floor(‖takeoff - landing‖)
  × min_area_cost` (for example a cheap teleporter), the query falls back to `h = 0` (Dijkstra) so
  optimality is preserved.
- The indexed binary min-heap uses total key `(f_cost, h_cost, g_cost, region_id, incoming_tid)`.
  Relaxation requires strict improvement; ties keep the earlier predecessor.
- The path is optimal for the discrete midpoint/endpoint graph cost model. After funnel smoothing,
  the continuous geometric path length (`NavPath::length`) may differ from the discrete cost,
  especially when crossing multiple area types.

## Incremental search and zero-allocation reuse

Pre-allocate `SearchScratch::with_capacity(states, points)` and `NavPath::with_capacity(points,
corridor, actions)`, then run:

1. `NavSearch::begin(snapshot, query, filter, scratch)`
2. Loop `search.advance(&mut budget)` with a `WorkBudget` until `SearchProgress::Done`
3. `search.finish_into(&mut path)` (or `finish()` to allocate a fresh `NavPath`, or `cancel()` to
   reclaim `scratch`)

Every phase (start projection, goal projection, shortcut-link admissibility scan, A* expansion,
corridor reconstruction, funnel smoothing, boundary expansion and corridor validation) consumes 1
work unit per atomic step, so `WorkBudget::new(1)` always makes progress and yields the same
terminal result as `WorkBudget::unlimited()`.

After warm-up, `nearest_point`, `NavSearch` with `finish_into` and `find_path_blocking` perform
zero heap allocations. Internal buffers fail with `NavError::Limit` (or `NavError::SearchLimit`)
instead of growing past their pre-allocated capacities.

## Nearest point and partial paths

- `nearest_point` requires explicit `NavExtent`. For `Platform2D` grounding beneath an airborne
  actor, set `up = 0.0` (`NavExtent::downward`). For stacked 3D floors, combine tight vertical
  extents with `NearestQuery::with_hint` (or `PathQuery::start_region_hint` / `goal_region_hint`).
  Equal-distance ties prefer the hint, then the lowest region ID.
- When `PathQuery::allow_partial` is `true`, disconnected goals return
  `PathOutcome::Partial(PartialReason::Unreachable)`, unprojectable goals return
  `PartialReason::GoalOutside`, and exhausted `max_states` returns `PartialReason::SearchLimit`.
  Partial candidates are ranked by `(dist_sq_to_requested_goal, total_cost, region_id,
  incoming_tid)`. An unreachable requested goal is never appended to `points()`. Zero-progress
  partial results return `NavError::NoPath` unless `allow_zero_progress_partial` is `true`.

## Funnel smoothing and actions

- Contiguous `Portal` runs are smoothed with the integer-predicate apex/left/right funnel
  algorithm. In `Ground3D`, orientation runs in `(x, -z)` and surface height `y` is restored from
  the underlying polygon planes.
- Area-cost boundaries and 3D height breaks are preserved along straight segments.
- Smoothing splits cleanly at `Link` transitions (`Jump`, `Drop`, `DropThrough`, `Ladder`, `Door`,
  `Lift`, `Teleport`, `Custom`). The takeoff point carries `PathPoint::action == Some(idx)`, and
  the landing position appears as a path point immediately after it.
- Waypoint paths emit waypoint positions directly. Contiguous collinear `Platform2D` walks on the
  same surface and area are merged.
- Every smoothed portal run is checked against its expected portals and polygons using exact
  integer predicates. If a degenerate corridor prevents valid smoothing, that run falls back to
  the validated portal-midpoint path.

## Runtime plugin and scheduler

Install `NavigationPlugin` before the game loop starts:

- `NavigationPlugin::new()` or `NavigationPlugin::with_config(config)` inserts the `Navigation`
  resource and registers:
  - `PreUpdate` `order::INPUT + 25` (`nav_scene_events`): resets per-frame telemetry and captures
    `SceneUnloaded` events even on zero-step frames.
  - `FixedUpdate` `order::EARLY + 10` (`nav_publish`): applies staged map replacements, removals
    and scene unloads.
  - `FixedUpdate` `order::EARLY + 30` (`nav_search`): advances scheduled searches with a fixed
    `config.work_per_tick` budget (independent of render FPS).
  - `Update` `order::LATE` (`nav_build_jobs`): polls worker bake jobs, steps cooperative bake jobs
    within `BakeSchedulerConfig::cooperative_budget` and stages completed maps for the next
    `nav_publish` boundary. Empty `NavBuilds` performs an O(1) check with zero allocations.
  - With Cargo feature `scripts`, `.with_scripts()` also registers the `nav` namespace, inserts
  `NavScripts`, and schedules:
  - `PreUpdate` `order::INPUT + 30` (`nav_script_pump`): cleans up unloaded/reloaded modules and
    drains queued script commands in deterministic `(module_id, generation, local_seq)` order.
  - `Update` `order::SCRIPTS - 1` (`nav_script_begin`): harvests finished results from `Navigation`
    and publishes an immutable read snapshot.
  - `Update` `order::SCRIPTS + 1` (`nav_script_end`): closes the read snapshot window.

A freshly created `Navigation` allocates zero scratch buffers and zero path containers, and
performs no iteration while idle. Once warmed up (or via `prewarm`), steady-state requests and
`Navigation::nearest` perform zero heap allocations. Failed searches (`try_begin`, `advance` or
`try_finish_into`) always return their `SearchScratch` to the pool.

Replacing a map increments its revision while already-submitted requests keep running safely
against their captured old `NavSnapshot`. `validate_path` reports `PathValidity::Stale` for older
revisions and `PathValidity::MapRemoved` after removal. Removing a map or unloading its scene
marks pending requests `RequestStatus::Stale` and returns their scratch buffers immediately.

## Build jobs and transactional publication (WP8)

`BakeJob` wraps any mode generator implementing `BakeKernel: Send` (currently `TopDownJob`; future
3D ground and platformer builders plug into the same trait without changing `BakeJob` or
`NavBuilds`). Call `job.step(BakeBudget::new(max_work, max_duration))` repeatedly until
`BakeProgress::Complete(BakedMap)`. Every phase yields after bounded work units and checks the
monotonic deadline through `efeengine_platform::time::Instant`.

`NavBuilds` runs queued jobs either on the shared `efeengine_platform::thread` pool (when
`use_workers && thread::can_spawn()`) or cooperatively on the calling thread within
`cooperative_budget` (also used automatically if `thread::spawn` fails, e.g. on a browser before
pool initialization or on single-threaded `wasm32`).

- **Cancellation and worker slots:** `NavBuilds::cancel` / `release` signal a shared `AtomicBool`
  for worker jobs and keep cancelled worker jobs counted against `max_concurrent_jobs` until their
  worker handle finishes, preventing unbounded job pile-ups.
- **Stale input discarding:** Submitting a newer `input_revision` for the same `MapSourceKey` (or
  calling `supersede_source`) cancels older in-flight jobs and drops their queued publication
  receipts. `Navigation::publish_pending` also checks `expected_scene_id`, `source_revision` and
  `Completer::is_abandoned` before applying any swap.
- **Atomic swaps:** `PublishOp` and `PublishBatch` take effect together at the next `FixedUpdate`
  `order::EARLY + 10` (`nav_publish`) boundary. Running searches retain their old `NavSnapshot`
  and finish safely against the old mesh; `validate_path` reports `PathValidity::Stale`.
- **Canonical input hashing:** `InputHasher` / `hash_normalized_topdown` compute a chunked,
  domain-separated BLAKE3 digest (`"efeengine-navigation-input-v1"`) over `ALGORITHM_REVISION`,
  mode, quantizer (normalizing `-0.0` to `+0.0`), normalized settings, sorted geometry, zones and
  links.

## Top-down 2D generation (WP7)

`TopDownInput` accepts walkable `Polygon2`s (outer ring + holes), solid obstacle `Polygon2`s,
weighted `Zone2` overlays (higher `priority` wins, then higher `source_id`, then geometry key) and
`LinkSpec` off-mesh links.

- **Validation:** Steppable normalization removes repeated closing and consecutive duplicate
  vertices, enforces `BakeLimits` (`max_input_points`, `max_input_rings`, `max_cells`,
  `max_regions`, `max_vertices`, `max_transitions`, `max_scratch_bytes`), normalizes winding to CCW
  rotated to the lexicographically smallest vertex, rejects non-finite/out-of-range coordinates,
  collapsed rings, self-intersections (including symmetric bow-ties and 180° fold-backs), holes
  outside/touching their outer ring, touching/nested holes and overlapping/touching walkable outer
  rings. (Single-vertex touches between two input walkable polygons are rejected per section 10.2;
  obstacles meeting at one vertex split walkable space into disconnected regions.)
- **Conservative clearance:** `clearance_q = ceil((radius + skin) * quanta_per_unit)`. Adaptive
  square cells over floor-divided integer tiles are tested with exact `i128` whole-cell-to-segment
  distance predicates (checking edge intersections first and pruning cells where all 4 corners lie
  within `clearance_q` by convexity). A path never crosses a wall or enters within `radius + skin`
  of any excluded boundary edge.
- **Documented clearance loss bound:** Relative to the continuous eroded space
  `F_r = (W ⊖ D_r) \ (O ⊕ D_r)`, the worst-case extra margin lost by quantization and the adaptive
  grid is at most `sqrt(2) * min_cell + (1 + sqrt(2) / 2) / quanta_per_unit`, reported on
  `BakedMap::max_clearance_loss`.
- **Order and worker invariance:** Permuting walkable rings, holes, obstacles, zones or links,
  reversing winding, rotating vertex starts, changing step budgets or running on workers yields a
  bit-for-bit identical `input_hash` and `NavMesh`.
- **Empty results:** A radius larger than every walkable span succeeds with 0 regions and records
  a `BakeDiagnostic`.

## From colliders and models

Enable `physics2d`, `physics3d` or `scene3d` on `efeengine-navigation` to read that source.
The default build has no physics or renderer dependency. The physics features also work on
headless servers. The scene feature links the renderer crate for its model data and runs without
a GPU device.

### Top-down 2D and platform support

Call after `physics2d_sync` in `PreUpdate` or `physics2d_step` in `FixedUpdate`. Both run at
`order::PHYSICS`. With a manually managed `Physics2D`, call `physics.sync(world)` first.
Earlier calls see the last synchronized physics pose and shape, which may lag ECS edits.
Attached colliders use their synchronized parent body and local offset. Scaling is already
applied by physics. The adapters report rejected reflections and cyclic parent chains as invalid.

```rust
use efeengine_core::hecs::World;
use efeengine_navigation::{Polygon2, Quantizer, TopDownInput};
use efeengine_navigation::adapters::{AdapterError, AdapterLimits, SourceFilter};
use efeengine_navigation::adapters::physics2d::{Capture2D, capture};
use efeengine_physics2d::Physics2D;

fn room(world: &World, physics: &Physics2D) -> Result<TopDownInput, AdapterError> {
    let grid = Quantizer::meters();
    let walls = capture(world, physics, Capture2D::new(grid, 0.02),
        AdapterLimits::default(), SourceFilter::default())?.finish()?;
    Ok(walls.into_top_down(vec![Polygon2::rect(-10., -10., 10., 10., 0, 0)]))
}
```

Use the same quantizer when baking. Circular shapes are circumscribed within the curve tolerance
before the obstacle rings are enclosed on the integer grid. Grid enclosure adds up to a grid
square's diagonal to that bound. Segments, polylines and heightfields are thickened into closed
quads with a configurable half thickness of at least one quantum. Each polyline edge becomes
a wall, so the interior of a closed polyline stays open. Triangle mesh pieces may overlap.
Read the `Geometry2D::Surface` records for upward-facing platform support candidates with
normals, one-way flags, area and source IDs. These candidates and solid outlines are inputs
for platformer generation. They describe geometry only.

### 3D physics

Call after `physics3d_sync` in `PreUpdate` or `physics3d_step` in `FixedUpdate`, at
`order::PHYSICS`. With manual physics, call `physics.sync(world)` first. Earlier calls
see the previous synchronized state. The adapter uses the actual scaled collider and its
effective world pose, including compound parts. Heightfield diagonals and triangle mesh winding
come from Rapier. Primitives and hulls emit outward-facing triangles.

```rust
use efeengine_core::hecs::World;
use efeengine_navigation::adapters::{AdapterError, AdapterLimits, NavTriangle, SourceFilter};
use efeengine_navigation::adapters::physics3d::capture;
use efeengine_physics3d::Physics3D;

fn ground(world: &World, physics: &Physics3D) -> Result<Vec<NavTriangle>, AdapterError> {
    let captured = capture(world, physics, 0.02, AdapterLimits::default(), SourceFilter::default())?;
    Ok(captured.finish()?.geometry)
}
```

Feed each `NavTriangle` into the ground baker's triangle input using its three world-space
`vertices`, `area` and `source_id`. Use automatic surface classification for collider geometry so
steep faces can still block clearance. The baker quantizes and hashes its own input together with
the profile, zones and links.

### Static scene models

Call after `propagate_transforms` at `order::TRANSFORM` in `PostUpdate`, after
`render3d_loading` publishes models in `PreUpdate` at `order::EARLY`. Before propagation, a
published global transform may still describe the previous frame. Headless tools without
propagation can resolve an authoritative 3D transform chain directly. Attach `NavStatic` and
`Transform3D` to a model instance, or pass an entity-and-selection list to `capture_selected`.
Any ECS tag can drive that list.

```rust
use efeengine_core::hecs::World;
use efeengine_core::prelude::{MeshHandle, Transform3D};
use efeengine_navigation::adapters::{AdapterError, AdapterLimits, NavTriangle};
use efeengine_navigation::adapters::scene3d::{NavStatic, capture};
use efeengine_render3d::Assets3D;

fn scene(assets: &Assets3D, handle: MeshHandle) -> Result<Vec<NavTriangle>, AdapterError> {
    let mut world = World::new();
    world.spawn((handle, Transform3D::default(), NavStatic { area: 3, required: true }));
    Ok(capture(&world, assets, AdapterLimits::default())?.finish()?.geometry)
}
```

The adapter pins the published model from `Assets3D::snapshot()`, applies entity-world and
node-global matrices, and reverses winding for a mirrored transform. An initial load in progress
returns `AdapterError::NotReady`. Animated, skinned, interpolated and singular sources are
reported as invalid. Use static proxy meshes for these objects. Triangles without area are left out
without dropping the model they belong to.

### Filters, limits and incremental extraction

By default, physics sources include enabled fixed-body and standalone colliders that pass mutual
collision groups. Set `SourceFilter` to include sensors, one-way colliders, dynamic bodies,
kinematic bodies or disabled optional colliders. Default group masks match any compatible nonzero
group. The game's predicate can further exclude entities, assign areas or supply stable IDs.
Required entities with missing, invalid or disabled geometry return an error. Review
`SourceReport::skipped` for optional sources.

`capture` takes a bounded census of candidate sources. It copies poses and shares immutable
Rapier shapes and model buffers. `AdapterLimits` limits candidate count, vertex references,
triangle count, curve segments and conversion work. Conversion walks large meshes and compounds
incrementally. Use `finish()` for a one-shot extraction. Across live frames, call `capture`
again with the same selection and settings, and pass the new capture to
`job.step_checked(BakeBudget::work(128), &current)`. A changed snapshot returns
`AdapterError::Changed`. Restart from the latest capture, or discard the job if refreshing the
capture fails. Dropping the job cancels it.

Use `SourceTracker::observe(gathered.input_hash)` to advance the revision and schedule a rebake
only when the selected content changes. Movement of excluded sources has no effect. The geometry hash excludes spawn order, step budget and runtime entity IDs.

## Büke scripting (`nav`)

Design section 15 defines no baking or top-down generation functions for scripts (and explicitly
forbids exposing unrestricted baking to untrusted mods), so no WP7/WP8 functions are exposed in
`nav`.

Enable the `scripts` Cargo feature and call `NavigationPlugin::new().with_scripts()`. Mods must
declare `"nav"` in `[permissions].namespaces` and be explicitly granted it by the host's
`ModPolicy` (for example `PresetPolicy::restricted().game("nav")`). No `PresetPolicy` preset
grants `"nav"` by itself.

### Constants and return codes

- Modes: `0 = Ground3D`, `1 = TopDown2D`, `2 = Platform2D`.
- Action kinds: `0 = Step`, `1 = Jump`, `2 = Drop`, `3 = DropThrough`, `4 = Ladder`, `5 = Door`,
  `6 = Lift`, `7 = Teleport`, `8 = Custom`.
- `nav.status(req)`: `0` pending, `1` complete, `2` partial, `3` no path, `4` cancelled,
  `5` stale, `6` failed.
- `nav.reason(req)`: `0` none, `1` unreachable partial, `2` goal-outside partial, `3` search-limit
  partial, or a negative `ERR_*` code.
- `nav.valid(req, cursor)`: `0` valid, `1` stale, `2` map removed, `3` cursor out of range.
- Negative errors: `-1` invalid/foreign/stale handle, `-2` index out of range, `-3` limit,
  `-4` denied, `-5` invalid argument, `-6` unavailable, `-7` wrong dimension, `-8` start outside,
  `-9` goal outside, `-10` search limit, `-11` not ready, `-12` profile mismatch.

### Per-mod limits

- 32 outstanding requests, 16 new searches/frame, 1,024 reads/frame, 1,024 commands/frame,
  4,096 search states/request, 256 KiB retained result + map bytes.
- 8 mod-owned maps (256 regions, 2,048 vertices, 1,024 transitions each).
- Bounded nearest-query extents on game maps (default `16.0` horizontal, `8.0` up, `8.0` down;
  configurable via `NavScripts::set_mod_extent_limit`).
- `filter == 0` uses `NavFilter::walkable_only()` on game maps and `NavFilter::all()` on mod-owned
  maps.
- `nav.map`/`nav.filter` and result reads run against the immutable snapshot published at
  `Stage::Update` (`order::SCRIPTS - 1`) and return `-6` (`ERR_UNAVAILABLE`) if called during
  `init` at load time. Cache game map/filter handles on the first `frame(dt)` call. Mod-owned map
  authoring (`create_graph` .. `build_map`) and requests on mod-owned maps work inside both
  `init()` and `frame(dt)`.

### Runnable Büke example

This example is extracted, compiled and run by `crates/navigation/tests/scripting.rs`:

```buke
import nav

var map_h: int = 0
var req: int = 0
var cursor: int = 0
var actions_seen: int = 0
var done: bool = false

func init():
    map_h = nav.create_graph(1, 0.5)
    var r0 := nav.add_quad2(map_h, Vec2(0.0, 0.0), Vec2(4.0, 0.0), Vec2(4.0, 4.0), Vec2(0.0, 4.0), 0)
    var r1 := nav.add_quad2(map_h, Vec2(6.0, 0.0), Vec2(10.0, 0.0), Vec2(10.0, 4.0), Vec2(6.0, 4.0), 0)
    if r0 >= 0 and r1 >= 0:
        nav.add_link2(map_h, Vec2(4.0, 2.0), Vec2(6.0, 2.0), 1, true, 100, 42, 7, 12)
    nav.build_map(map_h)
    req = nav.path2(map_h, Vec2(1.0, 2.0), Vec2(9.0, 2.0), 0, false)

func frame(dt: float):
    if done or req <= 0:
        return
    var st := nav.status(req)
    if st == 0:
        return
    if st == 1 or st == 2:
        var n := nav.count(req)
        while cursor < n:
            var p := nav.point2(req, cursor)
            if p.status != 0:
                break
            if p.action >= 0:
                var act := nav.action2(req, p.action)
                if act.status == 0:
                    actions_seen += 1
                    print(f"ACTION kind={act.kind} link={act.link_id} tag={act.tag}")
            cursor += 1
        print(f"PATH_OK points={cursor} actions={actions_seen} cost={nav.cost(req)}")
    nav.release(req)
    req = 0
    done = true
```

## Debug drawing

`Navigation::debug_draw(map, &options, &mut sink)` turns a map into lines, and with
`options.request` also one request: its live search (open and closed states) while it runs, then its
corridor and path. `debug_draw_request` draws only the request. Both only read, and nothing is
computed unless a game calls them. Without a runtime, use `debug_draw_mesh`, `debug_draw_search` and
`debug_draw_path`.

- **Layers:** `NavDebugLayers` selects outlines, portals, waypoint edges, blocked boundaries, areas,
  search, corridor, path, partial endpoint and links. There are no layers for things the crate does
  not have yet (tiles, dynamic obstacles).
- **Limit:** 10,000 segments per call by default. `NavDebugStats::omitted` says how many were left out.
- **View:** `options.bounds` leaves out what is outside a box.
- **Colours** are linear RGBA.

The sink is any `NavDebugSink`; `NavDebugBuffer` collects the lines, also on a server. Two bridges
draw them, each behind a Cargo feature, so that a server build gets no renderer:

| Feature | Function | Draws with |
|---|---|---|
| `draw2d` | `emit_debug_2d` | `DebugDraw2D`: converts to sRGB; a 3D map is shown from above as `(x, -z)` |
| `draw3d` | `emit_debug_3d` | `DebugLines3D`: does not touch `on_top`; use `NavDebugOptions::for_3d()` to lift the lines off the ground |

`examples/navigation` (`cargo run -p navigation_demo`) shows all three modes, with switches for the
layers and for the work per tick. Press `M` in the `TopDown2D` scene to switch between the authored
polygon mesh and `assets/navigation/topdown-room.efnav`, loaded asynchronously via
`NavBuilds::request_asset` and verified against the outline's canonical source hash.

Press `6` or launch the demo with `?mode=colliders2d` for the map baked from synchronized physics walls.


## Platformer maps

The platformer baker (`BakeInput::Platform2D`) generates walkable surface intervals, step
connections, verified fixed-step jump arcs, walk-off drops, optional one-way drop-through links,
ladders and author links. It has no runtime dependency on `efeengine-physics2d`; physics2d games
can capture exact colliders with `adapters::physics2d::capture_platformer` (or convert
`capture` output with `Gathered::into_platformer`).

### Complete example (level → job → path → play action)

```rust
use efeengine_core::math::Vec2;
use efeengine_navigation::{
    ActionKind, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, FilterId,
    MapId, NavExtent, NavFilter, NavPath, NavPoint, NavSnapshot, PathQuery, PlatformBakeConfig,
    PlatformInput, PlatformProfile, PlatformSolid, PlatformSurfaceInput, SearchScratch,
    find_path_blocking,
};
use std::sync::Arc;

let mut profile = PlatformProfile::default_meters();
profile.allow_drop_through = true;
let cfg = BakeConfig::platformer(PlatformBakeConfig { profile, ..PlatformBakeConfig::default() });

let input = PlatformInput {
    surfaces: vec![
        PlatformSurfaceInput::solid(Vec2::new(-4.0, 0.0), Vec2::new(4.0, 0.0), 0, 1),
        PlatformSurfaceInput::one_way(Vec2::new(-2.0, 1.5), Vec2::new(2.0, 1.5), 0, 42),
    ],
    solids: vec![PlatformSolid::rect(-4.0, -1.0, 4.0, 0.0, 0, 1)],
    ..PlatformInput::default()
};

let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default())?;
let baked = loop {
    if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited())? {
        break map;
    }
};

let mut path = NavPath::with_capacity(64, 64, 16);
let query = PathQuery::new(
    MapId::INVALID,
    NavPoint::Two(Vec2::new(0.0, 1.5)),
    NavPoint::Two(Vec2::new(0.0, 0.0)),
    FilterId::INVALID,
    NavExtent::uniform(1.0),
);
let _scratch = find_path_blocking(
    NavSnapshot::new(Arc::new(baked.mesh)),
    query,
    NavFilter::all(),
    SearchScratch::with_capacity(256, 256)?,
    &mut path,
)?;

for act in path.actions() {
    match act.kind {
        ActionKind::Jump => {
            // Apply `act.initial_velocity` once, integrate `vy -= gravity * fixed_dt`
            // before moving by `(vx, vy) * fixed_dt` for ~`act.duration_ticks` ticks.
        }
        ActionKind::DropThrough => {
            // Exclude the collider matching `act.support_id` until feet clear it.
        }
        _ => {}
    }
}
```

### Settings (`PlatformProfile` and `PlatformBakeConfig`)

| Setting | Default (metres) | Range / constraint | Advice |
|---|---:|---|---|
| `radius` | `0.20` | finite, `> 0` | Match `CharacterController2D::radius` |
| `height` | `1.00` | finite, `>= 2 * radius` | Full standing capsule height |
| `max_walk_speed` | `4.00` | finite, `>= 0` | Used for walk-off drops and cost scaling |
| `max_air_speed` | `4.00` | finite, `>= 0` | Horizontal speed cap for jump arcs |
| `jump_height` | `2.50` | finite, `>= 0` | `0` disables jump generation; launch speed is `sqrt(2 * g * H)` |
| `gravity` | `20.00` | finite, `> 0` | Positive downward magnitude |
| `safe_fall` | `4.00` | finite, `>= 0` | `0` disables drops and drop-throughs |
| `max_step` | `0.20` | finite, `>= 0` | Match `step_height` on your controller |
| `min_step_width` | `0.085` | finite, `>= 0` | Rejects razor-thin step lips |
| `max_slope_radians` | `PI / 4` | finite, `0 <= angle < PI / 2` | Symmetric slope limit |
| `skin` | `0.0056` | finite, `>= 0` | Match `CharacterController2D::offset` |
| `fixed_dt` | `1 / 60` | finite, `[1/1000, 0.25]` | Gravity-before-move tick size |
| `allow_drop_through` | `false` | `bool` | Leave `false` unless your controller can exclude one platform temporarily |
| `ladder_speed` | `3.00` | finite, `>= 0` | Must be `> 0` when ladders exist |
| `length_unit` | `1.0` | finite, `> 0` | `1.0` for metres, `32.0` for pixel worlds |
| `samples_per_interval` | `4` | `1..=64` | Interior takeoff samples per interval |
| `max_links_per_pair` | `2` | `1..=16` | Retained links per ordered interval pair |

When querying a `Platform2D` game map from Büke scripts, register a filter with
`NavFilter::all()` and pass its handle from `nav.filter("...")` to `nav.path2`: filter `0` defaults
to `NavFilter::walkable_only()` (`max_link_cost = 0`), which forbids jump/drop/ladder links.

### What each link type asks of the game

- **`Step`**: walk horizontally (or let autostep climb up to `max_step`) across the seam. Up and down
  are separate links: a one-way platform does not block a character from below, so there is no step
  up onto it unless the height difference is tiny, only a jump.
- **`Jump`**: start from `takeoff` (or anywhere in `takeoff_interval` if set), apply
  `initial_velocity`, integrate gravity before moving each `fixed_dt` for ~`duration_ticks`.
- **`Drop`**: keep walking at `initial_velocity.x` with normal gravity. The character rolls over the
  corner, falls and lands; nothing else is needed. It counts as grounded while it rolls over the
  corner, so end the action when it is grounded near the height of `landing`.
- **`DropThrough`**: resolve `support_id` to the one-way platform collider and temporarily exclude
  only that collider until the character clears it.
- **`Ladder`**: switch to ladder movement at `ladder_speed` (no gravity) from `takeoff` to
  `landing`, then exit back to normal movement.

### Ledge rule

Walkable intervals keep the character's foot center inside `[a.x, b.x]` (`0.0` overhang past the
platform endpoint). `CharacterController2D`'s rounded bottom hemisphere stays grounded slightly
further past a corner (up to `r * sin(max_slope_climb_angle)`), so `0.0` is conservative and
guarantees every interval endpoint is firmly supported regardless of slope angle.

### Limits and unsupported mechanics

- Double jump, wall jump and variable jump height are not auto-generated; supply them as explicit
  `PlatformLinkSpec` author links (mark `validated_physics: false` for game-controlled actions).
- A jump is only offered when nothing catches the character on the way. Like the engine's character
  system, the baker treats walkable ground up to `skin + 0.02` length units below a falling
  character as a landing, also the corner of a platform that it only grazes. Your game should clear
  the fall speed on ground contact in the same way.
- A jump is also left out when it only works from one exact spot: it must still land when the takeoff
  moves four quanta to either side.
- Fixed-step integration uses gravity before position (`vy -= g * dt; pos += vel * dt`), matching
  `crates/physics2d/src/scripting/character.rs`.
- `PlatformInput` requires unique non-zero `source_id` values on separate platforms so drop-through
  exclusion and landing identity stay unambiguous.

### 500-platform release benchmark

Measured on a 25×20 staggered tower (`500` intervals, `3,820` transitions, `986,208` single-work
steps) with `cargo test --offline --release -p efeengine-navigation --test platformer_edges bench_500_platforms_release -j 2 -- --ignored --nocapture`:

| Run | Total (ms) | p95 (µs) | p99 (µs) | p99.9 (µs) | Max step (µs) |
|---:|---:|---:|---:|---:|---:|
| 0 | 2580.75 | 8.44 | 26.15 | 33.40 | 267.42 (`Assemble`) |
| 1 | 2692.09 | 8.98 | 26.65 | 37.51 | 1911.27 (`Merge`, shared-host spike) |
| 2 | 2548.43 | 8.33 | 26.00 | 32.94 | 209.33 (`Assemble`) |

The `p95`/`p99`/`p99.9` step latency is well under the 100 µs target; the remaining `210–270 µs`
single step in `Assemble` is the one-shot link sort over all 3,820 transitions.


## Agents, actions and obstacles

Navigation **never moves a character and never plays an animation**. It publishes where to walk
(`NavSteering`), which traversal action comes next (`NavActionStarted`), and whether the goal or
path succeeded or failed. Your game drives movement (for example with `CharacterController2D`) and
tells navigation when manual actions finish (`NavAgents::finish_action` / `fail_action`).

### Dynamic obstacles and link switches

> **Important:** A blocking obstacle closes the **whole region** it touches (and any link or
> waypoint edge whose takeoff, landing or straight connecting segment touches the grown shape).
> In a side view the body of the agent counts from the feet to the head, and for a jump the whole
> curve of the flight, so a box that hangs in the way closes the jump.
> On a large open floor made from one big polygon, a single small box will close the entire floor.
> Use smaller regions or rebuild the map when precise cutouts are needed.

- Shapes: `ObstacleShape::Disc2`, `Box2` (for `TopDown2D` / `Platform2D`) and `Cylinder3`, `Box3`
  (for `Ground3D`, comparing vertical intervals using `mesh.profile().height`).
- Effects: `ObstacleEffect::Block` or `ObstacleEffect::CostQ8(q)` (`256 = 1.0`; values below `256`
  are rejected so the A* lower bound remains admissible).
- Changes are staged via `Navigation::add_obstacle`, `move_obstacle`, `remove_obstacle` and
  `set_link_enabled`, and take effect together at the next `publish_pending` boundary
  (`FixedUpdate`, `order::EARLY + 10`).
- Each admitted search captures an immutable `Arc<NavOverlay>` inside `NavSnapshot`, so searches
  running across multiple ticks never see half-updated state and never block or clone the mesh.
- Overlapping obstacles use per-region and per-transition counters: removing one of two overlapping
  blockers leaves the region blocked.
- An obstacle change never turns existing paths `PathValidity::Stale`; instead `validate_path`
  returns `PathValidity::Blocked` when a region or link ahead of `cursor` is blocked. Obstacles
  behind `cursor` and in the region the agent is in do not count: it may always walk out.
- Replacing a map (`replace_map`, `queue_replace_map`, `PublishBatch`) keeps obstacles and
  `link_id` switches and re-applies them in the same tick. Removing a map or unloading its scene
  invalidates all of its `ObstacleId` handles.
- `nearest` skips blocked regions unless called through `nearest_query` with
  `NearestQuery::with_include_blocked(true)`. An agent starting inside a blocked region may leave
  it; a goal inside a blocked region behaves identically to an unreachable goal (`NoPath`, or
  `Partial(PartialReason::Unreachable)` when `allow_partial` is set).

### ECS agents and action events

Install the agent systems with `NavigationPlugin::new().with_agents()`:

- `nav_agent_requests` (`FixedUpdate`, `order::EARLY + 20`)
- `nav_search` (`FixedUpdate`, `order::EARLY + 30`)
- `nav_follow` (`FixedUpdate`, `order::EARLY + 40`)

Agents are processed strictly in `(stable_id, entity_bits)` order. `stable_id == 0` or duplicate
`stable_id` values emit `NavAgentError` once per conflict.

When `auto_finish` is enabled (the default), `Step`, `Jump`, `Drop`, `DropThrough` and `Ladder`
end as `NavActionResult::Done` once the agent is `grounded` within `landing_radius` of `landing`
(or the takeoff-interval-shifted landing point) after leaving the takeoff. `Door`, `Lift`,
`Teleport` and `Custom` always wait for `NavAgents::finish_action(entity, serial)` or
`fail_action(entity, serial)`. Actions time out as `Failed` after `action_timeout_ticks` (default:
`max(3 * duration_ticks, 120)`, and no limit for those four kinds when the link has no duration;
`Some(0)` disables timeouts), triggering a replan from the current position. Removing `NavAgent`, `NavGoal`, the entity or the map while `Acting` emits
`NavActionFinished` with `NavActionResult::Cancelled` exactly once.

A jump starts when the agent is inside `takeoff_interval`, or up to 0.3 times `arrival_radius` beside
it. For an exact landing clamp the character's x into the interval when `NavActionStarted` arrives; a
jump without an interval starts within `arrival_radius` of `takeoff`, so move the character there.

An agent that left its path by more than `off_corridor_distance` searches again. In a side view it
also does so when it stands on another height than the path, for example after a fall.

An agent whose search failed tries again when it or the goal moved by more than `replan_distance`,
when an obstacle or a link changed, or after `report_stuck`. A full request queue is not a failure:
the agent waits and asks again after the cooldown. An agent that could only come closer
(`NavArrived { partial: true }`) goes on when a link or an obstacle changes, and a second
`NavArrived` follows when it reaches the goal.

### Complete Rust example

```rust
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, NavActionFinished, NavActionStarted, NavAgent, NavAgents, NavGoal, NavPoint, NavPosition,
    NavSteering, Navigation, NavigationPlugin, Obstacle, ObstacleEffect, ObstacleShape,
};

fn setup(engine: &mut Engine) -> Result<(), Box<dyn std::error::Error>> {
    engine.add_plugin(NavigationPlugin::new().with_agents())?;
    let map = engine
        .resources()
        .get::<Navigation>()
        .and_then(|n| n.map("arena"))
        .expect("arena map loaded");

    // Spawn an agent; NavigationPlugin installs and updates NavFollower and NavSteering.
    engine.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(Vec2::new(1.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));

    // Drop a blocking box and toggle door link 10 (both apply at the next nav_publish tick).
    if let Some(nav) = engine.resources_mut().get_mut::<Navigation>() {
        nav.add_obstacle(
            map,
            Obstacle {
                shape: ObstacleShape::Box2 { center: Vec2::new(5.0, 2.0), half: Vec2::splat(0.5), angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
            },
        )?;
        nav.set_link_enabled(map, 10, true)?;
    }

    // Consume steering and action events in FixedUpdate after nav_follow (order::EARLY + 40).
    engine.add_system(Stage::FixedUpdate, |cx| {
        let started: Vec<_> = cx.events::<NavActionStarted>().iter().copied().collect();
        let finished: Vec<_> = cx.events::<NavActionFinished>().iter().copied().collect();
        for ev in started {
            // Start the animation for `ev.action.kind` here. Jumps, drops and ladders finish by
            // themselves on landing. This door has no animation, so it is done at once; otherwise
            // keep `ev.serial` and finish the action when the animation ends.
            if ev.action.kind == ActionKind::Door
                && let Some(agents) = cx.resources.get_mut::<NavAgents>()
            {
                let _ = agents.finish_action(ev.entity, ev.serial);
            }
        }
        for _ev in finished {
            // Return to idle/walk animation.
        }
        for (_e, steering) in cx.world.query::<(Entity, &NavSteering)>().iter() {
            let _dir = steering.direction; // Feed into your own character controller.
        }
    });
    Ok(())
}
```

### Complete Büke example

```buke
from engine import events, NavActionStartedEvent, NavActionFinishedEvent, NavArrivedEvent
import nav

var current_anim := "idle"

func play_animation(kind: int) -> str:
    if kind == 1:
        return "jump"
    if kind == 4:
        return "climb"
    if kind == 5:
        return "open_door"
    return "traverse"

func frame(dt: float):
    for ev in events.read(NavActionStartedEvent):
        current_anim = play_animation(ev.kind)
        var steer := nav.agent_steering2(ev.entity)
        if steer.status == 0 and steer.has_action == 1 and ev.kind == 5:
            # Door actions always wait for the game to acknowledge completion.
            nav.finish_action(ev.entity, ev.serial)
    for ev in events.read(NavActionFinishedEvent):
        current_anim = "walk"
    for ev in events.read(NavArrivedEvent):
        current_anim = "idle"
```

### Script API additions (`nav`)

- Obstacles & links: `add_disc2`, `add_box2`, `add_cylinder3`, `add_box3`, `move_disc2`,
  `move_box2`, `move_cylinder3`, `move_box3`, `remove_obstacle`, `set_link_enabled`. Untrusted mods
  may mutate only their own maps and obstacles (limit: `64` live obstacles per mod); unloading a
  module removes its obstacles.
- Agents: `agent_state`, `agent_steering2` (`NavSteering2`), `agent_steering3` (`NavSteering3`),
  `finish_action`, `fail_action` (trusted scripts only).
- Host-only events: `nav.action_started` (`NavActionStartedEvent`), `nav.action_finished`
  (`NavActionFinishedEvent`), `nav.arrived` (`NavArrivedEvent`), `nav.path_failed`
  (`NavPathFailedEvent`).
- `nav.valid` now also returns `4` (`VALID_BLOCKED`) when the remaining corridor is blocked.
