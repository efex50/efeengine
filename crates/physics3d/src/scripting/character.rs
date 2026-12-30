//! Script-driven kinematic character controller: host functions and the `FixedUpdate` step system
//! that keeps movement independent of frame rate and lets characters trigger sensors.

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::hecs::Entity;
use efeengine_core::math::Vec3;
use efeengine_core::prelude::*;

use crate::character::CharacterController3D;
use crate::query::QueryFilter3D;
use crate::world::Physics3D;

use super::state::{
    BUKE_VEC3_STRUCT, Inner, NS, Op, Physics3DScripts, STATUS_BAD_ARG, STATUS_BAD_ENTITY, STATUS_NOT_GROUNDED, STATUS_OK,
    STATUS_UNAVAILABLE, Who, alive_entity, read_buke_vec3, run,
};

pub(crate) fn queue_add_character(g: &mut Inner, w: &Who, entity: Option<Entity>, height: f32, radius: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "add_character", STATUS_BAD_ENTITY);
    };
    let Ok(half_height) = CharacterController3D::half_height_for_total_height(height, radius) else {
        return g.deny(w, "add_character", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "add_character", Op::AddCharacter { entity: e, half_height, radius })
}

pub(crate) fn queue_set_velocity(g: &mut Inner, w: &Who, entity: Option<Entity>, velocity: Option<Vec3>) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_character_velocity", STATUS_BAD_ENTITY);
    };
    let Some(velocity) = velocity else {
        return g.deny(w, "set_character_velocity", STATUS_BAD_ARG);
    };
    g.enqueue_checked(w, "set_character_velocity", Op::SetCharacterVelocity { entity: e, velocity })
}

pub(crate) fn queue_jump(g: &mut Inner, w: &Who, entity: Option<Entity>, speed: f32, available: bool) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "jump", STATUS_BAD_ENTITY);
    };
    if !speed.is_finite() || speed <= 0.0 {
        return g.deny(w, "jump", STATUS_BAD_ARG);
    }
    if !available {
        return g.deny(w, "jump", STATUS_UNAVAILABLE);
    }
    let Some(st) = g.characters.get(&e) else {
        return g.deny(w, "jump", STATUS_BAD_ENTITY);
    };
    if !st.grounded || st.jump_queued || st.pending_jump.is_some() {
        return STATUS_NOT_GROUNDED;
    }
    if let Err(code) = g.reserve_op(w, "jump") {
        return code;
    }
    if let Some(st) = g.characters.get_mut(&e) {
        st.jump_queued = true;
    }
    g.queue(w, Op::Jump { entity: e, speed });
    STATUS_OK
}

pub(crate) fn queue_set_step(g: &mut Inner, w: &Who, entity: Option<Entity>, step_height: f32, max_slope_degrees: f32) -> i32 {
    let Some(e) = entity else {
        return g.deny(w, "set_character_step", STATUS_BAD_ENTITY);
    };
    if !step_height.is_finite() || step_height < 0.0 || !max_slope_degrees.is_finite() || !(0.0..=90.0).contains(&max_slope_degrees) {
        return g.deny(w, "set_character_step", STATUS_BAD_ARG);
    }
    let max_slope_radians = max_slope_degrees.to_radians().min(std::f32::consts::FRAC_PI_2);
    g.enqueue_checked(w, "set_character_step", Op::SetCharacterStep { entity: e, step_height, max_slope_radians })
}

/// `FixedUpdate` system (runs before `order::PHYSICS`) that integrates gravity, moves every
/// script-driven character controller against the synced `Physics3D` world, and writes
/// `Transform3D.position` so `physics3d_step` advances its kinematic capsule and triggers sensors.
pub(crate) fn step_characters(scripts: &Physics3DScripts, cx: &mut Ctx<'_>) {
    let dt = cx.time.fixed_delta();
    if !dt.is_finite() || dt <= 0.0 {
        return;
    }

    let mut entries: Vec<(Entity, super::state::CharacterState)> = {
        let mut g = scripts.lock();
        if g.characters.is_empty() {
            return;
        }
        g.characters.retain(|e, _| cx.world.contains(*e));
        g.characters.iter().map(|(&e, st)| (e, st.clone())).collect()
    };
    if entries.is_empty() {
        return;
    }
    let Some(physics) = cx.resources.get::<Physics3D>() else {
        return;
    };
    let gravity_y = physics.gravity().y;
    entries.sort_by_key(|(e, _)| entity_to_bits(*e));

    for (e, st) in &mut entries {
        let Ok(cur_pos_arr) = cx.world.get::<&Transform3D>(*e).map(|t| t.position) else {
            continue;
        };
        let cur_pos = Vec3::from_array(cur_pos_arr);
        if !cur_pos.is_finite() {
            continue;
        }
        if let Some(speed) = st.pending_jump.take()
            && st.grounded
        {
            st.vel_y = speed;
            st.grounded = false;
        }
        st.vel_y += gravity_y * dt;
        let desired = Vec3::new(st.desired_velocity.x, st.vel_y, st.desired_velocity.z) * dt;
        let filter = QueryFilter3D::new().exclude(*e);
        let Ok(res) = physics.move_character_pure(&st.controller, cur_pos, desired, dt, &filter) else {
            continue;
        };
        if st.vel_y > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5) {
            st.vel_y = 0.0;
        }
        if res.grounded && st.vel_y <= 0.0 {
            st.vel_y = 0.0;
        }
        st.grounded = res.grounded;
        let next_pos = res.position.to_array();
        let changed = next_pos[0].to_bits() != cur_pos_arr[0].to_bits()
            || next_pos[1].to_bits() != cur_pos_arr[1].to_bits()
            || next_pos[2].to_bits() != cur_pos_arr[2].to_bits();
        if changed && let Ok(mut t) = cx.world.get::<&mut Transform3D>(*e) {
            t.position = next_pos;
        }
    }
    drop(physics);

    let mut g = scripts.lock();
    for (e, updated) in entries {
        if let Some(slot) = g.characters.get_mut(&e) {
            slot.vel_y = updated.vel_y;
            slot.grounded = updated.grounded;
            slot.pending_jump = updated.pending_jump;
        }
    }
}

/// Registers script-driven character controller host functions.
pub(crate) fn register(engine: &mut Engine, scripts: &Physics3DScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let vec3 = || T::Struct(BUKE_VEC3_STRUCT.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "add_character")
            .doc("Attach a script-driven kinematic capsule character controller (`height >= 2 * radius`, `radius > 0`) on `entity` (keep `scale = Vec3(1, 1, 1)`). Also attaches a kinematic body and capsule collider so it triggers sensors. Returns a status code.")
            .param("entity", T::Entity)
            .param("height", T::F32)
            .param("radius", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (height, radius) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_add_character(g, w, e, height, radius))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_character_velocity")
            .doc("Set the desired horizontal movement velocity (Vec3, m/s; `y` is ignored) for a character, kept until changed. Returns a status code.")
            .param("entity", T::Entity)
            .param("velocity", vec3())
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let v = read_buke_vec3(c, a.ptr(1)?)?;
            let st = run(c, &s, |g, w| queue_set_velocity(g, w, e, v))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "jump")
            .doc("Request a jump at upward `speed > 0` (m/s) for a character. Accepted (status 0) only while grounded without another jump pending; otherwise returns status 7 (STATUS_NOT_GROUNDED).")
            .param("entity", T::Entity)
            .param("speed", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let speed = a.f32(1)?;
            let available = sc.lent_read().is_some();
            let st = run(c, &sc.shared, |g, w| queue_jump(g, w, e, speed, available))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "grounded")
            .doc("True if the character on `entity` is currently touching walkable ground. Returns false if stale, not a character, or unavailable.")
            .param("entity", T::Entity)
            .result("grounded", T::Bool),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let grounded = if let Some(ent) = e {
                if sc.lent_read().is_some() {
                    sc.lock().characters.get(&ent).is_some_and(|st| st.grounded)
                } else {
                    let _ = run(c, &sc.shared, |g, w| g.deny(w, "grounded", STATUS_UNAVAILABLE))?;
                    false
                }
            } else {
                let _ = run(c, &sc.shared, |g, w| g.deny(w, "grounded", STATUS_BAD_ENTITY))?;
                false
            };
            r.set_bool(0, grounded)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "set_character_step")
            .doc("Configure stair autostep `step_height >= 0` (0 disables) and `max_slope_degrees` (`0..=90`) on a character. Returns a status code.")
            .param("entity", T::Entity)
            .param("step_height", T::F32)
            .param("max_slope_degrees", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let (step_height, max_slope_degrees) = (a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| queue_set_step(g, w, e, step_height, max_slope_degrees))?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "remove_character")
            .doc("Remove the script-driven character controller (and its kinematic body and capsule collider) from `entity`. Returns a status code.")
            .param("entity", T::Entity)
            .result("status", T::I32),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let st = run(c, &s, |g, w| {
                let Some(ent) = e else {
                    return g.deny(w, "remove_character", STATUS_BAD_ENTITY);
                };
                g.enqueue_checked(w, "remove_character", Op::RemoveCharacter { entity: ent })
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
