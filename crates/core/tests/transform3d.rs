//! `Transform3D` propagation next to the 2D one, scene and prefab round trips, and what the
//! render extract makes of 3D poses. Headless.

use efeengine_core::ecs::{HierarchyWarnings, Scene};
use efeengine_core::glam::{Affine3A, Quat, Vec3};
use efeengine_core::prelude::*;

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() }).expect("headless engine")
}

fn at(x: f32, y: f32, z: f32) -> Transform3D {
    Transform3D::from_position(Vec3::new(x, y, z))
}

fn global(e: &Engine, entity: Entity) -> Affine3A {
    e.world().get::<&GlobalTransform3D>(entity).expect("GlobalTransform3D").affine()
}

fn kids(e: &Engine, entity: Entity) -> Vec<Entity> {
    e.world().get::<&Children>(entity).map(|c| c.entities().to_vec()).unwrap_or_default()
}

#[test]
fn rotated_non_uniformly_scaled_parent_shears_the_child() {
    let mut e = engine();
    let parent = Transform3D {
        position: [10.0, 0.0, 0.0],
        rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(),
        scale: [4.0, 1.0, 1.0],
    };
    let child = Transform3D { rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(), ..at(1.0, 0.0, 0.0) };
    let root = e.world_mut().spawn((parent,));
    let kid = e.world_mut().spawn((child, Parent::new(root)));
    let grandkid = e.world_mut().spawn((at(0.0, 0.0, 2.0), Parent::new(kid)));
    e.run_frames(2, DT);
    let want = parent.affine() * child.affine();
    assert!(global(&e, kid).abs_diff_eq(want, 1e-5));
    let m = global(&e, kid).matrix3;
    assert!(m.x_axis.dot(m.y_axis).abs() > 0.5, "the axes are no longer perpendicular: shear is kept");
    assert!(global(&e, grandkid).abs_diff_eq(want * at(0.0, 0.0, 2.0).affine(), 1e-5));
    assert_eq!(kids(&e, root), [kid]);
    assert_eq!(kids(&e, kid), [grandkid]);
    assert!(e.world().get::<&GlobalTransform>(kid).is_err(), "no 2D pose is derived from a 3D one");
}

#[test]
fn stale_parents_and_stale_globals() {
    let mut e = engine();
    let parent = e.world_mut().spawn((at(100.0, 0.0, 0.0),));
    let kid = e.world_mut().spawn((at(1.0, 2.0, 3.0), Parent::new(parent)));
    e.run_frames(2, DT);
    assert_eq!(Vec3::from(global(&e, kid).translation), Vec3::new(101.0, 2.0, 3.0));
    e.world_mut().despawn(parent).unwrap();
    e.run_frames(1, DT);
    assert_eq!(Vec3::from(global(&e, kid).translation), Vec3::new(1.0, 2.0, 3.0));
    // a parent without the dimension's transform does not count
    let flat = e.world_mut().spawn((Transform::from_position(Vec2::new(50.0, 0.0)),));
    e.world_mut().insert_one(kid, Parent::new(flat)).unwrap();
    e.run_frames(1, DT);
    assert_eq!(Vec3::from(global(&e, kid).translation), Vec3::new(1.0, 2.0, 3.0));
    assert!(kids(&e, flat).is_empty());
    // removing the local component removes the derived one, in both dimensions
    e.world_mut().remove_one::<Transform3D>(kid).unwrap();
    e.world_mut().remove_one::<Transform>(flat).unwrap();
    e.run_frames(1, DT);
    assert!(e.world().get::<&GlobalTransform3D>(kid).is_err());
    assert!(e.world().get::<&GlobalTransform>(flat).is_err());
}

#[test]
fn cycles_are_broken_at_the_lowest_entity_and_warned_once() {
    let mut e = engine();
    let a = e.world_mut().spawn((at(1.0, 0.0, 0.0),));
    let b = e.world_mut().spawn((at(10.0, 0.0, 0.0), Parent::new(a)));
    e.world_mut().insert_one(a, Parent::new(b)).unwrap();
    assert!(!e.resources().get::<HierarchyWarnings>().unwrap().cycle);
    e.run_frames(3, DT);
    assert!(e.resources().get::<HierarchyWarnings>().unwrap().cycle);
    assert_eq!((global(&e, a).translation.x, global(&e, b).translation.x), (1.0, 11.0));
    assert_eq!((kids(&e, a), kids(&e, b)), (vec![b], vec![]));
}

#[test]
fn mixed_entities_keep_both_poses_and_one_children_list() {
    let mut e = engine();
    let root = e.world_mut().spawn((Transform::from_position(Vec2::new(10.0, 0.0)), at(0.0, 0.0, 10.0)));
    let both = e.world_mut().spawn((Transform::from_position(Vec2::new(1.0, 0.0)), at(0.0, 0.0, 1.0), Parent::new(root)));
    let flat = e.world_mut().spawn((Transform::from_position(Vec2::new(2.0, 0.0)), Parent::new(root)));
    let deep = e.world_mut().spawn((at(0.0, 0.0, 3.0), Parent::new(root)));
    e.run_frames(2, DT);
    let flat_x = |e: &Engine, en| e.world().get::<&GlobalTransform>(en).unwrap().translation().x;
    assert_eq!((flat_x(&e, both), flat_x(&e, flat)), (11.0, 12.0));
    assert_eq!((global(&e, both).translation.z, global(&e, deep).translation.z), (11.0, 13.0));
    assert_eq!(kids(&e, root), [both, flat, deep], "the union, once each, in id order");
    // a 3D-only parent does not move its child's 2D pose
    let only3d = e.world_mut().spawn((at(100.0, 0.0, 0.0),));
    e.world_mut().insert_one(both, Parent::new(only3d)).unwrap();
    e.run_frames(1, DT);
    assert_eq!((flat_x(&e, both), global(&e, both).translation.x), (1.0, 100.0));
    assert_eq!((kids(&e, root), kids(&e, only3d)), (vec![flat, deep], vec![both]));
}

#[test]
fn a_loop_across_dimensions_never_reaches_children() {
    // 2D edge x -> y, 3D edge y -> z, and z -> x through entities that have both: neither
    // dimension alone has a cycle, the union of their edges would.
    let mut e = engine();
    let flat = (Transform::default(),);
    let x = e.world_mut().spawn(flat);
    let y = e.world_mut().spawn((Transform::default(), Transform3D::default()));
    let z = e.world_mut().spawn((Transform3D::default(),));
    let w = e.world_mut().spawn((Transform::default(), Transform3D::default()));
    for (child, parent) in [(x, y), (y, z), (z, w), (w, x)] {
        e.world_mut().insert_one(child, Parent::new(parent)).unwrap();
    }
    e.run_frames(2, DT);
    assert!(e.resources().get::<HierarchyWarnings>().unwrap().cycle);
    let edges: usize = [x, y, z, w].iter().map(|&n| kids(&e, n).len()).sum();
    assert_eq!(edges, 3, "one edge of the loop is dropped");
}

#[test]
fn bad_rotation_is_latched() {
    let mut e = engine();
    let en = e.world_mut().spawn((Transform3D { rotation: [0.0; 4], ..at(1.0, 0.0, 0.0) },));
    e.run_frames(2, DT);
    assert!(e.resources().get::<HierarchyWarnings>().unwrap().rotation);
    assert_eq!(global(&e, en), Affine3A::from_translation(Vec3::X));
}

#[test]
fn scenes_and_prefabs_round_trip_without_derived_globals() {
    let mut a = engine();
    let root = a.world_mut().spawn((at(1.0, 2.0, 3.0),));
    let lid = a.world_mut().spawn((at(0.0, 4.0, 0.0), Parent::new(root)));
    a.run_frames(2, DT);
    let text = a.capture_world_scene("s").to_ron();
    assert!(text.contains("\"Transform3D\"") && !text.contains("GlobalTransform3D"), "{text}");
    let mut b = engine();
    b.world_mut().spawn((Transform::default(),));
    let loaded = b.load_scene_str(&text).expect("scene loads");
    assert_eq!(Scene::from_ron(&text).unwrap().to_ron(), text);
    b.run_frames(2, DT);
    let child = loaded.iter().copied().find(|&n| b.world().get::<&Parent>(n).is_ok()).expect("child");
    let parent = b.world().get::<&Parent>(child).unwrap().entity().expect("remapped");
    assert!(loaded.contains(&parent));
    assert_eq!(global(&b, child).translation, global(&a, lid).translation);

    let (prefab, _) = a.capture_prefab(root, "Crate").expect("prefab");
    let text = prefab.to_ron();
    assert!(text.contains("\"Transform3D\"") && !text.contains("GlobalTransform3D"), "{text}");
    let mut c = engine();
    c.register_prefab(prefab).expect("registers");
    // something else first, so the placed entities get other ids than in the source
    c.world_mut().spawn((at(0.0, 0.0, 0.0),));
    let placed = c.place_prefab("Crate").expect("places");
    c.run_frames(2, DT);
    assert_eq!(c.world().get::<&Parent>(placed[1]).unwrap().entity(), Some(placed[0]), "remapped");
    assert_eq!(Vec3::from(global(&c, placed[1]).translation), Vec3::new(1.0, 6.0, 3.0));
}

#[cfg(feature = "client")]
mod extraction {
    use efeengine_core::glam::{Mat4, Vec4Swizzles};
    use efeengine_core::render::{Frame3D, RenderFrame, RenderWarnings, camera_matrices_3d};

    use super::*;

    fn frame_of(e: &mut Engine) -> RenderFrame {
        e.run_frames(2, DT);
        e.render_frame().clone()
    }

    fn m4(m: [[f32; 4]; 4]) -> Mat4 {
        Mat4::from_cols_array_2d(&m)
    }

    #[test]
    fn a_3d_camera_and_mesh_use_their_3d_pose() {
        let mut e = engine();
        let cam = Camera::perspective_3d();
        // a parented camera: the propagated pose counts, not the local one
        let rig = e.world_mut().spawn((at(0.0, 3.0, 0.0),));
        e.world_mut().spawn((cam, at(0.0, 0.0, 8.0), Parent::new(rig), Transform::from_position(Vec2::new(99.0, 99.0))));
        let mesh = e.world_mut().spawn((MeshHandle { id: 1 }, at(1.0, 2.0, 3.0), Transform::from_position(Vec2::new(-7.0, 0.0))));
        let f = frame_of(&mut e);
        let c = f.d3.camera.expect("camera");
        let pose = Affine3A::from_translation(Vec3::new(0.0, 3.0, 8.0));
        let (view, projection) = camera_matrices_3d(&cam, pose, c.viewport).unwrap();
        assert_eq!((m4(c.view), m4(c.projection)), (view, projection));
        assert_eq!(c.position, Vec2::new(0.0, 3.0));
        assert!(m4(c.view).inverse().w_axis.xyz().abs_diff_eq(Vec3::new(0.0, 3.0, 8.0), 1e-5), "the eye");
        assert_eq!(f.d3.meshes.len(), 1);
        assert_eq!(f.d3.meshes[0].entity, mesh);
        assert_eq!(m4(f.d3.meshes[0].world), Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)));
    }

    #[test]
    fn entities_without_a_3d_transform_keep_the_lifted_2d_one() {
        let mut e = engine();
        e.world_mut().spawn((Camera::perspective_3d(), Transform::from_position(Vec2::new(2.0, 3.0))));
        e.world_mut().spawn((MeshHandle { id: 1 }, Transform::from_position(Vec2::new(5.0, 6.0))));
        let f = frame_of(&mut e);
        let c = f.d3.camera.unwrap();
        assert_eq!(c.position, Vec2::new(2.0, 3.0));
        assert_eq!(m4(c.view), Mat4::from_translation(Vec3::new(-2.0, -3.0, 0.0)));
        assert_eq!(m4(f.d3.meshes[0].world), Mat4::from_translation(Vec3::new(5.0, 6.0, 0.0)));
    }

    #[test]
    fn unusable_poses_draw_nothing() {
        let mut e = engine();
        e.world_mut().spawn((Camera { near: -1.0, ..Camera::perspective_3d() }, Transform3D::default()));
        e.world_mut().spawn((MeshHandle { id: 1 }, Transform3D { scale: [1.0, 0.0, 1.0], ..Transform3D::default() }));
        e.world_mut().spawn((MeshHandle { id: 2 }, at(f32::INFINITY, 0.0, 0.0)));
        let f = frame_of(&mut e);
        assert!(f.d3.camera.is_none());
        assert!(f.d3.meshes.is_empty());
        assert!(e.resources().get::<RenderWarnings>().unwrap().invalid_camera_3d);
    }

    #[derive(Debug)]
    struct Payload(u32);

    #[test]
    fn frame_data_is_typed_and_cleared_on_every_extraction() {
        let mut d3 = Frame3D { data: Some(std::sync::Arc::new(Payload(7))), ..Frame3D::default() };
        assert_eq!(d3.data::<Payload>().map(|p| p.0), Some(7));
        assert!(d3.data::<u32>().is_none());
        d3.data = None;
        assert!(d3.data::<Payload>().is_none());

        let mut e = engine();
        e.world_mut().spawn((Camera::perspective_3d(), Transform3D::default()));
        e.add_system(Stage::RenderExtract, |cx| {
            let frame = cx.resources.get_mut::<RenderFrame>().expect("RenderFrame");
            assert!(frame.d3.data.is_none(), "cleared by the core extraction");
            frame.d3.data = Some(std::sync::Arc::new(Payload(1)));
        })
        .order(order::USER + 100);
        let f = frame_of(&mut e);
        assert_eq!(f.d3.data::<Payload>().map(|p| p.0), Some(1));
    }
}
