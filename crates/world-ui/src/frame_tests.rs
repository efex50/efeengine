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
            background: Some([0.0, 0.0, 0.0, 0.5].into()),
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

fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> Image {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        px.extend_from_slice(&rgba);
    }
    Image::new(w, h, px).expect("valid image")
}

fn nine_slice_quads(list: &DrawList, tex: TextureHandle) -> Vec<([f32; 4], [f32; 4])> {
    let mut out = Vec::new();
    let verts = list.vertices();
    let idx = list.indices();
    for cmd in list.commands() {
        if cmd.state.texture != tex.id {
            continue;
        }
        let cv = &verts[cmd.verts.start as usize..cmd.verts.end as usize];
        let ci = &idx[cmd.indices.start as usize..cmd.indices.end as usize];
        for q in ci.as_chunks::<6>().0 {
            let v0 = cv[q[0] as usize];
            let v2 = cv[q[2] as usize];
            out.push(([v0.pos[0], v0.pos[1], v2.pos[0] - v0.pos[0], v2.pos[1] - v0.pos[1]], [v0.uv[0], v0.uv[1], v2.uv[0], v2.uv[1]]));
        }
    }
    out
}

#[test]
fn nine_slice_resolves_missing_loaded_replaced_and_removed_textures() {
    let cfg = EngineConfig { headless: true, size: (640, 480), ..EngineConfig::new("world-ui nine resolve") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let missing_handle = TextureHandle { id: 999 };
    let slice = NineSlice { insets: [2.0, 2.0, 2.0, 2.0], scale: 1.0, edges: NineEdges::Stretch, center: true };
    let panel_child = engine.world_mut().spawn((Rect2D { size: Vec2::new(40.0, 20.0), ..Default::default() },));
    let panel = engine.world_mut().spawn((
        Anchor2D::point(Vec2::ZERO),
        Container2D {
            children: vec![panel_child],
            padding: 0.0,
            background: Some(Fill::Nine { texture: missing_handle, slice, tint: [1.0; 4] }),
            ..Default::default()
        },
    ));
    engine.world_mut().spawn((Transform::default(), Camera::orthographic_2d()));

    // Missing texture: 1 full-UV quad (same as Sprite2D with a missing texture).
    engine.run_frames(1, 1.0 / 60.0);
    let list = render_overlay(&mut overlay, 0, (640, 480), 1.0);
    let quads = nine_slice_quads(&list, missing_handle);
    assert_eq!(quads.len(), 1);
    assert_eq!(quads[0].1, [0.0, 0.0, 1.0, 1.0]);

    // Add a 10x10 texture: 9 quads with UV split at 2/10 = 0.2 and 8/10 = 0.8.
    let h = engine.resources_mut().get_mut::<Textures>().expect("Textures").add(solid_image(10, 10, [255; 4]));
    engine.world_mut().get::<&mut Container2D>(panel).unwrap().background = Some(Fill::Nine { texture: h, slice, tint: [1.0; 4] });
    engine.run_frames(1, 1.0 / 60.0);
    let list = render_overlay(&mut overlay, 0, (640, 480), 1.0);
    let quads = nine_slice_quads(&list, h);
    assert_eq!(quads.len(), 9);
    assert!((quads[0].1[2] - 0.2).abs() < 1e-4, "expected u1=0.2, got {:?}", quads[0].1);

    // Replace with a 20x20 texture: UV split immediately updates to 2/20 = 0.1.
    engine.resources_mut().get_mut::<Textures>().expect("Textures").replace(h, solid_image(20, 20, [255; 4])).unwrap();
    engine.run_frames(1, 1.0 / 60.0);
    let list = render_overlay(&mut overlay, 0, (640, 480), 1.0);
    let quads = nine_slice_quads(&list, h);
    assert_eq!(quads.len(), 9);
    assert!((quads[0].1[2] - 0.1).abs() < 1e-4, "expected u1=0.1, got {:?}", quads[0].1);

    // Remove the texture: falls back to 1 full-UV quad.
    assert!(engine.resources_mut().get_mut::<Textures>().expect("Textures").remove(h));
    engine.run_frames(1, 1.0 / 60.0);
    let list = render_overlay(&mut overlay, 0, (640, 480), 1.0);
    let quads = nine_slice_quads(&list, h);
    assert_eq!(quads.len(), 1);
    assert_eq!(quads[0].1, [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn anchor3d_distance_scale_applies_to_nine_slice_corners() {
    let cfg = EngineConfig { headless: true, size: (640, 480), ..EngineConfig::new("world-ui 3d nine") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let tex = engine.resources_mut().get_mut::<Textures>().expect("Textures").add(solid_image(10, 10, [255; 4]));
    let slice = NineSlice { insets: [2.0; 4], scale: 2.0, edges: NineEdges::Stretch, center: true };
    let world = engine.world_mut();
    world.spawn((Transform3D::from_position(Vec3::new(0.0, 0.0, 20.0)), Camera::perspective_3d()));
    world.spawn((
        Anchor3D::point(Vec3::ZERO),
        Bar2D::new(Vec2::new(40.0, 20.0), 1.0, Fill::Nine { texture: tex, slice, tint: [1.0; 4] }, [0.0, 0.0, 0.0, 0.0]),
        // At distance 20 with reference 10: ui_scale = 0.5.
        Depth3D::scaled(10.0, 0.25, 2.0),
    ));

    engine.run_frames(1, 1.0 / 60.0);
    // DPI 1.5 * ui_scale 0.5 * slice.scale 2.0 * inset 2.0 = 3.0 physical px corners; bar = 30 x 15 px.
    let list = render_overlay(&mut overlay, 0, (640, 480), 1.5);
    let quads = nine_slice_quads(&list, tex);
    assert_eq!(quads.len(), 9);
    assert!((quads[0].0[2] - 3.0).abs() < 1e-3 && (quads[0].0[3] - 3.0).abs() < 1e-3, "corner {:?}", quads[0].0);
    assert!((quads[4].0[2] - 24.0).abs() < 1e-3 && (quads[4].0[3] - 9.0).abs() < 1e-3, "middle {:?}", quads[4].0);
}

#[test]
#[ignore = "needs a GPU"]
fn nine_slice_panel_and_bars_render_pixels_in_wgpu() {
    use efeengine_core::render::{ClearRenderer, Frame2D, GpuTextures, OffscreenGpu, WgpuDraw2D, write_png};

    let size = (320, 200);
    let mut off = OffscreenGpu::new(size).expect("a GPU adapter");
    let cfg = EngineConfig { headless: true, size, ..EngineConfig::new("world-ui wgpu nine") };
    let mut engine = Engine::with_config(cfg).unwrap();
    let shared = Rc::new(RefCell::new(Snapshot::default()));
    install(&mut engine, shared.clone());
    let mut overlay = WorldUiOverlay::new(shared.clone());

    let panel_img = make_9slice_panel_image();
    let back_img = make_bar_back_image();
    let h_fill_img = make_bar_fill_image(16, 12, false);
    let v_fill_img = make_bar_fill_image(12, 16, true);
    let (panel_tex, back_tex, h_fill_tex, v_fill_tex) = {
        let store = engine.resources_mut().get_mut::<Textures>().expect("Textures");
        (store.add(panel_img), store.add(back_img), store.add(h_fill_img), store.add(v_fill_img))
    };
    let changes = engine.resources_mut().get_mut::<Textures>().expect("Textures").drain_changes();

    let world = engine.world_mut();
    world.spawn((Transform::default(), Camera::orthographic_2d()));
    let title = world.spawn((Text2D { text: "9-slice panel".into(), size: 16.0, color: [0.95, 0.96, 1.0, 1.0], bold: true },));
    let mut h_bar = Bar2D::new(
        Vec2::new(160.0, 20.0),
        0.5,
        Fill::Nine {
            texture: h_fill_tex,
            slice: NineSlice { insets: [4.0, 2.0, 4.0, 2.0], scale: 1.0, ..Default::default() },
            tint: [1.0; 4],
        },
        Fill::Nine { texture: back_tex, slice: NineSlice { insets: [3.0; 4], scale: 1.0, ..Default::default() }, tint: [1.0; 4] },
    );
    h_bar.ghost = 0.75;
    h_bar.ghost_color = [1.0, 0.9, 0.75, 0.9];
    let h_bar_e = world.spawn((h_bar,));
    world.spawn((
        Anchor2D::point(Vec2::new(-32.0, 0.0)),
        Container2D {
            children: vec![title, h_bar_e],
            vertical: true,
            gap: 10.0,
            padding: 12.0,
            background: Some(Fill::Nine {
                texture: panel_tex,
                slice: NineSlice { insets: [3.0; 4], scale: 2.0, ..Default::default() },
                tint: [1.0; 4],
            }),
        },
    ));
    let mut v_bar = Bar2D::new(
        Vec2::new(24.0, 120.0),
        0.55,
        Fill::Nine {
            texture: v_fill_tex,
            slice: NineSlice { insets: [2.0, 4.0, 2.0, 4.0], scale: 1.0, ..Default::default() },
            tint: [1.0; 4],
        },
        Fill::Nine { texture: back_tex, slice: NineSlice { insets: [3.0; 4], scale: 1.0, ..Default::default() }, tint: [1.0; 4] },
    );
    v_bar.vertical = true;
    v_bar.ghost = 0.8;
    v_bar.ghost_color = [1.0, 0.5, 0.2, 0.9];
    world.spawn((Anchor2D::point(Vec2::new(112.0, 0.0)), v_bar));

    engine.run_frames(1, 0.0);

    #[derive(Default)]
    struct CollectTex(Vec<(TextureHandle, Image)>);
    impl OverlayTextures for CollectTex {
        fn upload(&mut self, handle: TextureHandle, image: &Image) {
            self.0.push((handle, image.clone()));
        }
        fn update(&mut self, _handle: TextureHandle, _x: u32, _y: u32, _image: &Image) {}
    }

    let mut list = DrawList::new();
    let mut pending = CollectTex::default();
    let mut cx = Overlay2D { window: 0, size, scale_factor: 1.0, integer_vertices: false, draw: &mut list, textures: &mut pending };
    Draw2DOverlay::render(&mut overlay, &mut cx);

    let mut cam_view = engine.resources().get::<RenderFrame>().expect("render frame").d2.camera.clone().expect("2d camera");
    cam_view.clear_color = [0.05, 0.06, 0.09, 1.0];
    let clear_frame = Frame2D { camera: Some(cam_view), ..Default::default() };
    let mut clear_renderer = ClearRenderer;
    off.render_2d(&mut clear_renderer, &clear_frame, &Default::default());

    let gpu = off.gpu();
    let mut gtex = GpuTextures::new(&gpu);
    gtex.sync(&gpu, &changes);
    for (h, img) in pending.0 {
        gtex.upload(&gpu, h.id, img.width(), img.height(), img.rgba8());
    }
    let mut wdraw = WgpuDraw2D::new(&gpu, &gtex);
    wdraw.render(&gpu, &gtex, off.view(), &list);
    let pixels = off.read_rgba8();

    if let Ok(path) = std::env::var("EFE_SAVE_WORLD9_PNG") {
        write_png(&path, size.0, size.1, &pixels).expect("write png");
    }

    let panel_quads = nine_slice_quads(&list, panel_tex);
    assert_eq!(panel_quads.len(), 9);
    let sample = |x: f32, y: f32| {
        let ix = (x as usize).min(size.0 as usize - 1);
        let iy = (y as usize).min(size.1 as usize - 1);
        let i = (iy * size.0 as usize + ix) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 10);
    // Panel corners: TL red, TR green, BL blue, BR yellow.
    assert!(near(sample(panel_quads[0].0[0] + 2.0, panel_quads[0].0[1] + 2.0), [220, 50, 50, 255]), "panel TL");
    assert!(near(sample(panel_quads[2].0[0] + 2.0, panel_quads[2].0[1] + 2.0), [50, 200, 70, 255]), "panel TR");
    assert!(near(sample(panel_quads[6].0[0] + 2.0, panel_quads[6].0[1] + 2.0), [60, 100, 230, 255]), "panel BL");
    assert!(near(sample(panel_quads[8].0[0] + 2.0, panel_quads[8].0[1] + 2.0), [240, 210, 50, 255]), "panel BR");
    // Horizontal bar at 0.5 (insets on all 4 sides -> 2 columns x 3 rows = 6 quads):
    // gold left cap, emerald fill, no magenta right cap.
    let h_quads = nine_slice_quads(&list, h_fill_tex);
    assert_eq!(h_quads.len(), 6);
    assert!(near(sample(h_quads[2].0[0] + 1.5, h_quads[2].0[1] + 8.0), [255, 200, 40, 255]), "h bar left cap");
    assert!(near(sample(h_quads[3].0[0] + 10.0, h_quads[3].0[1] + 8.0), [40, 195, 95, 255]), "h bar fill");
    // Ghost sits to the right of the fill (x + 10 past fill end).
    let h_fill_end = h_quads[3].0[0] + h_quads[3].0[2];
    let h_ghost_px = sample(h_fill_end + 10.0, h_quads[3].0[1] + 8.0);
    assert!(h_ghost_px[0] > 180 && h_ghost_px[1] > 150, "h bar ghost {h_ghost_px:?}");
    // Right/top magenta caps must be completely clipped out of both bars.
    let no_magenta = |x0: f32, y0: f32, w: f32, h: f32, label: &str| {
        for py in (y0 as usize)..((y0 + h) as usize).min(size.1 as usize) {
            for px in (x0 as usize)..((x0 + w) as usize).min(size.0 as usize) {
                let c = sample(px as f32, py as f32);
                assert!(!(c[0] > 200 && c[1] < 90 && c[2] > 180), "{label}: clipped cap leaked at ({px},{py}): {c:?}");
            }
        }
    };
    let h_back = nine_slice_quads(&list, back_tex);
    no_magenta(h_back[0].0[0], h_back[0].0[1], 160.0, 20.0, "h bar");
    // Vertical bar at 0.55 (insets on all 4 sides -> 3 columns x 2 rows = 6 quads):
    // cyan bottom cap, blue fill, orange ghost above.
    let v_quads = nine_slice_quads(&list, v_fill_tex);
    assert_eq!(v_quads.len(), 6);
    assert!(near(sample(v_quads[4].0[0] + 10.0, v_quads[4].0[1] + 2.0), [50, 220, 255, 255]), "v bar bottom cap");
    assert!(near(sample(v_quads[1].0[0] + 10.0, v_quads[1].0[1] + 20.0), [50, 130, 240, 255]), "v bar fill");
    let v_ghost_px = sample(v_quads[1].0[0] + 10.0, v_quads[1].0[1] - 10.0);
    assert!(v_ghost_px[0] > 200 && v_ghost_px[1] < 180 && v_ghost_px[2] < 100, "v bar ghost {v_ghost_px:?}");
    no_magenta(v_quads[3].0[0], v_quads[3].0[1] - 116.0, 24.0, 120.0, "v bar");
}

fn make_9slice_panel_image() -> Image {
    let mut px = Vec::with_capacity(12 * 12 * 4);
    for y in 0..12u32 {
        for x in 0..12u32 {
            let c = match (x < 3, x >= 9, y < 3, y >= 9) {
                (true, _, true, _) => [220, 50, 50, 255],
                (_, true, true, _) => [50, 200, 70, 255],
                (true, _, _, true) => [60, 100, 230, 255],
                (_, true, _, true) => [240, 210, 50, 255],
                (true, _, _, _) | (_, true, _, _) | (_, _, true, _) | (_, _, _, true) => [140, 150, 170, 255],
                _ => [38, 44, 62, 255],
            };
            px.extend_from_slice(&c);
        }
    }
    Image::new(12, 12, px).expect("panel image")
}

fn make_bar_back_image() -> Image {
    let mut px = Vec::with_capacity(12 * 12 * 4);
    for y in 0..12u32 {
        for x in 0..12u32 {
            let border = !(3..9).contains(&x) || !(3..9).contains(&y);
            let c = if border { [110, 120, 140, 255] } else { [24, 24, 30, 255] };
            px.extend_from_slice(&c);
        }
    }
    Image::new(12, 12, px).expect("bar back image")
}

fn make_bar_fill_image(w: u32, h: u32, vertical: bool) -> Image {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = if vertical {
                if y >= h - 4 {
                    [50, 220, 255, 255]
                } else if y < 4 {
                    [240, 60, 220, 255]
                } else if x < 2 || x >= w - 2 {
                    [140, 200, 255, 255]
                } else {
                    [50, 130, 240, 255]
                }
            } else if x < 4 {
                [255, 200, 40, 255]
            } else if x >= w - 4 {
                [240, 60, 220, 255]
            } else if y < 2 || y >= h - 2 {
                [120, 245, 160, 255]
            } else {
                [40, 195, 95, 255]
            };
            px.extend_from_slice(&c);
        }
    }
    Image::new(w, h, px).expect("bar fill image")
}
