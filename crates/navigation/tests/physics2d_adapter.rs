#![cfg(feature = "physics2d")]

use efeengine_core::hecs::World;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::{Parent, Transform};
use efeengine_navigation::adapters::physics2d::{Capture2D, Geometry2D, capture};
use efeengine_navigation::adapters::{AdapterError, AdapterLimits, SkipReason, SourceFilter, SourceSelection, SourceTracker};
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, NavMode, NavPoint, NormalizedTopDown, Polygon2, Quantizer,
    TopDownBakeConfig, hash_normalized_topdown,
};
use efeengine_physics2d::{Collider2D, CollisionGroups2D, Physics2D, Physics2DConfig, QueryFilter2D, RigidBody2D};

fn shapes() -> Vec<Collider2D> {
    let corners = vec![-Vec2::ONE, Vec2::new(1., -1.), Vec2::ONE, Vec2::new(-1., 1.)];
    vec![
        Collider2D::ball(1.0),
        Collider2D::cuboid(0.9, 1.2),
        Collider2D::capsule_y(0.6, 0.5),
        Collider2D::segment(-Vec2::ONE, Vec2::ONE),
        Collider2D::polyline(corners.clone(), None),
        Collider2D::polyline(corners.clone(), Some(vec![[0, 1], [1, 2], [2, 3], [3, 0]])),
        Collider2D::convex_hull(corners.clone()),
        Collider2D::heightfield(vec![0.2, 0.5, -0.2], Vec2::new(2., 1.)),
        Collider2D::trimesh(corners, vec![[0, 1, 2], [0, 2, 3]]),
    ]
}

#[test]
fn synchronized_shapes_enclose_physics_and_keep_distant_points_walkable() {
    let q = Quantizer::meters();
    let radius = q.quantum();
    let settings = TopDownBakeConfig::new(radius).with_cell_sizes(0.0625, 0.5);
    for (shape_index, collider) in shapes().into_iter().enumerate() {
        let mut world = World::new();
        let parent =
            world.spawn((RigidBody2D::fixed(), Transform { position: Vec2::new(0.75, -0.5), rotation: 0.4, ..Transform::default() }));
        let child = world.spawn((
            collider,
            Parent::new(parent),
            Transform { position: Vec2::new(0.5, 0.75), rotation: -0.19, scale: Vec2::new(1.3, 0.7) },
        ));
        let mut physics = Physics2D::new(Physics2DConfig::top_down());
        physics.sync(&world);
        let tolerance = 0.012;
        let limits = AdapterLimits::default();
        let filter = SourceFilter {
            required: &[child],
            select: Some(&|_| Some(SourceSelection { area: 7, stable_id: Some(9), required: true })),
            ..SourceFilter::default()
        };
        let capture_config = Capture2D::new(q, tolerance);
        let gathered = capture(&world, &physics, capture_config, limits, filter).unwrap().finish().unwrap();
        assert_eq!(gathered.report.used, 1);
        assert!(gathered.geometry.iter().all(|g| match g {
            Geometry2D::Obstacle(p) => p.area == 7 && p.source_id == 9,
            Geometry2D::Surface(s) => s.area == 7 && s.source_id == 9 && s.normal.y >= 0.7,
        }));
        let input = gathered.into_top_down(vec![Polygon2::rect(-5., -5., 5., 5., 0, 0)]);
        let cfg = BakeConfig::top_down(radius).with_top_down(settings);
        let mut job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).unwrap();
        let BakeProgress::Complete(baked) = job.step(BakeBudget::unlimited()).unwrap() else { panic!("expected completed bake") };
        let mut seed = 81u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 16) as f32 / 65536.) * 8. - 4.
        };
        let query = QueryFilter2D::default();
        let mut inside_count = 0;
        for _ in 0..640 {
            let point = Vec2::new(sample(), sample());
            let qp = q.quantize_point(NavMode::TopDown2D, NavPoint::Two(point)).unwrap();
            let point = q.dequantize_point(NavMode::TopDown2D, qp).as_two().unwrap();
            let walkable = baked.mesh.regions().iter().any(|r| {
                let ring = baked.mesh.region_vertices(r);
                ring.iter()
                    .zip(ring.iter().cycle().skip(1))
                    .all(|(&a, &b)| i64::from(b.x - a.x) * i64::from(qp.y - a.y) >= i64::from(b.y - a.y) * i64::from(qp.x - a.x))
            });
            if physics.intersect_point(point, &query).contains(&child) {
                inside_count += 1;
                assert!(!walkable, "shape {shape_index}: {point} is inside physics");
            }
            let margin = tolerance + radius + 0.0625;
            if physics.project_point(point, margin, true, &query).is_none() {
                assert!(walkable, "shape {shape_index}: distant point {point}");
            }
        }
        if [0, 1, 2, 6, 8].contains(&shape_index) {
            assert!(inside_count > 0);
        }
        world.get::<&mut Transform>(child).unwrap().scale.x = -1.3;
        physics.sync(&world);
        assert!(matches!(
            capture(&world, &physics, capture_config, limits, filter),
            Err(AdapterError::Source { reason: SkipReason::Invalid(_), .. })
        ));
    }
}

#[test]
fn source_order_budget_revision_and_staleness() {
    let config = Capture2D::new(Quantizer::pixels(), 0.02);
    let limits = AdapterLimits::default();
    let filter = SourceFilter::default();
    let build = |reverse| {
        let mut world = World::new();
        let poses = if reverse { [4., -4.] } else { [-4., 4.] };
        for x in poses {
            world.spawn((Collider2D::ball(1.), Transform { position: Vec2::new(x, 0.), ..Transform::default() }));
        }
        let mut physics = Physics2D::new(Physics2DConfig::top_down());
        physics.sync(&world);
        (world, physics)
    };
    let (mut world, mut physics) = build(false);
    let (other, other_physics) = build(true);
    let get = |world: &World, physics: &Physics2D| capture(world, physics, config, limits, filter).unwrap();
    let expected = get(&world, &physics).finish().unwrap();
    assert_eq!(expected, get(&other, &other_physics).finish().unwrap());
    for units in [1, 7, u64::MAX] {
        let mut job = get(&world, &physics);
        let gathered = loop {
            if let Some(result) = job.step_checked(BakeBudget::work(units), &get(&world, &physics)).unwrap() {
                break result;
            }
        };
        assert_eq!(expected, gathered);
        assert_eq!(job.step(BakeBudget::work(1)), Err(AdapterError::Ended));
    }
    let normalized_hash = |gathered: efeengine_navigation::adapters::Gathered<Geometry2D>| {
        let input = gathered.into_top_down(vec![Polygon2::rect(-10., -10., 10., 10., 0, 0)]);
        let normalized = NormalizedTopDown::new(&input, config.quantizer, TopDownBakeConfig::new(0.25), BakeLimits::default()).unwrap();
        hash_normalized_topdown(&normalized)
    };
    let hash = normalized_hash(expected.clone());
    assert_eq!(hash, normalized_hash(get(&other, &other_physics).finish().unwrap()));
    // wasm32 must produce the same normalized adapter input hash.
    assert_eq!(blake3::Hash::from(hash).to_hex().as_str(), "36ea27758e799f42d8ae720d7da953872ab6de78fb32874f31fe752fd4aa4b9e");
    let mut tracker = SourceTracker::default();
    assert_eq!(tracker.observe(expected.input_hash), (1, true));
    let ignored = world.spawn((Collider2D::ball(2.).with_sensor(true), Transform::default(), RigidBody2D::dynamic()));
    physics.sync(&world);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (1, false));
    world.get::<&mut Transform>(ignored).unwrap().position.x += 1.;
    physics.sync(&world);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (1, false));
    let mut job = get(&world, &physics);
    assert!(job.step(BakeBudget::work(1)).unwrap().is_none());
    let wall = world.query::<(efeengine_core::hecs::Entity, &Collider2D)>().iter().find(|(e, _)| *e != ignored).unwrap().0;
    world.get::<&mut Transform>(wall).unwrap().position.x -= 1.;
    physics.sync(&world);
    assert_eq!(job.step_checked(BakeBudget::work(7), &get(&world, &physics)), Err(AdapterError::Changed));
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (2, true));
    world.get::<&mut Collider2D>(wall).unwrap().collision_groups = CollisionGroups2D { memberships: 4, filter: u32::MAX };
    physics.sync(&world);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (3, true));
    world.get::<&mut Transform>(wall).unwrap().scale.x *= 2.0;
    physics.sync(&world);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (4, true));
    let handle = physics.collider_handle(wall).unwrap();
    physics.colliders_mut().get_mut(handle).unwrap().set_enabled(false);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (5, true));
    physics.colliders_mut().get_mut(handle).unwrap().set_enabled(true);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (6, true));
    world.despawn(wall).unwrap();
    physics.sync(&world);
    assert_eq!(tracker.observe(get(&world, &physics).finish().unwrap().input_hash), (7, true));
}

#[test]
fn filter_diagnostics_and_limits() {
    let mut world = World::new();
    let sensor = world.spawn((Collider2D::ball(1.).with_sensor(true), Transform::default()));
    let one_way = world.spawn((Collider2D::ball(1.).with_one_way(true), Transform::default()));
    let dynamic = world.spawn((Collider2D::ball(1.), Transform::default(), RigidBody2D::dynamic()));
    let kinematic = world.spawn((Collider2D::ball(1.), Transform::default(), RigidBody2D::kinematic_position()));
    let disabled = world.spawn((Collider2D::ball(1.), Transform::default()));
    let group =
        world.spawn((Collider2D::ball(1.).with_collision_groups(CollisionGroups2D { memberships: 2, filter: 1 }), Transform::default()));
    let invalid = world.spawn((Collider2D::ball(f32::NAN), Transform::default()));
    let missing = world.spawn(());
    let mut physics = Physics2D::new(Physics2DConfig::top_down());
    physics.sync(&world);
    let handle = physics.collider_handle(disabled).unwrap();
    physics.colliders_mut().get_mut(handle).unwrap().set_enabled(false);
    let config = Capture2D::new(Quantizer::pixels(), 0.02);
    let limits = AdapterLimits::default();
    let extract = |filter: SourceFilter<'_>| capture(&world, &physics, config, limits, filter).and_then(|job| job.finish());
    let report = extract(SourceFilter { mask: 1, ..SourceFilter::default() }).unwrap().report;
    for excluded in [sensor, one_way, dynamic, kinematic, group] {
        assert!(report.skipped.contains(&(excluded, SkipReason::Filtered)));
    }
    assert!(report.skipped.contains(&(disabled, SkipReason::Disabled)));
    assert!(report.skipped.iter().any(|&(e, reason)| e == invalid && matches!(reason, SkipReason::Invalid(_))));
    assert_eq!(report.used, 0);
    assert_eq!(
        extract(SourceFilter {
            include_sensors: true,
            include_dynamic: true,
            include_kinematic: true,
            include_one_way: true,
            include_disabled: true,
            ..SourceFilter::default()
        })
        .unwrap()
        .report
        .used,
        6
    );
    for (entity, reason) in [(disabled, SkipReason::Disabled), (missing, SkipReason::Missing)] {
        assert!(matches!(extract(SourceFilter { required: &[entity], ..SourceFilter::default() }),
            Err(AdapterError::Source { reason: actual, .. }) if reason == actual));
    }
    for (limits, name) in [
        (AdapterLimits { max_colliders: 0, ..limits }, "candidates"),
        (AdapterLimits { max_vertices: 8, ..limits }, "vertices"),
        (AdapterLimits { max_curve_segments: 3, ..limits }, "curve segments"),
        (AdapterLimits { max_work: 0, ..limits }, "conversion work"),
    ] {
        let result = capture(&world, &physics, config, limits, SourceFilter::default()).and_then(|job| job.finish());
        assert!(matches!(result, Err(AdapterError::Limit { limit, .. }) if limit == name));
    }
}

#[test]
fn invalid_ecs_geometry_and_area_are_diagnosed() {
    let mut world = World::new();
    let mut invalid = Vec::new();
    for collider in [
        Collider2D::ball(f32::NAN),
        Collider2D::cuboid(f32::INFINITY, 1.0),
        Collider2D::convex_hull(Vec::new()),
        Collider2D::trimesh(Vec::new(), Vec::new()),
        Collider2D::trimesh(vec![Vec2::ZERO, Vec2::X, Vec2::Y], vec![[0, 1, 3]]),
    ] {
        invalid.push(world.spawn((collider, Transform::default())));
    }
    invalid.push(world.spawn((Collider2D::ball(1.), Transform { scale: Vec2::ZERO, ..Transform::default() })));
    let cyclic = world.spawn((Collider2D::ball(1.), Transform::default()));
    world.insert_one(cyclic, Parent::new(cyclic)).unwrap();
    invalid.push(cyclic);
    let valid = world.spawn((Collider2D::ball(1.), Transform::default()));
    let mut physics = Physics2D::new(Physics2DConfig::top_down());
    physics.sync(&world);
    let cfg = Capture2D::new(Quantizer::pixels(), 0.02);
    let limits = AdapterLimits::default();
    let get = |filter: SourceFilter<'_>| capture(&world, &physics, cfg, limits, filter);
    let report = get(SourceFilter::default()).unwrap().finish().unwrap().report;
    assert_eq!(report.used, 1);
    for entity in invalid {
        assert!(report.skipped.iter().any(|&(e, reason)| e == entity && matches!(reason, SkipReason::Invalid(_))));
        assert!(matches!(
            get(SourceFilter { required: &[entity], ..SourceFilter::default() }),
            Err(AdapterError::Source { reason: SkipReason::Invalid(_), .. })
        ));
    }
    let select = |entity| (entity == Some(valid)).then_some(SourceSelection { area: 32, required: true, stable_id: None });
    assert!(matches!(
        get(SourceFilter { select: Some(&select), ..SourceFilter::default() }),
        Err(AdapterError::Source { reason: SkipReason::Invalid("area is outside 0..32"), .. })
    ));
    assert!(matches!(
        capture(&world, &physics, Capture2D::new(Quantizer::pixels(), f32::NAN), limits, SourceFilter::default()),
        Err(AdapterError::Config(_))
    ));
}

#[test]
fn raw_compound_preserves_child_offsets() {
    use efeengine_physics2d::rapier2d::{
        math::{Pose, Vector},
        prelude::{ColliderBuilder, SharedShape},
    };
    let world = World::new();
    let mut physics = Physics2D::new(Physics2DConfig::top_down());
    physics.colliders_mut().insert(
        ColliderBuilder::compound(vec![
            (Pose::from_translation(Vector::new(-3., 0.)), SharedShape::cuboid(1., 1.)),
            (Pose::from_translation(Vector::new(3., 0.)), SharedShape::ball(1.)),
        ])
        .build(),
    );
    let input = capture(&world, &physics, Capture2D::new(Quantizer::pixels(), 0.02), AdapterLimits::default(), SourceFilter::default())
        .unwrap()
        .finish()
        .unwrap()
        .into_top_down(vec![]);
    assert_eq!(input.obstacles.len(), 2);
    assert!(input.obstacles.iter().any(|p| p.outer.iter().all(|v| v.x < -1.)));
    assert!(input.obstacles.iter().any(|p| p.outer.iter().all(|v| v.x > 1.)));
    assert_eq!(input.obstacles[0].source_id, input.obstacles[1].source_id);
}

#[test]
fn unsupported_raw_shape_is_reported_on_its_entity() {
    use efeengine_physics2d::rapier2d::{math::Vector, prelude::SharedShape};
    let mut world = World::new();
    let entity = world.spawn((Collider2D::ball(1.0), Transform::default()));
    let mut physics = Physics2D::new(Physics2DConfig::top_down());
    physics.sync(&world);
    let handle = physics.collider_handle(entity).unwrap();
    physics.colliders_mut().get_mut(handle).unwrap().set_shape(SharedShape::halfspace(Vector::Y));
    let cfg = Capture2D::new(Quantizer::pixels(), 0.02);
    let get = |filter: SourceFilter<'_>| capture(&world, &physics, cfg, AdapterLimits::default(), filter).unwrap().finish();
    let report = get(SourceFilter::default()).unwrap().report;
    assert_eq!(report.used, 0);
    assert_eq!(report.skipped, vec![(entity, SkipReason::Unsupported)]);
    assert!(matches!(get(SourceFilter { required: &[entity], ..SourceFilter::default() }),
        Err(AdapterError::Source { entity: Some(e), reason: SkipReason::Unsupported, .. }) if e == entity));
}
