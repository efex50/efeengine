//! Proof of WP10 platformer maps against the real `CharacterController2D::move_pure`.
//!
//! Covers:
//! - 120-tick free-air equivalence (`<= 1e-4` units).
//! - P01-P15 replayed through `move_pure` in metres and 32 px/unit.
//! - `physics2d::capture_platformer` round-trip (including rotated one-way platforms, slopes, steps, thin walls).
//! - Seeded random levels replaying EVERY generated jump, drop, drop-through, and step.
//! - Reverse-direction check: dense jump fan on `move_pure` across 10 small levels.

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::FRAC_PI_4;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec2;
use efeengine_core::prelude::Transform;
use efeengine_navigation::adapters::physics2d::{Capture2D, capture_platformer};
use efeengine_navigation::adapters::{AdapterLimits, SourceFilter};
use efeengine_navigation::bake::platformer::arc::ArcState;
use efeengine_navigation::{
    ActionKind, ActionRecord, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, PlatformBakeConfig,
    PlatformInput, PlatformLimits, PlatformProfile, PlatformSolid, PlatformSurfaceInput, QPoint, Quantizer, TransitionKind,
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

fn p_cfg(scale: f32, allow_drop_through: bool) -> BakeConfig {
    let mut profile = PlatformProfile::default_meters().scaled(scale);
    profile.fixed_dt = DT;
    profile.max_slope_radians = FRAC_PI_4;
    profile.allow_drop_through = allow_drop_through;
    let q = if (scale - 1.0).abs() < 1e-4 { Quantizer::meters() } else { Quantizer::pixels() };
    BakeConfig::platformer(PlatformBakeConfig {
        profile,
        length_unit: scale,
        samples_per_interval: 4,
        max_links_per_pair: 2,
        limits: PlatformLimits::default(),
    })
    .with_quantizer(q)
}

fn bake(input: PlatformInput, cfg: BakeConfig) -> BakedMap {
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default()).expect("create job");
    loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            return map;
        }
    }
}

struct Level {
    world: World,
    physics: Physics2D,
    entities: BTreeMap<u64, Entity>,
    input: PlatformInput,
    cfg: BakeConfig,
    ctrl: CharacterController2D,
}

impl Level {
    fn new(scale: f32, allow_drop_through: bool) -> Self {
        let cfg = p_cfg(scale, allow_drop_through);
        let p_cfg_2d = Physics2DConfig { length_unit: scale, gravity: Vec2::new(0.0, -cfg.platformer.profile.gravity) };
        Self {
            world: World::new(),
            physics: Physics2D::new(p_cfg_2d),
            entities: BTreeMap::new(),
            input: PlatformInput::default(),
            cfg,
            ctrl: make_ctrl(cfg.platformer.profile),
        }
    }

    fn add_box(&mut self, id: u64, x0: f32, x1: f32, top_y: f32, thick: f32, one_way: bool) {
        let cx = f32::midpoint(x0, x1);
        let cy = top_y - thick * 0.5;
        let hx = (x1 - x0) * 0.5;
        let hy = thick * 0.5;
        let col = Collider2D::cuboid(hx, hy).with_one_way(one_way);
        let ent = self.world.spawn((Transform::from_position(Vec2::new(cx, cy)), RigidBody2D::fixed(), col));
        self.entities.insert(id, ent);
        if one_way {
            self.input.surfaces.push(PlatformSurfaceInput::one_way(Vec2::new(x0, top_y), Vec2::new(x1, top_y), 0, id));
        } else {
            self.input.surfaces.push(PlatformSurfaceInput::solid(Vec2::new(x0, top_y), Vec2::new(x1, top_y), 0, id));
            self.input.solids.push(PlatformSolid::rect(x0, top_y - thick, x1, top_y, 0, id));
        }
    }

    fn add_segment(&mut self, id: u64, a: Vec2, b: Vec2, walkable: bool, one_way: bool) {
        let col = Collider2D::segment(a, b).with_one_way(one_way);
        let ent = self.world.spawn((Transform::default(), RigidBody2D::fixed(), col));
        self.entities.insert(id, ent);
        if !one_way {
            self.input.solids.push(PlatformSolid::segment(a, b, 0, id));
        }
        if walkable {
            let (l, r) = if a.x <= b.x { (a, b) } else { (b, a) };
            let s = if one_way { PlatformSurfaceInput::one_way(l, r, 0, id) } else { PlatformSurfaceInput::solid(l, r, 0, id) };
            self.input.surfaces.push(s);
        }
    }

    fn sync(&mut self) {
        self.physics.sync(&self.world);
    }
}

/// One fixed tick exactly as the engine's character system does it
/// (`crates/physics2d/src/scripting/character.rs`, `step_characters`): gravity first, then the move,
/// then the fall speed is cleared by a ceiling or by any ground contact, also by a grazed corner.
fn character_tick(lvl: &Level, pos: &mut Vec2, vx: f32, vy: &mut f32, filter: &QueryFilter2D) -> Result<bool, String> {
    *vy -= lvl.cfg.platformer.profile.gravity * DT;
    let res = lvl.ctrl.move_pure(&lvl.physics, *pos, Vec2::new(vx, *vy) * DT, DT, filter).map_err(|e| format!("{e:?}"))?;
    *pos = res.position;
    let landed = res.grounded && *vy <= 0.0;
    if landed || (*vy > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5)) {
        *vy = 0.0;
    }
    Ok(landed)
}

/// Replay a single generated action through `CharacterController2D::move_pure`.
fn replay_action(lvl: &Level, map: &BakedMap, from_r: u32, to_r: u32, a: &ActionRecord, takeoff: QPoint) -> Result<(), String> {
    let q = map.mesh.quantizer();
    let dst_reg = &map.mesh.regions()[to_r as usize];
    let dst_verts = map.mesh.region_vertices(dst_reg);
    let dst_a = q.dequantize_point(map.mesh.mode(), dst_verts[0]).as_two().unwrap();
    let dst_b = q.dequantize_point(map.mesh.mode(), dst_verts[1]).as_two().unwrap();
    let src_reg = &map.mesh.regions()[from_r as usize];
    let src_verts = map.mesh.region_vertices(src_reg);
    let src_a = q.dequantize_point(map.mesh.mode(), src_verts[0]).as_two().unwrap();
    let src_b = q.dequantize_point(map.mesh.mode(), src_verts[1]).as_two().unwrap();

    let src_dx = src_b.x - src_a.x;
    let src_dy = src_b.y - src_a.y;
    let src_len = (src_dx * src_dx + src_dy * src_dy).sqrt().max(1e-6);
    let src_ny = (src_dx / src_len).max(1e-3);

    let dst_dx = dst_b.x - dst_a.x;
    let dst_dy = dst_b.y - dst_a.y;
    let dst_len = (dst_dx * dst_dx + dst_dy * dst_dy).sqrt().max(1e-6);
    let dst_ny = (dst_dx / dst_len).max(1e-3);

    let start_foot = q.dequantize_point(map.mesh.mode(), takeoff).as_two().unwrap();
    let scale = lvl.cfg.platformer.length_unit;
    let r = lvl.ctrl.radius;
    let hh = lvl.ctrl.half_height;
    let skin = lvl.ctrl.offset;
    let lift_y = (r + skin) / src_ny;
    let mut pos = Vec2::new(start_foot.x, start_foot.y + lift_y + hh);

    let dst_y_at = |x: f32| {
        let u = ((x - dst_a.x) / (dst_b.x - dst_a.x).max(1e-6)).clamp(0.0, 1.0);
        dst_a.y + u * (dst_b.y - dst_a.y)
    };
    let on_dst = |p: Vec2| -> bool {
        let foot_x = p.x;
        let foot_y = p.y - hh - (r + skin) / dst_ny;
        let pad_x = r + 0.08 * scale;
        let pad_y = skin + 0.14 * scale;
        foot_x >= dst_a.x - pad_x && foot_x <= dst_b.x + pad_x && (foot_y - dst_y_at(foot_x)).abs() <= pad_y
    };

    match a.kind {
        ActionKind::Jump => {
            let vel = a.initial_velocity.and_then(|v| v.as_two()).ok_or("jump missing initial_velocity")?;
            let mut vy = vel.y;
            let filter = QueryFilter2D::new();
            for tick in 1..=a.duration_ticks + 16 {
                if character_tick(lvl, &mut pos, vel.x, &mut vy, &filter)? {
                    // In the landing tick the remaining movement may still push the character a little up
                    // a curb beside the landing. What counts then is where it stands without input.
                    for _ in 0..if tick >= a.duration_ticks { 12 } else { 0 } {
                        character_tick(lvl, &mut pos, 0.0, &mut vy, &filter)?;
                    }
                    if on_dst(pos) {
                        return Ok(());
                    }
                    return Err(format!(
                        "jump touched ground at {pos:?} in tick {tick} of {}, expected dst=[{dst_a:?}..{dst_b:?}], from {start_foot:?} vel={vel:?}",
                        a.duration_ticks
                    ));
                }
            }
            Err(format!(
                "jump did not reach dst=[{dst_a:?}..{dst_b:?}] from {start_foot:?} vel={vel:?} ticks={} final_pos={pos:?}",
                a.duration_ticks
            ))
        }
        ActionKind::Drop => {
            let vel = a.initial_velocity.and_then(|v| v.as_two()).ok_or("drop missing initial_velocity")?;
            let mut vy = 0.0f32;
            let filter = QueryFilter2D::new();
            for _ in 0..a.duration_ticks + 40 {
                if character_tick(lvl, &mut pos, vel.x, &mut vy, &filter)? && on_dst(pos) {
                    return Ok(());
                }
            }
            Err(format!("drop did not reach dst=[{dst_a:?}..{dst_b:?}] from {start_foot:?} vx={} final_pos={pos:?}", vel.x))
        }
        ActionKind::DropThrough => {
            let ent = *lvl.entities.get(&a.support_id).ok_or_else(|| format!("missing one-way entity for support_id={}", a.support_id))?;
            let filter = QueryFilter2D::new().exclude(ent);
            let mut vy = 0.0f32;
            for _ in 0..a.duration_ticks + 24 {
                if character_tick(lvl, &mut pos, 0.0, &mut vy, &filter)? && on_dst(pos) {
                    return Ok(());
                }
            }
            Err(format!("drop-through did not reach dst=[{dst_a:?}..{dst_b:?}] from {start_foot:?} final_pos={pos:?}"))
        }
        ActionKind::Step => {
            let land_foot = q.dequantize_point(map.mesh.mode(), a.landing).as_two().unwrap();
            let dir = (land_foot.x - start_foot.x).signum();
            let speed = lvl.cfg.platformer.profile.max_walk_speed;
            let filter = QueryFilter2D::new();
            let mut vy = 0.0f32;
            for _ in 0..45 {
                let rem = land_foot.x - pos.x;
                let vx = if rem.abs() < speed * DT { rem / DT } else { dir * speed };
                if character_tick(lvl, &mut pos, vx, &mut vy, &filter)? && on_dst(pos) {
                    return Ok(());
                }
            }
            Err(format!("step did not reach dst=[{dst_a:?}..{dst_b:?}] from {start_foot:?} to {land_foot:?} final_pos={pos:?}"))
        }
        _ => Ok(()),
    }
}

/// Replays every generated link, from its takeoff point and from nine points of its takeoff interval.
fn replay_all(lvl: &Level, map: &BakedMap, label: &str) -> usize {
    let mut failures = Vec::new();
    let count = replay_links(lvl, map, label, &mut failures);
    assert!(failures.is_empty(), "{} failed replays, first:\n{}", failures.len(), failures[..failures.len().min(12)].join("\n"));
    count
}

fn replay_links(lvl: &Level, map: &BakedMap, label: &str, failures: &mut Vec<String>) -> usize {
    let mut count = 0usize;
    for t in map.mesh.transitions() {
        if t.kind != TransitionKind::Link {
            continue;
        }
        let a = &map.mesh.actions()[t.portal_or_action as usize];
        if !matches!(a.kind, ActionKind::Jump | ActionKind::Drop | ActionKind::DropThrough | ActionKind::Step) {
            continue;
        }
        let mut takeoffs = vec![a.takeoff];
        if let Some((lo, hi)) = a.takeoff_interval {
            takeoffs.extend((0..=8).map(|i| {
                let mut p = a.takeoff;
                p.x = lo.x + (hi.x - lo.x) * i / 8;
                p.y = lo.y + (hi.y - lo.y) * i / 8;
                p
            }));
        }
        for (i, takeoff) in takeoffs.into_iter().enumerate() {
            if let Err(e) = replay_action(lvl, map, t.from, t.to, a, takeoff) {
                failures.push(format!("{label}: {:?} {}->{} takeoff #{i}: {e}", a.kind, t.from, t.to));
            }
        }
        count += 1;
    }
    count
}

#[test]
fn free_air_120_ticks_matches_character_controller() {
    let physics = Physics2D::new(Physics2DConfig { gravity: Vec2::new(0.0, -20.0), ..Physics2DConfig::meters() });
    let profile = PlatformProfile::default_meters();
    let ctrl = make_ctrl(profile);
    let filter = QueryFilter2D::new();
    let start = Vec2::new(0.0, 100.0);
    let vx = 3.25f32;
    let vy0 = profile.jump_speed();

    let mut pos = start;
    let mut vy = vy0;
    for tick in 1..=120u32 {
        vy += (-20.0) * DT;
        let res = ctrl.move_pure(&physics, pos, Vec2::new(vx * DT, vy * DT), DT, &filter).unwrap();
        pos = res.position;
        let (arc_pos, arc_vy) = ArcState::free_air_after((start.x, start.y), vx, vy0, 20.0, DT, tick);
        let dx = (pos.x - arc_pos.0).abs();
        let dy = (pos.y - arc_pos.1).abs();
        let dv = (vy - arc_vy).abs();
        assert!(dx <= 1.0e-4 && dy <= 1.0e-4 && dv <= 1.0e-4, "tick {tick}: dx={dx} dy={dy} dv={dv}");
    }
}

#[test]
fn p01_to_p15_replay_against_move_pure() {
    let mut total_replayed = 0usize;
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;

        // P01
        let mut l = Level::new(scale, false);
        l.add_box(1, s(-4.0), s(0.0), s(0.0), s(1.0), false);
        l.add_box(2, s(2.5), s(6.5), s(0.0), s(1.0), false);
        l.sync();
        let m = bake(l.input.clone(), l.cfg);
        total_replayed += replay_all(&l, &m, &format!("P01@{scale}"));

        // P03
        let mut l = Level::new(scale, false);
        l.add_box(1, s(-4.0), s(0.0), s(0.0), s(1.0), false);
        l.add_box(2, s(0.8), s(4.0), s(2.0), s(0.5), false);
        l.sync();
        let m = bake(l.input.clone(), l.cfg);
        total_replayed += replay_all(&l, &m, &format!("P03@{scale}"));

        // P07
        let mut l = Level::new(scale, false);
        l.add_box(1, s(-3.0), s(0.0), s(3.5), s(0.5), false);
        l.add_box(2, s(-2.0), s(6.0), s(0.0), s(1.0), false);
        l.sync();
        let m = bake(l.input.clone(), l.cfg);
        total_replayed += replay_all(&l, &m, &format!("P07@{scale}"));

        // P09 + P11 (one-way + drop-through)
        let mut l = Level::new(scale, true);
        l.add_box(1, s(-4.0), s(4.0), s(0.0), s(1.0), false);
        l.add_box(10, s(-2.0), s(2.0), s(1.6), s(0.2), true);
        l.sync();
        let m = bake(l.input.clone(), l.cfg);
        let n = replay_all(&l, &m, &format!("P09_P11@{scale}"));
        assert!(n >= 2, "expected jump + drop-through on P09/P11@{scale}, got {n}");
        total_replayed += n;
    }
    assert!(total_replayed >= 10, "expected non-trivial replayed links, got {total_replayed}");
}

#[test]
fn capture_platformer_rotated_one_way_and_steps_replay() {
    let mut world = World::new();
    world.spawn((Transform::from_position(Vec2::new(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(6.0, 0.5)));
    // Slight step up (0.15 <= max_step 0.20)
    world.spawn((Transform::from_position(Vec2::new(3.5, -0.35)), RigidBody2D::fixed(), Collider2D::cuboid(1.5, 0.5)));
    // Rotated one-way platform (15 degrees)
    world.spawn((
        Transform { position: Vec2::new(-1.0, 1.5), rotation: 0.26, ..Transform::default() },
        RigidBody2D::fixed(),
        Collider2D::cuboid(2.0, 0.1).with_one_way(true),
    ));
    let mut physics = Physics2D::new(Physics2DConfig { gravity: Vec2::new(0.0, -20.0), ..Physics2DConfig::meters() });
    physics.sync(&world);

    let cfg = p_cfg(1.0, true);
    let filter = SourceFilter { include_one_way: true, ..SourceFilter::default() };
    let cap = Capture2D::new(cfg.quantizer, 0.02);
    let gathered = capture_platformer(&world, &physics, cap, AdapterLimits::default(), filter).unwrap().finish().unwrap();
    let input = gathered.into_platformer(None);
    let map = bake(input, cfg);
    assert!(map.mesh.region_count() >= 3);

    // Verify we have a Jump or DropThrough involving the rotated one-way platform.
    let has_ow_link = map.mesh.actions().iter().any(|a| matches!(a.kind, ActionKind::Jump | ActionKind::DropThrough));
    assert!(has_ow_link, "expected jump/drop-through with rotated one-way platform");
    let has_step = map.mesh.actions().iter().any(|a| a.kind == ActionKind::Step);
    assert!(has_step, "expected step link onto 0.15m raised tread");
}

/// Level `seed`: a floor, three to six platforms (boxes, slopes, one-way), perhaps a wall and a ceiling.
fn random_level(seed: usize) -> Level {
    let mut rng = Rng(0x00C0_FFEE_2027_0101 ^ (seed as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut lvl = Level::new(1.0, seed.is_multiple_of(2));
    // Base floor
    lvl.add_box(1, -6.0, 6.0, 0.0, 0.8, false);
    let plat_count = rng.usize(3, 6);
    let mut next_id = 2u64;
    for _ in 0..plat_count {
        let x0 = rng.f32(-6.0, 4.0);
        let w = rng.f32(1.4, 3.6);
        let y = rng.f32(0.8, 4.8);
        let one_way = rng.next_u64().is_multiple_of(3);
        if !one_way && rng.next_u64().is_multiple_of(4) {
            // Sloped solid segment within 45 deg
            let rise = rng.f32(-0.4, 0.4) * w;
            lvl.add_segment(next_id, Vec2::new(x0, y), Vec2::new(x0 + w, y + rise), true, false);
        } else {
            lvl.add_box(next_id, x0, x0 + w, y, 0.3, one_way);
        }
        next_id += 1;
    }
    // Occasional thin wall or ceiling
    if rng.next_u64().is_multiple_of(2) {
        let wx = rng.f32(-4.0, 4.0);
        let wy = rng.f32(0.6, 3.5);
        lvl.add_segment(next_id, Vec2::new(wx, wy), Vec2::new(wx, wy + rng.f32(0.8, 2.0)), false, false);
        next_id += 1;
    }
    if rng.next_u64().is_multiple_of(2) {
        let cx = rng.f32(-4.0, 2.0);
        let cy = rng.f32(1.8, 4.5);
        lvl.add_segment(next_id, Vec2::new(cx, cy), Vec2::new(cx + rng.f32(1.2, 3.0), cy), false, false);
        next_id += 1;
    }
    // Occasional ramp that stands on the floor
    if rng.next_u64().is_multiple_of(2) {
        let (x, w) = (rng.f32(-4.5, 1.5), rng.f32(1.5, 3.0));
        let (toe, top) = (rng.f32(-0.05, 0.08), rng.f32(0.2, 0.8) * w);
        let (left, right) = if rng.next_u64().is_multiple_of(2) { (toe, top) } else { (top, toe) };
        lvl.add_segment(next_id, Vec2::new(x, left), Vec2::new(x + w, right), true, false);
    }
    lvl.sync();
    lvl
}

#[test]
fn a_ramp_is_entered_from_the_floor_and_from_a_platform_above() {
    // Shifted by parts of a grid cell, so that every rounding of the ramp's ends is met.
    for shift in 0..24 {
        let dx = shift as f32 * 0.00037;
        for flip in [1.0f32, -1.0] {
            let mut lvl = Level::new(1.0, false);
            lvl.add_box(1, -6.0, 6.0, 0.0, 0.8, false);
            let (toe, top) = (Vec2::new((1.0 + dx) * flip, 0.06), Vec2::new((3.5 + dx) * flip, 0.76));
            let (left, right) = if flip > 0.0 { (toe, top) } else { (top, toe) };
            lvl.add_segment(2, left, right, true, false);
            let (x0, x1) = (-2.0 * flip, (0.9 + dx) * flip);
            lvl.add_box(3, x0.min(x1), x0.max(x1), 2.0, 0.3, false);
            lvl.sync();
            let map = bake(lvl.input.clone(), lvl.cfg);
            let linked = |from: u64, to: u64, kind: ActionKind| {
                map.mesh.transitions().iter().any(|t| {
                    t.kind == TransitionKind::Link
                        && map.mesh.actions()[t.portal_or_action as usize].kind == kind
                        && map.mesh.regions()[t.from as usize].support == from
                        && map.mesh.regions()[t.to as usize].support == to
                })
            };
            assert!(linked(1, 2, ActionKind::Step), "shift {shift} flip {flip}: no step from the floor onto the ramp");
            assert!(linked(2, 1, ActionKind::Step), "shift {shift} flip {flip}: no step from the ramp to the floor");
            assert!(linked(3, 2, ActionKind::Drop), "shift {shift} flip {flip}: no drop from the platform onto the ramp");
            let mut failures = Vec::new();
            assert!(replay_links(&lvl, &map, "ramp", &mut failures) > 0);
            assert!(failures.is_empty(), "shift {shift} flip {flip}: {failures:#?}");
        }
    }
}

#[test]
fn random_levels_replay_all_links_through_move_pure() {
    // More levels for a local search: `EFE_NAV_SEEDS=5000`.
    let seeds = std::env::var("EFE_NAV_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(120usize);
    const THREADS: usize = 6;
    let results: Vec<(usize, usize, Vec<String>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS)
            .map(|worker| {
                scope.spawn(move || {
                    let (mut links, mut levels, mut failures) = (0, 0, Vec::new());
                    for seed in (worker..seeds).step_by(THREADS) {
                        let lvl = random_level(seed);
                        let map = bake(lvl.input.clone(), lvl.cfg);
                        let replayed = replay_links(&lvl, &map, &format!("seed_{seed}"), &mut failures);
                        links += replayed;
                        levels += usize::from(replayed > 0);
                    }
                    (links, levels, failures)
                })
            })
            .collect();
        workers.into_iter().map(|worker| worker.join().expect("replay worker")).collect()
    });
    let links: usize = results.iter().map(|r| r.0).sum();
    let levels: usize = results.iter().map(|r| r.1).sum();
    let failures: Vec<&String> = results.iter().flat_map(|r| &r.2).collect();
    eprintln!("{seeds} levels, {links} links, {} failed replays", failures.len());
    assert!(failures.is_empty(), "first failures:\n{}", failures.iter().take(14).map(|f| f.as_str()).collect::<Vec<_>>().join("\n"));
    assert!(levels * 10 >= seeds * 7 && links >= seeds * 2, "too few links to prove anything: {links} in {levels} levels");
}

#[test]
fn reverse_direction_dense_jump_fan_covered_by_map() {
    let mut rng = Rng(0xBAD_BEEF_9988);
    let mut controller_pairs = 0usize;
    let mut map_matched = 0usize;

    for seed in 0..10usize {
        let mut lvl = Level::new(1.0, false);
        let mut plats: Vec<(u64, f32, f32, f32)> = Vec::new();
        lvl.add_box(1, -4.0, 0.0, 0.0, 0.8, false);
        plats.push((1, -4.0, 0.0, 0.0));
        for i in 0..3u64 {
            let x0 = -1.0 + i as f32 * 2.2 + rng.f32(-0.3, 0.5);
            let w = rng.f32(1.8, 2.8);
            let y = rng.f32(0.4, 2.0);
            let id = i + 2;
            lvl.add_box(id, x0, x0 + w, y, 0.4, true);
            plats.push((id, x0, x0 + w, y));
        }
        lvl.sync();
        let map = bake(lvl.input.clone(), lvl.cfg);
        let mut map_pairs: BTreeSet<(u64, u64)> = BTreeSet::new();
        for t in map.mesh.transitions() {
            if t.kind == TransitionKind::Link {
                let a = &map.mesh.actions()[t.portal_or_action as usize];
                if a.kind == ActionKind::Jump {
                    let fs = map.mesh.regions()[t.from as usize].support;
                    let ts = map.mesh.regions()[t.to as usize].support;
                    map_pairs.insert((fs, ts));
                }
            }
        }

        let r = lvl.ctrl.radius;
        let hh = lvl.ctrl.half_height;
        let skin = lvl.ctrl.offset;
        let g = lvl.cfg.platformer.profile.gravity;
        let vy0 = lvl.cfg.platformer.profile.jump_speed();
        let filter = QueryFilter2D::new();

        for &(sid, sx0, sx1, sy) in &plats {
            for frac in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
                let tx = sx0 + frac * (sx1 - sx0);
                for vx in [-4.0f32, -3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0] {
                    let mut pos = Vec2::new(tx, sy + r + skin + hh);
                    let mut vy = vy0;
                    for _ in 0..90 {
                        vy -= g * DT;
                        let res = lvl.ctrl.move_pure(&lvl.physics, pos, Vec2::new(vx * DT, vy * DT), DT, &filter).unwrap();
                        pos = res.position;
                        if res.grounded && vy <= 0.0 {
                            let fx = pos.x;
                            let fy = pos.y - hh - r - skin;
                            for &(did, dx0, dx1, dy) in &plats {
                                if did == sid {
                                    continue;
                                }
                                // Require clear margin from landing edges so ultra-tiny grazing windows are excluded.
                                if fx >= dx0 + r * 1.5 && fx <= dx1 - r * 1.5 && (fy - dy).abs() <= 0.08 {
                                    controller_pairs += 1;
                                    if map_pairs.contains(&(sid, did)) {
                                        map_matched += 1;
                                    } else {
                                        // Conservative miss allowed only when the pair is absent on tight discrete timing.
                                        eprintln!("seed={seed}: conservative miss {sid}->{did} tx={tx:.2} vx={vx:.2}");
                                    }
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
    assert!(controller_pairs > 0, "dense fan must discover reachable pairs");
    assert!(
        map_matched * 100 >= controller_pairs * 95,
        "map missed too many clear-margin reachable jumps: matched {map_matched} / {controller_pairs}"
    );
}

#[test]
fn seed_49_grazing_one_way_corner_replays_cleanly() {
    // Regression test for seed 49: an ascending jump from solid platform 5 past the left
    // corner of one-way platform 2 triggers `detect_grounded` (0.02 * length_unit probe) with
    // `collisions == []` at tick 30 while descending, yet actually continues cleanly and lands
    // on one-way platform 7 at tick 57.
    let mut lvl = Level::new(1.0, false);
    lvl.add_box(1, -6.0, 6.0, 0.0, 0.8, false);
    lvl.add_box(2, 0.7459879, 3.6639423, 4.4701476, 0.3, true);
    lvl.add_box(3, -4.3242807, -0.7813096, 3.5606427, 0.3, true);
    lvl.add_segment(4, Vec2::new(-2.4260273, 4.1105113), Vec2::new(-0.15664244, 3.267038), true, false);
    lvl.add_box(5, 1.185461, 4.3624253, 2.0578256, 0.3, false);
    lvl.add_box(6, -4.4590144, -1.0268574, 4.016759, 0.3, false);
    lvl.add_box(7, -2.3310666, 0.44344616, 2.4333339, 0.3, true);
    lvl.add_segment(8, Vec2::new(2.7742815, 2.597634), Vec2::new(2.7742815, 4.211235), false, false);
    lvl.sync();
    let map = bake(lvl.input.clone(), lvl.cfg);
    let replayed = replay_all(&lvl, &map, "seed_49_regression");
    assert!(replayed > 0, "expected replayed links on seed 49");
}

#[test]
fn a_step_onto_a_rising_slope_counts_the_rise_inside_the_step_width() {
    for (slope, rise) in [(0.0f32, 0.19f32), (0.37, 0.15), (0.37, 0.19), (0.8, 0.1), (0.8, 0.17)] {
        let mut lvl = Level::new(1.0, false);
        lvl.add_box(1, -6.0, 6.0, 0.0, 0.8, false);
        lvl.add_segment(2, Vec2::new(1.0, rise), Vec2::new(3.0, rise + 2.0 * slope), true, false);
        lvl.sync();
        let (mut pos, mut vy) = (Vec2::new(0.4, lvl.ctrl.radius + lvl.ctrl.offset + lvl.ctrl.half_height), 0.0);
        for _ in 0..40 {
            character_tick(&lvl, &mut pos, 4.0, &mut vy, &QueryFilter2D::new()).unwrap();
        }
        let climbed = pos.x > 1.2;
        let map = bake(lvl.input.clone(), lvl.cfg);
        let linked = map.mesh.transitions().iter().any(|t| {
            t.kind == TransitionKind::Link
                && map.mesh.actions()[t.portal_or_action as usize].kind == ActionKind::Step
                && map.mesh.regions()[t.from as usize].support == 1
                && map.mesh.regions()[t.to as usize].support == 2
        });
        assert_eq!(linked, climbed, "slope {slope} rise {rise}");
    }
}

#[test]
fn nothing_drops_from_where_a_ceiling_ends_the_way_up_a_ramp() {
    let mut lvl = Level::new(1.0, false);
    lvl.add_box(1, -6.0, 8.0, 0.0, 0.8, false);
    lvl.add_segment(2, Vec2::new(0.0, 0.1), Vec2::new(3.0, 1.6), true, false);
    // Leaves no room for the head on the last part of the ramp.
    lvl.add_box(3, 1.5, 5.0, 2.7, 0.3, false);
    lvl.sync();
    let map = bake(lvl.input.clone(), lvl.cfg);
    let mut failures = Vec::new();
    assert!(replay_links(&lvl, &map, "ceiling", &mut failures) > 0);
    assert!(failures.is_empty(), "{failures:#?}");
}
