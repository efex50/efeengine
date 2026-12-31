//! A label and the sprite it is anchored to, compared within one frame of a headless engine.

use efeengine_core::glam::Affine2;
use efeengine_core::render::RenderFrame;

use super::*;
use crate::draw::to_screen;
use crate::extract::{CamView, Snapshot};

const VIEWPORT: Vec2 = Vec2::new(640.0, 480.0);
const STEP: f32 = 40.0;

fn sprite() -> Sprite {
    Sprite::new(TextureHandle { id: 1 }).with_size(Vec2::splat(16.0))
}

/// Screen distance between each label's anchor and its own sprite, both as last extracted.
fn gaps(engine: &Engine, shared: &Rc<RefCell<Snapshot>>, pairs: &[(Entity, Entity)]) -> Vec<f32> {
    let frame = engine.resources().get::<RenderFrame>().expect("render frame");
    let drawn = frame.d2.camera.as_ref().expect("camera");
    let drawn = CamView { position: drawn.position, rotation: drawn.rotation, zoom: drawn.zoom };
    let snap = shared.borrow();
    let cam = snap.cameras[0].1;
    pairs
        .iter()
        .map(|&(label, target)| {
            let text = engine.world().get::<&Text2D>(label).unwrap().text.clone();
            let root = snap
                .roots
                .iter()
                .find(|r| matches!(&r.item, extract::Item::Text { text: t, .. } if *t == text))
                .unwrap_or_else(|| panic!("no label {text}"));
            let sprite = frame.d2.sprites.iter().find(|s| s.entity == target).expect("sprite");
            let at = Vec2::new(sprite.world[3][0], sprite.world[3][1]);
            to_screen(cam, root.world, VIEWPORT).distance(to_screen(drawn, at, VIEWPORT))
        })
        .collect()
}

#[test]
fn labels_are_over_their_sprites_in_the_same_frame() {
    let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("world-ui frame test") }).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());

    let world = engine.world_mut();
    let camera = world.spawn((Transform::default(), Camera::orthographic_2d()));
    let mover = world.spawn((Transform::default(), sprite()));
    let child = world.spawn((Transform::from_position(Vec2::new(0.0, 30.0)), Parent::new(mover), sprite()));
    // Presented away from its `Transform` after propagation, as the network smoothing does.
    let smoothed = world.spawn((Transform::from_position(Vec2::new(0.0, -60.0)), sprite()));
    let label = |world: &mut World, target: Entity, name: &str| {
        world.spawn((Anchor2D::entity(target), Text2D { text: name.into(), ..Default::default() }))
    };
    let pairs =
        [(label(world, mover, "mover"), mover), (label(world, child, "child"), child), (label(world, smoothed, "smoothed"), smoothed)];

    engine.add_system(Stage::Update, move |cx| {
        for (e, by) in [(mover, STEP), (smoothed, -STEP), (camera, STEP / 4.0)] {
            cx.world.get::<&mut Transform>(e).unwrap().position.x += by;
        }
    });
    engine
        .add_system(Stage::PostUpdate, move |cx| {
            let by = Affine2::from_translation(Vec2::new(0.0, 25.0));
            // Not there yet on the first frame: propagation inserts it through commands.
            if let Ok(mut g) = cx.world.get::<&mut GlobalTransform>(smoothed) {
                g.pre_transform(by);
            }
        })
        .order(order::TRANSFORM + 1);

    engine.run_frames(1, 1.0 / 60.0);
    for frame in 1..6 {
        engine.run_frames(1, 1.0 / 60.0);
        let gaps = gaps(&engine, &shared, &pairs);
        assert!(gaps.iter().all(|g| *g < 0.01), "frame {frame}: mover, child, smoothed are off by {gaps:?} px");
    }
}

#[test]
fn order_decides_what_is_on_top_when_entity_ids_are_reused() {
    let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("world-ui order test") }).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let text = |t: &str| (Anchor2D::point(Vec2::ZERO), Text2D { text: t.into(), ..Default::default() });

    let world = engine.world_mut();
    let old: Vec<Entity> = (0..4).map(|_| world.spawn(text("old"))).collect();
    for e in old {
        world.despawn(e).unwrap();
    }
    for i in [3, 1, 2, -1] {
        let (anchor, t) = text(&i.to_string());
        world.spawn((anchor, t, Order2D(i)));
    }
    world.spawn(text("none"));

    engine.run_frames(1, 1.0 / 60.0);
    let snap = shared.borrow();
    let drawn: Vec<&str> = snap
        .roots
        .iter()
        .map(|r| match &r.item {
            extract::Item::Text { text, .. } => text.as_str(),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(drawn, ["-1", "none", "1", "2", "3"]);
}
