//! End-to-end headless engine tests for 2D and 3D world-space UI: same-frame tracking, draw order,
//! multi-window cameras, resize and DPI scale, occlusion hiding/fading, and distance scaling.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use efeengine_core::glam::{Affine2, Quat};
use efeengine_core::render::{Draw2DOverlay, DrawList, Image, Overlay2D, OverlayTextures, RenderFrame};
use efeengine_core::window::WindowDesc;

use super::*;
use crate::draw::WorldUiOverlay;
use crate::extract::{RootAnchorSnapshot, Snapshot};
use crate::project::{CamView, CamView3D, project_3d, to_screen};

const VIEWPORT: Vec2 = Vec2::new(640.0, 480.0);
const STEP: f32 = 40.0;

struct NoopTextures;

impl OverlayTextures for NoopTextures {
    fn upload(&mut self, _handle: TextureHandle, _image: &Image) {}
    fn update(&mut self, _handle: TextureHandle, _x: u32, _y: u32, _image: &Image) {}
}

fn render_overlay(overlay: &mut WorldUiOverlay, window: u32, size: (u32, u32), scale_factor: f32) -> DrawList {
    let mut draw = DrawList::new();
    let mut textures = NoopTextures;
    let mut cx = Overlay2D { window, size, scale_factor, integer_vertices: false, draw: &mut draw, textures: &mut textures };
    Draw2DOverlay::render(overlay, &mut cx);
    draw
}

fn sprite() -> Sprite {
    Sprite::new(TextureHandle { id: 1 }).with_size(Vec2::splat(16.0))
}

fn mesh() -> MeshHandle {
    MeshHandle { id: 1 }
}

/// Screen bounds `(min, max)` of all vertices in a `DrawList`.
fn vertex_bounds(list: &DrawList) -> Option<(Vec2, Vec2)> {
    let mut iter = list.vertices().iter().map(|v| Vec2::from_array(v.pos));
    let first = iter.next()?;
    let (mut min, mut max) = (first, first);
    for p in iter {
        min = min.min(p);
        max = max.max(p);
    }
    Some((min, max))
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
            let RootAnchorSnapshot::Flat { world } = root.anchor else { panic!("expected 2D root") };
            let sprite = frame.d2.sprites.iter().find(|s| s.entity == target).expect("sprite");
            let at = Vec2::new(sprite.world[3][0], sprite.world[3][1]);
            to_screen(cam, world, VIEWPORT).distance(to_screen(drawn, at, VIEWPORT))
        })
        .collect()
}

/// Screen distance between each 3D label's anchor and its mesh, both as last extracted.
fn gaps_3d(engine: &Engine, shared: &Rc<RefCell<Snapshot>>, pairs: &[(Entity, Entity)]) -> Vec<f32> {
    let frame = engine.resources().get::<RenderFrame>().expect("render frame");
    let drawn = CamView3D::from_camera_view(frame.d3.camera.as_ref().expect("3D camera"));
    let snap = shared.borrow();
    let cam = snap.cameras_3d[0].1;
    pairs
        .iter()
        .map(|&(label, target)| {
            let text = engine.world().get::<&Text2D>(label).unwrap().text.clone();
            let root = snap
                .roots
                .iter()
                .find(|r| matches!(&r.item, extract::Item::Text { text: t, .. } if *t == text))
                .unwrap_or_else(|| panic!("no label {text}"));
            let RootAnchorSnapshot::Spatial { world, .. } = root.anchor else { panic!("expected 3D root") };
            let m = frame.d3.meshes.iter().find(|m| m.entity == target).expect("mesh");
            let at = Vec3::new(m.world[3][0], m.world[3][1], m.world[3][2]);
            let a = project_3d(&cam, world, VIEWPORT).expect("label in front").screen;
            let b = project_3d(&drawn, at, VIEWPORT).expect("mesh in front").screen;
            a.distance(b)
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

#[test]
fn labels_3d_track_moving_and_parented_entities_in_the_same_frame() {
    let mut engine = Engine::with_config(EngineConfig { headless: true, ..EngineConfig::new("world-ui 3d frame test") }).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());

    let world = engine.world_mut();
    let camera = world.spawn((Transform3D::from_position(Vec3::new(0.0, 2.0, 10.0)), Camera::perspective_3d()));
    let mover = world.spawn((Transform3D::from_position(Vec3::new(-3.0, 0.0, 0.0)), mesh()));
    let child = world.spawn((Transform3D::from_position(Vec3::new(0.0, 1.5, 0.0)), Parent::new(mover), mesh()));
    let label = |world: &mut World, target: Entity, name: &str| {
        world.spawn((Anchor3D::entity(target), Text2D { text: name.into(), ..Default::default() }))
    };
    let pairs = [(label(world, mover, "mover"), mover), (label(world, child, "child"), child)];

    engine.add_system(Stage::Update, move |cx| {
        cx.world.get::<&mut Transform3D>(mover).unwrap().position[0] += 0.6;
        cx.world.get::<&mut Transform3D>(camera).unwrap().position[0] += 0.15;
    });

    for frame in 0..6 {
        engine.run_frames(1, 1.0 / 60.0);
        let gaps = gaps_3d(&engine, &shared, &pairs);
        assert!(gaps.iter().all(|g| *g < 0.01), "frame {frame}: 3D labels off by {gaps:?} px");
    }
}

#[test]
fn two_windows_project_resize_and_dpi_scale_independently() {
    let cfg = EngineConfig { headless: true, size: (800, 600), ..EngineConfig::new("world-ui two windows") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let side = engine.create_window(WindowDesc::new("Side").size(400, 400)).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let world = engine.world_mut();
    // Window 0 looks straight down -Z from (0, 0, 10) at the origin.
    world.spawn((
        Transform3D::from_position(Vec3::new(0.0, 0.0, 10.0)),
        Camera { fov_y: std::f32::consts::FRAC_PI_2, ..Camera::perspective_3d() },
    ));
    // Window 1 looks along +X from (-10, 0, 0) at the origin.
    let mut side_cam_t = Transform3D::from_position(Vec3::new(-10.0, 0.0, 0.0));
    side_cam_t.set_rotation(Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2));
    world.spawn((side_cam_t, Camera { fov_y: std::f32::consts::FRAC_PI_2, ..Camera::perspective_3d() }.target(side)));

    // Element sits at (0, 0, -4): centre in window 0, shifted left (+4 from eye along +Z? wait: looking +X, -Z is left -> smaller x).
    world.spawn((Anchor3D::point(Vec3::new(0.0, 0.0, -4.0)), Rect2D { size: Vec2::new(20.0, 10.0), ..Default::default() }));

    engine.run_frames(1, 1.0 / 60.0);
    // Wait one more frame so the secondary window's Created event settles.
    engine.run_frames(1, 1.0 / 60.0);

    let main_list = render_overlay(&mut overlay, 0, (800, 600), 1.0);
    let (mn, mx) = vertex_bounds(&main_list).expect("drawn on window 0");
    let main_centre = (mn + mx) * 0.5;
    assert!((main_centre - Vec2::new(400.0, 300.0)).length() < 1.5, "main centre {main_centre:?}");
    let main_size = mx - mn;
    assert!((main_size.x - 20.0).abs() < 3.0 && (main_size.y - 10.0).abs() < 3.0, "main size {main_size:?}");

    // Window 1 at 2x DPI (800x800 physical = 400x400 logical): constant logical size => 40x20 physical px.
    let side_list = render_overlay(&mut overlay, side.0, (800, 800), 2.0);
    let (smn, smx) = vertex_bounds(&side_list).expect("drawn on window 1");
    let side_centre = (smn + smx) * 0.5;
    // In window 1 looking along +X, -Z is to the LEFT of centre (x = 400 - 0.4 * 400 = 240 physical px).
    assert!(side_centre.x < 400.0, "side camera should see -Z on the left, got {side_centre:?}");
    assert!((side_centre.x - 240.0).abs() < 2.0 && (side_centre.y - 400.0).abs() < 2.0, "side centre {side_centre:?}");
    let side_size = smx - smn;
    assert!((side_size.x - 40.0).abs() < 3.0 && (side_size.y - 20.0).abs() < 3.0, "side size at 2x DPI {side_size:?}");

    // Resizing window 0 to (1000, 500) keeps the origin centred at (500, 250).
    let resized = render_overlay(&mut overlay, 0, (1000, 500), 1.0);
    let (rmn, rmx) = vertex_bounds(&resized).expect("drawn after resize");
    let resized_centre = (rmn + rmx) * 0.5;
    assert!((resized_centre - Vec2::new(500.0, 250.0)).length() < 1.5, "resized centre {resized_centre:?}");
}

#[test]
fn behind_camera_is_hidden_and_all_components_work_without_2d_camera() {
    let cfg = EngineConfig { headless: true, size: (640, 480), ..EngineConfig::new("world-ui 3d components") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let world = engine.world_mut();
    world.spawn((Transform3D::from_position(Vec3::new(0.0, 0.0, 10.0)), Camera::perspective_3d()));
    // Behind the camera: must draw nothing.
    world.spawn((Anchor3D::point(Vec3::new(0.0, 0.0, 15.0)), Rect2D { size: Vec2::splat(20.0), ..Default::default() }));

    engine.run_frames(1, 1.0 / 60.0);
    assert!(render_overlay(&mut overlay, 0, (640, 480), 1.0).is_empty(), "behind-camera element must be hidden");

    // All existing world-ui components work with Anchor3D and no 2D camera.
    let world = engine.world_mut();
    let child_txt = world.spawn((Text2D { text: "HP".into(), size: 12.0, ..Default::default() },));
    let child_bar = world.spawn((Bar2D::new(Vec2::new(40.0, 6.0), 0.5, [0.2, 0.9, 0.2, 1.0], [0.1, 0.1, 0.1, 1.0]),));
    let child_icon = world.spawn((Sprite2D { texture: TextureHandle { id: 1 }, size: Vec2::splat(10.0), tint: [1.0; 4] },));
    let child_rect = world.spawn((Rect2D { size: Vec2::new(8.0, 8.0), radius: 4.0, ..Default::default() },));
    world.spawn((
        Anchor3D::point(Vec3::ZERO),
        Container2D {
            children: vec![child_icon, child_txt, child_bar, child_rect],
            gap: 4.0,
            padding: 2.0,
            background: Some([0.0, 0.0, 0.0, 0.5]),
            ..Default::default()
        },
        Order2D(5),
    ));
    let floater = world.spawn((
        Anchor3D::point(Vec3::new(1.0, 0.0, 0.0)),
        Text2D { text: "+1".into(), size: 16.0, ..Default::default() },
        Floating2D::new(50.0, 0.5),
        Order2D(1),
    ));

    engine.run_frames(1, 0.1);
    engine.run_frames(1, 0.1);
    assert!(!render_overlay(&mut overlay, 0, (640, 480), 1.0).is_empty(), "container and floater should draw");
    let offset_y = engine.world().get::<&Anchor3D>(floater).unwrap().offset.y;
    assert!(offset_y < -4.0, "Floating2D should lift Anchor3D offset.y, got {offset_y}");
    {
        let snap = shared.borrow();
        let orders: Vec<i32> = snap.roots.iter().map(|r| engine.world().get::<&Order2D>(r.entity).map_or(0, |o| o.0)).collect();
        assert_eq!(orders, [0, 1, 5]);
    }
    // After exceeding life (0.5 s), Floating2D despawns the 3D root.
    engine.run_frames(5, 0.1);
    assert!(engine.world().get::<&Text2D>(floater).is_err(), "expired Floating2D must despawn its Anchor3D entity");
}

#[test]
fn occlusion_is_opt_in_and_fades_or_hides_per_window() {
    let cfg = EngineConfig { headless: true, size: (640, 480), ..EngineConfig::new("world-ui occlusion") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let side = engine.create_window(WindowDesc::new("Side").size(640, 480)).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let calls = Arc::new(AtomicUsize::new(0));
    let side_blocked = Arc::new(AtomicBool::new(true));
    let saw_entity = Arc::new(AtomicBool::new(false));
    let saw_point = Arc::new(AtomicBool::new(false));
    let calls_q = calls.clone();
    let blocked_q = side_blocked.clone();
    let saw_entity_q = saw_entity.clone();
    let saw_point_q = saw_point.clone();
    engine.insert_resource(OcclusionQuery3D::new(move |_world, _res, check| {
        calls_q.fetch_add(1, Ordering::Relaxed);
        if check.target_entity.is_some() {
            saw_entity_q.store(true, Ordering::Relaxed);
        } else {
            saw_point_q.store(true, Ordering::Relaxed);
        }
        assert!((check.direction.length() - 1.0).abs() < 1e-4, "direction must be unit: {:?}", check.direction);
        assert!((check.distance - 10.0).abs() < 1e-3, "distance expected 10, got {}", check.distance);
        // Window 0 has clear sight; window 1 depends on `side_blocked`.
        check.window == side.0 && blocked_q.load(Ordering::Relaxed)
    }));

    let world = engine.world_mut();
    world.spawn((Transform3D::from_position(Vec3::new(0.0, 0.0, 10.0)), Camera::perspective_3d()));
    world.spawn((Transform3D::from_position(Vec3::new(0.0, 0.0, -10.0)), Camera::perspective_3d().target(side)));
    // Wait: make window 1 look toward origin (+Z): rotate 180 deg around Y.
    let target = world.spawn((Transform3D::default(), mesh()));
    let no_depth = world.spawn((Anchor3D::entity(target), Text2D { text: "plain".into(), ..Default::default() }));

    engine.run_frames(1, 0.1);
    assert_eq!(calls.load(Ordering::Relaxed), 0, "entities without Depth3D must not trigger occlusion queries");
    assert!(shared.borrow().roots.iter().find(|r| r.entity == no_depth).unwrap().visibility.is_empty());

    // Add a hidden element and a fading element; orient side camera toward the origin.
    for (_, t, c) in &mut engine.world_mut().query::<(Entity, &mut Transform3D, &Camera)>() {
        if c.target == side.0 {
            t.set_rotation(Quat::from_rotation_y(std::f32::consts::PI));
        }
    }
    let hider =
        engine.world_mut().spawn((Anchor3D::entity(target), Rect2D { size: Vec2::splat(20.0), ..Default::default() }, Depth3D::hide()));
    let fader = engine.world_mut().spawn((
        Anchor3D::point(Vec3::ZERO),
        Rect2D { size: Vec2::splat(20.0), ..Default::default() },
        Depth3D::fade(0.2, 2.0),
    ));

    // Frame 1: `side_blocked` starts true, so both start at their blocked visibility on window 1.
    engine.run_frames(1, 0.1);
    assert!(saw_entity.load(Ordering::Relaxed) && saw_point.load(Ordering::Relaxed), "expected both entity and point occlusion checks");
    {
        let snap = shared.borrow();
        let h = snap.roots.iter().find(|r| r.entity == hider).unwrap();
        assert_eq!(h.visibility_for(0), 1.0);
        assert_eq!(h.visibility_for(side.0), 0.0);
        let f = snap.roots.iter().find(|r| r.entity == fader).unwrap();
        assert!((f.visibility_for(side.0) - 0.2).abs() < 1e-4);
    }

    // Clear the wall on window 1: hider snaps to 1.0; fader ramps up by 2.0 * 0.1 = 0.2 per frame.
    side_blocked.store(false, Ordering::Relaxed);
    engine.run_frames(1, 0.1);
    {
        let snap = shared.borrow();
        let h = snap.roots.iter().find(|r| r.entity == hider).unwrap();
        assert_eq!(h.visibility_for(side.0), 1.0);
        let f = snap.roots.iter().find(|r| r.entity == fader).unwrap();
        assert!((f.visibility_for(side.0) - 0.4).abs() < 1e-4, "got {}", f.visibility_for(side.0));
    }

    // Block again: hider hides instantly (omitted from draw list when only it is drawn), fader steps down to 0.2.
    side_blocked.store(true, Ordering::Relaxed);
    engine.world_mut().despawn(no_depth).unwrap();
    engine.world_mut().despawn(fader).unwrap();
    engine.run_frames(1, 0.1);
    assert!(render_overlay(&mut overlay, side.0, (640, 480), 1.0).is_empty(), "occluded hide element must draw nothing");
    assert!(!render_overlay(&mut overlay, 0, (640, 480), 1.0).is_empty(), "clear window must still draw");
}

#[test]
fn distance_scale_shrinks_and_clamps_drawn_size() {
    let cfg = EngineConfig { headless: true, size: (640, 480), ..EngineConfig::new("world-ui distance scale") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let world = engine.world_mut();
    let cam = world.spawn((Transform3D::from_position(Vec3::new(0.0, 0.0, 10.0)), Camera::perspective_3d()));
    world.spawn((
        Anchor3D::point(Vec3::ZERO),
        Rect2D { size: Vec2::new(40.0, 20.0), ..Default::default() },
        Depth3D::scaled(10.0, 0.5, 2.0),
    ));

    let measure_width = |engine: &mut Engine, overlay: &mut WorldUiOverlay, z: f32| {
        engine.world_mut().get::<&mut Transform3D>(cam).unwrap().position[2] = z;
        engine.run_frames(1, 1.0 / 60.0);
        let list = render_overlay(overlay, 0, (640, 480), 1.0);
        let (mn, mx) = vertex_bounds(&list).expect("drawn");
        mx.x - mn.x
    };

    let w_near = measure_width(&mut engine, &mut overlay, 2.0); // scale clamped to 2.0 -> ~80 px
    let w_ref = measure_width(&mut engine, &mut overlay, 10.0); // scale 1.0 -> ~40 px
    let w_mid = measure_width(&mut engine, &mut overlay, 20.0); // scale 0.5 -> ~20 px
    let w_far = measure_width(&mut engine, &mut overlay, 100.0); // scale clamped to 0.5 -> ~20 px

    assert!((w_near - 80.0).abs() < 3.0, "near width {w_near}");
    assert!((w_ref - 40.0).abs() < 3.0, "ref width {w_ref}");
    assert!((w_mid - 20.0).abs() < 3.0, "mid width {w_mid}");
    assert!((w_far - 20.0).abs() < 3.0, "far width {w_far}");
}
