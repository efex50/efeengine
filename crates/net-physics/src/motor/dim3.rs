//! Predictable 3D kinematic character motor against [`StaticCollision3d`].
//!
//! Run [`predict_character_3d`] inside the multiplayer simulation callback on **both** the
//! server and the predicting client so replay after a correction executes the exact same math.
//!
//! View `yaw` belongs to [`CharacterInput3d`] (`yaw = 0.0` faces `-Z`, positive yaw turns left
//! around `+Y`), so horizontal movement follows the player's facing direction identically during
//! prediction, server simulation, and replay.
//!
//! What is predicted:
//! - Ground and air horizontal movement with isotropic acceleration relative to input `yaw`.
//! - Static slopes (walkable climb angle and steep-slope sliding).
//! - Static stairs (via `CharacterController3D::step_height` and `step_min_width`).
//! - Ground snapping when walking down slopes and stairs (`CharacterController3D::snap_to_ground`).
//! - Gravity, jumping, multiple jumps, coyote time, jump buffering, optional jump-cut, and
//!   ceiling bumps.
//!
//! What is **not** predicted (remains server-authoritative and reconciles smoothly without
//! jitter via [`CharacterPresenter3d`](crate::CharacterPresenter3d)):
//! - Moving platforms.
//! - Dynamic rigid bodies (pushing them happens server-side via [`sync_character_proxy_3d`]).
//! - Player-to-player collisions, knocks/explosions, and gameplay teleports.

use std::f32::consts::PI;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::{Quat, Vec2, Vec3};
use efeengine_core::prelude::{Transform3D, script_component};
use efeengine_multiplayer::protocol::fnv1a64;
use efeengine_multiplayer::{NetInput, Reader, WireError, Writer};
use efeengine_physics3d::{CharacterCollision3D, CharacterController3D, Physics3D};

use super::{
    INPUT_JUMP_HELD, INPUT_JUMP_PRESSED, INPUT_KNOWN_BITS, JumpParams, apply_gravity, begin_vertical_step, combine_geometry_digest,
    finish_vertical_step,
};
pub use super::{MOTOR_FLAG_CEILING_HIT, MOTOR_FLAG_JUMPED, MOTOR_FLAG_LANDED, MOTOR_FLAG_SLIDING};
use crate::config::{NetPhysicsError, canon_angle, canon_finite, canon_vec3, lerp_angle};
use crate::static_world::dim3::StaticCollision3d;

/// Replicated, replayable state of a 3D kinematic character motor (52 bytes, zero padding).
///
/// Every mutable value that affects the next predicted tick lives inside this struct. Do not
/// keep shadow copies of `velocity`, `yaw`, `grounded`, coyote time, or jump buffers in separate
/// non-replicated resources or script fields.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct CharacterMotor3d {
    /// Capsule center world position `[x, y, z]`.
    pub position: [f32; 3],
    /// Current velocity `[vx, vy, vz]` in world units/s.
    pub velocity: [f32; 3],
    /// Facing yaw angle in radians around `+Y`, canonicalized to `(-PI, PI]`.
    /// `0.0` faces `-Z`; positive yaw turns left (counter-clockwise seen from above).
    pub yaw: f32,
    /// Non-zero when standing on walkable ground.
    pub grounded: u32,
    /// Remaining air jumps before touching ground again.
    pub jumps_left: u32,
    /// Remaining ticks after leaving ground during which a ground jump is still allowed.
    pub coyote_ticks: u32,
    /// Remaining ticks a jump press stays buffered waiting for landing or coyote eligibility.
    pub jump_buffer_ticks: u32,
    /// Bitmask of `MOTOR_FLAG_*` produced by the most recent step.
    pub flags: u32,
    /// Incremented on teleports/respawns so clients snap instead of smoothing.
    pub discontinuity: u32,
}

impl CharacterMotor3d {
    /// Spawn a motor at `position` with zero velocity and `yaw = 0.0` (facing `-Z`).
    pub fn at(position: Vec3) -> Self {
        Self { position: canon_vec3(position.to_array()), ..Self::default() }
    }

    /// Spawn a motor at `position` facing `yaw` radians around `+Y`.
    pub fn at_with_yaw(position: Vec3, yaw: f32) -> Self {
        Self { position: canon_vec3(position.to_array()), yaw: canon_angle(yaw), ..Self::default() }
    }

    /// Current capsule center as a [`Vec3`].
    #[inline]
    pub fn position_vec(&self) -> Vec3 {
        Vec3::from_array(self.position)
    }

    /// Current velocity as a [`Vec3`].
    #[inline]
    pub fn velocity_vec(&self) -> Vec3 {
        Vec3::from_array(self.velocity)
    }

    /// Current facing rotation around `+Y` as a unit quaternion.
    #[inline]
    pub fn rotation_quat(&self) -> Quat {
        {
            let (sin, cos) = libm::sincosf(canon_angle(self.yaw) * 0.5);
            Quat::from_xyzw(0.0, sin, 0.0, cos)
        }
    }

    /// Whether the character is currently grounded.
    #[inline]
    pub fn is_grounded(&self) -> bool {
        self.grounded != 0
    }

    /// Teleport the motor to `position`, resetting velocity (optionally) and bumping
    /// `discontinuity` so the owning client snaps immediately.
    pub fn teleport(&mut self, position: Vec3, clear_velocity: bool) {
        self.position = canon_vec3(position.to_array());
        if clear_velocity {
            self.velocity = [0.0, 0.0, 0.0];
        }
        self.coyote_ticks = 0;
        self.jump_buffer_ticks = 0;
        self.flags = 0;
        self.discontinuity = self.discontinuity.wrapping_add(1);
    }

    /// Teleport the motor to `(position, yaw)`, resetting velocity (optionally) and bumping
    /// `discontinuity` so the owning client snaps immediately.
    pub fn teleport_with_yaw(&mut self, position: Vec3, yaw: f32, clear_velocity: bool) {
        self.yaw = canon_angle(yaw);
        self.teleport(position, clear_velocity);
    }

    /// Canonicalize floats (replace non-finite values with `0.0`, normalize `-0.0` to `+0.0`,
    /// wrap `yaw` into `(-PI, PI]`).
    pub fn canonicalize(&mut self) {
        self.position = canon_vec3(self.position);
        self.velocity = canon_vec3(self.velocity);
        self.yaw = canon_angle(self.yaw);
    }
}

/// Compact per-tick input consumed by [`predict_character_3d`] (13 bytes on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CharacterInput3d {
    /// Strafe axis relative to `yaw` (`-1.0` left, `+1.0` right; clamped to `-1.0..=1.0`).
    pub move_x: f32,
    /// Forward axis relative to `yaw` (`+1.0` forward `-Z`, `-1.0` backward `+Z`; clamped to `-1.0..=1.0`).
    pub move_z: f32,
    /// View yaw angle in radians around `+Y` (canonicalized to `(-PI, PI]`).
    pub yaw: f32,
    /// Whether the jump button is currently held down.
    pub jump_held: bool,
    /// Whether the jump button was newly pressed for this tick.
    pub jump_pressed: bool,
}

impl NetInput for CharacterInput3d {
    fn encode(&self, w: &mut Writer) {
        let move_x = if self.move_x.is_finite() { canon_finite(self.move_x.clamp(-1.0, 1.0)) } else { 0.0 };
        let move_z = if self.move_z.is_finite() { canon_finite(self.move_z.clamp(-1.0, 1.0)) } else { 0.0 };
        let yaw = canon_angle(self.yaw);
        let mut bits = 0u8;
        if self.jump_held {
            bits |= INPUT_JUMP_HELD;
        }
        if self.jump_pressed {
            bits |= INPUT_JUMP_PRESSED;
        }
        w.f32(move_x);
        w.f32(move_z);
        w.f32(yaw);
        w.u8(bits);
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let move_x = r.f32()?;
        let move_z = r.f32()?;
        let yaw = r.f32()?;
        let bits = r.u8()?;
        if !(-1.0..=1.0).contains(&move_x) || !(-1.0..=1.0).contains(&move_z) || !(-PI..=PI).contains(&yaw) || bits & !INPUT_KNOWN_BITS != 0
        {
            return Err(WireError::Invalid("character input 3d out of range"));
        }
        Ok(Self {
            move_x: canon_finite(move_x),
            move_z: canon_finite(move_z),
            yaw: canon_angle(yaw),
            jump_held: bits & INPUT_JUMP_HELD != 0,
            jump_pressed: bits & INPUT_JUMP_PRESSED != 0,
        })
    }

    fn clear_edges(&mut self) {
        self.jump_pressed = false;
    }
}

/// Shared movement and shape parameters for [`predict_character_3d`].
///
/// Server and client must use identical values; include [`content_hash`](Self::content_hash) (or
/// [`geometry_digest_3d`]) in the multiplayer handshake's `Config::content`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterMotorConfig3d {
    /// Underlying capsule shape and slope/stair/snap settings.
    pub controller: CharacterController3D,
    /// Vertical acceleration in world units/s^2 (negative for downward gravity under `+Y` up).
    pub gravity: f32,
    /// Target horizontal speed in world units/s at unit horizontal wish vector.
    pub move_speed: f32,
    /// Ground horizontal acceleration in world units/s^2 (`0.0` sets target velocity immediately).
    pub ground_accel: f32,
    /// Air horizontal acceleration in world units/s^2 (`0.0` sets target velocity immediately).
    pub air_accel: f32,
    /// Maximum downward fall speed magnitude in world units/s (`0.0` disables clamp).
    pub max_fall_speed: f32,
    /// Upward speed applied on jump (world units/s).
    pub jump_speed: f32,
    /// Total jumps allowed before landing (`1` = normal jump, `2` = double jump, `0` = disabled).
    pub max_jumps: u32,
    /// Ticks after walking off a ledge during which a ground jump still succeeds.
    pub coyote_ticks: u32,
    /// Ticks a jump press remains buffered before landing.
    pub jump_buffer_ticks: u32,
    /// Optional upward velocity cap multiplier when `!jump_held` (`1.0` disables jump-cut).
    pub jump_cut_multiplier: f32,
}

impl Default for CharacterMotorConfig3d {
    fn default() -> Self {
        Self::meters()
    }
}

impl CharacterMotorConfig3d {
    /// Metre-scale defaults matching `Physics3DConfig::default()` (`1.8 m` tall capsule).
    pub fn meters() -> Self {
        Self {
            controller: CharacterController3D::new(0.55, 0.35),
            gravity: -9.81,
            move_speed: 7.0,
            ground_accel: 60.0,
            air_accel: 35.0,
            max_fall_speed: 25.0,
            jump_speed: 6.5,
            max_jumps: 1,
            coyote_ticks: 6,
            jump_buffer_ticks: 6,
            jump_cut_multiplier: 1.0,
        }
    }

    /// Deterministic hash of all controller and motor parameters (independent of platform).
    pub fn content_hash(&self) -> u64 {
        let mut buf = Vec::with_capacity(112);
        let push = |b: &mut Vec<u8>, v: f32| b.extend_from_slice(&canon_finite(v).to_le_bytes());
        let c = self.controller;
        push(&mut buf, c.half_height);
        push(&mut buf, c.radius);
        push(&mut buf, c.max_slope_climb_angle);
        push(&mut buf, c.min_slope_slide_angle);
        buf.push(u8::from(c.step_height.is_some()));
        push(&mut buf, c.step_height.unwrap_or(0.0));
        push(&mut buf, c.step_min_width);
        buf.push(u8::from(c.step_include_dynamic));
        buf.push(u8::from(c.snap_to_ground.is_some()));
        push(&mut buf, c.snap_to_ground.unwrap_or(0.0));
        push(&mut buf, c.offset);
        push(&mut buf, c.up.x);
        push(&mut buf, c.up.y);
        push(&mut buf, c.up.z);
        buf.push(u8::from(c.slide));
        buf.push(u8::from(c.push_dynamic_bodies));
        push(&mut buf, c.mass);
        push(&mut buf, c.normal_nudge_factor);
        push(&mut buf, self.gravity);
        push(&mut buf, self.move_speed);
        push(&mut buf, self.ground_accel);
        push(&mut buf, self.air_accel);
        push(&mut buf, self.max_fall_speed);
        push(&mut buf, self.jump_speed);
        buf.extend_from_slice(&self.max_jumps.to_le_bytes());
        buf.extend_from_slice(&self.coyote_ticks.to_le_bytes());
        buf.extend_from_slice(&self.jump_buffer_ticks.to_le_bytes());
        push(&mut buf, self.jump_cut_multiplier);
        fnv1a64(&buf)
    }
}

/// Combined 32-byte compatibility digest covering static collision geometry and motor settings,
/// ready to place in `efeengine_multiplayer::Config::content`.
pub fn geometry_digest_3d(collision: &StaticCollision3d, config: &CharacterMotorConfig3d) -> [u8; 32] {
    combine_geometry_digest(collision.content_hash(), config.content_hash())
}

/// Detailed outcome of a single [`predict_character_3d`] step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MotorResult3d {
    /// Updated capsule center position.
    pub position: Vec3,
    /// Effective displacement applied during this tick.
    pub translation: Vec3,
    /// Whether the character ended grounded on walkable geometry.
    pub grounded: bool,
    /// Whether the character is sliding down a steep slope.
    pub is_sliding_down_slope: bool,
    /// Whether a jump triggered on this tick (guard side effects with `SimStep::effect`).
    pub jumped: bool,
    /// Whether the character transitioned from airborne to grounded on this tick.
    pub landed: bool,
    /// Whether a ceiling contact stopped upward velocity on this tick.
    pub ceiling_hit: bool,
    /// Contacts recorded while sweeping against the static world.
    pub collisions: Vec<CharacterCollision3D>,
}

#[inline]
fn move_toward_vec2(current: Vec2, target: Vec2, max_delta: f32) -> Vec2 {
    let diff = target - current;
    let len = diff.length();
    if len <= max_delta || len == 0.0 { target } else { current + diff * (max_delta / len) }
}

#[inline]
fn motor_is_finite(m: &CharacterMotor3d) -> bool {
    m.position.iter().all(|v| v.is_finite()) && m.velocity.iter().all(|v| v.is_finite()) && m.yaw.is_finite()
}

/// Typed interpolator for [`CharacterMotor3d`] when replicated with `interpolated` for remote
/// characters: blends position/velocity linearly, blends `yaw` along the shortest arc, snaps on
/// `discontinuity` or non-finite values, and takes discrete flags/counters from `b` (or `a` at `t <= 0.0`).
pub fn interpolate_motor_3d(a: CharacterMotor3d, b: CharacterMotor3d, t: f32) -> CharacterMotor3d {
    if !t.is_finite() || t >= 1.0 || a.discontinuity != b.discontinuity || !motor_is_finite(&a) || !motor_is_finite(&b) {
        let mut out = b;
        out.canonicalize();
        return out;
    }
    if t <= 0.0 {
        let mut out = a;
        out.canonicalize();
        return out;
    }
    let mut out = b;
    out.position = canon_vec3([
        a.position[0] + (b.position[0] - a.position[0]) * t,
        a.position[1] + (b.position[1] - a.position[1]) * t,
        a.position[2] + (b.position[2] - a.position[2]) * t,
    ]);
    out.velocity = canon_vec3([
        a.velocity[0] + (b.velocity[0] - a.velocity[0]) * t,
        a.velocity[1] + (b.velocity[1] - a.velocity[1]) * t,
        a.velocity[2] + (b.velocity[2] - a.velocity[2]) * t,
    ]);
    out.yaw = lerp_angle(a.yaw, b.yaw, t);
    out.canonicalize();
    out
}

/// Advance a 3D character motor one fixed tick against an immutable [`StaticCollision3d`].
///
/// Server and predicting client call this exact function with the same `input`, `collision`,
/// `config`, and fixed `dt`. Returns default/empty movement without modifying position if `dt` is
/// non-positive or non-finite.
pub fn predict_character_3d(
    motor: &mut CharacterMotor3d,
    input: CharacterInput3d,
    collision: &StaticCollision3d,
    config: &CharacterMotorConfig3d,
    dt: f32,
) -> MotorResult3d {
    motor.canonicalize();
    if !dt.is_finite() || dt <= 0.0 {
        return MotorResult3d { position: motor.position_vec(), grounded: motor.is_grounded(), ..MotorResult3d::default() };
    }

    let mx = if input.move_x.is_finite() { input.move_x.clamp(-1.0, 1.0) } else { 0.0 };
    let mz = if input.move_z.is_finite() { input.move_z.clamp(-1.0, 1.0) } else { 0.0 };
    let yaw = canon_angle(input.yaw);
    let mut wish_local = Vec2::new(mx, mz);
    let wish_len = wish_local.length();
    if wish_len > 1.0 {
        wish_local /= wish_len;
    }
    let (sy, cy) = libm::sincosf(yaw);
    let forward = Vec3::new(-sy, 0.0, -cy);
    let right = Vec3::new(cy, 0.0, -sy);
    let wish_world = right * wish_local.x + forward * wish_local.y;

    let params = JumpParams {
        gravity: config.gravity,
        max_fall_speed: config.max_fall_speed,
        jump_speed: config.jump_speed,
        max_jumps: config.max_jumps,
        coyote_ticks: config.coyote_ticks,
        jump_buffer_ticks: config.jump_buffer_ticks,
        jump_cut_multiplier: config.jump_cut_multiplier,
    };
    let mut vel = motor.velocity_vec();
    let mut state = begin_vertical_step(
        vel.y,
        motor.grounded,
        motor.coyote_ticks,
        motor.jump_buffer_ticks,
        motor.jumps_left,
        input.jump_held,
        input.jump_pressed,
        &params,
    );
    vel.y = state.vel_y;

    let target_h = Vec2::new(wish_world.x * config.move_speed, wish_world.z * config.move_speed);
    let accel = if state.was_grounded && !state.jumped { config.ground_accel } else { config.air_accel };
    let cur_h = Vec2::new(vel.x, vel.z);
    let next_h = if !accel.is_finite() || accel <= 0.0 { target_h } else { move_toward_vec2(cur_h, target_h, accel * dt) };
    vel.x = next_h.x;
    vel.z = next_h.y;

    apply_gravity(&mut vel.y, &params, dt);
    state.vel_y = vel.y;

    let start_pos = motor.position_vec();
    let desired = vel * dt;
    let Ok(res) = collision.move_character(&config.controller, start_pos, desired, dt) else {
        return MotorResult3d { position: start_pos, grounded: state.was_grounded, ..MotorResult3d::default() };
    };

    let up = config.controller.up.normalize_or(Vec3::Y);
    let hit_ceiling = res.collisions.iter().any(|c| c.normal.dot(up) < -0.5);
    let (landed, ceiling_hit, flags) = finish_vertical_step(&mut state, res.grounded, res.is_sliding_down_slope, hit_ceiling, &params);
    vel.y = state.vel_y;

    let walkable_grounded = res.grounded && !res.is_sliding_down_slope;
    motor.position = canon_vec3(res.position.to_array());
    motor.velocity = canon_vec3(vel.to_array());
    motor.yaw = yaw;
    motor.grounded = u32::from(walkable_grounded);
    motor.jumps_left = state.jumps_left;
    motor.coyote_ticks = state.coyote;
    motor.jump_buffer_ticks = state.jump_buffer;
    motor.flags = flags;
    motor.canonicalize();

    MotorResult3d {
        position: motor.position_vec(),
        translation: res.translation,
        grounded: walkable_grounded,
        is_sliding_down_slope: res.is_sliding_down_slope,
        jumped: state.jumped,
        landed,
        ceiling_hit,
        collisions: res.collisions,
    }
}

/// Server helper: drive an optional `KinematicPositionBased` proxy body in [`Physics3D`] from
/// `motor`'s authoritative pose so the character can push dynamic rigid bodies without the proxy
/// integrating movement a second time.
pub fn sync_character_proxy_3d(
    world: &mut World,
    physics: &mut Physics3D,
    entity: Entity,
    motor: &CharacterMotor3d,
) -> Result<(), NetPhysicsError> {
    let pos = motor.position_vec();
    if !pos.is_finite() {
        return Err(NetPhysicsError::NonFinite("sync_character_proxy_3d.position"));
    }
    let rot = motor.rotation_quat();
    if physics.body_handle(entity).is_some() {
        physics.set_next_kinematic_position(entity, pos, rot)?;
    }
    if let Ok(mut t) = world.get::<&mut Transform3D>(entity) {
        t.position = canon_vec3(pos.to_array());
        t.rotation = rot.to_array();
    }
    Ok(())
}
