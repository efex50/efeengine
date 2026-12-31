# World-space UI

`efeengine-world-ui` draws text, rectangles, bars, images and stacked containers at world positions
through the active 2D or 3D camera of each window. Display only: no input. Sizes are logical pixels,
so 2D zoom or 3D distance does not scale them unless you opt into `Depth3D`.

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

A drawn element is an entity with either `Anchor2D` (projected through the window's 2D camera) or
`Anchor3D` (projected through the window's 3D camera), plus one content component.

| Component | Fields |
|---|---|
| `Anchor2D` | `entity(e)` or `point(p)`, `.with_offset(px)`; offset +y is down |
| `Anchor3D` | `entity(e)` or `point(p)`, `.with_world_offset(v)`, `.with_offset(px)` |
| `Depth3D` | opt-in for `Anchor3D`: `hide()`, `fade(alpha, speed)`, `scaled(ref_dist, min, max)` |
| `DistanceScale` | `new(reference_distance, min_scale, max_scale)` |
| `Text2D` | `text`, `size`, `color`, `bold`; one line |
| `Rect2D` | `size`, `color`, `radius`, `border`, `border_color` |
| `Bar2D` | `new(size, fraction, fill, back)` (`fill` and `back` accept `impl Into<Fill>`: a `Color` or `Fill::Nine`); set `fraction` later; `speed`, `vertical`, `ghost_color` (always a `Color`) |
| `Sprite2D` | `texture`, `size`, `tint` |
| `Container2D` | `children`, `vertical`, `gap`, `padding`, `background: Option<Fill>` |
| `Floating2D` | `new(rise_px_per_s, life_s)` |

The element is centred on anchor plus offset. `Color` here is `[f32; 4]` (not the UI's `Color`).
`Fill` is either `Fill::Color(Color)` (with `From<Color>`) or
`Fill::Nine { texture, slice: NineSlice, tint }`: insets in `slice` are image pixels, `slice.scale`
turns them into logical pixels, then the window scale factor and any 3D distance scale apply. A
bar's 9-slice fill is laid out for the full bar and cut by its shown fraction (from the right
horizontally, from the top vertically) so borders do not squeeze; missing textures draw the same
white-tinted quad as `Sprite2D`. `NineSlice` and `NineEdges` are re-exported from
`efeengine_world_ui`.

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

## 3D anchors, occlusion and distance scaling

`Anchor3D` projects a `GlobalTransform3D` entity (or fixed `Vec3`) through each window's active 3D
camera every frame, in `Stage::RenderExtract` after transform propagation, so labels do not lag a
frame behind moving targets. Elements on or behind the camera (or closer than its near plane) are
hidden. Every content component (`Text2D`, `Rect2D`, `Bar2D`, `Sprite2D`, `Container2D`) and
`Floating2D` work with `Anchor3D`, and a 2D camera is not required.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_world_ui::{Anchor3D, Depth3D, DistanceScale, Floating2D, Text2D, WorldUiPlugin};

fn spawn_3d_tags(engine: &mut Engine, enemy: Entity) {
    engine.add_plugin(WorldUiPlugin).expect("world ui");
    let world = engine.world_mut();
    // Follow the enemy, 2 units above its origin, shrinking with distance (0.5x to 1.25x).
    world.spawn((
        Anchor3D::entity(enemy).with_world_offset(vec3(0.0, 2.0, 0.0)),
        Text2D { text: "Guard".into(), size: 16.0, ..Default::default() },
        Depth3D::fade(0.25, 6.0).with_distance_scale(DistanceScale::new(10.0, 0.5, 1.25)),
    ));
    // A floating "+1" at a 3D world point; rises, fades and despawns itself.
    world.spawn((
        Anchor3D::point(vec3(1.0, 0.7, 2.0)),
        Text2D { text: "+1".into(), size: 24.0, color: [1.0, 0.86, 0.25, 1.0], bold: true },
        Floating2D::new(55.0, 0.8),
    ));
}

fn main() {}
```

Occlusion is opt-in and pluggable through `OcclusionQuery3D` (so `efeengine-world-ui` stays free of
3D renderer and physics dependencies, and works the same on native wgpu, SDL, WebGL2 and headless
tests). Only elements with `Depth3D::occlude` set are queried, per window.

```rust,no_run
use efeengine_core::prelude::*;
use efeengine_physics3d::{Physics3D, QueryFilter3D};
use efeengine_world_ui::OcclusionQuery3D;

fn install_occlusion(engine: &mut Engine) {
    engine.insert_resource(OcclusionQuery3D::new(|_world, resources, check| {
        let Some(physics) = resources.get::<Physics3D>() else { return false };
        let mut filter = QueryFilter3D::new();
        if let Some(target) = check.target_entity {
            filter = filter.exclude(target);
        }
        let max_dist = (check.distance - 0.05).max(0.0);
        physics.cast_ray(check.eye, check.direction, max_dist, true, &filter).is_some()
    }));
}

fn main() {}
```

## Traps

- `Anchor2D` needs an active 2D camera for that window; `Anchor3D` needs an active 3D camera. A window can have both (e.g. a 2D touch stick and 3D popups).
- Do not put both `Anchor2D` and `Anchor3D` on the same entity; `Anchor2D` wins.
- Add `Order2D(n)` to elements that overlap on purpose: higher is on top, without it an element counts as 0. Spawn order does not decide.
- Container children must not have an `Anchor2D` or `Anchor3D`. Despawning the container does not despawn them.
- One content component per entity (if several: text, rect, bar, sprite, container, first wins).
- When the anchor target is gone the element is not drawn, but its entity still exists: despawn it.
- `Floating2D` despawns the entity it is on. Never put it on a game object.
- `Visibility` is ignored here; remove the component, despawn, or use `Depth3D` + `OcclusionQuery3D` to hide.
- Drawn over the scene and under the screen UI, in wgpu, SDL and web. Nothing headless.
- Without `Depth3D` (or without `OcclusionQuery3D`), no occlusion ray is cast.

This crate does not require `efeengine-ui`; for custom screen UI too, see [own-ui.md](own-ui.md).

Full signatures: [components](../../reference/rust/world-ui/components.md). Also:
[index.md](index.md), [sprites](../render/sprites.md).
