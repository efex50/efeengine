# nav: paths, agents, obstacles and mod maps

`import nav`. Needs `efeengine-navigation` with feature `scripts` and
`NavigationPlugin::new().with_scripts()` (add `.with_agents()` for agent queries and events).
`nav` is a top-level namespace, not part of `engine`.

For the Rust side and bake settings, see [navigation in Rust](../rust/navigation.md).

## Find a map and filter

Game maps and filters are published at `Stage::Update` (`order::SCRIPTS - 1`). Calling `nav.map`
or `nav.filter` inside `init()` returns `-6` (`ERR_UNAVAILABLE`). Look them up on the first
`frame(dt)` and cache the handles.

- `nav.map(name)` -> handle `> 0` or negative error
- `nav.filter(name)` -> handle `> 0` or negative error
- `nav.mode(map)` -> `0` (`Ground3D`), `1` (`TopDown2D`), `2` (`Platform2D`)
- `nav.revision(map)` -> `0` while a draft mod map is not built yet, `> 0` when live, or negative error

Passing `filter = 0` uses `NavFilter::walkable_only()` on **game maps** (no links such as jumps,
ladders or doors) and `NavFilter::all()` on **mod-owned maps**.

## Requests and polling

Submit a request, poll `nav.status(req)` each frame, read points and actions once done, then always
call `nav.release(req)`.

- Submit: `path2(map, start, goal, filter, partial)`, `path3(map, start, goal, filter, partial)`,
  `nearest2(map, position, horizontal, up, down, filter)`, `nearest3(...)`.
- Poll: `status(req)`, `reason(req)`, `count(req)`, `action_count(req)`, `cost(req)` (length in
  world units, or `-1.0`).
- Read: `point2(req, i) -> NavPoint2`, `point3(req, i) -> NavPoint3`,
  `action2(req, i) -> NavAction2`, `action3(req, i) -> NavAction3`.
  When `point.action >= 0`, pass that index to `action2` or `action3`.
- Check while walking: `valid(req, cursor)` -> `0` valid, `1` stale, `2` map removed,
  `3` cursor out of range, `4` blocked.
- End: `cancel(req)` (stops a pending search) and `release(req)` (frees the slot and byte quota).

## Agents and events

When the game installs `.with_agents()`, scripts can inspect agents and listen to events:

- `nav.agent_state(entity)` -> `0` Idle, `1` Waiting, `2` Moving, `3` Acting, `4` Arrived,
  `5` Blocked, `6` Failed.
- `nav.agent_steering2(entity) -> NavSteering2` and `nav.agent_steering3(entity) -> NavSteering3`
  (`target`, `direction`, `remaining`, `has_action`, `action_serial`, `action_kind`, `status`).
- `nav.finish_action(entity, serial)` and `nav.fail_action(entity, serial)` (**trusted game scripts
  only**; untrusted mods receive `-4`).
- Host-only events (sending them from a script traps):
  `NavActionStartedEvent`, `NavActionFinishedEvent`, `NavArrivedEvent`, `NavPathFailedEvent`.
  `NavActionFinishedEvent.result` is `0` Done, `1` Failed, `2` Cancelled.
  Reading them from a mod requires both `"nav"` and `"engine.events"`.

## Obstacles, link switches and carving

Commands take effect at the next `FixedUpdate` publish step (`order::EARLY + 10`):

- Add (`cost_q8`: `0` blocks, `256..=65535` multiplies cost where `256 = 1.0`):
  `add_disc2(map, center, radius, clearance, cost_q8)`,
  `add_box2(map, center, half, angle, clearance, cost_q8)`,
  `add_cylinder3(map, base, radius, height, clearance, cost_q8)`,
  `add_box3(map, center, half, rx, ry, rz, rw, clearance, cost_q8)`.
- Move / remove: `move_disc2`, `move_box2`, `move_cylinder3`, `move_box3`, `remove_obstacle(obs)`.
- Links: `set_link_enabled(map, link_id, enabled)`.
- Carving: `set_obstacle_carve(obs, on)` and `carve_status(map)` -> `0` Idle, `1` Settling,
  `2` Baking, `3` Failed. Registering bake sources for carving is Rust-only.

## Own maps of a mod

Mod-owned maps work inside both `init()` and `frame(dt)`. Build steps are queued in order:

1. `var m := nav.create_graph(mode, radius)` (`0` Ground3D, `1` TopDown2D, `2` Platform2D).
2. Add geometry:
   - Waypoints: `add_waypoint2(m, pos, area)`, `add_waypoint3(m, pos, area)`
   - Polygons (CCW): `add_tri2`, `add_quad2`, `add_tri3`, `add_quad3`
   - Platformer intervals: `add_surface(m, a, b, support, area)`
3. Connect: `connect(m, from, to, both, cost)`, `connect_shared_edges(m)`,
   `add_link2(m, from, to, kind, both, cost, link_id, tag, duration_ticks)`, `add_link3(...)`.
4. Finalize with `nav.build_map(m)`. When done with the map, call `nav.drop_map(m)`.

`add_waypoint*`, `add_tri*`, `add_quad*` and `add_surface` return the region index (`>= 0`) or a
negative error. Unloading a mod removes all of its maps, obstacles and pending requests.

## Complete script: follow a path on a game map

Looks up `"arena"`, requests a 2D path, moves `walker` toward each `NavPoint2`, stops if the path
becomes stale or blocked, and releases the request when it arrives.

```buke script
from engine import world, Transform
import nav

var map_h := 0
var req := 0
var cursor := 0
var count := 0
var walker: Entity
var done := false

func init():
    walker = world.spawn()
    world.insert(walker, Transform(position = Vec2(1.0, 2.0), scale = Vec2(1.0, 1.0)))

func frame(dt: float):
    if done:
        return
    if map_h <= 0:
        map_h = nav.map("arena")
        if map_h > 0:
            req = nav.path2(map_h, Vec2(1.0, 2.0), Vec2(9.0, 2.0), 0, false)
        return
    var st := nav.status(req)
    if st == 0:
        return
    if st != 1 and st != 2:
        nav.release(req)
        done = true
        return
    if count == 0:
        count = nav.count(req)
    if nav.valid(req, cursor) != 0:
        nav.release(req)
        req = 0
        count = 0
        cursor = 0
        var cur := world.get(walker, Transform)
        if cur != null:
            req = nav.path2(map_h, cur.position, Vec2(9.0, 2.0), 0, false)
        return
    var t := world.get(walker, Transform)
    var p := nav.point2(req, cursor)
    if t == null or p.status != 0:
        return
    var delta := p.position - t.position
    var dist := delta.length()
    var step := 6.0 * dt
    if dist <= step:
        t.position = p.position
        cursor += 1
    else:
        t.position = t.position + delta / dist * step
    world.set(walker, t)
    if cursor >= count:
        nav.release(req)
        req = 0
        done = true
        print("ARRIVED")
```

## Complete mod: build a map with a link and query it

Requires `namespaces = ["nav"]` in `mod.toml`.

```buke mod
import nav

var map_h := 0
var req := 0
var done := false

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
        var actions := 0
        for i in 0..n:
            var p := nav.point2(req, i)
            if p.status == 0 and p.action >= 0:
                var act := nav.action2(req, p.action)
                if act.status == 0:
                    actions += 1
        print(f"PATH_OK points={n} actions={actions}")
    nav.release(req)
    nav.drop_map(map_h)
    req = 0
    done = true
```

## Codes

- **Modes:** `0` Ground3D, `1` TopDown2D, `2` Platform2D.
- **Action kinds:** `0` Step, `1` Jump, `2` Drop, `3` DropThrough, `4` Ladder, `5` Door, `6` Lift,
  `7` Teleport, `8` Custom.
- **`nav.status`:** `0` pending, `1` complete, `2` partial, `3` no path, `4` cancelled, `5` stale,
  `6` failed.
- **`nav.reason`:** `0` none, `1` unreachable partial, `2` goal-outside partial, `3` search-limit
  partial, or a negative error code.
- **`nav.valid`:** `0` valid, `1` stale, `2` map removed, `3` cursor out of range, `4` blocked.
- **`nav.carve_status`:** `0` idle, `1` settling, `2` baking, `3` failed.
- **Negative errors:** `-1` invalid/foreign/stale handle, `-2` index out of range, `-3` limit,
  `-4` denied, `-5` invalid argument, `-6` unavailable, `-7` wrong dimension, `-8` start outside,
  `-9` goal outside, `-10` search limit, `-11` not ready, `-12` profile mismatch.

## Limits and permissions of untrusted mods

No `PresetPolicy` preset grants `"nav"` by itself. Grant it with
`PresetPolicy::restricted().with("nav")` (add `.with("engine.events")` if the mod reads agent
events). The mod must also list `"nav"` in `[permissions].namespaces`.

| Limit per untrusted mod | Value |
|---|---|
| Outstanding requests | `32` |
| New searches per frame | `16` |
| Reads per frame | `1,024` |
| Queued commands per frame | `1,024` |
| Search states per request | `4,096` |
| Retained result + map bytes | `256 KiB` |
| Mod-owned maps | `8` (`256` regions, `2,048` vertices, `1,024` transitions each) |
| Live dynamic obstacles | `64` |
| Nearest extent on game maps | `16.0` horizontal, `8.0` up, `8.0` down (`NavScripts::set_mod_extent_limit`) |

Untrusted mods cannot mutate game maps, cannot toggle game links, cannot carve game maps and
cannot call `finish_action` or `fail_action` (all return `-4`). Cross-module handles are rejected
with `-1`. Baking is not exposed to scripts.

Full signatures: [nav](../reference/buke/engine/nav.md), [types](../reference/buke/engine/types.md).
Neighbours: [mods](mods.md), [events](events.md), [recipes](recipes.md),
[navigation in Rust](../rust/navigation.md).
