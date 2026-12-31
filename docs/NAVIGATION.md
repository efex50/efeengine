# Navigation (`efeengine-navigation`)

`efeengine-navigation` is an opt-in, headless navigation crate providing quantized integer
geometry, authored navigation graphs and convex polygon meshes, bounded nearest-point queries,
incremental weighted A* search and funnel smoothing.

It depends only on `efeengine-core` (`default-features = false`, using its re-exported `Vec2` and
`Vec3`) and `thiserror`, with no optional Cargo features yet. It compiles natively and for
`wasm32-unknown-unknown`.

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

## Not implemented yet

This crate currently ships only the low-level library (WP0, WP1 and WP4 of
`docs/reports/2026-12-31-navigation.md`). The ECS plugin and scheduler, `.efnav` asset format,
automatic 3D/top-down/platformer baking, physics/scene adapters, dynamic obstacles, Büke scripting
and debug drawing are not implemented yet.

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
