# Navigation (`efeengine-navigation`)

`efeengine-navigation` is an opt-in, headless navigation crate providing quantized integer
geometry, authored navigation graphs and convex polygon meshes, bounded nearest-point queries,
incremental weighted A* search, funnel smoothing, the runtime `Navigation` scheduler plugin and
an optional `nav` Büke scripting namespace.

It depends only on `efeengine-core` (`default-features = false`, using its re-exported `Vec2` and
`Vec3` plus plugin/scripting traits) and `thiserror`. The only optional Cargo feature is `scripts`,
which compiles the `nav` Büke scripting bridge (`src/scripting/`) and `NavigationPlugin::with_scripts`.
It compiles natively and for `wasm32-unknown-unknown`.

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

## Not implemented yet

This crate ships version 0.1 (WP0, WP1, WP3, WP4, WP11 and WP13) of
`docs/reports/2026-12-31-navigation.md`. The `.efnav` asset format, automatic 3D/top-down/platformer
baking, physics/scene adapters, ECS agent following, dynamic obstacles and runtime link toggling are
not implemented yet.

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

## Büke scripting (`nav`)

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
layers and for the work per tick.
