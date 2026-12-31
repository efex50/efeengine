//! Predictable 2D kinematic character motor against [`StaticCollision2d`].
//!
//! Run [`predict_character_2d`] inside the multiplayer simulation callback on **both** the
//! server and the predicting client so replay after a correction executes the exact same math.
//!
//! What is predicted:
//! - Ground and air horizontal movement with acceleration.
//! - Static slopes (walkable climb angle and steep-slope sliding).
//! - Static stairs (via `CharacterController2D::step_height`).
//! - Static one-way platforms (pass through from below or while rising, land from above).
//! - Gravity, jumping, multiple jumps, coyote time, jump buffering, optional jump-cut, and
//!   ceiling bumps.
//!
//! What is **not** predicted (remains server-authoritative and reconciles smoothly without
//! jitter via [`CharacterPresenter2d`](crate::CharacterPresenter2d)):
//! - Moving platforms.
//! - Dynamic rigid bodies (pushing them happens server-side via [`sync_character_proxy_2d`]).
//! - Player-to-player collisions, knocks/explosions, and gameplay teleports.

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec2;
use efeengine_core::prelude::script_component;
use efeengine_multiplayer::protocol::fnv1a64;
use efeengine_multiplayer::{NetInput, Reader, WireError, Writer};
use efeengine_physics2d::{CharacterCollision2D, CharacterController2D, DEFAULT_LENGTH_UNIT, Physics2D};

use crate::config::{NetPhysicsError, canon_finite};
use crate::static_world::dim2::StaticCollision2d;

/// Character is sliding down a slope steeper than `min_slope_slide_angle`.
pub const MOTOR_FLAG_SLIDING: u32 = 1 << 0;
/// Character hit a ceiling during this step (upward velocity was zeroed).
pub const MOTOR_FLAG_CEILING_HIT: u32 = 1 << 1;
/// A jump triggered during this step.
pub const MOTOR_FLAG_JUMPED: u32 = 1 << 2;
/// Character transitioned from airborne to grounded during this step.
pub const MOTOR_FLAG_LANDED: u32 = 1 << 3;

const INPUT_JUMP_HELD: u8 = 1 << 0;
const INPUT_JUMP_PRESSED: u8 = 1 << 1;
const INPUT_KNOWN_BITS: u8 = INPUT_JUMP_HELD | INPUT_JUMP_PRESSED;

/// Replicated, replayable state of a 2D kinematic character motor (40 bytes, zero padding).
///
/// Every mutable value that affects the next predicted tick lives inside this struct. Do not
/// keep shadow copies of `velocity`, `grounded`, coyote time, or jump buffers in separate
/// non-replicated resources or script fields.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct CharacterMotor2d {
    /// Capsule center world position `[x, y]`.
    pub position: [f32; 2],
    /// Current velocity `[vx, vy]` in world units/s.
    pub velocity: [f32; 2],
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

impl CharacterMotor2d {
    /// Spawn a grounded/airborne motor at `position` with zero velocity.
    pub fn at(position: Vec2) -> Self {
        Self { position: [canon_finite(position.x), canon_finite(position.y)], ..Self::default() }
    }

    /// Current capsule center as a [`Vec2`].
    #[inline]
    pub fn position_vec(&self) -> Vec2 {
        Vec2::new(self.position[0], self.position[1])
    }

    /// Current velocity as a [`Vec2`].
    #[inline]
    pub fn velocity_vec(&self) -> Vec2 {
        Vec2::new(self.velocity[0], self.velocity[1])
    }

    /// Whether the character is currently grounded.
    #[inline]
    pub fn is_grounded(&self) -> bool {
        self.grounded != 0
    }

    /// Teleport the motor to `position`, resetting velocity (optionally) and bumping
    /// `discontinuity` so the owning client snaps immediately.
    pub fn teleport(&mut self, position: Vec2, clear_velocity: bool) {
        self.position = [canon_finite(position.x), canon_finite(position.y)];
        if clear_velocity {
            self.velocity = [0.0, 0.0];
        }
        self.coyote_ticks = 0;
        self.jump_buffer_ticks = 0;
        self.flags = 0;
        self.discontinuity = self.discontinuity.wrapping_add(1);
    }

    /// Canonicalize floats (replace non-finite values with `0.0`, normalize `-0.0` to `+0.0`).
    pub fn canonicalize(&mut self) {
        self.position = [canon_finite(self.position[0]), canon_finite(self.position[1])];
        self.velocity = [canon_finite(self.velocity[0]), canon_finite(self.velocity[1])];
    }
}

/// Compact per-tick input consumed by [`predict_character_2d`] (5 bytes on the wire).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CharacterInput2d {
    /// Horizontal movement axis (clamped to `-1.0..=1.0`).
    pub move_x: f32,
    /// Whether the jump button is currently held down.
    pub jump_held: bool,
    /// Whether the jump button was newly pressed for this tick.
    pub jump_pressed: bool,
}

impl NetInput for CharacterInput2d {
    fn encode(&self, w: &mut Writer) {
        let move_x = if self.move_x.is_finite() { canon_finite(self.move_x.clamp(-1.0, 1.0)) } else { 0.0 };
        let mut bits = 0u8;
        if self.jump_held {
            bits |= INPUT_JUMP_HELD;
        }
        if self.jump_pressed {
            bits |= INPUT_JUMP_PRESSED;
        }
        w.f32(move_x);
        w.u8(bits);
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let move_x = r.f32()?;
        let bits = r.u8()?;
        if !(-1.0..=1.0).contains(&move_x) || bits & !INPUT_KNOWN_BITS != 0 {
            return Err(WireError::Invalid("character input out of range"));
        }
        Ok(Self { move_x: canon_finite(move_x), jump_held: bits & INPUT_JUMP_HELD != 0, jump_pressed: bits & INPUT_JUMP_PRESSED != 0 })
    }
}

/// Shared movement and shape parameters for [`predict_character_2d`].
///
/// Server and client must use identical values; include [`content_hash`](Self::content_hash) (or
/// [`geometry_digest`]) in the multiplayer handshake's `Config::content`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterMotorConfig2d {
    /// Underlying capsule shape and slope/stair/snap settings.
    pub controller: CharacterController2D,
    /// Vertical acceleration in world units/s^2 (negative for downward gravity under `+Y` up).
    pub gravity: f32,
    /// Target horizontal speed in world units/s at `move_x = ±1.0`.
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

impl Default for CharacterMotorConfig2d {
    fn default() -> Self {
        Self::pixels(DEFAULT_LENGTH_UNIT)
    }
}

impl CharacterMotorConfig2d {
    /// Pixel-scale defaults matching `Physics2DConfig::pixels(pixels_per_meter)`.
    pub fn pixels(pixels_per_meter: f32) -> Self {
        let lu = if pixels_per_meter.is_finite() && pixels_per_meter > 0.0 { pixels_per_meter } else { DEFAULT_LENGTH_UNIT };
        Self {
            controller: CharacterController2D::new(0.55 * lu, 0.35 * lu),
            gravity: -9.81 * lu,
            move_speed: 7.0 * lu,
            ground_accel: 60.0 * lu,
            air_accel: 35.0 * lu,
            max_fall_speed: 25.0 * lu,
            jump_speed: 6.5 * lu,
            max_jumps: 1,
            coyote_ticks: 6,
            jump_buffer_ticks: 6,
            jump_cut_multiplier: 1.0,
        }
    }

    /// Metre-scale defaults matching `Physics2DConfig::meters()`.
    pub fn meters() -> Self {
        Self::pixels(1.0)
    }

    /// Deterministic hash of all controller and motor parameters (independent of platform).
    pub fn content_hash(&self) -> u64 {
        let mut buf = Vec::with_capacity(96);
        let push = |b: &mut Vec<u8>, v: f32| b.extend_from_slice(&canon_finite(v).to_le_bytes());
        let c = self.controller;
        push(&mut buf, c.half_height);
        push(&mut buf, c.radius);
        push(&mut buf, c.max_slope_climb_angle);
        push(&mut buf, c.min_slope_slide_angle);
        buf.push(u8::from(c.step_height.is_some()));
        push(&mut buf, c.step_height.unwrap_or(0.0));
        push(&mut buf, c.step_min_width);
        buf.push(u8::from(c.snap_to_ground.is_some()));
        push(&mut buf, c.snap_to_ground.unwrap_or(0.0));
        push(&mut buf, c.offset);
        push(&mut buf, c.up.x);
        push(&mut buf, c.up.y);
        buf.push(u8::from(c.slide));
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
pub fn geometry_digest_2d(collision: &StaticCollision2d, config: &CharacterMotorConfig2d) -> [u8; 32] {
    let ch = collision.content_hash();
    let mh = config.content_hash();
    let mut base = [0u8; 17];
    base[0..8].copy_from_slice(&ch.to_le_bytes());
    base[8..16].copy_from_slice(&mh.to_le_bytes());
    let mut out = [0u8; 32];
    for (i, chunk) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        base[16] = i as u8;
        chunk.copy_from_slice(&fnv1a64(&base).to_le_bytes());
    }
    out
}

/// Detailed outcome of a single [`predict_character_2d`] step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MotorResult2d {
    /// Updated capsule center position.
    pub position: Vec2,
    /// Effective displacement applied during this tick.
    pub translation: Vec2,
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
    pub collisions: Vec<CharacterCollision2D>,
}

#[inline]
fn move_toward(current: f32, target: f32, max_delta: f32) -> f32 {
    if (target - current).abs() <= max_delta { target } else { current + (target - current).signum() * max_delta }
}

#[inline]
fn motor_is_finite(m: &CharacterMotor2d) -> bool {
    m.position[0].is_finite() && m.position[1].is_finite() && m.velocity[0].is_finite() && m.velocity[1].is_finite()
}

/// Typed interpolator for [`CharacterMotor2d`] when replicated with `interpolated` for remote
/// characters: blends position/velocity linearly, snaps on `discontinuity` or non-finite values,
/// and takes discrete flags/counters from `b` (or `a` at `t <= 0.0`).
pub fn interpolate_motor_2d(a: CharacterMotor2d, b: CharacterMotor2d, t: f32) -> CharacterMotor2d {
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
    out.position = [
        canon_finite(a.position[0] + (b.position[0] - a.position[0]) * t),
        canon_finite(a.position[1] + (b.position[1] - a.position[1]) * t),
    ];
    out.velocity = [
        canon_finite(a.velocity[0] + (b.velocity[0] - a.velocity[0]) * t),
        canon_finite(a.velocity[1] + (b.velocity[1] - a.velocity[1]) * t),
    ];
    out.canonicalize();
    out
}

/// Advance a 2D character motor one fixed tick against an immutable [`StaticCollision2d`].
///
/// Server and predicting client call this exact function with the same `input`, `collision`,
/// `config`, and fixed `dt`. Returns default/empty movement without modifying position if `dt` is
/// non-positive or non-finite.
pub fn predict_character_2d(
    motor: &mut CharacterMotor2d,
    input: CharacterInput2d,
    collision: &StaticCollision2d,
    config: &CharacterMotorConfig2d,
    dt: f32,
) -> MotorResult2d {
    motor.canonicalize();
    if !dt.is_finite() || dt <= 0.0 {
        return MotorResult2d { position: motor.position_vec(), grounded: motor.is_grounded(), ..MotorResult2d::default() };
    }

    let move_x = if input.move_x.is_finite() { input.move_x.clamp(-1.0, 1.0) } else { 0.0 };
    let was_grounded = motor.grounded != 0;
    let mut vel = motor.velocity_vec();
    let mut coyote = if was_grounded { config.coyote_ticks } else { motor.coyote_ticks };
    let mut jump_buffer = if input.jump_pressed { config.jump_buffer_ticks } else { motor.jump_buffer_ticks.saturating_sub(1) };
    let want_jump = input.jump_pressed || motor.jump_buffer_ticks > 0;
    let can_ground_jump = was_grounded || coyote > 0;
    let can_air_jump = !can_ground_jump && motor.jumps_left > 0;
    let max_air_jumps = config.max_jumps.saturating_sub(1);
    let mut jumps_left = if was_grounded { max_air_jumps } else { motor.jumps_left };
    let mut jumped = false;

    if want_jump && config.max_jumps > 0 && (can_ground_jump || can_air_jump) {
        vel.y = config.jump_speed;
        coyote = 0;
        jump_buffer = 0;
        jumped = true;
        jumps_left = if can_ground_jump { max_air_jumps } else { jumps_left.saturating_sub(1) };
    } else if !jumped && !input.jump_held && vel.y > 0.0 && config.jump_cut_multiplier.is_finite() && config.jump_cut_multiplier < 1.0 {
        let cap = (config.jump_speed * config.jump_cut_multiplier.max(0.0)).max(0.0);
        if vel.y > cap {
            vel.y = cap;
        }
    }

    let target_vx = move_x * config.move_speed;
    let accel = if was_grounded && !jumped { config.ground_accel } else { config.air_accel };
    vel.x = if !accel.is_finite() || accel <= 0.0 { target_vx } else { move_toward(vel.x, target_vx, accel * dt) };

    vel.y += config.gravity * dt;
    if config.max_fall_speed.is_finite() && config.max_fall_speed > 0.0 && vel.y < -config.max_fall_speed {
        vel.y = -config.max_fall_speed;
    }

    let start_pos = motor.position_vec();
    let desired = vel * dt;
    let Ok(res) = collision.move_character(&config.controller, start_pos, desired, dt) else {
        return MotorResult2d { position: start_pos, grounded: was_grounded, ..MotorResult2d::default() };
    };

    let ceiling_hit = vel.y > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5);
    if ceiling_hit {
        vel.y = 0.0;
    }
    if res.grounded && vel.y <= 0.0 {
        vel.y = 0.0;
    }

    let landed = !was_grounded && res.grounded;
    if res.grounded {
        jumps_left = max_air_jumps;
        coyote = config.coyote_ticks;
    } else if !was_grounded && !jumped {
        coyote = coyote.saturating_sub(1);
    }

    let mut flags = 0u32;
    if res.is_sliding_down_slope {
        flags |= MOTOR_FLAG_SLIDING;
    }
    if ceiling_hit {
        flags |= MOTOR_FLAG_CEILING_HIT;
    }
    if jumped {
        flags |= MOTOR_FLAG_JUMPED;
    }
    if landed {
        flags |= MOTOR_FLAG_LANDED;
    }

    motor.position = [canon_finite(res.position.x), canon_finite(res.position.y)];
    motor.velocity = [canon_finite(vel.x), canon_finite(vel.y)];
    motor.grounded = u32::from(res.grounded);
    motor.jumps_left = jumps_left;
    motor.coyote_ticks = coyote;
    motor.jump_buffer_ticks = jump_buffer;
    motor.flags = flags;
    motor.canonicalize();

    MotorResult2d {
        position: motor.position_vec(),
        translation: res.translation,
        grounded: res.grounded,
        is_sliding_down_slope: res.is_sliding_down_slope,
        jumped,
        landed,
        ceiling_hit,
        collisions: res.collisions,
    }
}

/// Server helper: drive an optional `KinematicPositionBased` proxy body in [`Physics2D`] from
/// `motor`'s authoritative position so the character can push dynamic rigid bodies without the
/// proxy integrating movement a second time.
pub fn sync_character_proxy_2d(
    world: &mut World,
    physics: &mut Physics2D,
    entity: Entity,
    motor: &CharacterMotor2d,
) -> Result<(), NetPhysicsError> {
    let pos = motor.position_vec();
    if !pos.is_finite() {
        return Err(NetPhysicsError::NonFinite("sync_character_proxy_2d.position"));
    }
    if physics.body_handle(entity).is_some() {
        physics.set_next_kinematic_position(entity, pos, 0.0)?;
    }
    if let Ok(mut t) = world.get::<&mut efeengine_core::prelude::Transform>(entity) {
        t.position = pos;
    }
    Ok(())
}
