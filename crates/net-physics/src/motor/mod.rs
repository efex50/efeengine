//! Predictable kinematic character motors shared identically by server and client.

#[cfg(feature = "dim2")]
pub mod dim2;
#[cfg(feature = "dim3")]
pub mod dim3;

#[cfg(any(feature = "dim2", feature = "dim3"))]
use efeengine_multiplayer::protocol::fnv1a64;

/// Character is sliding down a slope steeper than `min_slope_slide_angle`.
pub const MOTOR_FLAG_SLIDING: u32 = 1 << 0;
/// Character hit a ceiling during this step (upward velocity was zeroed).
pub const MOTOR_FLAG_CEILING_HIT: u32 = 1 << 1;
/// A jump triggered during this step.
pub const MOTOR_FLAG_JUMPED: u32 = 1 << 2;
/// Character transitioned from airborne to grounded during this step.
pub const MOTOR_FLAG_LANDED: u32 = 1 << 3;

#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) const INPUT_JUMP_HELD: u8 = 1 << 0;
#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) const INPUT_JUMP_PRESSED: u8 = 1 << 1;
#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) const INPUT_KNOWN_BITS: u8 = INPUT_JUMP_HELD | INPUT_JUMP_PRESSED;

#[cfg(any(feature = "dim2", feature = "dim3"))]
#[derive(Clone, Copy)]
pub(crate) struct JumpParams {
    pub gravity: f32,
    pub max_fall_speed: f32,
    pub jump_speed: f32,
    pub max_jumps: u32,
    pub coyote_ticks: u32,
    pub jump_buffer_ticks: u32,
    pub jump_cut_multiplier: f32,
}

#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) struct JumpState {
    pub vel_y: f32,
    pub was_grounded: bool,
    pub coyote: u32,
    pub jump_buffer: u32,
    pub jumps_left: u32,
    pub max_air_jumps: u32,
    pub jumped: bool,
}

#[cfg(feature = "dim2")]
#[inline]
pub(crate) fn move_toward(current: f32, target: f32, max_delta: f32) -> f32 {
    if (target - current).abs() <= max_delta { target } else { current + (target - current).signum() * max_delta }
}

/// Evaluate jump trigger, coyote time, jump buffer, air jumps, and jump-cut for a fixed tick.
#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) fn begin_vertical_step(
    vel_y: f32,
    grounded: u32,
    coyote_ticks: u32,
    jump_buffer_ticks: u32,
    jumps_left: u32,
    jump_held: bool,
    jump_pressed: bool,
    params: &JumpParams,
) -> JumpState {
    let was_grounded = grounded != 0;
    let mut next_vel_y = vel_y;
    let mut coyote = if was_grounded { params.coyote_ticks } else { coyote_ticks };
    let mut jump_buffer = if jump_pressed { params.jump_buffer_ticks } else { jump_buffer_ticks.saturating_sub(1) };
    let want_jump = jump_pressed || jump_buffer_ticks > 0;
    let can_ground_jump = was_grounded || coyote > 0;
    let can_air_jump = !can_ground_jump && jumps_left > 0;
    let max_air_jumps = params.max_jumps.saturating_sub(1);
    let mut next_jumps_left = if was_grounded { max_air_jumps } else { jumps_left };
    let mut jumped = false;

    if want_jump && params.max_jumps > 0 && (can_ground_jump || can_air_jump) {
        next_vel_y = params.jump_speed;
        coyote = 0;
        jump_buffer = 0;
        jumped = true;
        next_jumps_left = if can_ground_jump { max_air_jumps } else { next_jumps_left.saturating_sub(1) };
    } else if !jumped && !jump_held && next_vel_y > 0.0 && params.jump_cut_multiplier.is_finite() && params.jump_cut_multiplier < 1.0 {
        let cap = (params.jump_speed * params.jump_cut_multiplier.max(0.0)).max(0.0);
        if next_vel_y > cap {
            next_vel_y = cap;
        }
    }

    JumpState { vel_y: next_vel_y, was_grounded, coyote, jump_buffer, jumps_left: next_jumps_left, max_air_jumps, jumped }
}

/// Apply vertical gravity and optional terminal fall speed clamp.
#[cfg(any(feature = "dim2", feature = "dim3"))]
#[inline]
pub(crate) fn apply_gravity(vel_y: &mut f32, params: &JumpParams, dt: f32) {
    *vel_y += params.gravity * dt;
    if params.max_fall_speed.is_finite() && params.max_fall_speed > 0.0 && *vel_y < -params.max_fall_speed {
        *vel_y = -params.max_fall_speed;
    }
}

/// Resolve post-sweep ceiling hit, landing transition, coyote refresh, and `MOTOR_FLAG_*` bits.
#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) fn finish_vertical_step(
    state: &mut JumpState,
    grounded: bool,
    is_sliding_down_slope: bool,
    hit_ceiling_normal: bool,
    params: &JumpParams,
) -> (bool, bool, u32) {
    let ceiling_hit = state.vel_y > 0.0 && hit_ceiling_normal;
    if ceiling_hit {
        state.vel_y = 0.0;
    }
    if grounded && !is_sliding_down_slope && state.vel_y <= 0.0 {
        state.vel_y = 0.0;
    }

    let walkable_grounded = grounded && !is_sliding_down_slope;
    let landed = !state.was_grounded && walkable_grounded;
    if walkable_grounded {
        state.jumps_left = state.max_air_jumps;
        state.coyote = params.coyote_ticks;
    } else if !state.was_grounded && !state.jumped {
        state.coyote = state.coyote.saturating_sub(1);
    }

    let mut flags = 0u32;
    if is_sliding_down_slope {
        flags |= MOTOR_FLAG_SLIDING;
    }
    if ceiling_hit {
        flags |= MOTOR_FLAG_CEILING_HIT;
    }
    if state.jumped {
        flags |= MOTOR_FLAG_JUMPED;
    }
    if landed {
        flags |= MOTOR_FLAG_LANDED;
    }
    (landed, ceiling_hit, flags)
}

/// Expand static-world and motor-config hashes into a 32-byte handshake compatibility digest.
#[cfg(any(feature = "dim2", feature = "dim3"))]
pub(crate) fn combine_geometry_digest(collision_hash: u64, motor_hash: u64) -> [u8; 32] {
    let mut base = [0u8; 17];
    base[0..8].copy_from_slice(&collision_hash.to_le_bytes());
    base[8..16].copy_from_slice(&motor_hash.to_le_bytes());
    let mut out = [0u8; 32];
    for (i, chunk) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        base[16] = i as u8;
        chunk.copy_from_slice(&fnv1a64(&base).to_le_bytes());
    }
    out
}
