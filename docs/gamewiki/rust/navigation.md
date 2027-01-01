# Navigation

`efeengine-navigation` finds paths on 2D top-down maps, 2D platformer levels and 3D ground meshes.
It runs natively, on `wasm32` and on headless servers, with identical results everywhere.

Navigation **never moves a character and never plays an animation**. You give it geometry, feed in
positions and goals, and read steering directions and action events to drive your own controller.

Büke scripts and mods reach it through `nav`: see [navigation in Büke](../buke/navigation.md).
For voxel rules, `.navsrc` fields, physics/scene adapters and benchmarks, see
[docs/NAVIGATION.md](../../NAVIGATION.md).

## Pick a mode

| Mode | Game type | Walk plane | Up | Position |
|---|---|---|---|---|
| `NavMode::TopDown2D` | RPG, RTS, shooter from above | XY | none (`z = 0`) | agent center |
| `NavMode::Platform2D` | side-scroller with jumps and ladders | X intervals | `+Y` | feet |
| `NavMode::Ground3D` | FPS, third-person, stacked floors | XZ (CCW from `+Y`) | `+Y` | feet |

## Add the crate

```toml
[dependencies]
efeengine-navigation = { path = "../efeengine/crates/navigation" }
# Optional features: scripts, draw2d, draw3d, physics2d, physics3d, scene3d
```

Install `NavigationPlugin::new().with_agents()` before the game loop starts. Leave off
`.with_agents()` if you submit requests by hand only.

## Shortest complete setup for each mode

### Top-down 2D

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, NavAgent, NavGoal,
    NavPoint, NavPosition, NavSteering, Navigation, NavigationPlugin, Polygon2, Quantizer, TopDownInput,
};

fn main() {
    let input = TopDownInput {
        walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 8.0, 0, 1)],
        obstacles: vec![Polygon2::rect(5.0, 2.5, 7.0, 5.5, 0, 2)],
        ..Default::default()
    };
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            break map;
        }
    };

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav");
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("room", baked.mesh).expect("map");
    let agent = engine.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(vec2(1.0, 4.0)), grounded: true },
        NavGoal { position: NavPoint::Two(vec2(11.0, 4.0)), allow_partial: false },
    ));
    engine.run_frames(5, 1.0 / 60.0);
    let dir = engine.world().get::<&NavSteering>(agent).expect("steering").direction.as_two().expect("2d");
    assert!(dir.length() > 0.5, "got steering {dir:?}");
}
```


### Platformer 2D

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, NavAgent, NavGoal,
    NavPoint, NavPosition, NavSteering, Navigation, NavigationPlugin, PlatformBakeConfig,
    PlatformInput, PlatformProfile, PlatformSolid, PlatformSurfaceInput,
};

fn main() {
    let mut profile = PlatformProfile::default_meters();
    profile.allow_drop_through = true;
    let input = PlatformInput {
        surfaces: vec![
            PlatformSurfaceInput::solid(vec2(-4.0, 0.0), vec2(4.0, 0.0), 0, 1),
            PlatformSurfaceInput::one_way(vec2(-2.0, 1.5), vec2(2.0, 1.5), 0, 2),
        ],
        solids: vec![PlatformSolid::rect(-4.0, -1.0, 4.0, 0.0, 0, 1)],
        ..Default::default()
    };
    let cfg = BakeConfig::platformer(PlatformBakeConfig::new(profile));
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            break map;
        }
    };

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav");
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("stage", baked.mesh).expect("map");
    let agent = engine.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(vec2(0.0, 1.5)), grounded: true },
        NavGoal { position: NavPoint::Two(vec2(0.0, 0.0)), allow_partial: false },
    ));
    engine.run_frames(5, 1.0 / 60.0);
    let st = *engine.world().get::<&NavSteering>(agent).expect("steering");
    assert!(st.direction.as_two().expect("2d").length() > 0.5 || st.action.is_some());
}
```

### 3D ground

There is no `BakeConfig::ground3d` helper; use `BakeConfig::top_down(radius)` with a quantizer.
Floors must be wound counter-clockwise when viewed from `+Y`.

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, GroundBakeSettings,
    GroundInput, NavAgent, NavGoal, NavPoint, NavPosition, NavSteering, Navigation,
    NavigationPlugin, Quantizer, Triangle3,
};

fn main() {
    let (a, b, c, d) = (vec3(0.0, 0.0, 0.0), vec3(0.0, 0.0, 6.0), vec3(6.0, 0.0, 6.0), vec3(6.0, 0.0, 0.0));
    let input = GroundInput::new(
        vec![Triangle3::new(a, b, c, 0, 1), Triangle3::new(a, c, d, 0, 2)],
        GroundBakeSettings::indoor_default(),
    );
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::Ground3D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            break map;
        }
    };

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav");
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("floor", baked.mesh).expect("map");
    let agent = engine.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Three(vec3(1.0, 0.0, 1.0)), grounded: true },
        NavGoal { position: NavPoint::Three(vec3(5.0, 0.0, 5.0)), allow_partial: false },
    ));
    engine.run_frames(5, 1.0 / 60.0);
    let dir = engine.world().get::<&NavSteering>(agent).expect("steering").direction.as_three().expect("3d");
    assert!(dir.length() > 0.5, "got steering {dir:?}");
}
```

## Bake at run time or ship an `.efnav` asset

- **At run time:** step a `BakeJob` yourself, or submit a `BakeRequest` to the `NavBuilds` resource
  (worker pool on native when `BakeSchedulerConfig::use_workers` is true, cooperative stepping on
  single-threaded `wasm32`). Completed maps publish atomically at `FixedUpdate` `order::EARLY + 10`
  (`nav_publish`).
- **From physics or 3D models:** enable `physics2d`, `physics3d` or `scene3d` and call
  `adapters::physics2d::capture`, `adapters::physics3d::capture` or `adapters::scene3d::capture`.
  Details: [From colliders and models](../../NAVIGATION.md#from-colliders-and-models).
- **Offline asset (`.efnav`):** write a `.navsrc` RON file and run `efe-nav-bake`:

```text
cargo run -p efe-nav-bake -- bake level.navsrc -o level.efnav
cargo run -p efe-nav-bake -- inspect level.efnav
cargo run -p efe-nav-bake -- validate level.efnav
cargo run -p efe-nav-bake -- check level.navsrc -a level.efnav
```

Load `.efnav` asynchronously with `NavBuilds::request_asset(AssetLoadRequest::for_map(...))` or
synchronously with `decode_navmesh_checked(bytes, expected_hash, &AssetLimits::default())`.
See [3D source format](../../NAVIGATION.md#3d-source-format-efe-nav-bake).

## Requests by hand and their life cycle

Use `Navigation` directly when you do not want ECS agents:

1. `let req = nav.request_path(PathQuery::new(map, start, goal, filter, extent))?;`
   (or `request_nearest(map, filter, NearestQuery::new(point, extent))`).
2. Each `FixedUpdate` (`order::EARLY + 30`), `nav_search` advances pending requests within
   `NavConfig::work_per_tick`.
3. Poll `nav.status(req)?`: `Queued`, `Running`, `Complete`, `Partial(reason)`, `NoPath`,
   `Cancelled`, `Stale` or `Failed(NavError)`.
4. Read `nav.path(req)?` (`points()`, `actions()`, `corridor()`) or `nav.location(req)?`.
5. While following, call `nav.validate_path(path, cursor)`: `Valid`, `Stale`, `MapRemoved`,
   `CursorOutOfRange` or `Blocked`.
6. Call `nav.cancel(req)` to abort early, and always call `nav.release(req)` to free the slot.

Replacing a map increments its revision while running searches finish safely on their old
`NavSnapshot`. In Rust, `FilterId::INVALID` maps to `NavFilter::all()` (all areas and links);
register named filters with `nav.register_filter("name", filter)` so scripts can look them up too.

## Agents: who moves the character

Spawn an entity with `NavAgent`, `NavPosition` and (optionally) `NavGoal`. The plugin inserts and
updates `NavFollower` (read-only state/cursor/request) and `NavSteering`.

- `NavAgent::stable_id` must be non-zero and unique among live agents; `0` or duplicates emit
  `NavAgentError`.
- **You write** `NavPosition` (`feet` and `grounded`) and `NavGoal` (`position`, `allow_partial`).
- **You read** `NavSteering` (`target`, unit `direction`, `remaining_distance`, `action`) and move
  your own body or character controller. `direction` is zero when `Idle`, `Waiting`, `Acting`,
  `Arrived`, `Blocked` or `Failed`.
- Call `NavAgents::report_stuck(entity)` if physics blocks your character without an obstacle.
- Removing `NavGoal` clears the path and cancels any pending request or active action.

## Action events for animations

When an agent reaches a link takeoff, `nav_follow` (`FixedUpdate`, `order::EARLY + 40`) enters
`FollowerState::Acting` and emits `NavActionStarted`. Every start produces exactly one
`NavActionFinished` (`Done`, `Failed` or `Cancelled`).

- **Auto-finished** when `NavAgent::auto_finish` is `true` (default) and the agent lands grounded
  within `landing_radius` of `landing`: `Step`, `Jump`, `Drop`, `DropThrough`, `Ladder`.
- **Always manual** (wait for `NavAgents::finish_action(entity, serial)` or `fail_action`):
  `Door`, `Lift`, `Teleport`, `Custom`.

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, NavActionFinished, NavActionResult, NavActionStarted, NavAgents,
};

fn handle_nav_actions(cx: &mut Ctx<'_>) {
    let started: Vec<_> = cx.events::<NavActionStarted>().iter().copied().collect();
    let finished: Vec<_> = cx.events::<NavActionFinished>().iter().copied().collect();
    for ev in started {
        match ev.action.kind {
            ActionKind::Jump => { /* play jump animation; apply ev.action.initial_velocity */ }
            ActionKind::Drop | ActionKind::DropThrough => { /* play fall; exclude support_id for DropThrough */ }
            ActionKind::Ladder => { /* play climb animation; move along takeoff -> landing */ }
            ActionKind::Door => {
                // Play door animation and store `ev.serial`, or finish immediately when there is none:
                if let Some(agents) = cx.resources.get_mut::<NavAgents>() {
                    let _ = agents.finish_action(ev.entity, ev.serial);
                }
            }
            _ => {}
        }
    }
    for ev in finished {
        if ev.result == NavActionResult::Done {
            // Return to walk or idle animation.
        }
    }
}
```

Schedule this system in `Stage::FixedUpdate` after `order::EARLY + 40`.

## Obstacles, link switches and holes (`NavCarving`)

- **Dynamic obstacles:** `Navigation::add_obstacle(map, obstacle)`, `move_obstacle(id, shape)` and
  `remove_obstacle(id)`. Shapes are `ObstacleShape::{Disc2, Box2, Cylinder3, Box3}`. Effects are
  `ObstacleEffect::Block` or `ObstacleEffect::CostQ8(q)` (`256 = 1.0`, values `< 256` rejected).
- **Link switches:** `Navigation::set_link_enabled(map, link_id, enabled)` toggles authored links.
- Changes apply at the next `nav_publish` (`FixedUpdate`, `order::EARLY + 10`). A blocking obstacle
  closes the **whole region** (and touched links) immediately; paths ahead become
  `PathValidity::Blocked`, never `Stale`.
- **Precise holes (`NavCarving`):** add `.with_carving(CarveConfig::default())` to
  `NavigationPlugin`, register the original bake input with `NavCarving::register_source(&nav, map,
  input, cfg, limits)`, and mark resting blockers with `Obstacle::with_carve(true)`. After
  `settle_ticks` (default `30`), `nav_carve` (`FixedUpdate`, `order::EARLY + 15`) re-bakes the whole
  map at low priority. Check `NavCarving::status(map)` (`Idle`, `Settling`, `Baking`, `Failed`) and
  `dropped_links(map)`. Do not carve moving characters, doors or churning physics bodies.

## Match physics character settings to the bake

If the character capsule is larger, steeper-limited or has a bigger skin than the bake, agents get
stuck on corners, stairs or low ceilings. See [2D physics](physics2d.md) and [3D physics](physics3d.md).

| Bake setting (`GroundBakeSettings` / `AgentProfile`) | `CharacterController3D` |
|---|---|
| `profile.radius` | `radius` |
| `profile.height` | `half_height = ((height - 2.0 * radius) * 0.5).max(0.0)` |
| `profile.skin` | `offset` (headroom needs `height + 2 * skin`) |
| `profile.max_step` | `step_height = (max_step > 0.0).then_some(max_step)` |
| `profile.min_step_width` | `step_min_width` |
| `profile.max_slope_radians` | `max_slope_climb_angle` and `min_slope_slide_angle` |

| Bake setting (`PlatformProfile` / `PlatformBakeConfig`) | `CharacterController2D` / game loop |
|---|---|
| `radius`, `height`, `skin` | `radius`, capsule height, `offset` |
| `max_step`, `min_step_width`, `max_slope_radians` | `step_height`, `step_min_width`, slope angles |
| `gravity`, `fixed_dt`, `length_unit` | physics gravity (positive in bake), fixed tick, `Physics2DConfig::length_unit` |

Apply gravity before moving each `fixed_dt` (`vy -= g * dt; pos += vel * dt`), matching
`physics2d` and `physics3d`. Full 3D stepping helper:
[Walking a 3D path](../../NAVIGATION.md#walking-a-3d-path-with-the-physics-character).

## Debug drawing

`Navigation::debug_draw(map, &options, &mut sink)` extracts line segments (linear RGBA) without
mutating navigation state; `debug_draw_request` draws one request. Select layers with
`NavDebugLayers` (`OUTLINES`, `PORTALS`, `WAYPOINT_EDGES`, `BLOCKED_BOUNDARIES`, `AREA_BOUNDARIES`,
`SEARCH`, `CORRIDOR`, `PATH`, `PARTIAL_ENDPOINT`, `LINKS`, `ALL`). Collect into `NavDebugBuffer` on
headless servers, or enable the renderer bridges:

| Cargo feature | Function | Notes |
|---|---|---|
| `draw2d` | `emit_debug_2d` / `emit_debug_request_2d` | writes `DebugDraw2D` in sRGB; 3D maps draw top-down as `(x, -z)` |
| `draw3d` | `emit_debug_3d` / `emit_debug_request_3d` | writes `DebugLines3D`; use `NavDebugOptions::for_3d()` to lift lines |

## Budgets

| Config | Key fields (default) |
|---|---|
| `NavConfig` | `work_per_tick` (`8192`), `max_work_per_frame` (`65_536`), `work_per_request_turn` (`128`), `concurrent_searches` (`16`), `urgent_reserved_searches` (`2`), `max_requests` (`1024`), `max_states_per_request` (`8192`), `max_obstacles` (`1024`), `result_ttl_ticks` (`None`) |
| `BakeSchedulerConfig` | `use_workers`, `cooperative_budget`, `max_concurrent_jobs`, `max_queued_jobs` |
| `BakeLimits` | input points/rings, `max_cells`, `max_regions`, `max_vertices`, `max_transitions`, `max_scratch_bytes` |
| `NavDebugOptions` | `max_segments` (`DEFAULT_DEBUG_MAX_SEGMENTS = 10_000`); see `NavDebugStats::omitted` |

## Usual mistakes

| You see | Cause | Do |
|---|---|---|
| `regions=0` after a 3D bake | triangles wound CW from `+Y`, or radius + skin wider than floor | wind floors CCW from `+Y` (or set `two_sided`), check `cell_size <= radius` |
| One small box closes a whole room | `ObstacleEffect::Block` closes every region it touches | split the floor, or enable `NavCarving` and mark resting boxes `.with_carve(true)` |
| Agent stops at a `Door` forever | `Door`, `Lift`, `Teleport`, `Custom` never auto-finish | read `NavActionStarted`, play the animation, call `NavAgents::finish_action(entity, serial)` |
| `NavAgentError` (`ZeroStableId` / `DuplicateStableId`) | `NavAgent::default()` leaves `stable_id = 0`, or two agents share one | use `NavAgent::new(unique_nonzero_id, map)` |
| `WrongDimension` error | `NavPoint::Two` on `Ground3D` or `NavPoint::Three` on 2D | match `NavPoint` and `ObstacleShape` to `NavMode` |
| Agent hits stairs, wall or ceiling | controller settings differ from bake profile | copy `radius`, `height`, `skin`, `max_step`, `min_step_width`, slope angles |
| `RequestStatus::NoPath` across a jump/ladder | filter has `max_link_cost = 0` (such as `walkable_only`) | use `NavFilter::all()` or raise `max_link_cost` and set `capabilities` |
| Carving stopped after replacing a map | `Navigation::replace_map` invalidates the registered source | call `NavCarving::register_source` again for the new map |
| Script gets `-6` in `init()` on `nav.map` | snapshot publishes at `Stage::Update` (`order::SCRIPTS - 1`) | look up game maps in the first `frame(dt)` |

Full reference: [navigation](../reference/rust/navigation/index.md).
Recipes: [Rust recipes](recipes.md). Neighbours: [physics2d](physics2d.md), [physics3d](physics3d.md),
[Büke navigation](../buke/navigation.md). Back to [the Rust hub](index.md).
