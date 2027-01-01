//! ECS agent walking proof and reverse-direction coverage check for 3D ground navigation.

#![allow(dead_code)]

use std::f32::consts::FRAC_PI_4;
use std::fmt::Write as _;

use efeengine_core::math::Vec3;
use efeengine_core::prelude::{Engine, EngineConfig, Stage, order};
use efeengine_navigation::{
    AgentProfile, FollowerState, GroundBakeSettings, NavAgent, NavAgents, NavArrived, NavExtent, NavGoal, NavMesh, NavPathFailed, NavPoint,
    NavPosition, NavSteering, Navigation, NavigationPlugin, PathOutcome, Triangle3,
};
use efeengine_physics3d::{CharacterController3D, Physics3D, QueryFilter3D};

use super::walk::{DT, GOAL_RADIUS, WALK_SPEED, center_to_feet, character_tick, find_path, goal_v_tol, spawn_center};

#[derive(Default)]
struct EvBuf {
    arrived: bool,
    failed: Vec<NavPathFailed>,
}

/// Drive a real `physics3d` capsule strictly using an ECS `NavAgent` and `NavSteering`.
///
/// Asserts the agent ends in `FollowerState::Arrived`, emits no `NavPathFailed`, performs at most
/// 2 path searches, and arrives within `GOAL_RADIUS` horizontally and `goal_v_tol` vertically.
pub fn walk_with_ecs_agent(
    scene_name: &str,
    pair_idx: usize,
    dir_name: &str,
    mesh: &NavMesh,
    physics: &Physics3D,
    ctrl: &CharacterController3D,
    profile: AgentProfile,
    start: Vec3,
    goal: Vec3,
    ideal_len: f32,
) -> Result<u64, String> {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav plugin");
    engine.insert_resource(EvBuf::default());
    engine
        .add_system(Stage::FixedUpdate, |cx| {
            let arrived = !cx.events::<NavArrived>().is_empty();
            let failed: Vec<NavPathFailed> = cx.events::<NavPathFailed>().iter().copied().collect();
            if let Some(buf) = cx.resources.get_mut::<EvBuf>() {
                buf.arrived |= arrived;
                buf.failed.extend(failed);
            }
        })
        .order(order::LATE);

    let map = engine.resources_mut().get_mut::<Navigation>().unwrap().insert_map("walk3d", mesh.clone()).expect("insert map");
    let before_searches = engine.resources().get::<Navigation>().unwrap().stats().submitted_total;

    let mut pos = spawn_center(physics, ctrl, profile, start)?;
    let mut vel_y = 0.0f32;
    let mut grounded = true;
    let start_feet = center_to_feet(ctrl, pos);
    let ent = engine.world_mut().spawn((
        NavAgent {
            arrival_radius: GOAL_RADIUS,
            off_corridor_distance: 2.0,
            query_extent: NavExtent { horizontal: 0.6, up: 0.8, down: 0.8 },
            ..NavAgent::new(1, map)
        },
        NavPosition { feet: NavPoint::Three(start_feet), grounded },
        NavGoal { position: NavPoint::Three(goal), allow_partial: false },
    ));

    let max_time = 3.0 * (ideal_len / WALK_SPEED) + 2.5;
    let max_ticks = (max_time / DT).ceil() as usize;
    let filter = QueryFilter3D::new();
    let mut arrived = false;

    for _tick in 0..max_ticks {
        engine.run_frames(1, f64::from(DT));
        let (ev_arrived, failed_len) = {
            let buf = engine.resources().get::<EvBuf>().unwrap();
            if !buf.failed.is_empty() {
                let first = buf.failed[0];
                return Err(format!("scene={scene_name} pair={pair_idx} ({dir_name}): NavPathFailed emitted: {:?}", first.reason));
            }
            (buf.arrived, buf.failed.len())
        };
        let state = engine.resources().get::<NavAgents>().unwrap().state(ent);
        if state == Some(FollowerState::Arrived) || ev_arrived {
            let _ = failed_len;
            arrived = true;
            break;
        }
        let dir = engine.world().get::<&NavSteering>(ent).ok().and_then(|s| s.direction.as_three()).unwrap_or(Vec3::ZERO);
        let flat = Vec3::new(dir.x, 0.0, dir.z).normalize_or_zero();
        let vel_xz = flat * WALK_SPEED;
        grounded = character_tick(physics, ctrl, &mut pos, vel_xz, &mut vel_y, &filter)?;
        let feet = center_to_feet(ctrl, pos);
        if let Ok(mut np) = engine.world_mut().get::<&mut NavPosition>(ent) {
            np.feet = NavPoint::Three(feet);
            np.grounded = grounded;
        }
    }

    let searches = engine.resources().get::<Navigation>().unwrap().stats().submitted_total - before_searches;
    let final_feet = center_to_feet(ctrl, pos);
    let h_err = ((final_feet.x - goal.x).powi(2) + (final_feet.z - goal.z).powi(2)).sqrt();
    let v_err = (final_feet.y - goal.y).abs();
    let state = engine.resources().get::<NavAgents>().unwrap().state(ent);
    if !arrived || state != Some(FollowerState::Arrived) {
        return Err(format!(
            "scene={scene_name} pair={pair_idx} ({dir_name}): did not arrive (state={state:?} searches={searches} feet={final_feet:?} goal={goal:?} h_err={h_err:.3} v_err={v_err:.3})"
        ));
    }
    if searches > 2 {
        return Err(format!("scene={scene_name} pair={pair_idx} ({dir_name}): too many searches ({searches} > 2)"));
    }
    if h_err > GOAL_RADIUS + 0.15 || v_err > goal_v_tol(profile) {
        return Err(format!(
            "scene={scene_name} pair={pair_idx} ({dir_name}): arrived too far from goal (feet={final_feet:?} goal={goal:?} h_err={h_err:.3} v_err={v_err:.3})"
        ));
    }
    Ok(searches)
}

/// Check whether `feet` lies at least `margin` away horizontally from open floor edges and walls
/// above local slope/step height.
fn has_edge_and_wall_clearance(physics: &Physics3D, tris: &[Triangle3], profile: AgentProfile, margin: f32, feet: Vec3) -> bool {
    let cos_max = profile.max_slope_radians.cos() - 1e-3;
    let filter = QueryFilter3D::new();
    let max_slope_dy = margin * profile.max_slope_radians.tan();
    let max_rise = (profile.max_step * 2.0).max(max_slope_dy + 0.15);
    let probe_up = max_rise + 0.25;
    let probe_dist = probe_up + max_rise + 0.25;

    // 1. Edges: 8 points around the clearance circle must have walkable floor within slope/step bounds.
    let mut local_top = feet.y + profile.max_step;
    for k in 0..8 {
        let a = k as f32 * FRAC_PI_4;
        let px = feet.x + a.cos() * margin;
        let pz = feet.z + a.sin() * margin;
        let origin = Vec3::new(px, feet.y + probe_up, pz);
        let hits = physics.cast_ray_all(origin, -Vec3::Y, probe_dist, true, &filter);
        let Some(hit) = hits
            .into_iter()
            .filter(|h| h.normal.y >= cos_max)
            .min_by(|u, v| (u.point.y - feet.y).abs().total_cmp(&(v.point.y - feet.y).abs()))
        else {
            return false;
        };
        let dy = hit.point.y - feet.y;
        if dy.abs() > max_rise {
            return false;
        }
        if dy > 0.0 {
            local_top = local_top.max(hit.point.y);
        }
    }

    // 2. Walls and low ceilings within horizontal `margin` inside the body band above local slope/step.
    let body_lo = (feet.y + profile.max_step + 0.05).max(local_top + 0.05);
    let body_hi = feet.y + profile.height + profile.skin;
    if body_lo < body_hi {
        for tri in tris {
            let n = (tri.b - tri.a).cross(tri.c - tri.a).normalize_or_zero();
            if n.y >= cos_max {
                continue;
            }
            if let Some(d_xz) = tri_xz_dist_in_y_band(tri.a, tri.b, tri.c, feet.x, feet.z, body_lo, body_hi)
                && d_xz < margin
            {
                return false;
            }
        }
    }
    // 3. Ceiling directly above `(feet.x, feet.z)` within `height + 2 * skin`.
    let ceil_origin = Vec3::new(feet.x, feet.y + profile.max_step + 0.1, feet.z);
    let ceil_hits =
        physics.cast_ray_all(ceil_origin, Vec3::Y, profile.height + 2.0 * profile.skin - (profile.max_step + 0.1), true, &filter);
    if ceil_hits.into_iter().any(|h| h.point.y < feet.y + profile.height + 2.0 * profile.skin) {
        return false;
    }
    true
}

fn tri_xz_dist_in_y_band(a: Vec3, b: Vec3, c: Vec3, px: f32, pz: f32, y_lo: f32, y_hi: f32) -> Option<f32> {
    let poly = clip_tri_y([a, b, c], y_lo, y_hi);
    if poly.len() < 2 {
        return None;
    }
    let mut min_d2 = f32::MAX;
    for i in 0..poly.len() {
        let p = poly[i];
        let q = poly[(i + 1) % poly.len()];
        let abx = q.x - p.x;
        let abz = q.z - p.z;
        let len_sq = abx * abx + abz * abz;
        let t = if len_sq > 1e-10 { (((px - p.x) * abx + (pz - p.z) * abz) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
        let cx = p.x + t * abx;
        let cz = p.z + t * abz;
        let d2 = (px - cx) * (px - cx) + (pz - cz) * (pz - cz);
        if d2 < min_d2 {
            min_d2 = d2;
        }
    }
    Some(min_d2.sqrt())
}

fn clip_tri_y(verts: [Vec3; 3], y_lo: f32, y_hi: f32) -> Vec<Vec3> {
    let clip = |inp: Vec<Vec3>, keep_above: bool, y_plane: f32| -> Vec<Vec3> {
        let mut out = Vec::new();
        if inp.is_empty() {
            return out;
        }
        let inside = |v: Vec3| if keep_above { v.y >= y_plane } else { v.y <= y_plane };
        let mut prev = *inp.last().unwrap();
        let mut prev_in = inside(prev);
        for &cur in &inp {
            let cur_in = inside(cur);
            if cur_in != prev_in {
                let t = ((y_plane - prev.y) / (cur.y - prev.y)).clamp(0.0, 1.0);
                out.push(prev + (cur - prev) * t);
            }
            if cur_in {
                out.push(cur);
            }
            prev = cur;
            prev_in = cur_in;
        }
        out
    };
    clip(clip(verts.to_vec(), true, y_lo), false, y_hi)
}

/// Reverse coverage check: from grid points on walkable surfaces, walk straight in 8 directions
/// with the real capsule controller. Every reached endpoint on the same connected floor whose
/// endpoints are both at least `radius + skin + 2 * cell_size` away from edges and walls must be
/// connected by a complete path in `mesh`.
pub fn reverse_check_scene(
    scene_name: &str,
    tris: &[Triangle3],
    settings: GroundBakeSettings,
    mesh: &NavMesh,
    physics: &Physics3D,
    ctrl: &CharacterController3D,
) -> (usize, usize, String) {
    let p = settings.profile;
    let margin = p.radius + p.skin + 2.0 * settings.cell_size;
    let cos_max = p.max_slope_radians.cos() - 1e-3;
    let filter = QueryFilter3D::new();

    let (mut min_x, mut max_x, mut min_y, mut max_y, mut min_z, mut max_z) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for t in tris {
        for v in [t.a, t.b, t.c] {
            min_x = min_x.min(v.x);
            max_x = max_x.max(v.x);
            min_y = min_y.min(v.y);
            max_y = max_y.max(v.y);
            min_z = min_z.min(v.z);
            max_z = max_z.max(v.z);
        }
    }

    let step = 1.0f32;
    let mut tested = 0usize;
    let mut connected = 0usize;
    let mut misses = String::new();
    let nx = ((max_x - min_x) / step).ceil().max(1.0) as usize;
    let nz = ((max_z - min_z) / step).ceil().max(1.0) as usize;

    for ix in 0..=nx {
        for iz in 0..=nz {
            let x = min_x + 0.5 + ix as f32 * step;
            let z = min_z + 0.5 + iz as f32 * step;
            if x > max_x - 0.25 || z > max_z - 0.25 {
                continue;
            }
            let origin = Vec3::new(x, max_y + 1.0, z);
            let hits = physics.cast_ray_all(origin, -Vec3::Y, (max_y - min_y) + 2.0, true, &filter);
            let mut floor_ys: Vec<f32> = Vec::new();
            for h in hits {
                if h.normal.y < cos_max {
                    continue;
                }
                if floor_ys.iter().any(|&y| (y - h.point.y).abs() < 0.2) {
                    continue;
                }
                floor_ys.push(h.point.y);
                let start_guess = Vec3::new(x, h.point.y, z);
                let Ok(spawn) = spawn_center(physics, ctrl, p, start_guess) else {
                    continue;
                };
                let start_feet = center_to_feet(ctrl, spawn);
                if !has_edge_and_wall_clearance(physics, tris, p, margin, start_feet) {
                    continue;
                }

                for dir_i in 0..8 {
                    let ang = dir_i as f32 * FRAC_PI_4;
                    let vel_xz = Vec3::new(ang.cos() * WALK_SPEED, 0.0, ang.sin() * WALK_SPEED);
                    let mut pos = spawn;
                    let mut vel_y = 0.0f32;
                    let mut prev_grounded_y = start_feet.y;
                    let mut fell = false;
                    let mut still_ticks = 0u32;
                    for _ in 0..24 {
                        let prev = pos;
                        let Ok(grounded) = character_tick(physics, ctrl, &mut pos, vel_xz, &mut vel_y, &filter) else {
                            fell = true;
                            break;
                        };
                        let cur_feet = center_to_feet(ctrl, pos);
                        if grounded {
                            if prev_grounded_y - cur_feet.y > p.max_step + 0.15 && (cur_feet.y - prev_grounded_y).abs() > 0.6 {
                                fell = true;
                                break;
                            }
                            prev_grounded_y = cur_feet.y;
                        } else if prev_grounded_y - cur_feet.y > p.max_step + 0.15 {
                            fell = true;
                            break;
                        }
                        if prev.distance(pos) < 0.005 {
                            still_ticks += 1;
                            if still_ticks >= 3 {
                                break;
                            }
                        } else {
                            still_ticks = 0;
                        }
                    }
                    if fell {
                        continue;
                    }
                    let end_feet = center_to_feet(ctrl, pos);
                    if start_feet.distance(end_feet) < 0.25 {
                        continue;
                    }
                    if !has_edge_and_wall_clearance(physics, tris, p, margin, end_feet) {
                        continue;
                    }
                    tested += 1;
                    match find_path(mesh, start_feet, end_feet) {
                        Some(path) if path.outcome == PathOutcome::Complete => connected += 1,
                        Some(path) => {
                            let _ = writeln!(
                                misses,
                                "  MISS {scene_name} dir={dir_i} start=({:.2},{:.2},{:.2}) end=({:.2},{:.2},{:.2}) outcome={:?}",
                                start_feet.x, start_feet.y, start_feet.z, end_feet.x, end_feet.y, end_feet.z, path.outcome
                            );
                        }
                        None => {
                            let _ = writeln!(
                                misses,
                                "  MISS {scene_name} dir={dir_i} start=({:.2},{:.2},{:.2}) end=({:.2},{:.2},{:.2}) outcome=None",
                                start_feet.x, start_feet.y, start_feet.z, end_feet.x, end_feet.y, end_feet.z
                            );
                        }
                    }
                }
            }
        }
    }
    (connected, tested, misses)
}
