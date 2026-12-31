# `efeengine-navigation`

Opt-in, headless navigation crate providing quantized integer geometry, authored waypoint graphs
and convex polygon meshes, bounded nearest-point lookup, incremental weighted A* search and funnel
smoothing (WP0, WP1 and WP4 of `docs/reports/2026-12-31-navigation.md`).

Depends on `efeengine-core` (`default-features = false`) and `thiserror`. No optional features
exist yet; plugin scheduling, `.efnav` assets, baking, physics/scene adapters, Büke scripting and
debug drawing belong to later packages.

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
│   ├── spatial.rs      # Flat deterministic BVH (`SpatialIndex`, `BvhNode`)
│   ├── mesh.rs         # Immutable `NavMesh` and cloneable `NavSnapshot`
│   ├── validate.rs     # `validate_mesh` structural, convexity, winding, reciprocal portal and BVH checks
│   └── builder.rs      # `NavGraphBuilder` (waypoints, polygons, surfaces, portals, `connect_shared_edges`, `add_link`, canonical build)
└── query/
    ├── mod.rs
    ├── filter.rs       # `NavFilter`, `AREA_COST_ONE_Q8`, area/capability/link checks
    ├── path.rs         # `PathOutcome`, `PartialReason`, `PathPoint`, `PathAction`, reusable `NavPath`
    ├── heap.rs         # Fixed-capacity `IndexedMinHeap` with total deterministic `HeapKey`
    ├── scratch.rs      # O(1)-reset stamped lookup table and reusable buffers (`SearchScratch`)
    ├── nearest.rs      # `NavLocation`, `NearestQuery`, cooperative `NearestState`, `nearest_point`
    ├── corridor.rs     # Corridor polygon/portal validation, area/height boundary insertion, midpoint fallback
    ├── funnel.rs       # Incremental integer-predicate funnel smoothing, action splits, surface walk merge
    └── astar.rs        # `PathQuery`, `SearchProgress`, incremental `NavSearch`, `find_path_blocking`
```

Imports flow strictly downward: `error` / `ids` → `units` → `config` → `geometry` → `graph`
(`region` → `spatial` → `mesh` → `validate` → `builder`) → `query` (`filter` / `path` / `heap` →
`scratch` → `nearest` / `corridor` → `funnel` → `astar`) → `lib`.

## Tests

```text
tests/
├── fixtures/graph/mod.rs # Copied Adana Dust2 & Assault graphs, 2D hole room and U-room builders
├── geometry.rs           # Integer sqrt, quantizer, predicates, convexity, 2D/3D/platformer projection
├── graph.rs              # Generational IDs, profiles, malformed topology, stacked floors, BVH vs brute-force, Adana counts
├── search.rs             # Q01-Q12, Adana 18.2 exact routes/costs, differential Dijkstra, platformer & 3D ladder links, overflow
├── partial.rs            # Unreachable, GoalOutside, SearchLimit and zero-progress partial rules
├── funnel.rs             # Hole avoidance, U-room, area boundaries, 3D slope seam, action splits, narrow slit portals
└── determinism.rs        # Thread-scoped counting allocator zero-alloc check and 100x tie/order/budget invariance
```
