# World-space UI

`efeengine-world-ui` draws text, rectangles, bars and images at world positions through the 2D
camera. Display only: no input. Sizes are logical pixels, so zoom does not scale them.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor2D, Bar2D, Floating2D, Text2D, WorldUiPlugin};

fn main() {
    let mut engine = Engine::new("tags").expect("engine");
    engine.add_plugin(WorldUiPlugin).expect("world ui");
    let world = engine.world_mut();
    world.spawn((Camera::new_2d(), Transform::default()));
    let enemy = world.spawn((Transform::default(), Sprite::default().with_size(vec2(32.0, 32.0))));

    // a label and a health bar are entities of their own, anchored to the enemy
    world.spawn((
        Anchor2D::entity(enemy).with_offset(vec2(0.0, -40.0)),
        Text2D { text: "Enemy".into(), size: 14.0, ..Default::default() },
    ));
    world.spawn((
        Anchor2D::entity(enemy).with_offset(vec2(0.0, -26.0)),
        Bar2D::new(vec2(40.0, 6.0), 1.0, [0.2, 0.9, 0.3, 1.0], [0.1, 0.1, 0.1, 0.8]),
    ));
    // a damage number: rises, fades and despawns itself
    world.spawn((
        Anchor2D::point(vec2(20.0, 0.0)),
        Text2D { text: "-10".into(), size: 18.0, color: [1.0, 0.3, 0.3, 1.0], bold: true },
        Floating2D::new(40.0, 0.8),
    ));
    engine.game_loop();
}
```

## Components

A drawn element is an entity with an `Anchor2D` and one content component.

| Component | Fields |
|---|---|
| `Anchor2D` | `entity(e)` or `point(p)`, `.with_offset(px)`; offset +y is down |
| `Text2D` | `text`, `size`, `color`, `bold`; one line |
| `Rect2D` | `size`, `color`, `radius`, `border`, `border_color` |
| `Bar2D` | `new(size, fraction, fill, back)`; set `fraction` later; `speed`, `vertical`, `ghost_color` |
| `Sprite2D` | `texture`, `size`, `tint` |
| `Container2D` | `children`, `vertical`, `gap`, `padding`, `background` |
| `Floating2D` | `new(rise_px_per_s, life_s)` |

The element is centred on anchor plus offset. `Color` here is `[f32; 4]` (not the UI's `Color`).

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor2D, Container2D, Rect2D, Text2D};

fn name_plate(world: &mut World, target: Entity) -> Entity {
    let dot = world.spawn((Rect2D { size: vec2(8.0, 8.0), radius: 4.0, ..Default::default() },));
    let name = world.spawn((Text2D { text: "Bob".into(), ..Default::default() },));
    world.spawn((
        Anchor2D::entity(target).with_offset(vec2(0.0, -30.0)),
        Container2D { children: vec![dot, name], gap: 4.0, padding: 2.0, ..Default::default() },
    ))
}

fn main() {}
```

## Traps

- Without an active 2D camera nothing is drawn. In a 3D game add `Camera::new_2d()` and convert
  3D positions to that camera's world yourself (see `examples/coin_dash_3d/src/effects.rs`).
- Add `Order2D(n)` to elements that overlap on purpose: higher is on top, without it an element counts as 0. Spawn order does not decide.
- Container children must not have an `Anchor2D`. Despawning the container does not despawn them.
- One content component per entity (if several: text, rect, bar, sprite, container, first wins).
- When the anchor target is gone the element is not drawn, but its entity still exists: despawn it.
- `Floating2D` despawns the entity it is on. Never put it on a game object.
- `Visibility` is ignored here; remove the component or despawn to hide.
- No layer or z field: do not rely on which overlapping element is on top.
- Drawn over the scene and under the screen UI, in wgpu, SDL and web. Nothing headless.

Full signatures: [components](../../reference/rust/world-ui/components.md). Also:
[index.md](index.md), [sprites](../render/sprites.md).
