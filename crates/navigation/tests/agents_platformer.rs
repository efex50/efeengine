//! End-to-end replay test: an ECS `NavAgent` on a generated `Platform2D` map, moved by the real
//! `CharacterController2D::move_pure` using ONLY `NavSteering` and action events, reaches its
//! goal across at least 20 seeded levels.

use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_4;

use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::*;
use efeengine_navigation::adapters::physics2d::{Capture2D, capture_platformer};
use efeengine_navigation::adapters::{AdapterLimits, SourceFilter};
use efeengine_navigation::{
    ActionKind, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, FilterId, FollowerState, NavActionFinished,
    NavActionStarted, NavAgent, NavAgents, NavArrived, NavConfig, NavExtent, NavGoal, NavPoint, NavPosition, NavSteering, Navigation,
    NavigationPlugin, PathQuery, PlatformBakeConfig, PlatformLimits, PlatformProfile, Quantizer, RequestStatus, TransitionKind,
};
use efeengine_physics2d::{CharacterController2D, Collider2D, Physics2D, Physics2DConfig, QueryFilter2D, RigidBody2D};

const DT: f32 = 1.0 / 60.0;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn f32(&mut self, lo: f32, hi: f32) -> f32 {
        let u = ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32);
        lo + u * (hi - lo)
    }
    fn usize(&mut self, lo: usize, hi_incl: usize) -> usize {
        lo + (self.next_u64() as usize) % (hi_incl - lo + 1)
    }
}

fn make_ctrl(profile: PlatformProfile) -> CharacterController2D {
    let half_height = ((profile.height - 2.0 * profile.radius) * 0.5).max(0.0);
    CharacterController2D {
        half_height,
        radius: profile.radius,
        max_slope_climb_angle: profile.max_slope_radians,
        min_slope_slide_angle: profile.max_slope_radians,
        step_height: if profile.max_step > 0.0 { Some(profile.max_step) } else { None },
        step_min_width: profile.min_step_width,
        step_include_dynamic: false,
        snap_to_ground: None,
        offset: profile.skin,
        up: Vec2::Y,
        slide: true,
        push_dynamic_bodies: false,
        mass: 80.0,
        normal_nudge_factor: 1.0e-4,
    }
}

fn build_seeded_level(seed: usize) -> (Physics2D, BTreeMap<u64, Entity>, BakedMap, PlatformProfile, CharacterController2D) {
    let mut rng = Rng(0xA6E7_91A7_2027_0001 ^ (seed as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut profile = PlatformProfile::default_meters();
    profile.fixed_dt = DT;
    profile.max_slope_radians = FRAC_PI_4;
    profile.allow_drop_through = true;
    let ctrl = make_ctrl(profile);

    let mut world = World::new();
    let mut physics = Physics2D::new(Physics2DConfig { length_unit: 1.0, gravity: Vec2::new(0.0, -profile.gravity) });
    let mut entities = BTreeMap::new();
    let mut add_box = |id: u64, x0: f32, x1: f32, top_y: f32, thick: f32, one_way: bool| {
        let cx = f32::midpoint(x0, x1);
        let cy = top_y - thick * 0.5;
        let col = Collider2D::cuboid((x1 - x0) * 0.5, thick * 0.5).with_one_way(one_way);
        let ent = world.spawn((Transform::from_position(Vec2::new(cx, cy)), RigidBody2D::fixed(), col));
        entities.insert(id, ent);
    };

    // Base floor.
    add_box(1, -6.5, 6.5, 0.0, 0.8, false);
    // 2 to 4 platforms reachable from the base floor (varying positions, widths, heights, one-way).
    let plat_count = rng.usize(2, 4);
    for i in 0..plat_count {
        let w = rng.f32(2.6, 4.0);
        let x0 = rng.f32(-5.5, 5.5 - w);
        let top_y = rng.f32(0.8, 1.8);
        let one_way = (seed + i).is_multiple_of(2);
        add_box(10 + i as u64, x0, x0 + w, top_y, 0.35, one_way);
    }
    physics.sync(&world);

    let mut id_lookup = BTreeMap::new();
    for (&id, &ent) in &entities {
        id_lookup.insert(ent, id);
    }
    let filter = SourceFilter {
        include_one_way: true,
        select: Some(&|e| {
            let sid = e.and_then(|ent| id_lookup.get(&ent).copied());
            Some(efeengine_navigation::adapters::SourceSelection { area: 0, stable_id: sid, required: true })
        }),
        ..SourceFilter::default()
    };
    let gathered = capture_platformer(&world, &physics, Capture2D::new(Quantizer::meters(), 0.02), AdapterLimits::default(), filter)
        .expect("capture")
        .finish()
        .expect("finish capture");
    let input = gathered.into_platformer(None);
    let cfg = BakeConfig::platformer(PlatformBakeConfig {
        profile,
        length_unit: 1.0,
        samples_per_interval: 4,
        max_links_per_pair: 2,
        limits: PlatformLimits::default(),
    })
    .with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            break map;
        }
    };
    (physics, entities, baked, profile, ctrl)
}

#[derive(Default)]
struct EvBuf {
    started: Vec<NavActionStarted>,
    finished: Vec<NavActionFinished>,
    arrived: Vec<NavArrived>,
}

fn find_link_goal(mesh: &efeengine_navigation::NavMesh) -> Option<(Vec2, Vec2)> {
    let q = mesh.quantizer();
    // Pick a Jump/Drop/Step/DropThrough link whose start is reachable on a different surface than the goal.
    let mut nav = Navigation::new(NavConfig::default());
    let map = nav.insert_map("probe", mesh.clone()).ok()?;
    for t in mesh.transitions() {
        if t.kind != TransitionKind::Link {
            continue;
        }
        let act = &mesh.actions()[t.portal_or_action as usize];
        if !matches!(act.kind, ActionKind::Jump | ActionKind::Drop | ActionKind::DropThrough | ActionKind::Step) {
            continue;
        }
        let from_r = &mesh.regions()[t.from as usize];
        let to_r = &mesh.regions()[t.to as usize];
        if from_r.support == to_r.support {
            continue;
        }
        let fv = mesh.region_vertices(from_r);
        let tv = mesh.region_vertices(to_r);
        let f0 = q.dequantize_point(mesh.mode(), fv[0]).as_two()?;
        let f1 = q.dequantize_point(mesh.mode(), fv[1]).as_two()?;
        let t0 = q.dequantize_point(mesh.mode(), tv[0]).as_two()?;
        let t1 = q.dequantize_point(mesh.mode(), tv[1]).as_two()?;
        let start = Vec2::new(f32::midpoint(f0.x, f1.x), f32::midpoint(f0.y, f1.y));
        let goal = Vec2::new(f32::midpoint(t0.x, t1.x), f32::midpoint(t0.y, t1.y));
        let req = nav
            .request_path(PathQuery::new(map, NavPoint::Two(start), NavPoint::Two(goal), FilterId::INVALID, NavExtent::uniform(2.0)))
            .ok()?;
        for _ in 0..200 {
            nav.advance_tick();
            match nav.status(req).ok()? {
                RequestStatus::Complete => return Some((start, goal)),
                st if st.is_terminal() => break,
                _ => {}
            }
        }
    }
    None
}

fn replay_one_level(seed: usize) -> Result<(), String> {
    let (physics, entities, baked, profile, ctrl) = build_seeded_level(seed);
    let Some((start_foot, goal_foot)) = find_link_goal(&baked.mesh) else {
        return Err(format!("seed {seed}: no cross-surface link goal found"));
    };

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav plugin");
    engine.insert_resource(EvBuf::default());
    engine
        .add_system(Stage::FixedUpdate, |cx| {
            let s = cx.events::<NavActionStarted>().iter().copied().collect();
            let f = cx.events::<NavActionFinished>().iter().copied().collect();
            let a = cx.events::<NavArrived>().iter().copied().collect();
            if let Some(b) = cx.resources.get_mut::<EvBuf>() {
                b.started = s;
                b.finished = f;
                b.arrived = a;
            }
        })
        .order(order::LATE);

    let map = engine.resources_mut().get_mut::<Navigation>().unwrap().insert_map("lvl", baked.mesh).unwrap();
    let lift_y = ctrl.radius + ctrl.offset + ctrl.half_height;
    let mut pos = Vec2::new(start_foot.x, start_foot.y + lift_y);
    let mut vy = 0.0f32;
    let mut grounded = true;

    let agent_ent = engine.world_mut().spawn((
        NavAgent { arrival_radius: 0.35, off_corridor_distance: 4.0, landing_radius: 0.6, auto_finish: true, ..NavAgent::new(1, map) },
        NavPosition { feet: NavPoint::Two(start_foot), grounded },
        NavGoal { position: NavPoint::Two(goal_foot), allow_partial: false },
    ));

    // Active action state tracked purely from `NavActionStarted` / `NavActionFinished` events.
    let mut active: Option<(u64, efeengine_navigation::PathAction, bool)> = None;
    let mut arrived = false;

    for _tick in 0..720 {
        engine.run_frames(1, DT as f64);
        {
            let ev = engine.resources().get::<EvBuf>().unwrap();
            for st in &ev.started {
                if st.entity == agent_ent {
                    active = Some((st.serial, st.action, false));
                }
            }
            for fin in &ev.finished {
                if fin.entity == agent_ent && active.is_some_and(|(s, _, _)| s == fin.serial) {
                    active = None;
                }
            }
            if ev.arrived.iter().any(|a| a.entity == agent_ent) {
                arrived = true;
                break;
            }
        }
        if engine.resources().get::<NavAgents>().unwrap().state(agent_ent) == Some(FollowerState::Arrived) {
            arrived = true;
            break;
        }

        // Compute movement strictly from `active` event payload OR `NavSteering`.
        let (vx, filter) = if let Some((serial, act, launched)) = active.as_mut() {
            match act.kind {
                ActionKind::Jump => {
                    let vel = act.initial_velocity.and_then(|v| v.as_two()).unwrap_or(Vec2::ZERO);
                    if !*launched {
                        vy = vel.y;
                        *launched = true;
                    }
                    (vel.x, QueryFilter2D::new())
                }
                ActionKind::Drop => {
                    let vel = act.initial_velocity.and_then(|v| v.as_two()).unwrap_or(Vec2::ZERO);
                    (vel.x, QueryFilter2D::new())
                }
                ActionKind::DropThrough => {
                    let f = entities.get(&act.support_id).copied().map_or_else(QueryFilter2D::new, |e| QueryFilter2D::new().exclude(e));
                    (0.0, f)
                }
                ActionKind::Step => {
                    let land = act.landing.as_two().unwrap_or(pos);
                    let dx = land.x - pos.x;
                    ((dx / DT).clamp(-profile.max_walk_speed, profile.max_walk_speed), QueryFilter2D::new())
                }
                _ => {
                    let _ = engine.resources_mut().get_mut::<NavAgents>().unwrap().finish_action(agent_ent, *serial);
                    (0.0, QueryFilter2D::new())
                }
            }
        } else {
            let st = engine.world().get::<&NavSteering>(agent_ent).ok().map(|s| *s);
            let vx = match st.and_then(|s| s.direction.as_two()) {
                Some(d) if d.x.abs() > 0.01 => d.x.signum() * profile.max_walk_speed,
                _ => 0.0,
            };
            (vx, QueryFilter2D::new())
        };

        vy -= profile.gravity * DT;
        let res = ctrl.move_pure(&physics, pos, Vec2::new(vx * DT, vy * DT), DT, &filter).map_err(|e| format!("{e:?}"))?;
        pos = res.position;
        grounded = res.grounded && vy <= 0.0;
        if grounded || (vy > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5)) {
            vy = 0.0;
        }
        let feet = Vec2::new(pos.x, pos.y - lift_y);
        if let Ok(mut np) = engine.world_mut().get::<&mut NavPosition>(agent_ent) {
            np.feet = NavPoint::Two(feet);
            np.grounded = grounded;
        }
    }

    let final_feet = Vec2::new(pos.x, pos.y - lift_y);
    if arrived && final_feet.distance(goal_foot) < 1.2 {
        Ok(())
    } else {
        Err(format!("seed {seed}: arrived={arrived} final_feet={final_feet:?} goal={goal_foot:?} start={start_foot:?}"))
    }
}

#[test]
fn agent_reaches_goal_via_real_character_on_20_seeded_platformer_levels() {
    let mut passed = 0usize;
    let mut seed = 0usize;
    let mut failures = Vec::new();
    while passed < 20 && seed < 40 {
        let (_, _, baked, _, _) = build_seeded_level(seed);
        if find_link_goal(&baked.mesh).is_none() {
            seed += 1;
            continue;
        }
        match replay_one_level(seed) {
            Ok(()) => passed += 1,
            Err(err) => failures.push(err),
        }
        seed += 1;
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert!(passed >= 20, "only passed {passed} seeded levels (searched {seed})");
}
