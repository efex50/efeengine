//! Shared multiplayer wire protocol, replicated components, input, and predicted movement.

use efeengine_core::prelude::*;
use efeengine_multiplayer::{NetInput, Reader, WireError, Writer};
use efeengine_physics3d::{CharacterController3D, Physics3D, QueryFilter3D};

use crate::map::{ActiveMap, CROUCH_EYE_H, CROUCH_H, PLAYER_R, STAND_EYE_H, STAND_H, STEP_H};
use crate::weapons::WeaponId;

pub const NAME_LEN: usize = 12;
pub const FIXED_DT: f64 = 1.0 / 60.0;

// Input button bitmask
pub const BTN_FIRE: u16 = 1 << 0;
pub const BTN_ALT_FIRE: u16 = 1 << 1;
pub const BTN_JUMP: u16 = 1 << 2;
pub const BTN_CROUCH: u16 = 1 << 3;
pub const BTN_WALK: u16 = 1 << 4;
pub const BTN_RELOAD: u16 = 1 << 5;
pub const BTN_USE: u16 = 1 << 6;
pub const ALL_BUTTONS: u16 =
    BTN_FIRE | BTN_ALT_FIRE | BTN_JUMP | BTN_CROUCH | BTN_WALK | BTN_RELOAD | BTN_USE;

// Team codes
pub const TEAM_SPEC: u8 = 0;
pub const TEAM_T: u8 = 1;
pub const TEAM_CT: u8 = 2;

// Game mode codes
pub const MODE_DEFUSE: u8 = 0;
pub const MODE_DEATHMATCH: u8 = 1;

// Map IDs
pub const MAP_DUST2: u8 = 0;
pub const MAP_ASSAULT: u8 = 1;

// Match phase codes
pub const PHASE_FREEZE: u8 = 0;
pub const PHASE_LIVE: u8 = 1;
pub const PHASE_ROUND_END: u8 = 2;
pub const PHASE_MATCH_END: u8 = 3;

// Bomb states
pub const BOMB_NONE: u8 = 0;
pub const BOMB_CARRIED: u8 = 1;
pub const BOMB_PLANTED: u8 = 2;
pub const BOMB_DEFUSED: u8 = 3;
pub const BOMB_EXPLODED: u8 = 4;
pub const BOMB_DROPPED: u8 = 5;

/// Client-to-server input sent every fixed tick (60 Hz).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerInput {
    /// Forward (+1) / Backward (-1) wish.
    pub forward: f32,
    /// Right (+1) / Left (-1) wish.
    pub strafe: f32,
    /// Horizontal look angle in radians (0 = -Z, positive = left/CCW).
    pub yaw: f32,
    /// Vertical look angle in radians (-1.52..=1.52).
    pub pitch: f32,
    pub buttons: u16,
    /// 0 = unchanged, 1..=5 = weapon slot, 10..=21 = specific WeaponId + 10.
    pub weapon_req: u8,
    /// 0 = none, else `BuyItem as u8`.
    pub buy_req: u8,
    /// 0 = unchanged, 1 = T, 2 = CT.
    pub team_req: u8,
    /// Printable ASCII name, zero-padded.
    pub name: [u8; NAME_LEN],
}

impl NetInput for PlayerInput {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.forward);
        w.f32(self.strafe);
        w.f32(self.yaw);
        w.f32(self.pitch);
        w.u16(self.buttons);
        w.u8(self.weapon_req);
        w.u8(self.buy_req);
        w.u8(self.team_req);
        w.bytes(&self.name);
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self {
            forward: r.f32()?,
            strafe: r.f32()?,
            yaw: r.f32()?,
            pitch: r.f32()?,
            buttons: r.u16()?,
            weapon_req: r.u8()?,
            buy_req: r.u8()?,
            team_req: r.u8()?,
            name: r.array()?,
        })
    }
}

pub fn name_bytes(name: &str) -> [u8; NAME_LEN] {
    let mut out = [0u8; NAME_LEN];
    for (to, b) in out.iter_mut().zip(name.bytes().filter(|c| c.is_ascii_graphic() || *c == b' ')) {
        *to = b;
    }
    out
}

pub fn decode_name(bytes: &[u8; NAME_LEN], slot: u32) -> String {
    let s: String = bytes.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
    if s.trim().is_empty() {
        format!("Player{}", slot + 1)
    } else {
        s
    }
}

/// Predicted 3D kinematic body for a player (replicated as PREDICTED + interpolated).
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct PlayerBody {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vy: f32,
    pub vz: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub grounded: u8,
    pub crouched: u8,
    pub _pad: [u8; 2],
}

impl PlayerBody {
    pub fn pos(&self) -> Vec3 {
        vec3(self.x, self.y, self.z)
    }

    pub fn set_pos(&mut self, p: Vec3) {
        self.x = p.x;
        self.y = p.y;
        self.z = p.z;
    }

    pub fn vel(&self) -> Vec3 {
        vec3(self.vx, self.vy, self.vz)
    }

    pub fn set_vel(&mut self, v: Vec3) {
        self.vx = v.x;
        self.vy = v.y;
        self.vz = v.z;
    }

    pub fn eye_pos(&self) -> Vec3 {
        let h = if self.crouched != 0 { CROUCH_EYE_H } else { STAND_EYE_H };
        vec3(self.x, self.y + h, self.z)
    }

    pub fn height(&self) -> f32 {
        if self.crouched != 0 { CROUCH_H } else { STAND_H }
    }

    pub fn forward_dir(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        vec3(-sy * cp, sp, -cy * cp).normalize_or_zero()
    }
}

/// Authoritative combat, inventory, and match statistics for each player/bot.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct NetPlayer {
    pub slot: u32,
    pub money: u32,
    /// Incrementing counters so clients trigger crisp SFX/VFX without separate RPCs.
    pub shoot_seq: u32,
    pub hit_seq: u32,
    pub hurt_seq: u32,
    pub reload_seq: u32,
    pub buy_seq: u32,
    pub hp: u16,
    pub armor: u16,
    pub kills: u16,
    pub deaths: u16,
    pub ammo_mag: u16,
    pub ammo_reserve: u16,
    pub reload_ticks: u16,
    pub fire_cooldown: u16,
    pub respawn_ticks: u16,
    pub _pad16: u16,
    pub team: u8,
    pub alive: u8,
    pub is_bot: u8,
    pub helmet: u8,
    pub has_defuse_kit: u8,
    pub has_c4: u8,
    pub weapon: u8,
    pub primary_weapon: u8,
    pub secondary_weapon: u8,
    pub he_count: u8,
    pub flash_count: u8,
    pub smoke_count: u8,
    /// 0 = unscoped, 1 = zoom 1x (36 deg), 2 = zoom 2x (15 deg)
    pub scope_level: u8,
    /// 0..=255 flashbang intensity
    pub flash_alpha: u8,
    /// 0..=100 progress for planting or defusing
    pub action_progress: u8,
    /// 0 = none, 1 = planting, 2 = defusing
    pub action_kind: u8,
    pub name: [u8; NAME_LEN],
}

impl NetPlayer {
    pub fn display_name(&self) -> String {
        decode_name(&self.name, self.slot)
    }

    pub fn weapon_id(&self) -> WeaponId {
        WeaponId::from_u8(self.weapon)
    }
}

/// Singleton replicated match state entity.
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct NetMatch {
    pub phase_ticks: u32,
    pub bomb_x: f32,
    pub bomb_y: f32,
    pub bomb_z: f32,
    pub bomb_ticks: u32,
    /// Killfeed event counter + latest kill info
    pub kill_seq: u32,
    pub kill_attacker_slot: u32,
    pub kill_victim_slot: u32,
    /// Latest explosion/flash/smoke event counter
    pub blast_seq: u32,
    pub blast_x: f32,
    pub blast_y: f32,
    pub blast_z: f32,
    /// Latest bullet tracer endpoints for instant visual feedback
    pub tracer_seq: u32,
    pub tracer_ax: f32,
    pub tracer_ay: f32,
    pub tracer_az: f32,
    pub tracer_bx: f32,
    pub tracer_by: f32,
    pub tracer_bz: f32,
    pub round: u16,
    pub t_score: u16,
    pub ct_score: u16,
    pub _pad16: u16,
    pub mode: u8,
    pub map_id: u8,
    pub phase: u8,
    pub winner_team: u8,
    pub bomb_state: u8,
    pub bomb_site: u8,
    pub kill_attacker_team: u8,
    pub kill_victim_team: u8,
    pub kill_weapon: u8,
    pub kill_headshot: u8,
    pub blast_kind: u8,
    pub _pad8: u8,
}

/// Active thrown grenade entity (HE / Flash / Smoke).
#[script_component]
#[derive(Debug, Default, PartialEq)]
pub struct NetGrenade {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vy: f32,
    pub vz: f32,
    pub owner_slot: u32,
    pub fuse_ticks: u16,
    pub smoke_ticks: u16,
    /// 0 = HE, 1 = Flash, 2 = Smoke
    pub kind: u8,
    pub _pad: [u8; 3],
}

/// CS 1.6 style movement physics shared between server simulation and client prediction.
pub fn step_player_movement(
    body: &mut PlayerBody,
    input: &PlayerInput,
    weapon: WeaponId,
    frozen: bool,
    alive: bool,
    dt: f32,
    map: &ActiveMap,
) {
    body.yaw = input.yaw;
    body.pitch = input.pitch.clamp(-1.52, 1.52);

    if !alive {
        body.vx = 0.0;
        body.vy = 0.0;
        body.vz = 0.0;
        return;
    }

    let want_crouch = (input.buttons & BTN_CROUCH) != 0;
    if want_crouch {
        body.crouched = 1;
    } else if body.crouched != 0 {
        // Only uncrouch if headroom is clear
        if map.can_stand(body.pos(), PLAYER_R, STAND_H) {
            body.crouched = 0;
        }
    }

    if frozen {
        body.vx = 0.0;
        body.vz = 0.0;
        body.vy = (body.vy - 20.5 * dt).max(-25.0);
        let (p, v, grounded) = map.move_player(body.pos(), body.vel(), dt, body.height());
        body.set_pos(p);
        body.set_vel(v);
        body.grounded = u8::from(grounded);
        return;
    }

    let mut max_speed = weapon.spec().move_speed;
    if body.crouched != 0 {
        max_speed *= 0.42;
    } else if (input.buttons & BTN_WALK) != 0 {
        max_speed *= 0.52;
    }

    // Horizontal wish direction from yaw (0 = -Z, +yaw = CCW left)
    let (sy, cy) = body.yaw.sin_cos();
    let fwd = vec3(-sy, 0.0, -cy);
    let right = vec3(cy, 0.0, -sy);
    let wish = (fwd * input.forward.clamp(-1.0, 1.0) + right * input.strafe.clamp(-1.0, 1.0))
        .clamp_length_max(1.0);
    let wish_speed = wish.length() * max_speed;
    let wish_dir = wish.normalize_or_zero();

    let mut vel = body.vel();
    if body.grounded != 0 {
        // CS 1.6 crisp ground friction
        let horiz = vec3(vel.x, 0.0, vel.z);
        let speed = horiz.length();
        if speed > 0.001 {
            let control = speed.max(2.5);
            let drop = control * 5.6 * dt;
            let new_speed = (speed - drop).max(0.0) / speed;
            vel.x *= new_speed;
            vel.z *= new_speed;
        }
        // Ground acceleration
        let cur = vel.x * wish_dir.x + vel.z * wish_dir.z;
        let add = wish_speed - cur;
        if add > 0.0 {
            let accel = (9.5 * max_speed * dt).min(add);
            vel.x += wish_dir.x * accel;
            vel.z += wish_dir.z * accel;
        }
        // Jump
        if (input.buttons & BTN_JUMP) != 0 {
            vel.y = 7.4;
            body.grounded = 0;
        }
    } else {
        // Air strafe acceleration (classic GoldSrc feel)
        let air_cap = wish_speed.min(1.4);
        let cur = vel.x * wish_dir.x + vel.z * wish_dir.z;
        let add = air_cap - cur;
        if add > 0.0 {
            let accel = (12.0 * max_speed * dt).min(add);
            vel.x += wish_dir.x * accel;
            vel.z += wish_dir.z * accel;
        }
    }

    // Gravity
    vel.y = (vel.y - 20.5 * dt).max(-28.0);

    let (new_pos, new_vel, grounded) = map.move_player(body.pos(), vel, dt, body.height());
    body.set_pos(new_pos);
    body.set_vel(new_vel);
    body.grounded = u8::from(grounded);
}

/// CS 1.6 movement backed by `efeengine-physics3d` `CharacterController3D`, with fallback to
/// [`step_player_movement`] when no `Physics3D` resource is available.
#[allow(clippy::too_many_arguments)]
pub fn step_player_movement_physics(
    body: &mut PlayerBody,
    input: &PlayerInput,
    weapon: WeaponId,
    frozen: bool,
    alive: bool,
    dt: f32,
    map: &ActiveMap,
    physics: Option<&Physics3D>,
) {
    let Some(phys) = physics else {
        step_player_movement(body, input, weapon, frozen, alive, dt, map);
        return;
    };

    body.yaw = input.yaw;
    body.pitch = input.pitch.clamp(-1.52, 1.52);

    if !alive {
        body.vx = 0.0;
        body.vy = 0.0;
        body.vz = 0.0;
        return;
    }

    let fixed_filter = QueryFilter3D::new().only_fixed();
    let want_crouch = (input.buttons & BTN_CROUCH) != 0;
    if want_crouch {
        body.crouched = 1;
    } else if body.crouched != 0 {
        // Resize capsule upward only when headroom is clear against static map geometry.
        if let Ok(mut stand_ctrl) = CharacterController3D::from_total_height(CROUCH_H, PLAYER_R) {
            let crouch_center = body.pos() + vec3(0.0, CROUCH_H * 0.5, 0.0);
            match stand_ctrl.try_resize(phys, crouch_center, STAND_H, &fixed_filter) {
                Ok(Some(_)) => body.crouched = 0,
                Ok(None) => {}
                Err(_) => {
                    if map.can_stand(body.pos(), PLAYER_R, STAND_H) {
                        body.crouched = 0;
                    }
                }
            }
        } else if map.can_stand(body.pos(), PLAYER_R, STAND_H) {
            body.crouched = 0;
        }
    }

    let height = body.height();
    let half_h = height * 0.5;
    let Ok(mut controller) = CharacterController3D::from_total_height(height, PLAYER_R) else {
        step_player_movement(body, input, weapon, frozen, alive, dt, map);
        return;
    };
    controller.step_height = Some(STEP_H);
    controller.snap_to_ground = Some(0.25);
    controller.max_slope_climb_angle = 48.0_f32.to_radians();
    controller.min_slope_slide_angle = 55.0_f32.to_radians();

    if frozen {
        body.vx = 0.0;
        body.vz = 0.0;
        body.vy = (body.vy - 20.5 * dt).max(-25.0);
        let center = body.pos() + vec3(0.0, half_h, 0.0);
        if let Ok(moved) = controller.move_pure(phys, center, body.vel() * dt, dt, &fixed_filter) {
            let mut new_pos = moved.position - vec3(0.0, half_h, 0.0);
            if moved.grounded && body.vy <= 0.0 {
                body.vy = 0.0;
            }
            if new_pos.y < -15.0 {
                new_pos.y = 1.0;
                body.vy = 0.0;
            }
            body.set_pos(new_pos);
            body.grounded = u8::from(moved.grounded);
        } else {
            let (p, v, grounded) = map.move_player(body.pos(), body.vel(), dt, height);
            body.set_pos(p);
            body.set_vel(v);
            body.grounded = u8::from(grounded);
        }
        return;
    }

    let mut max_speed = weapon.spec().move_speed;
    if body.crouched != 0 {
        max_speed *= 0.42;
    } else if (input.buttons & BTN_WALK) != 0 {
        max_speed *= 0.52;
    }

    let (sy, cy) = body.yaw.sin_cos();
    let fwd = vec3(-sy, 0.0, -cy);
    let right = vec3(cy, 0.0, -sy);
    let wish = (fwd * input.forward.clamp(-1.0, 1.0) + right * input.strafe.clamp(-1.0, 1.0))
        .clamp_length_max(1.0);
    let wish_speed = wish.length() * max_speed;
    let wish_dir = wish.normalize_or_zero();

    let mut vel = body.vel();
    if body.grounded != 0 {
        let horiz = vec3(vel.x, 0.0, vel.z);
        let speed = horiz.length();
        if speed > 0.001 {
            let control = speed.max(2.5);
            let drop = control * 5.6 * dt;
            let new_speed = (speed - drop).max(0.0) / speed;
            vel.x *= new_speed;
            vel.z *= new_speed;
        }
        let cur = vel.x * wish_dir.x + vel.z * wish_dir.z;
        let add = wish_speed - cur;
        if add > 0.0 {
            let accel = (9.5 * max_speed * dt).min(add);
            vel.x += wish_dir.x * accel;
            vel.z += wish_dir.z * accel;
        }
        if (input.buttons & BTN_JUMP) != 0 {
            vel.y = 7.4;
            body.grounded = 0;
        }
    } else {
        let air_cap = wish_speed.min(1.4);
        let cur = vel.x * wish_dir.x + vel.z * wish_dir.z;
        let add = air_cap - cur;
        if add > 0.0 {
            let accel = (12.0 * max_speed * dt).min(add);
            vel.x += wish_dir.x * accel;
            vel.z += wish_dir.z * accel;
        }
    }

    vel.y = (vel.y - 20.5 * dt).max(-28.0);
    if vel.y > 0.0 {
        controller.snap_to_ground = None;
    }

    let center = body.pos() + vec3(0.0, half_h, 0.0);
    if let Ok(moved) = controller.move_pure(phys, center, vel * dt, dt, &fixed_filter) {
        let mut new_pos = moved.position - vec3(0.0, half_h, 0.0);
        if moved.grounded && vel.y <= 0.0 {
            vel.y = 0.0;
        } else if vel.y > 0.0 && moved.collisions.iter().any(|c| c.normal.y < -0.5) {
            vel.y = 0.0;
        }

        // Slide horizontal velocity cleanly against vertical walls without killing stair speed.
        let desired_xz = vec2(vel.x, vel.z) * dt;
        let actual_xz = vec2(moved.translation.x, moved.translation.z);
        if desired_xz.length_squared() > 1e-6 && actual_xz.length_squared() < desired_xz.length_squared() * 0.85 {
            for col in &moved.collisions {
                if col.normal.y.abs() < 0.35 {
                    let n = vec3(col.normal.x, 0.0, col.normal.z).normalize_or_zero();
                    let vn = vel.x * n.x + vel.z * n.z;
                    if vn < 0.0 {
                        vel.x -= n.x * vn;
                        vel.z -= n.z * vn;
                    }
                }
            }
        }

        if new_pos.y < -15.0 {
            new_pos.y = 1.0;
            vel.y = 0.0;
        }
        body.set_pos(new_pos);
        body.set_vel(vel);
        body.grounded = u8::from(moved.grounded);
    } else {
        let (new_pos, new_vel, grounded) = map.move_player(body.pos(), vel, dt, height);
        body.set_pos(new_pos);
        body.set_vel(new_vel);
        body.grounded = u8::from(grounded);
    }
}

/// Server-side input validation: reject NaN/inf, unknown button bits, or illegal characters.
pub fn validate_input(input: &mut PlayerInput) -> bool {
    if !input.forward.is_finite()
        || !input.strafe.is_finite()
        || !input.yaw.is_finite()
        || !input.pitch.is_finite()
    {
        return false;
    }
    if input.buttons & !ALL_BUTTONS != 0 {
        return false;
    }
    if input.name.iter().any(|&c| c != 0 && !(c.is_ascii_graphic() || c == b' ')) {
        return false;
    }
    input.forward = input.forward.clamp(-1.0, 1.0);
    input.strafe = input.strafe.clamp(-1.0, 1.0);
    input.pitch = input.pitch.clamp(-1.52, 1.52);
    true
}
