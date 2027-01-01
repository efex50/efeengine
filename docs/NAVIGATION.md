# Navigation (`efeengine-navigation`)

`efeengine-navigation` is an opt-in, headless navigation crate providing quantized integer
geometry, authored navigation graphs and convex polygon meshes, 3D ground and top-down 2D generation,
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

Physics and scene adapters (WP9), platformer baking (WP10), and ECS agent following,
dynamic obstacles and runtime link toggling (WP12) belong to later packages. Checks, measurements
and known limits of the 3D baker: [WP6 review](reports/navigation-baker-evaluation.md#our-baker).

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

## 3D ground maps

Give `BakeInput::Ground3D` world-space triangles and a standing profile. Winding determines
whether a surface faces up. Use `Triangle3::two_sided` for input with unknown orientation and
`SurfaceRole::Obstacle` for triangles that should block without supporting walking. The baker
shares one XZ grid across tiles and retains stacked floors as separate vertical spans.

```rust
use efeengine_core::math::Vec3;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap,
    GroundBakeSettings, GroundInput, Quantizer, Triangle3,
};

fn floor_job() -> Result<BakeJob, BakeError> {
    let a = Vec3::new(0.0, 0.0, 0.0);
    let b = Vec3::new(0.0, 0.0, 6.0);
    let c = Vec3::new(6.0, 0.0, 6.0);
    let d = Vec3::new(6.0, 0.0, 0.0);
    let triangles = vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 2)];
    let input = GroundInput::new(triangles, GroundBakeSettings::indoor_default());
    let config = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    BakeJob::new(BakeInput::Ground3D(input), config, BakeLimits::default())
}

// Call once per update until this returns a mesh or an error.
fn advance(job: &mut BakeJob) -> Result<Option<BakedMap>, BakeError> {
    match job.step(BakeBudget::cooperative_default())? {
        BakeProgress::Pending(_) => Ok(None),
        BakeProgress::Complete(map) => Ok(Some(map)),
    }
}
```

Choose `cell_size` so the narrowest intended opening leaves several cells after applying radius
and skin. Smaller cells retain more of the opening and cost more work and memory. Choose
`cell_height` small relative to steps and clearance, because the baker rounds required headroom
up and the allowed step down. Set `max_slope_radians` from the controller's slope limit and
`min_step_width` from the required tread depth. Match the profile to the controller's radius,
height and skin. Ordinary ground portals are reciprocal. A directed drop needs an authored link.

`tile_cells = 0` lets polygons merge across storage buckets. Positive values cut polygons at
logical tile boundaries. The optional bounds accept whole horizontal cells and prevent clipped
vertical surfaces from becoming walking surfaces. The default span cap is 64 per column. A bake
that exceeds the cap returns an error. The mesh uses convex rectangles or triangle pairs.
`detail_max_error` controls rectangle merging against sampled cell heights. A cell side is at most
65535 quanta.

Each `step` of a ground bake does a bounded piece of work and of memory release. Apart from the
input triangles and the arrays of the finished mesh, scratch memory is held in pieces of at most 64
KiB and given back once no later stage needs it. `max_scratch_bytes` bounds it, input included.
Those pieces are allocated whole, so even a small bake holds several of them. A 256 x 256 m rolling
terrain at 0.25 m cells that merges into a few thousand polygons peaks below 100 MiB (more polygons
take more) and needs `max_cells` and `max_scratch_bytes` raised above their defaults. `cancel`
frees everything at once, which takes a few milliseconds on a map of that size. That terrain takes about
2.2 s natively. A work unit is normally below 1 µs and at most about 0.1 ms, but returning freed
memory to the system can add one pause of 1 to 2 ms
([measurements](reports/navigation-baker-evaluation.md#our-baker)).

Every point of a ground polygon has a walkable surface within one cell sideways and
`detail_max_error + cell_height` up or down, and a capsule of `radius + skin` and `height + skin`
can stand and move there. On stairs it rests at most `max_step + cell_size` above the polygon. No
ledge is closer than `radius + skin`. In exchange, ground within
`radius + skin + 2 * sqrt(2) * cell_size` of an obstacle may be missing; `max_clearance_loss`
reports the part beyond `radius + skin`. Headroom needs up to one `cell_height` more than
`height + skin`, plus what floor and ceiling rise inside their cells. Below a nearly flat ceiling
just above the agent's height the lost area can therefore be wider. A crack of at most one `radius`
is walked over; a wider gap counts as a ledge. Gaps inside one cell are not seen, so keep
`cell_size` at or below the radius. A closed solid with outward faces keeps no floor inside.

Voxel resolution can close borderline passages and omit thin walkable ledges. The result
approximates curved edges and surface height. The bake targets static ground and explicit
links. Arbitrary gravity, climbing, swimming and flight need separate movement logic or links.
[Accuracy and limitations](reports/2026-12-31-navigation.md#86-accuracy-and-limitations)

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
