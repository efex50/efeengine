# Physics Playground

Interactive 3D physics sandbox built with `efeengine-physics3d`, `efeengine-render3d`, and a Büke
script (`scripts/main.buke`). Runs natively and in the browser (wasm32).

## What is inside

- Checkerboard concrete floor and low perimeter walls
- Stacked 5-row dynamic box pyramid and loose bouncing balls
- Climbable stairs and a parallel convex-hull ramp leading to a raised platform
- 8-piece domino row and a hinged seesaw (`RevoluteJointBuilder`)
- Translucent trigger zone that lights up while occupied and counts entries
- Büke script (`scripts/main.buke`) using the `physics3d` namespace: a timed ball fountain (capped
  at 12 balls) that reacts to `SensorEntered`, and a patrolling, jumping capsule character
- Live collider wireframe overlay (`DebugLines3D` bridged from `Physics3D::debug_lines`)

## Controls

| Input | Action |
|---|---|
| `WASD` / Arrow keys | Move |
| Click / `Escape` | Lock / release mouse look |
| `Space` | Jump |
| Left click | Raycast shot (pushes body + tracer + sparks) |
| Right click / `F` | Throw a ball (capped at 16) |
| `F1` | Toggle physics collider wireframes |
| `R` | Reset scene |

Launch switches for captures and automated runs:
- Native: `PHYSICS_PLAYGROUND_AUTOPLAY=1`, `PHYSICS_PLAYGROUND_WIREFRAME=1`, `PHYSICS_PLAYGROUND_UI=fallback`
- Web: `?autoplay=1`, `?wireframe=1`, `?ui=fallback`

## Run & test

```sh
# Run natively
cargo run -p physics_playground --release

# Headless physics tests
cargo test -p physics_playground -j 5

# Build for the web
cargo xtask build physics_playground web

# Capture autopilot screenshots
PHYSICS_PLAYGROUND_AUTOPLAY=1 cargo xtask capture physics_playground --seconds 20 --shots 1.5,3.5,6.5,10.5,12.5,15,19
```
