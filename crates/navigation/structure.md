# `efeengine-navigation`

Opt-in, headless navigation crate providing quantized integer geometry, authored waypoint graphs
and convex polygon meshes, 3D ground and top-down 2D generation, cooperative/worker build jobs with
transactional publication, `.efnav` v1.0 binary assets with steppable untrusted-file validation and
streaming I/O, bounded nearest-point lookup, incremental weighted A* search, funnel smoothing, the
runtime `Navigation` scheduler plugin, debug line extraction, and an optional `nav` Büke scripting
bridge (WP0, WP1, WP3, WP4, WP5, WP6, WP7, WP8, WP9, WP11 and WP13 of
`docs/reports/2026-12-31-navigation.md`).

Depends on `efeengine-core` (`default-features = false`), `efeengine-platform`, `blake3`
(`default-features = false, features = ["std"]`) and `thiserror`. Optional Cargo features: `scripts`
(`src/scripting/` and `NavigationPlugin::with_scripts`), `draw2d` (bridge to `DebugDraw2D`, enables
`efeengine-core/client`) and `draw3d` (bridge to `DebugLines3D`, adds `efeengine-render3d`). A server
uses neither of the last two.
The optional `physics2d` and `physics3d` features use headless physics crates.
The optional `scene3d` feature uses the renderer crate for published CPU-side model data.
`libm` is a non-optional dependency used for deterministic cross-target math in platformer baking.
The review of the 3D baker (WP6) is in [Our baker](../../docs/reports/navigation-baker-evaluation.md#our-baker).

## Modules (acyclic DAG)

```text
src/
├── lib.rs              # Lint guards, crate docs, module declarations and public re-exports
├── error.rs            # `NavError` and `TopologyError`
├── ids.rs              # Generational IDs (`MapId`, `RequestId`, `BakeId`, `ObstacleId`, `FilterId`), `RegionId`, `TransitionId`, `RegionRef`
├── units.rs            # `NavMode`, `NavPoint`, `NavExtent`, `NavBounds`, `QPoint`, `Q2Point`, `AabbQ`, `Quantizer`
├── config.rs           # `AgentProfile`, `NavConfig`, default limits, `RequestPriority`, `WorkBudget`
├── geometry/
│   ├── mod.rs
│   ├── distance.rs     # Exact `isqrt_floor_u128`/`isqrt_ceil_u128`, squared distances, AABB extent tests
│   ├── predicates.rs   # `orient2d`, closed segment intersection, CCW convexity check, edge alignment, rounded intersection
│   └── projection.rs   # Closest point on 2D/3D segments, 2D/3D convex polygons and platformer intervals
├── graph/
│   ├── mod.rs
│   ├── region.rs       # `RegionKind`, `Region`, `ActionKind`, `LinkDirection`, `TransitionKind`, `PortalEdge`, `ActionRecord`, `Transition`, `TransitionSpec`, `LinkSpec`
│   ├── spatial.rs      # Flat deterministic BVH (`SpatialIndex`, `BvhNode`, `LEAF_SIZE`, `from_raw`)
│   ├── mesh.rs         # Immutable `NavMesh` and cloneable `NavSnapshot` (with optional `Arc<NavOverlay>`)
│   ├── overlay.rs      # Immutable `NavOverlay` bitsets, Q8 cost multipliers and admissibility-safe cost helpers
│   ├── validate.rs     # `validate_mesh` structural, convexity, winding, reciprocal portal and BVH (`validate_spatial`) checks
│   └── builder.rs      # `NavGraphBuilder` (waypoints, polygons, surfaces, portals, `connect_shared_edges`, `add_link`, canonical build)
├── asset/
│   ├── mod.rs          # `decode_navmesh`, `decode_navmesh_checked`, `decode_navmesh_via_job` and re-exports
│   ├── format.rs       # `.efnav` v1.0 constants, header/directory structs, `AssetLimits`, `AssetError`, integrity hash helper
│   ├── encode.rs       # Deterministic canonical `.efnav` v1.0 encoder (`encode_navmesh`)
│   ├── decode.rs       # Checked `parse_header`, `parse_directory`, `decode_profile` and bounded `IncrementalDecoder`
│   ├── validate.rs     # Steppable untrusted-mesh validator (`AssetValidator`) and derived-field builder
│   └── stream.rs       # `AssetLoadRequest`, `AssetLoadJob` (`BakeKernel`) and `NavBuilds::request_asset`
├── bake/
│   ├── mod.rs          # Re-exports for WP6, WP7 and WP8
│   ├── types.rs        # `ALGORITHM_REVISION`, `BakeStage`, `BakeDiagnostic`, `BakeBudget`, `BakeStats` (incl. `dropped_links`), `BakedMap`, `BakeProgress`, `BakeLimits`, `BakeConfig`, `TopDownBakeConfig`, `TopDownSettingsQ`, `RingKind`, `TopDownInputError`, `BakeError`, `BakeKernel`
│   ├── input.rs        # `Polygon2`, `Zone2`, `TopDownProfile`, `TopDownInput`, `BakeInput`, `Aabb2Q`, `NormalizedRing`, `NormalizedPolygon`, `NormalizedZone`, `NormalizedLink`, `NormalizedTopDown`
│   ├── tiles.rs        # Floor-division tile math (`div_floor_i32`, `div_floor_i64`, `TileCoord`) and iterative `SpatialBuildJob`
│   ├── canonical.rs    # Domain-separated BLAKE3 chunked `InputHasher` and `encode_normalized_topdown` / `hash_normalized_topdown`
│   ├── job_types.rs    # `BakeBackend`, `BakeJob`, `BakeTarget`, `BakeRequest`, `BakeSchedulerConfig`, `BuildStatus`
│   ├── jobs.rs         # `NavBuilds` worker pool / cooperative fallback scheduler, low-priority ordering (`request_bake_with_meta`), cancellation, draining worker slot retention, stale revision discarding
│   ├── ground3d/
│   │   ├── mod.rs      # Ground3DJob, phase accounting and the stepwise release of the input at the end
│   │   ├── types.rs    # Triangle3, GroundInput, settings and normalized snapshots
│   │   ├── math.rs     # Widened integer predicates and deterministic slope thresholds
│   │   ├── memory.rs   # Scratch-cap admission
│   │   ├── storage.rs  # `ChunkVec` (64 KiB chunks, never copies, released one a step) and `release_vec_step`
│   │   ├── reference.rs # Fixed scene and its input and asset hashes, for comparing platforms (hidden from the docs)
│   │   ├── validate.rs # Per-record validation and resumable stable merge sorting
│   │   ├── hash.rs     # Canonical byte encoding and bounded hashing
│   │   ├── grid.rs     # Sparse storage tiles of solid spans (linked lists in a node pool per tile), border matter
│   │   ├── raster.rs   # Extent preflight and triangle-cell intersections
│   │   ├── spans.rs    # Headroom, reciprocal neighbors and tread-depth probes; frees solid tiles as it extracts
│   │   ├── clearance.rs  # Floors inside closed solids, erosion and connected components (flags on the spans)
│   │   ├── footprint.rs  # Resumable disc check of the erosion: links, headroom and lift, with its proof
│   │   ├── mesh.rs     # Assembly phases: corner heights, regions, transitions, release of the cells, validation
│   │   ├── mesh/
│   │   │   ├── merge.rs   # Rectangle growth with a resumable height check
│   │   │   └── portals.rs # Portals from the east and +Z border of each rectangle
│   │   ├── mesh_ops.rs # Height checks, reciprocal validation and link snapping
│   │   ├── mesh_finalize.rs # Canonical transitions, ranges and immutable mesh assembly
│   │   └── mesh_spatial.rs  # BVH over spatially ordered regions, allocated at its exact size
│   └── topdown/
│       ├── mod.rs      # `TopDownJob` implementing `BakeKernel`
│       ├── rings.rs    # Exact integer half-open `+X` ray-cast point-in-ring/polygon/zone tests, self-intersection & link normalization helpers
│       ├── validate.rs # Steppable ring normalization, O(n log n) sweep self-intersection (incl. zero-area bow-ties), hole/walkable checks
│       ├── clearance.rs # Exact `i128` whole-cell-to-segment clearance/pruning predicates and steppable `EdgeIndexBuildJob`
│       ├── subdivide.rs # Adaptive floor-divided quadtree subdivision with `clearance_proven` fast path and zone overlays
│       ├── mesh_check.rs # Per-region/per-transition incremental validation and BVH-accelerated 2D link snapping
│       └── mesh.rs     # Deterministic greedy rectangle merge, O(n log n) sweep portal construction, link snapping and incremental `NavMesh` assembly
│   └── platformer/     # Resumable 2D platformer map builder (WP10)
│       ├── mod.rs      # `PlatformerJob` implementing `BakeKernel` and re-exports
│       ├── types.rs    # `PlatformProfile`, `PlatformLimits`, `PlatformBakeConfig`, `PlatformInput`, `PlatformInputError`
│       ├── settings.rs # `PlatformSettingsQ`, limit validation and `NormalizedPlatform2D` snapshot types
│       ├── canonical.rs# Domain-separated BLAKE3 canonical encoding and chunked hasher
│       ├── validate.rs # Steppable validation, quantization, ear-clipping triangulation and canonical sorting
│       ├── sweep.rs    # Steppable 2D BVH and swept vertical-capsule collision (`one_way_blocks`)
│       ├── sweep_math.rs # Low-level Minkowski capsule sweep and line-vs-convex overlap helpers
│       ├── arc.rs      # Gravity-before-move fixed-step simulation matching `physics2d/src/scripting/character.rs`
│       ├── intervals.rs# `WalkInterval`, `GeneratedLink`, `IntervalIndex`, resumable `IntervalBuildJob`
│       ├── interval_ops.rs # Surface clipping, zone splitting, collinear merging and step adjacency
│       ├── jumps.rs    # Resumable jump generation, continuous filter, per-tick replay, takeoff margin and interval widening
│       ├── drops.rs    # Walk-off drops (both directions, rolling over the corner) and directed one-way `DropThrough`
│       ├── ladders.rs  # Ladder clearance/cost validation and author link snapping / physics replay
│       └── assemble.rs # Steppable `NavMesh` assembly, `shortcut_links`, `SpatialBuildJob` and validation
├── carve/              # Background whole-map re-baking for resting blocking obstacles (WP12 part 2)
│   ├── mod.rs          # Re-exports `CARVE_SYSTEM`, `CarveConfig`, `CarveStatus`, `NavCarving`, `run_carve_tick`
│   ├── shape.rs        # Conservative outward-quantized disc/box2/box3/cylinder3 conversion (`SurfaceRole::Obstacle`, non-walkable tops)
│   ├── source.rs       # Immutable normalized `Arc` retention, `CarveBakeKernel` (rejects empty carved mesh), carved `BakeJob` builder
│   └── manager.rs      # `NavCarving` resource, settling/superseding/anti-starvation lifecycle, `nav_carve` (`FixedUpdate`, `order::EARLY + 15`)
├── adapters/          # Optional synchronized collider and static model extraction (WP9)
│   ├── error.rs       # Adapter errors and skip reasons
│   ├── filter.rs      # Source selection, area, group and required-source policy
│   ├── gather.rs      # Limits, immutable snapshot validation, stepped conversion and content revision
│   ├── curves.rs      # Deterministic circumscribed subdivision limits
│   ├── physics.rs     # Shared Rapier capture and filter rules
│   ├── physics2d.rs   # Grid-enclosed obstacles and candidate platform edges
│   ├── physics2d/outline.rs # Conservative grid hull
│   ├── physics2d/platformer.rs # Exact platformer capture (`PlatformGeometry`, `capture_platformer`)
│   ├── triangles.rs   # Canonical winding-preserving triangle records
│   ├── physics3d.rs   # Collider triangulation, including compound and heightfield traversal
│   ├── physics3d/round.rs # Steppable circumscribed round geometry
│   └── scene3d.rs     # Pinned CPU model revisions, static transforms and mirrored winding
├── query/
│   ├── mod.rs
│   ├── filter.rs       # `NavFilter`, `AREA_COST_ONE_Q8`, area/capability/link checks
│   ├── path.rs         # `PathOutcome`, `PartialReason`, `PathPoint`, `PathAction`, reusable `NavPath`
│   ├── heap.rs         # Fixed-capacity `IndexedMinHeap` with total deterministic `HeapKey`
│   ├── scratch.rs      # O(1)-reset stamped lookup table and reusable buffers (`SearchScratch`)
│   ├── nearest.rs      # `NavLocation`, `NearestQuery`, `NearestSearch`, `nearest_point`, stack-based `nearest_point_stack`
│   ├── corridor.rs     # Corridor polygon/portal validation, area/height boundary insertion, midpoint fallback
│   ├── funnel.rs       # Incremental integer-predicate funnel smoothing, action splits, surface walk merge
│   └── astar.rs        # `PathQuery`, `SearchProgress`, incremental `NavSearch` (`try_begin`/`try_finish_into` reclaim scratch), `find_path_blocking`
├── runtime/
│   ├── mod.rs
│   ├── stats.rs        # `RequestKind`, `RequestStatus`, `PathValidity`, `NavStats`
│   ├── changes.rs      # `MapSourceKey`, `PublishDiscardReason`, `PublishOutcome`, `PublishTarget`, `PublishOp`, `PublishBatch`
│   ├── maps.rs         # Generational `MapTable` (staged replace/publish batch/remove/scene unload, source revision checks) and `FilterTable`
│   ├── overlay_geom.rs # `ObstacleShape`, `ObstacleEffect`, `Obstacle`, validation, exact/conservative integer tests and flat `LinkIndex` BVH
│   ├── link_index.rs   # BVH over links and waypoint edges; the flight of a jump as a chain of segments
│   ├── overlay_map.rs      # Per-map `MapOverlayState` footprints, refcounts, cost entries, link switches and CoW `NavOverlay` rebuilds
│   ├── overlay.rs          # Generational `ObstacleId` table, pending overlay transactions and `path_is_blocked`
│   ├── requests.rs     # Lazy `ScratchPool`, `PathPool`, generational `RequestTable`, bounded owner tracking
│   ├── scheduler.rs        # `Navigation` resource, map/filter/obstacle API, immediate `nearest*` and `validate_path`
│   └── scheduler_requests.rs # Request admission, result reads, cancel/release, TTL expiry and priority/fairness/aging tick stepping
├── agents/
│   ├── mod.rs          # Re-exports, system names and complete follower state transition table
│   ├── components.rs   # `NavAgent`, `NavPosition`, `NavGoal`, `NavFollower`, `NavSteering`, `NextAction`, `FollowerState`
│   ├── events.rs       # `NavActionResult`, `NavActionStarted`, `NavActionFinished`, `NavArrived`, `NavPathFailed`, `NavAgentError`
│   ├── slot.rs         # Per-entity `AgentSlot` and `ActiveAction` runtime state
│   ├── geometry.rs     # Pure cursor-advance, overshoot dot-product, takeoff-interval and steering math
│   ├── follow.rs           # `NavAgents` resource (`finish_action`, `fail_action`, `report_stuck`), row collection (unstable sort on unique key) and component sync
│   └── systems.rs          # Fixed-tick `nav_agent_requests` and `nav_follow` systems
├── debug/
│   ├── mod.rs          # `Navigation::debug_draw`, `debug_draw_request`
│   ├── types.rs        # `NavDebugLayers`, `NavDebugOptions`, `NavDebugStats`, `NavDebugSink`, colours
│   ├── extract.rs      # Read-only extraction of meshes, live searches and paths, with the segment limit
│   ├── bridge2d.rs     # (`draw2d`) `DebugDraw2D`, linear to sRGB
│   └── bridge3d.rs     # (`draw3d`) `DebugLines3D`
├── scripting/          # (`#[cfg(feature = "scripts")]`)
│   ├── mod.rs          # `nav` namespace registration, canonical `BukeVec2`/`BukeVec3` setup, re-exports
│   ├── codes.rs            # Constants, 63-bit owner-leased handles, status/error codes, limits and `NavViolation`
│   ├── state.rs            # `NavScripts`, `Inner` (incl. persistent draft builders), `ReadSnapshot`, `NavCmd` and handle checks
│   ├── wire.rs         # Fixed-layout `NavPoint2`, `NavPoint3`, `NavAction2`, `NavAction3` LE encoding
│   ├── maps.rs             # Mod-owned graph creation and waypoint/polygon/surface authoring host functions
│   ├── maps_links.rs       # Mod-owned edge/portal connection, action links, `build_map` and `drop_map` host functions
│   ├── queries.rs          # Lookup (`map`, `filter`, `mode`, `revision`) and async submission (`nearest2/3`, `path2/3`)
│   ├── query_reads.rs      # Result reads (`status`, `reason`, `count`, `action_count`, `cost`, `point2/3`, `action2/3`, `valid`), `cancel` and `release`
│   ├── obstacles.rs    # `add_disc2`/`box2`/`cylinder3`/`box3`, `move_*`, `set_obstacle_carve`, `carve_status`, `remove_obstacle` and `set_link_enabled` host functions
│   ├── agents.rs       # `agent_state`, `agent_steering2`/`3` (`NavSteering2`/`3`), `finish_action` and `fail_action` host functions
│   ├── events.rs       # Host-only `nav.action_started`, `nav.action_finished`, `nav.arrived`, `nav.path_failed` events
│   └── pump.rs         # Deterministic `(module_id, generation, local_seq)` pump, unload/reload cleanup, immutable read snapshot publishing
└── plugin.rs           # `NavigationPlugin` (`with_agents`, `with_carving`, `with_scripts`) registering `Navigation`, `NavBuilds`, optional `NavAgents`/`NavCarving`, scene/publish/carve/agent/search/build/script systems
```

Imports flow strictly downward: `error` / `ids` → `units` → `config` → `geometry` → `graph` →
`query` → `runtime` (`stats` → `changes` → `maps` / `overlay_map` → `overlay` / `requests` → `scheduler` → `scheduler_requests`) → `bake` (`types` →
`input` → `tiles` / `canonical` → `topdown` (`rings` → `validate` → `clearance` → `subdivide` →
`mesh_check` → `mesh` → `mod`) → `job_types` → `jobs` → `mod`) → `carve` (`shape` → `source` →
`manager` → `mod`) → `asset` (`format` → `encode` /
`decode` / `validate` → `stream` → `mod`) → `debug` / `scripting` (`codes` → `state` →
`wire` → `maps` → `maps_links` / `queries` → `query_reads` → `pump` → `mod`) → `plugin` → `lib`.

Adapters depend on bake input types. Bake, graph and runtime code never import adapters.

## Tests

```text
tests/
├── physics2d_adapter.rs # Rapier query oracle, top-down hash, filters, limits and revision
├── physics3d_adapter.rs # Parented shape volumes, budgets, and compound fixture
├── scene3d_adapter.rs   # Headless asset snapshots, winding and diagnostics
├── fixtures/assets/      # Committed `.efnav` v1.0 golden fixtures (empty, two-room top-down, 3D waypoints, platform 2D)
├── fixtures/graph/mod.rs # Copied Adana Dust2 & Assault graphs, 2D hole room and U-room builders
├── asset.rs              # WP5: golden fixtures, determinism, random round-trips across all 3 modes, optional `TILE`/unknown sections
├── asset_hostile.rs      # WP5: every truncation, every byte mutation, re-hashed header/dir/topology/profile/tile violations, memory caps
├── asset_loading.rs      # WP5: `WouldBlock` streaming, bounded single-chunk stepping, worker/coop parity, load-while-searching, hash mismatch, cancel, scene unload
├── geometry.rs           # Integer sqrt, quantizer, predicates, convexity, 2D/3D/platformer projection
├── graph.rs              # Generational IDs, profiles, malformed topology, stacked floors, BVH vs brute-force, Adana counts
├── search.rs             # Q01-Q12, Adana 18.2 exact routes/costs, differential Dijkstra, platformer & 3D ladder links, overflow
├── partial.rs            # Unreachable, GoalOutside, SearchLimit and zero-progress partial rules
├── funnel.rs             # Hole avoidance, U-room, area boundaries, 3D slope seam, action splits, narrow slit portals
├── determinism.rs        # Thread-scoped counting allocator zero-alloc check and 100x tie/order/budget invariance
├── debug.rs              # Exact lines per mode, layers, limit, view filter, live search, 2D/3D bridges
├── scheduler.rs          # Idle/post-warmup zero-alloc, map replacement while running, scratch reclaim on failures, TTL, priorities, fairness, 100x determinism
├── plugin.rs             # Empty plugin, scene unload on 0-step frame, 30/60/144 Hz completion tick invariance
├── scripting.rs          # (`scripts`) All 3 modes, mod map/polygon/link authoring, cancel, wire-vec coexistence, docs/NAVIGATION.md Büke example
├── scripting_limits.rs   # (`scripts`) PresetPolicy denial, cross-mod forgery, wrong dimension, quotas, retained-bytes stability, trap/reload/unload cleanup
├── fixtures/ground3d/   # Shared triangle fixtures, bake helpers, standing-clearance checks and `physics3d` walk/agent/reverse-check harness (`walk.rs`, `walk_checks.rs`)
├── ground3d.rs         # Indoor fixtures, layers, link roles, budgets and asset round trip
├── ground3d_memory.rs  # Counting allocator: scratch estimate, every limit, largest allocation and largest free
├── ground3d_hostile.rs # Hand-calculated scenes: spiral stairs, cracks, thin walls, extreme profiles, coordinate limits, bounds, roles
├── ground3d_clearance.rs # Stairs, beams over a riser, ramp seams, sloped ceilings, solids and extreme radii
├── ground3d_review.rs  # Coordinates, border walls, headroom, ledges, limits and cancellation
├── ground3d_random.rs  # 72 seeded random scenes judged by `fixtures/ground3d/{scenes,judge,judge_geom}.rs`, with planted-fault checks of the judge
│                         (`print_scene_hashes`, ignored, prints output hashes to compare a refactoring)
├── ground3d_seams.rs   # Diagonal and signed-coordinate seams
├── ground3d_walk.rs    # (`physics3d`) Real `CharacterController3D` walk proof on hand-made scenes (incl. `two-floors.navsrc`), 48+ random scenes (`EFE_NAV_SEEDS` ignored sweep), ECS `NavAgent` walks, ceiling skin regression, and 8-direction reverse coverage check
├── jobs.rs               # WP8: `BakeJob` step budgets (measured), cancel at every step, mock 3D kernel, worker vs cooperative parity, draining worker slot retention, stale revision discarding, queue limit, hash tests
├── agents.rs             # WP12: follower states, action serials, timeouts, 5000-tick random run, 1000 agents, zero-alloc following
├── agents_recovery.rs    # WP12: goals that never rest, full queue, agent under an obstacle, search during an action, dead ends, jump blocking
├── agents_platformer.rs  # WP12: a real character follows its agent through 20 seeded levels
├── carve.rs                # WP12 part 2 core mode/validation tests (split with `carve/{support,lifecycle,integration}.rs`)
├── carve_random.rs       # WP12 part 2: 100 TopDown2D, 100 Platform2D and 30 Ground3D seeded 200-tick runs + fresh-bake hash equality
├── carve_review.rs       # Map revisions of the game, obstacles back in their hole, sources registered again, sunk solids
├── obstacles.rs            # WP12 shape/counter/cost/snapshot tests (split with `obstacles/{support,dijkstra_and_links}.rs`)
├── fixtures/perf/          # Deterministic benchmark scene builders, summary stats and thread-local counting allocator
├── guards.rs               # Normal-suite deterministic guards: 1,000-agent zero per-agent alloc, empty plugin zero work/alloc, tick budget cap, 128/8-tick, 10k < 8 MiB
├── perf.rs                 # Ignored release runtime benchmarks (table 19.1, scenes 1/2/3/6/8, idle carve, 256 moved obstacles, 1,000 stale agents)
├── bake_perf.rs            # Ignored release bake benchmarks (scenes 4/5/7, large carve step 1, 256 x 256 m Ground3D target)
├── publication.rs        # WP8: atomic batch publication between ticks, replace while searching, stale source revision discard, scene unload cancels queued publish, end-to-end plugin flow
└── topdown.rs            # WP7: T01-T10 fixtures, degenerate inputs, nesting/overflow/limits, empty-after-erosion diagnostic, order/winding/rotation invariance, random & diagonal polygon oracle property tests
```
