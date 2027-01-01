//! Dynamic obstacle and link-switch host functions under `nav`.

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_core::prelude::Engine;
use efeengine_core::scripting::{WIRE_VEC2, WIRE_VEC3, read_wire_vec2, read_wire_vec3};

use crate::runtime::overlay_geom::{Obstacle, ObstacleEffect, ObstacleShape};

use super::state::{
    CARVE_IDLE, ERR_DENIED, ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_LIMIT, ERR_OK, ERR_UNAVAILABLE, ERR_WRONG_DIMENSION, Inner,
    KIND_OBSTACLE, MAX_HANDLE_SLOTS, MAX_MOD_OBSTACLES, MAX_TRUSTED_OBSTACLES, MapTarget, NS, NavCmd, NavScripts, ObstacleSlot, Who,
    encode_handle, run, script_owner_key,
};

fn parse_effect(cost_q8: i32) -> Result<ObstacleEffect, i32> {
    if cost_q8 == 0 {
        return Ok(ObstacleEffect::Block);
    }
    if (256..=i32::from(u16::MAX)).contains(&cost_q8) {
        return Ok(ObstacleEffect::CostQ8(cost_q8 as u16));
    }
    Err(ERR_INVALID_ARG)
}

fn check_map_write_permission(g: &mut Inner, w: &Who, func: &'static str, raw_map: i64) -> Result<(MapTarget, crate::units::NavMode), i32> {
    let Some((target, mode)) = g.validate_map_handle(w, raw_map) else {
        return Err(g.deny(w, func, ERR_INVALID_HANDLE));
    };
    if matches!(target, MapTarget::Game(_)) && !w.trusted {
        return Err(g.deny(w, func, ERR_DENIED));
    }
    Ok((target, mode))
}

fn add_obstacle_common(
    g: &mut Inner,
    w: &Who,
    func: &'static str,
    raw_map: i64,
    shape: ObstacleShape,
    clearance: f32,
    cost_q8: i32,
) -> i64 {
    let (target, mode) = match check_map_write_permission(g, w, func, raw_map) {
        Ok(v) => v,
        Err(code) => return i64::from(code),
    };
    if shape.is_3d() != mode.is_3d() {
        return i64::from(g.deny(w, func, ERR_WRONG_DIMENSION));
    }
    let effect = match parse_effect(cost_q8) {
        Ok(e) => e,
        Err(code) => return i64::from(g.deny(w, func, code)),
    };
    let obstacle = Obstacle { shape, clearance, effect, owner: script_owner_key(w.id, w.generation), carve: false };
    if let Err(err) = obstacle.validate(mode) {
        return i64::from(g.deny(w, func, super::state::nav_error_to_code(err)));
    }
    if let Err(code) = g.reserve_cmd(w, func) {
        return i64::from(code);
    }
    let max_obs = if w.trusted { MAX_TRUSTED_OBSTACLES } else { MAX_MOD_OBSTACLES };
    let (slot_idx, hgen, handle) = {
        let st = match g.ensure_mod(w) {
            Ok(s) => s,
            Err(code) => return i64::from(code),
        };
        if st.live_obstacles >= max_obs {
            return i64::from(g.deny(w, func, ERR_LIMIT));
        }
        let reusable = st.obstacles.iter().position(|s| !s.alive && !s.retired);
        let (idx, hgen) = if let Some(i) = reusable {
            let slot = &mut st.obstacles[i];
            let next_gen = slot.generation.wrapping_add(1);
            if next_gen == 0 || u64::from(next_gen) >= (1u64 << 28) {
                slot.retired = true;
                return i64::from(g.deny(w, func, ERR_LIMIT));
            }
            slot.generation = next_gen;
            slot.alive = true;
            slot.mode = mode;
            slot.is_game_map = matches!(target, MapTarget::Game(_));
            slot.effect = effect;
            slot.runtime_id = None;
            (i as u32, next_gen)
        } else {
            if st.obstacles.len() >= MAX_HANDLE_SLOTS {
                return i64::from(g.deny(w, func, ERR_LIMIT));
            }
            let i = st.obstacles.len() as u32;
            st.obstacles.push(ObstacleSlot {
                generation: 1,
                retired: false,
                alive: true,
                mode,
                is_game_map: matches!(target, MapTarget::Game(_)),
                effect,
                runtime_id: None,
            });
            (i, 1)
        };
        let Some(h) = encode_handle(KIND_OBSTACLE, st.lease, idx, hgen) else {
            st.obstacles[idx as usize].alive = false;
            return i64::from(g.deny(w, func, ERR_LIMIT));
        };
        st.live_obstacles += 1;
        (idx, hgen, h)
    };
    if let Err(code) = g.push_cmd(w, NavCmd::AddObstacle { slot: slot_idx, hgen, target, obstacle }) {
        return i64::from(code);
    }
    handle
}

fn move_obstacle_common(g: &mut Inner, w: &Who, func: &'static str, raw_obs: i64, shape: ObstacleShape) -> i32 {
    let Some(h) = g.validate_owner_handle(w, raw_obs, KIND_OBSTACLE) else {
        return g.deny(w, func, ERR_INVALID_HANDLE);
    };
    let mode = {
        let Some(st) = g.mods.get(&w.id) else {
            return g.deny(w, func, ERR_INVALID_HANDLE);
        };
        let Some(slot) = st.obstacles.get(h.slot as usize) else {
            return g.deny(w, func, ERR_INVALID_HANDLE);
        };
        if !slot.alive || slot.retired || slot.generation != h.generation {
            return g.deny(w, func, ERR_INVALID_HANDLE);
        }
        slot.mode
    };
    if let Err(err) = shape.validate(mode) {
        return g.deny(w, func, super::state::nav_error_to_code(err));
    }
    if let Err(code) = g.reserve_cmd(w, func) {
        return code;
    }
    if let Err(code) = g.push_cmd(w, NavCmd::MoveObstacle { slot: h.slot, hgen: h.generation, shape }) {
        return code;
    }
    ERR_OK
}

fn set_obstacle_carve_common(g: &mut Inner, w: &Who, raw_obs: i64, on: bool) -> i32 {
    let Some(h) = g.validate_owner_handle(w, raw_obs, KIND_OBSTACLE) else {
        return g.deny(w, "set_obstacle_carve", ERR_INVALID_HANDLE);
    };
    let (is_game_map, effect) = {
        let Some(st) = g.mods.get(&w.id) else {
            return g.deny(w, "set_obstacle_carve", ERR_INVALID_HANDLE);
        };
        let Some(slot) = st.obstacles.get(h.slot as usize) else {
            return g.deny(w, "set_obstacle_carve", ERR_INVALID_HANDLE);
        };
        if !slot.alive || slot.retired || slot.generation != h.generation {
            return g.deny(w, "set_obstacle_carve", ERR_INVALID_HANDLE);
        }
        (slot.is_game_map, slot.effect)
    };
    if is_game_map && !w.trusted {
        return g.deny(w, "set_obstacle_carve", ERR_DENIED);
    }
    if on && !matches!(effect, ObstacleEffect::Block) {
        return g.deny(w, "set_obstacle_carve", ERR_INVALID_ARG);
    }
    if let Err(code) = g.reserve_cmd(w, "set_obstacle_carve") {
        return code;
    }
    if let Err(code) = g.push_cmd(w, NavCmd::SetObstacleCarve { slot: h.slot, hgen: h.generation, carve: on }) {
        return code;
    }
    ERR_OK
}

fn remove_obstacle_common(g: &mut Inner, w: &Who, raw_obs: i64) -> i32 {
    let Some(h) = g.validate_owner_handle(w, raw_obs, KIND_OBSTACLE) else {
        return g.deny(w, "remove_obstacle", ERR_INVALID_HANDLE);
    };
    if let Err(code) = g.reserve_cmd(w, "remove_obstacle") {
        return code;
    }
    let Some(st) = g.mods.get_mut(&w.id) else {
        return g.deny(w, "remove_obstacle", ERR_INVALID_HANDLE);
    };
    let Some(slot) = st.obstacles.get_mut(h.slot as usize) else {
        return g.deny(w, "remove_obstacle", ERR_INVALID_HANDLE);
    };
    if !slot.alive || slot.retired || slot.generation != h.generation {
        return g.deny(w, "remove_obstacle", ERR_INVALID_HANDLE);
    }
    slot.alive = false;
    // The slot may be used again before the next tick, so the runtime id leaves it now. An obstacle
    // that is still queued has no id yet; the pump removes it when it finds the slot changed.
    let runtime_id = slot.runtime_id.take();
    st.live_obstacles = st.live_obstacles.saturating_sub(1);
    g.pending_remove_obstacles.extend(runtime_id);
    ERR_OK
}

/// Registers dynamic obstacle and link-switch host functions in `nav`.
pub(crate) fn register(engine: &mut Engine, scripts: &NavScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let vec2 = || T::Struct(WIRE_VEC2.to_string());
    let vec3 = || T::Struct(WIRE_VEC3.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_disc2")
            .doc("Add a 2D circular obstacle on `map` (`cost_q8`: 0=Block, >=256=multiplier). Mods may only mutate their own maps.")
            .param("map", T::I64)
            .param("center", vec2())
            .param("radius", T::F32)
            .param("clearance", T::F32)
            .param("cost_q8", T::I32)
            .result("obstacle", T::I64),
        move |c, a, r| {
            let (map, radius, clearance, cost_q8) = (a.i64(0)?, a.f32(2)?, a.f32(3)?, a.i32(4)?);
            let center = read_wire_vec2(c, a.ptr(1)?)?;
            let out = match center {
                Some(p) => run(c, &sc.shared, |g, w| {
                    let shape = ObstacleShape::Disc2 { center: Vec2::from_array(p), radius };
                    add_obstacle_common(g, w, "add_disc2", map, shape, clearance, cost_q8)
                })?,
                None => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "add_disc2", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_box2")
            .doc("Add an oriented 2D box obstacle on `map` (`cost_q8`: 0=Block, >=256=multiplier). Mods may only mutate their own maps.")
            .param("map", T::I64)
            .param("center", vec2())
            .param("half", vec2())
            .param("angle", T::F32)
            .param("clearance", T::F32)
            .param("cost_q8", T::I32)
            .result("obstacle", T::I64),
        move |c, a, r| {
            let (map, angle, clearance, cost_q8) = (a.i64(0)?, a.f32(3)?, a.f32(4)?, a.i32(5)?);
            let center = read_wire_vec2(c, a.ptr(1)?)?;
            let half = read_wire_vec2(c, a.ptr(2)?)?;
            let out = match (center, half) {
                (Some(cp), Some(hp)) => run(c, &sc.shared, |g, w| {
                    let shape = ObstacleShape::Box2 { center: Vec2::from_array(cp), half: Vec2::from_array(hp), angle };
                    add_obstacle_common(g, w, "add_box2", map, shape, clearance, cost_q8)
                })?,
                _ => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "add_box2", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_cylinder3")
            .doc(
                "Add an upright 3D cylinder obstacle on `map` (`cost_q8`: 0=Block, >=256=multiplier). Mods may only mutate their own maps."
            )
            .param("map", T::I64)
            .param("base", vec3())
            .param("radius", T::F32)
            .param("height", T::F32)
            .param("clearance", T::F32)
            .param("cost_q8", T::I32)
            .result("obstacle", T::I64),
        move |c, a, r| {
            let (map, radius, height, clearance, cost_q8) = (a.i64(0)?, a.f32(2)?, a.f32(3)?, a.f32(4)?, a.i32(5)?);
            let base = read_wire_vec3(c, a.ptr(1)?)?;
            let out = match base {
                Some(bp) => run(c, &sc.shared, |g, w| {
                    let shape = ObstacleShape::Cylinder3 { base: Vec3::from_array(bp), radius, height };
                    add_obstacle_common(g, w, "add_cylinder3", map, shape, clearance, cost_q8)
                })?,
                None => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "add_cylinder3", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "add_box3")
            .doc("Add an oriented 3D box obstacle on `map` with quaternion `(rx, ry, rz, rw)` (`cost_q8`: 0=Block, >=256=multiplier).")
            .param("map", T::I64)
            .param("center", vec3())
            .param("half", vec3())
            .param("rx", T::F32)
            .param("ry", T::F32)
            .param("rz", T::F32)
            .param("rw", T::F32)
            .param("clearance", T::F32)
            .param("cost_q8", T::I32)
            .result("obstacle", T::I64),
        move |c, a, r| {
            let (map, rx, ry, rz, rw, clearance, cost_q8) = (a.i64(0)?, a.f32(3)?, a.f32(4)?, a.f32(5)?, a.f32(6)?, a.f32(7)?, a.i32(8)?);
            let center = read_wire_vec3(c, a.ptr(1)?)?;
            let half = read_wire_vec3(c, a.ptr(2)?)?;
            let out = match (center, half) {
                (Some(cp), Some(hp)) => run(c, &sc.shared, |g, w| {
                    let shape = ObstacleShape::Box3 {
                        center: Vec3::from_array(cp),
                        half: Vec3::from_array(hp),
                        rotation: Quat::from_xyzw(rx, ry, rz, rw),
                    };
                    add_obstacle_common(g, w, "add_box3", map, shape, clearance, cost_q8)
                })?,
                _ => run(c, &sc.shared, |g, w| i64::from(g.deny(w, "add_box3", ERR_INVALID_ARG)))?,
            };
            r.set_i64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "move_disc2")
            .doc("Move an owned 2D circular obstacle. Returns 0 or negative ERR_*.")
            .param("obstacle", T::I64)
            .param("center", vec2())
            .param("radius", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (obs, radius) = (a.i64(0)?, a.f32(2)?);
            let center = read_wire_vec2(c, a.ptr(1)?)?;
            let out = match center {
                Some(p) => run(c, &sc.shared, |g, w| {
                    move_obstacle_common(g, w, "move_disc2", obs, ObstacleShape::Disc2 { center: Vec2::from_array(p), radius })
                })?,
                None => run(c, &sc.shared, |g, w| g.deny(w, "move_disc2", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "move_box2")
            .doc("Move an owned 2D box obstacle. Returns 0 or negative ERR_*.")
            .param("obstacle", T::I64)
            .param("center", vec2())
            .param("half", vec2())
            .param("angle", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (obs, angle) = (a.i64(0)?, a.f32(3)?);
            let center = read_wire_vec2(c, a.ptr(1)?)?;
            let half = read_wire_vec2(c, a.ptr(2)?)?;
            let out = match (center, half) {
                (Some(cp), Some(hp)) => run(c, &sc.shared, |g, w| {
                    move_obstacle_common(
                        g,
                        w,
                        "move_box2",
                        obs,
                        ObstacleShape::Box2 { center: Vec2::from_array(cp), half: Vec2::from_array(hp), angle },
                    )
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "move_box2", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "move_cylinder3")
            .doc("Move an owned 3D cylinder obstacle. Returns 0 or negative ERR_*.")
            .param("obstacle", T::I64)
            .param("base", vec3())
            .param("radius", T::F32)
            .param("height", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (obs, radius, height) = (a.i64(0)?, a.f32(2)?, a.f32(3)?);
            let base = read_wire_vec3(c, a.ptr(1)?)?;
            let out = match base {
                Some(bp) => run(c, &sc.shared, |g, w| {
                    move_obstacle_common(
                        g,
                        w,
                        "move_cylinder3",
                        obs,
                        ObstacleShape::Cylinder3 { base: Vec3::from_array(bp), radius, height },
                    )
                })?,
                None => run(c, &sc.shared, |g, w| g.deny(w, "move_cylinder3", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "move_box3")
            .doc("Move an owned 3D box obstacle. Returns 0 or negative ERR_*.")
            .param("obstacle", T::I64)
            .param("center", vec3())
            .param("half", vec3())
            .param("rx", T::F32)
            .param("ry", T::F32)
            .param("rz", T::F32)
            .param("rw", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (obs, rx, ry, rz, rw) = (a.i64(0)?, a.f32(3)?, a.f32(4)?, a.f32(5)?, a.f32(6)?);
            let center = read_wire_vec3(c, a.ptr(1)?)?;
            let half = read_wire_vec3(c, a.ptr(2)?)?;
            let out = match (center, half) {
                (Some(cp), Some(hp)) => run(c, &sc.shared, |g, w| {
                    let shape = ObstacleShape::Box3 {
                        center: Vec3::from_array(cp),
                        half: Vec3::from_array(hp),
                        rotation: Quat::from_xyzw(rx, ry, rz, rw),
                    };
                    move_obstacle_common(g, w, "move_box3", obs, shape)
                })?,
                _ => run(c, &sc.shared, |g, w| g.deny(w, "move_box3", ERR_INVALID_ARG))?,
            };
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "set_obstacle_carve")
            .doc(
                "Enable or disable background carving for an owned blocking obstacle. Untrusted mods are denied on game maps. Returns 0 or negative ERR_*."
            )
            .param("obstacle", T::I64)
            .param("on", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let (obs, on) = (a.i64(0)?, a.bool(1)?);
            let out = run(c, &sc.shared, |g, w| set_obstacle_carve_common(g, w, obs, on))?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "carve_status")
            .doc("Return background carving status for `map` (0=Idle, 1=Settling, 2=Baking, 3=Failed) or negative ERR_*.")
            .param("map", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let raw_map = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                if let Err(code) = g.reserve_read(w, "carve_status") {
                    return code;
                }
                let Some((target, _)) = g.validate_map_handle(w, raw_map) else {
                    return g.deny(w, "carve_status", ERR_INVALID_HANDLE);
                };
                let snap = sc.snap_read();
                if !snap.active {
                    return g.deny(w, "carve_status", ERR_UNAVAILABLE);
                }
                match target {
                    MapTarget::Game(id) => snap.carve_statuses.get(&id).copied().unwrap_or(CARVE_IDLE),
                    MapTarget::ModOwned { module_id, slot, hgen } => {
                        let Some(rid) = g
                            .mods
                            .get(&module_id)
                            .and_then(|st| st.mod_maps.get(slot as usize))
                            .and_then(|ms| (!ms.dropped && ms.generation == hgen).then_some(ms.runtime_id).flatten())
                        else {
                            return CARVE_IDLE;
                        };
                        snap.carve_statuses.get(&rid).copied().unwrap_or(CARVE_IDLE)
                    }
                }
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "remove_obstacle")
            .doc("Remove an owned dynamic obstacle and invalidate its handle. Returns 0 or negative ERR_*.")
            .param("obstacle", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let obs = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| remove_obstacle_common(g, w, obs))?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "set_link_enabled")
            .doc("Enable or disable transitions matching `link_id` (> 0) on `map`. Mods may only toggle their own maps.")
            .param("map", T::I64)
            .param("link_id", T::I64)
            .param("enabled", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let (raw_map, link_id, enabled) = (a.i64(0)?, a.i64(1)?, a.bool(2)?);
            let out = run(c, &sc.shared, |g, w| {
                let (target, _) = match check_map_write_permission(g, w, "set_link_enabled", raw_map) {
                    Ok(v) => v,
                    Err(code) => return code,
                };
                if link_id <= 0 {
                    return g.deny(w, "set_link_enabled", ERR_INVALID_ARG);
                }
                if let Err(code) = g.reserve_cmd(w, "set_link_enabled") {
                    return code;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::SetLinkEnabled { target, link_id: link_id as u64, enabled }) {
                    return code;
                }
                ERR_OK
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::NavMode;

    #[test]
    fn set_obstacle_carve_denies_untrusted_mod_on_game_map() {
        let mut inner = Inner::new();
        let who = Who { id: 7, generation: 1, name: "untrusted_mod".into(), trusted: false };
        let handle = {
            let st = inner.ensure_mod(&who).unwrap();
            st.obstacles.push(ObstacleSlot {
                generation: 1,
                retired: false,
                alive: true,
                mode: NavMode::TopDown2D,
                is_game_map: true,
                effect: ObstacleEffect::Block,
                runtime_id: None,
            });
            st.live_obstacles = 1;
            encode_handle(KIND_OBSTACLE, st.lease, 0, 1).unwrap()
        };
        assert_eq!(set_obstacle_carve_common(&mut inner, &who, handle, true), ERR_DENIED);
    }
}
