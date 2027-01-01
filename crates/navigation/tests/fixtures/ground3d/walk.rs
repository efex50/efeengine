//! Real `physics3d` capsule-character walking harness for 3D ground navigation paths.

#![allow(dead_code)]

use std::fmt::Write as _;

use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::{Engine, EngineConfig, Transform3D};
use efeengine_navigation::{
    AgentProfile, FilterId, GroundBakeSettings, NavExtent, NavFilter, NavMesh, NavPath, NavPoint, PathQuery, SearchScratch, SourceFlags,
    SurfaceRole, Triangle3, find_path_blocking,
};
use efeengine_physics3d::{CharacterController3D, Collider3D, ColliderShape3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

/// Fixed simulation tick used across all walking proofs (60 Hz).
pub const DT: f32 = 1.0 / 60.0;
/// Walking speed used for 3D ground walks (m/s). `AgentProfile` carries no speed field; this
/// matches `PlatformProfile::default_meters().max_walk_speed`.
pub const WALK_SPEED: f32 = 4.0;
/// Horizontal distance within which an intermediate path point counts as reached.
/// Tighter than `GOAL_RADIUS` (0.35 m) so a character walking at 4 m/s (0.067 m/tick) follows
/// corners closely instead of cutting into low overhangs cleared by `radius + skin`.
pub const WAYPOINT_RADIUS: f32 = 0.15;
/// Vertical tolerance for passing an intermediate path point (matches `agents/geometry.rs`).
pub const WAYPOINT_V_TOL: f32 = 1.0;
/// Horizontal distance within which the final goal counts as reached.
pub const GOAL_RADIUS: f32 = 0.35;

/// Build a [`CharacterController3D`] matching the physical dimensions and limits of `profile`.
/// `snap_to_ground` stays at `CharacterController3D::default().snap_to_ground` (`Some(0.25)`)
/// because `AgentProfile` has no snap field.
pub fn make_controller(profile: AgentProfile) -> CharacterController3D {
    let half_height = ((profile.height - 2.0 * profile.radius) * 0.5).max(0.0);
    CharacterController3D {
        half_height,
        radius: profile.radius,
        max_slope_climb_angle: profile.max_slope_radians,
        min_slope_slide_angle: profile.max_slope_radians,
        step_height: if profile.max_step > 0.0 { Some(profile.max_step) } else { None },
        step_min_width: profile.min_step_width,
        step_include_dynamic: false,
        offset: profile.skin,
        ..CharacterController3D::default()
    }
}

/// Build a `Physics3D` world containing the exact non-excluded triangles of `tris` as a single
/// fixed trimesh collider, synced without stepping.
pub fn build_physics(tris: &[Triangle3]) -> Physics3D {
    let mut vertices = Vec::with_capacity(tris.len() * 3);
    let mut indices = Vec::with_capacity(tris.len());
    for tri in tris {
        if tri.role == SurfaceRole::Excluded {
            continue;
        }
        let base = vertices.len() as u32;
        vertices.push(tri.a);
        vertices.push(tri.b);
        vertices.push(tri.c);
        indices.push([base, base + 1, base + 2]);
    }
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d plugin");
    engine.world_mut().spawn((Transform3D::default(), RigidBody3D::fixed(), Collider3D::trimesh(vertices, indices)));
    // Run one zero-dt frame so `PreUpdate` `physics3d_sync` inserts the collider and builds the BVH.
    engine.run_frames(1, 0.0);
    engine.resources_mut().remove::<Physics3D>().expect("Physics3D resource")
}

/// Advance the character by exactly one 60 Hz engine tick.
///
/// Copies `crates/physics3d/src/scripting/character.rs`, `step_characters` (lines 116-128):
/// gravity is integrated first, then `move_character_pure` runs, then vertical speed is cleared
/// on a ceiling hit (when rising) or on walkable ground contact (when falling or stationary).
pub fn character_tick(
    physics: &Physics3D,
    ctrl: &CharacterController3D,
    pos: &mut Vec3,
    vel_xz: Vec3,
    vel_y: &mut f32,
    filter: &QueryFilter3D,
) -> Result<bool, String> {
    let gravity_y = physics.gravity().y;
    *vel_y += gravity_y * DT;
    let desired = Vec3::new(vel_xz.x, *vel_y, vel_xz.z) * DT;
    let res = physics.move_character_pure(ctrl, *pos, desired, DT, filter).map_err(|e| format!("{e:?}"))?;
    if *vel_y > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5) {
        *vel_y = 0.0;
    }
    if res.grounded && *vel_y <= 0.0 {
        *vel_y = 0.0;
    }
    *pos = res.position;
    Ok(res.grounded)
}

/// Convert capsule center position to feet position along `+Y`.
#[inline]
pub fn center_to_feet(ctrl: &CharacterController3D, center: Vec3) -> Vec3 {
    center - Vec3::Y * (ctrl.half_height + ctrl.radius + ctrl.offset)
}

/// Place the capsule standing on the walkable source surface closest to `feet.y` at `(feet.x, feet.z)`.
///
/// Uses a short downward raycast (within `profile.max_step + 0.3` above/below `feet.y`) so a spawn
/// on a ramp or stair tread starts resting on the actual triangle rather than intersecting it.
pub fn spawn_center(physics: &Physics3D, ctrl: &CharacterController3D, profile: AgentProfile, feet: Vec3) -> Result<Vec3, String> {
    let up_probe = (profile.max_step + 0.25).min(profile.height * 0.5).max(0.25);
    let max_dist = up_probe + profile.max_step + 0.45;
    let origin = Vec3::new(feet.x, feet.y + up_probe, feet.z);
    let cos_max = profile.max_slope_radians.cos() - 1e-3;
    let filter = QueryFilter3D::new();
    let hits = physics.cast_ray_all(origin, -Vec3::Y, max_dist, true, &filter);
    let best =
        hits.into_iter().filter(|h| h.normal.y >= cos_max).min_by(|a, b| (a.point.y - feet.y).abs().total_cmp(&(b.point.y - feet.y).abs()));
    let base_y = if let Some(hit) = best {
        let ny = hit.normal.y.max(0.1);
        hit.point.y + (ctrl.radius + ctrl.offset) / ny + ctrl.half_height
    } else {
        feet.y + ctrl.half_height + ctrl.radius + ctrl.offset
    };
    // On stairs a point near a riser can sit directly above the lower tread while the capsule's
    // hemisphere rests on the higher tread's nosing. Raise vertically in small steps until the
    // real capsule is clear of solid geometry (within the step/cell lift promised by the baker).
    let shape = ColliderShape3D::Capsule { half_height: ctrl.half_height, radius: ctrl.radius };
    let max_lift = profile.max_step + 0.15;
    let steps = (max_lift / 0.005).ceil() as usize;
    for i in 0..=steps {
        let cand = Vec3::new(feet.x, base_y + i as f32 * 0.005, feet.z);
        let hits = physics.intersect_shape(&shape, cand, Quat::IDENTITY, &filter).map_err(|e| format!("{e:?}"))?;
        if hits.is_empty() {
            return Ok(cand);
        }
    }
    Err(format!("spawn capsule overlaps geometry at ({:.3}, {:.3}, {:.3}) for base_y={base_y:.3}", feet.x, feet.y, feet.z))
}

/// Compute a path on `mesh` using generous vertical extent suitable for multi-floor test scenes.
pub fn find_path(mesh: &NavMesh, start: Vec3, goal: Vec3) -> Option<NavPath> {
    let snap = mesh.clone().snapshot();
    let q = PathQuery::new(
        mesh.map_id(),
        NavPoint::Three(start),
        NavPoint::Three(goal),
        FilterId::INVALID,
        NavExtent { horizontal: 0.6, up: 0.8, down: 0.8 },
    );
    let scratch = SearchScratch::with_capacity(16_384, 2048).expect("scratch");
    let mut path = NavPath::with_capacity(2048, 4096, 64);
    find_path_blocking(snap, q, NavFilter::all(), scratch, &mut path).ok()?;
    Some(path)
}

/// Summary of a completed walk.
#[derive(Clone, Copy, Debug)]
pub struct WalkStats {
    pub ticks: usize,
    pub max_ticks: usize,
    pub final_feet: Vec3,
}

/// Vertical tolerance at the final goal: large enough for stair/voxel elevation mismatch
/// (up to `max_step` plus a small margin) while small enough to reject standing on another floor.
#[inline]
pub fn goal_v_tol(profile: AgentProfile) -> f32 {
    profile.max_step.max(0.25) + 0.15
}

/// Walk `path` with the real `physics3d` capsule controller.
///
/// Steers only along the horizontal direction to the next path point at `WALK_SPEED`, with gravity
/// always enabled, zero teleporting and zero position correction.
pub fn walk_path(
    scene_name: &str,
    seed: u64,
    physics: &Physics3D,
    ctrl: &CharacterController3D,
    profile: AgentProfile,
    path: &NavPath,
) -> Result<WalkStats, String> {
    let pts = path.points();
    if pts.is_empty() {
        return Err(format!("scene={scene_name} seed={seed}: empty path"));
    }
    let start = pts[0].position.as_three().expect("3d start");
    let goal = pts[pts.len() - 1].position.as_three().expect("3d goal");
    let mut pos = spawn_center(physics, ctrl, profile, start)?;
    let mut vel_y = 0.0f32;
    let mut grounded = true;
    let mut cursor = usize::from(pts.len() > 1);
    let ideal_time = path.length / WALK_SPEED;
    let max_time = 3.0 * ideal_time + 2.0;
    let max_ticks = (max_time / DT).ceil() as usize;
    let filter = QueryFilter3D::new();
    let v_tol = goal_v_tol(profile);

    for tick in 0..max_ticks {
        let feet = center_to_feet(ctrl, pos);
        while cursor + 1 < pts.len() {
            let t = pts[cursor].position.as_three().expect("3d pt");
            let h = ((feet.x - t.x).powi(2) + (feet.z - t.z).powi(2)).sqrt();
            if h <= WAYPOINT_RADIUS && (feet.y - t.y).abs() <= WAYPOINT_V_TOL {
                cursor += 1;
            } else {
                break;
            }
        }
        let target = pts[cursor].position.as_three().expect("3d target");
        let dx = target.x - feet.x;
        let dz = target.z - feet.z;
        let h_dist = (dx * dx + dz * dz).sqrt();
        if cursor + 1 == pts.len() && h_dist <= GOAL_RADIUS && (feet.y - goal.y).abs() <= v_tol {
            return Ok(WalkStats { ticks: tick, max_ticks, final_feet: feet });
        }
        let vel_xz = if h_dist > 1e-5 { Vec3::new(dx / h_dist * WALK_SPEED, 0.0, dz / h_dist * WALK_SPEED) } else { Vec3::ZERO };
        grounded = character_tick(physics, ctrl, &mut pos, vel_xz, &mut vel_y, &filter)?;
    }

    let final_feet = center_to_feet(ctrl, pos);
    let target = pts[cursor].position.as_three().expect("3d target");
    let mut msg = String::new();
    let _ = writeln!(
        msg,
        "WALK FAILED scene={scene_name} seed={seed} ticks={max_ticks} len={:.3} cursor={cursor}/{} grounded={grounded} vel_y={vel_y:.3}",
        path.length,
        pts.len()
    );
    let _ = writeln!(msg, "  start=({:.3}, {:.3}, {:.3}) goal=({:.3}, {:.3}, {:.3})", start.x, start.y, start.z, goal.x, goal.y, goal.z);
    let _ = writeln!(
        msg,
        "  stuck_feet=({:.3}, {:.3}, {:.3}) target=({:.3}, {:.3}, {:.3}) h_to_goal={:.3} dy_to_goal={:.3}",
        final_feet.x,
        final_feet.y,
        final_feet.z,
        target.x,
        target.y,
        target.z,
        ((final_feet.x - goal.x).powi(2) + (final_feet.z - goal.z).powi(2)).sqrt(),
        final_feet.y - goal.y
    );
    let lo = cursor.saturating_sub(2);
    let hi = (cursor + 3).min(pts.len());
    let _ = write!(msg, "  path[{lo}..{hi}]:");
    for (i, pt) in pts[lo..hi].iter().enumerate() {
        let p = pt.position.as_three().expect("3d");
        let mark = if lo + i == cursor { "*" } else { "" };
        let _ = write!(msg, " {mark}[{}]({:.3},{:.3},{:.3})", lo + i, p.x, p.y, p.z);
    }
    Err(msg)
}

/// Parse the simple RON subset used by `examples/navigation/assets/navigation/ground3d-two-floors.navsrc`.
pub fn parse_navsrc(text: &str) -> (Vec<Triangle3>, GroundBakeSettings) {
    let stripped: String = text.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let read_f32_field = |name: &str, default: f32| -> f32 {
        let key = format!("{name}:");
        let Some(pos) = stripped.find(&key) else { return default };
        let rest = stripped[pos + key.len()..].trim_start();
        let end = rest.find([',', ')', '\n']).unwrap_or(rest.len());
        rest[..end].trim().parse::<f32>().unwrap_or(default)
    };
    let mut profile = AgentProfile::ground_default();
    profile.radius = read_f32_field("radius", profile.radius);
    profile.height = read_f32_field("height", profile.height);
    profile.max_step = read_f32_field("max_step", profile.max_step);
    let cs = read_f32_field("cell_size", 0.125);
    let ch = read_f32_field("cell_height", 0.03125);
    let settings = GroundBakeSettings::new(profile).with_cell_sizes(cs, ch);

    let parse_tuples = |marker: &str| -> Vec<String> {
        let start = stripped.find(marker).expect("marker") + marker.len();
        let rest = &stripped[start..];
        let end = rest.find(']').expect("closing bracket");
        let inner = &rest[..end];
        let mut out = Vec::new();
        let mut cur = 0;
        while let Some(o) = inner[cur..].find('(') {
            let abs_o = cur + o + 1;
            let c = inner[abs_o..].find(')').expect("closing paren");
            out.push(inner[abs_o..abs_o + c].to_string());
            cur = abs_o + c + 1;
        }
        out
    };
    let verts: Vec<Vec3> = parse_tuples("vertices: [")
        .into_iter()
        .map(|s| {
            let nums: Vec<f32> = s.split(',').map(|x| x.trim().parse::<f32>().expect("vert f32")).collect();
            Vec3::new(nums[0], nums[1], nums[2])
        })
        .collect();
    let tris: Vec<Triangle3> = parse_tuples("indices: [")
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let idx: Vec<usize> = s.split(',').map(|x| x.trim().parse::<usize>().expect("idx usize")).collect();
            Triangle3::new(verts[idx[0]], verts[idx[1]], verts[idx[2]], 0, (i + 1) as u64)
        })
        .collect();
    (tris, settings)
}

/// Check whether `SourceFlags::TWO_SIDED` triangles in a scene exist (helper for diagnostics).
pub fn has_two_sided(tris: &[Triangle3]) -> bool {
    tris.iter().any(|t| t.flags.contains(SourceFlags::TWO_SIDED))
}

/// Print tick-by-tick collisions and nearby triangles for diagnosing a failed walk (`EFE_NAV_SCENE`).
pub fn trace_walk(physics: &Physics3D, ctrl: &CharacterController3D, profile: AgentProfile, path: &NavPath, tris: &[Triangle3]) {
    let pts = path.points();
    let start = pts[0].position.as_three().expect("3d");
    let mut pos = spawn_center(physics, ctrl, profile, start).expect("spawn");
    let mut vel_y = 0.0f32;
    let mut cursor = usize::from(pts.len() > 1);
    let filter = QueryFilter3D::new();
    let gravity_y = physics.gravity().y;
    println!(
        "    TRACE spawn_feet={:?} ctrl_r={} ctrl_hh={} step={:?} min_w={} climb_deg={:.1}",
        center_to_feet(ctrl, pos),
        ctrl.radius,
        ctrl.half_height,
        ctrl.step_height,
        ctrl.step_min_width,
        ctrl.max_slope_climb_angle.to_degrees()
    );
    for tick in 0..300 {
        let feet = center_to_feet(ctrl, pos);
        while cursor + 1 < pts.len() {
            let t = pts[cursor].position.as_three().expect("3d");
            let h = ((feet.x - t.x).powi(2) + (feet.z - t.z).powi(2)).sqrt();
            if h <= WAYPOINT_RADIUS && (feet.y - t.y).abs() <= WAYPOINT_V_TOL {
                cursor += 1;
            } else {
                break;
            }
        }
        let target = pts[cursor].position.as_three().expect("3d target");
        let dx = target.x - feet.x;
        let dz = target.z - feet.z;
        let h_dist = (dx * dx + dz * dz).sqrt();
        let vel_xz = if h_dist > 1e-5 { Vec3::new(dx / h_dist * WALK_SPEED, 0.0, dz / h_dist * WALK_SPEED) } else { Vec3::ZERO };
        vel_y += gravity_y * DT;
        let desired = Vec3::new(vel_xz.x, vel_y, vel_xz.z) * DT;
        let res = physics.move_character_pure(ctrl, pos, desired, DT, &filter).expect("move");
        let cols: Vec<String> = res
            .collisions
            .iter()
            .take(4)
            .map(|c| {
                format!("n=({:.2},{:.2},{:.2})@({:.3},{:.3},{:.3})", c.normal.x, c.normal.y, c.normal.z, c.point.x, c.point.y, c.point.z)
            })
            .collect();
        let moved = res.translation.length();
        if tick < 10 || (moved < 0.02 && tick % 20 == 0) || tick == 299 {
            let f = center_to_feet(ctrl, res.position);
            println!(
                "      t={tick:03} cur={cursor} feet=({:.3},{:.3},{:.3}) d=({:.3},{:.3},{:.3}) g={} sl={} vy={vel_y:.3} cols={cols:?}",
                f.x, f.y, f.z, res.translation.x, res.translation.y, res.translation.z, res.grounded, res.is_sliding_down_slope
            );
        }
        if vel_y > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5) {
            vel_y = 0.0;
        }
        if res.grounded && vel_y <= 0.0 {
            vel_y = 0.0;
        }
        pos = res.position;
    }
    let f = center_to_feet(ctrl, pos);
    println!("    NEARBY TRIS around ({:.3},{:.3},{:.3}):", f.x, f.y, f.z);
    for (ti, t) in tris.iter().enumerate() {
        let min_x = t.a.x.min(t.b.x).min(t.c.x);
        let max_x = t.a.x.max(t.b.x).max(t.c.x);
        let min_y = t.a.y.min(t.b.y).min(t.c.y);
        let max_y = t.a.y.max(t.b.y).max(t.c.y);
        let min_z = t.a.z.min(t.b.z).min(t.c.z);
        let max_z = t.a.z.max(t.b.z).max(t.c.z);
        if f.x >= min_x - 0.6
            && f.x <= max_x + 0.6
            && f.z >= min_z - 0.6
            && f.z <= max_z + 0.6
            && f.y <= max_y + 0.5
            && f.y + profile.height >= min_y - 0.5
        {
            let n = (t.b - t.a).cross(t.c - t.a).normalize_or_zero();
            if n.y < 0.99 && n.y > -0.99 || (max_y - f.y).abs() < 0.5 || (min_y - (f.y + profile.height)).abs() < 0.4 {
                println!(
                    "      tri[{ti}] id={} n=({:.2},{:.2},{:.2}) a=({:.3},{:.3},{:.3}) b=({:.3},{:.3},{:.3}) c=({:.3},{:.3},{:.3})",
                    t.source_id, n.x, n.y, n.z, t.a.x, t.a.y, t.a.z, t.b.x, t.b.y, t.b.z, t.c.x, t.c.y, t.c.z
                );
            }
        }
    }
}
