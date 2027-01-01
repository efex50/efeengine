# Navigation Demo (`navigation_demo`)

Interactive demonstration of `efeengine-navigation` (WP13 / version 0.1), built for native and web
with headless-testable logic.

## Scenes

| Key | Slug | Mode | Contents |
|---|---|---|---|
| `1` | `ground3d` | `Ground3D` | Convex polygon room with a central pillar hole, weighted mud region and jump/drop alcove |
| `2` | `dust2` | `Ground3D` | Waypoint graph shaped like Dust2 (independent local copy) |
| `3` | `assault` | `Ground3D` | Waypoint graph shaped like Assault (independent local copy) |
| `4` | `topdown2d` | `TopDown2D` | Convex polygon room with a central hole, weighted mud lane and door-linked annex |
| `5` | `platform2d` | `Platform2D` | Multi-tier intervals with ladder, drop, drop-through, jump arcs and step links |
| `6` | `colliders2d` | `TopDown2D` | Rotated box, ball and capsule from synchronized physics colliders |
| `7` | `platformer-gen` | `Platform2D` | Physics2D-captured platformer with gap jump, high/too-high platforms, low ceiling, one-way drop-through, ladder, slope, steps and fixed-step agent playback |
| `9` | `building3d` | `Ground3D` | Two-floor building baked at start from 3D triangles: stairs, ramp, bridge, door, slit and low beam (`src/building3d.rs`) |

In `building3d` the presets (`G`) go up the stairs, down the ramp and through the door, and from under
the bridge onto it. Mouse clicks pick the building surface under the cursor; `WASD` and the arrows move
an endpoint on its own floor. The upper floor and the bridge are drawn as edges only.
The capsule is an ECS `NavAgent` (`src/building_agent.rs`) on a round trip over the stairs, the bridge,
the ramp and the door.

## Controls

- `1`–`9` or `Tab`: switch scene / mode
- Left-click / `WASD` or Arrows: set or nudge goal
- Right-click or `Shift` + click / `Shift` + `WASD` or Arrows: set or nudge start
- `Space`: fire a burst of 8 requests (shows waiting and running counts draining)
- `G`: cycle preset start/goal routes
- `B`: cycle `work_per_tick` (`4`, `16`, `64`, `256`)
- `M`: switch the `TopDown2D` scene between its authored polygon mesh and the `.efnav` asset loaded from `assets/navigation/topdown-room.efnav` (baked from `assets/navigation/topdown-room.navsrc` with `efe-nav-bake`, verified against its canonical source hash)
- `F1`–`F8`: toggle outlines, portals/edges, blocked boundaries, area boundaries, live search (frontier/closed), corridor, path/partial endpoint, links
- `F9`: enable all layers

## Environment / URL Switches

- Native: `NAV_DEMO_MODE=ground3d|dust2|assault|topdown2d|platform2d|colliders2d|platformer-gen|platformer-agent|building3d`, `NAV_DEMO_BUDGET=4`, `NAV_DEMO_AUTOPLAY=1`, `NAV_DEMO_MAP=generated` (top-down room only)
- Web: `?mode=topdown2d&budget=4&autoplay=1&map=generated`

## Commands

```bash
cargo test -p navigation_demo -j 2
cargo run -p navigation_demo
cargo xtask build navigation_demo web
cargo xtask capture navigation_demo --seconds 2
```


## Browser hash test

Serve the repository root after building the demo for web. Open
`/examples/navigation/tests/browser.html` to bake the collider room and the generated platformer twice and
the navigation crate's 3D reference scene once on WebAssembly, and compare `collider_room_hash`,
`platformer_gen_hash` and `ground3d_reference_hashes` to the native fixtures. Use the `module` query parameter to point at an
alternative generated JavaScript module, such as the threaded build.
