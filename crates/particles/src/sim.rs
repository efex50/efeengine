//! 2D particle stepping and camera-culled `Quad2D` emission.

use efeengine_core::glam::{Affine2, Vec2};
use efeengine_core::render::{CameraView, Quad2D};

use crate::component::ParticleEmitter2D;
use crate::spawn::{SpawnClock, finite_or_zero, non_neg_or_zero, ordered_pair, positive_or_zero};

/// Structure-of-arrays storage for one emitter's live particles.
pub(crate) struct EmitterPool {
    pub(crate) pos_x: Vec<f32>,
    pub(crate) pos_y: Vec<f32>,
    pub(crate) vel_x: Vec<f32>,
    pub(crate) vel_y: Vec<f32>,
    pub(crate) age: Vec<f32>,
    pub(crate) life: Vec<f32>,
    pub(crate) angle: Vec<f32>,
    pub(crate) spin: Vec<f32>,
    pub(crate) clock: SpawnClock,
    pub(crate) last_seen: u64,
}

impl EmitterPool {
    pub(crate) fn new(seed: u32, stamp: u64) -> Self {
        Self {
            pos_x: Vec::new(),
            pos_y: Vec::new(),
            vel_x: Vec::new(),
            vel_y: Vec::new(),
            age: Vec::new(),
            life: Vec::new(),
            angle: Vec::new(),
            spin: Vec::new(),
            clock: SpawnClock::new(u64::from(seed)),
            last_seen: stamp,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.age.len()
    }

    pub(crate) fn clear_live(&mut self) {
        self.pos_x.clear();
        self.pos_y.clear();
        self.vel_x.clear();
        self.vel_y.clear();
        self.age.clear();
        self.life.clear();
        self.angle.clear();
        self.spin.clear();
    }

    /// Empties the pool; the next step seeds the random numbers from the emitter again.
    pub(crate) fn clear(&mut self) {
        self.clear_live();
        self.clock = SpawnClock::new(0);
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        self.pos_x.truncate(len);
        self.pos_y.truncate(len);
        self.vel_x.truncate(len);
        self.vel_y.truncate(len);
        self.age.truncate(len);
        self.life.truncate(len);
        self.angle.truncate(len);
        self.spin.truncate(len);
    }

    pub(crate) fn reserve_to(&mut self, target_len: usize) {
        let len = self.len();
        if target_len <= len {
            return;
        }
        let need = target_len - len;
        if self.age.capacity() < target_len {
            self.pos_x.reserve(need);
            self.pos_y.reserve(need);
            self.vel_x.reserve(need);
            self.vel_y.reserve(need);
            self.age.reserve(need);
            self.life.reserve(need);
            self.angle.reserve(need);
            self.spin.reserve(need);
        }
    }

    #[inline]
    pub(crate) fn swap_remove(&mut self, i: usize) {
        self.pos_x.swap_remove(i);
        self.pos_y.swap_remove(i);
        self.vel_x.swap_remove(i);
        self.vel_y.swap_remove(i);
        self.age.swap_remove(i);
        self.life.swap_remove(i);
        self.angle.swap_remove(i);
        self.spin.swap_remove(i);
    }

    #[inline]
    pub(crate) fn push_particle(&mut self, px: f32, py: f32, vx: f32, vy: f32, age: f32, life: f32, angle: f32, spin: f32) {
        self.pos_x.push(px);
        self.pos_y.push(py);
        self.vel_x.push(vx);
        self.vel_y.push(vy);
        self.age.push(age);
        self.life.push(life);
        self.angle.push(angle);
        self.spin.push(spin);
    }
}

/// Oriented 2D camera box in world space used to cull particles by bounding radius.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CullBounds {
    position: Vec2,
    right: Vec2,
    up: Vec2,
    half_w: f32,
    half_h: f32,
}

impl CullBounds {
    pub(crate) fn from_camera(cam: &CameraView) -> Option<Self> {
        if !cam.position.is_finite() || !cam.rotation.is_finite() {
            return None;
        }
        let zoom = if cam.zoom.is_finite() && cam.zoom > 0.0 { cam.zoom } else { 1.0 };
        let w = cam.viewport.0.max(1) as f32;
        let h = cam.viewport.1.max(1) as f32;
        let half_w = w * 0.5 / zoom;
        let half_h = h * 0.5 / zoom;
        if !(half_w.is_finite() && half_h.is_finite()) {
            return None;
        }
        let (s, c) = cam.rotation.sin_cos();
        Some(Self { position: cam.position, right: Vec2::new(c, s), up: Vec2::new(-s, c), half_w, half_h })
    }

    #[inline]
    pub(crate) fn contains_circle(&self, center: Vec2, radius: f32) -> bool {
        let d = center - self.position;
        let lx = d.dot(self.right);
        let ly = d.dot(self.up);
        lx.abs() <= self.half_w + radius && ly.abs() <= self.half_h + radius
    }
}

/// Closed-form coefficients for constant acceleration with linear drag `dv/dt = g - drag * v`.
#[derive(Clone, Copy)]
struct DragStep {
    /// Velocity decay `exp(-drag * dt)`.
    vel_scale: f32,
    /// Position coefficient for velocity and velocity coefficient for acceleration: `(1 - exp(-k*dt)) / k`.
    c1: f32,
    /// Position coefficient for acceleration: `(dt - c1) / k`.
    c2: f32,
}

impl DragStep {
    fn new(drag: f32, dt: f32) -> Self {
        let x = drag * dt;
        if x < 1e-4 {
            // Taylor expansion avoids cancellation when `drag * dt` is tiny.
            let x2 = x * x;
            let c1 = dt * (1.0 - 0.5 * x + x2 * (1.0 / 6.0));
            let c2 = 0.5 * dt * dt * (1.0 - x * (1.0 / 3.0) + x2 * (1.0 / 12.0));
            Self { vel_scale: 1.0 - x + 0.5 * x2, c1, c2 }
        } else {
            let vel_scale = (-x).exp();
            let c1 = -((-x).exp_m1()) / drag;
            let c2 = (dt - c1) / drag;
            Self { vel_scale, c1, c2 }
        }
    }

    #[inline]
    fn advance(&self, px: f32, py: f32, vx: f32, vy: f32, gx: f32, gy: f32) -> (f32, f32, f32, f32) {
        let nx = px + vx * self.c1 + gx * self.c2;
        let ny = py + vy * self.c1 + gy * self.c2;
        let nvx = vx * self.vel_scale + gx * self.c1;
        let nvy = vy * self.vel_scale + gy * self.c1;
        (nx, ny, nvx, nvy)
    }
}

/// Advances one emitter pool by `dt` seconds with emitter transform `affine` and effective `cap`.
pub(crate) fn step_emitter(pool: &mut EmitterPool, emitter: &ParticleEmitter2D, affine: Affine2, dt: f32, cap: usize) {
    if cap == 0 {
        pool.clear_live();
        pool.clock.clear_pending();
        return;
    }
    if pool.len() > cap {
        pool.truncate(cap);
    }
    pool.clock.ensure_rng(u64::from(emitter.seed));
    if emitter.paused != 0 || !(dt.is_finite() && dt > 0.0) {
        return;
    }

    let gx = finite_or_zero(emitter.gravity.x);
    let gy = finite_or_zero(emitter.gravity.y);
    let drag = non_neg_or_zero(emitter.drag);

    let mut i = 0;
    if drag == 0.0 {
        // Exact constant-acceleration step when drag is zero.
        let dt2_half = 0.5 * dt * dt;
        while i < pool.len() {
            let age = pool.age[i] + dt;
            let life = pool.life[i];
            if !(age.is_finite() && life.is_finite() && life > 0.0 && age < life) {
                pool.swap_remove(i);
                continue;
            }
            let px = pool.pos_x[i];
            let py = pool.pos_y[i];
            let vx0 = pool.vel_x[i];
            let vy0 = pool.vel_y[i];
            let spin = pool.spin[i];
            let nx = px + vx0 * dt + gx * dt2_half;
            let ny = py + vy0 * dt + gy * dt2_half;
            let nvx = vx0 + gx * dt;
            let nvy = vy0 + gy * dt;
            let nangle = pool.angle[i] + spin * dt;
            if !(nx.is_finite() && ny.is_finite() && nvx.is_finite() && nvy.is_finite() && nangle.is_finite()) {
                pool.swap_remove(i);
                continue;
            }
            pool.pos_x[i] = nx;
            pool.pos_y[i] = ny;
            pool.vel_x[i] = nvx;
            pool.vel_y[i] = nvy;
            pool.age[i] = age;
            pool.angle[i] = nangle;
            i += 1;
        }
    } else {
        let step = DragStep::new(drag, dt);
        while i < pool.len() {
            let age = pool.age[i] + dt;
            let life = pool.life[i];
            if !(age.is_finite() && life.is_finite() && life > 0.0 && age < life) {
                pool.swap_remove(i);
                continue;
            }
            let (nx, ny, nvx, nvy) = step.advance(pool.pos_x[i], pool.pos_y[i], pool.vel_x[i], pool.vel_y[i], gx, gy);
            let nangle = pool.angle[i] + pool.spin[i] * dt;
            if !(nx.is_finite() && ny.is_finite() && nvx.is_finite() && nvy.is_finite() && nangle.is_finite()) {
                pool.swap_remove(i);
                continue;
            }
            pool.pos_x[i] = nx;
            pool.pos_y[i] = ny;
            pool.vel_x[i] = nvx;
            pool.vel_y[i] = nvy;
            pool.age[i] = age;
            pool.angle[i] = nangle;
            i += 1;
        }
    }

    let batch = pool.clock.advance(dt, emitter.rate, cap);
    let total_req = batch.total();
    if total_req == 0 || pool.len() >= cap {
        return;
    }

    let (life_lo, life_hi) = ordered_pair(positive_or_zero(emitter.lifetime.x), positive_or_zero(emitter.lifetime.y));
    if life_hi <= 0.0 {
        return;
    }
    let (speed_lo, speed_hi) = ordered_pair(non_neg_or_zero(emitter.speed.x), non_neg_or_zero(emitter.speed.y));
    let (spin_lo, spin_hi) = ordered_pair(finite_or_zero(emitter.spin.x), finite_or_zero(emitter.spin.y));
    let spread = finite_or_zero(emitter.spread).clamp(0.0, std::f32::consts::PI);
    let base_dir = finite_or_zero(emitter.direction);

    let (origin, emit_base) = if emitter.local_space != 0 {
        (Vec2::ZERO, base_dir)
    } else {
        let origin = affine.translation;
        if !origin.is_finite() {
            return;
        }
        let world_rot = affine.matrix2.x_axis.try_normalize().map_or(0.0, |a| a.y.atan2(a.x));
        (origin, base_dir + world_rot)
    };

    let room = cap - pool.len();
    pool.reserve_to(pool.len() + total_req.min(room));

    let spawn_one = |pool: &mut EmitterPool, sub_age: f32| {
        let u = pool.clock.next_unit_f32();
        let emit_angle = emit_base + (2.0 * u - 1.0) * spread;
        let (sin_a, cos_a) = emit_angle.sin_cos();
        let life = pool.clock.sample_range(life_lo, life_hi);
        let speed = pool.clock.sample_range(speed_lo, speed_hi);
        let spin = pool.clock.sample_range(spin_lo, spin_hi);
        if !(life.is_finite() && life > 0.0 && sub_age.is_finite() && sub_age >= 0.0 && sub_age < life) {
            return;
        }
        let vel0_x = cos_a * speed;
        let vel0_y = sin_a * speed;
        let (px, py, vx, vy) = if drag == 0.0 {
            let s2_half = 0.5 * sub_age * sub_age;
            (
                origin.x + vel0_x * sub_age + gx * s2_half,
                origin.y + vel0_y * sub_age + gy * s2_half,
                vel0_x + gx * sub_age,
                vel0_y + gy * sub_age,
            )
        } else {
            DragStep::new(drag, sub_age).advance(origin.x, origin.y, vel0_x, vel0_y, gx, gy)
        };
        let angle = spin * sub_age;
        if !(px.is_finite() && py.is_finite() && vx.is_finite() && vy.is_finite() && angle.is_finite() && spin.is_finite()) {
            return;
        }
        pool.push_particle(px, py, vx, vy, sub_age, life, angle, spin);
    };

    for _ in 0..batch.burst_count {
        if pool.len() >= cap {
            break;
        }
        spawn_one(pool, 0.0);
    }
    for k in 0..batch.rate_count {
        if pool.len() >= cap {
            break;
        }
        let sub_age = batch.rate_sub_age(k);
        spawn_one(pool, sub_age);
    }
}

/// Converts live particles of one emitter into camera-culled [`Quad2D`] entries in `out`.
pub(crate) fn emit_emitter_quads(
    pool: &EmitterPool,
    emitter: &ParticleEmitter2D,
    affine: Affine2,
    cameras: &[CullBounds],
    out: &mut Vec<Quad2D>,
) {
    let size_s = non_neg_or_zero(emitter.size.x);
    let size_e = non_neg_or_zero(emitter.size.y);
    if size_s == 0.0 && size_e == 0.0 {
        return;
    }
    let col_s = emitter.color_start.map(non_neg_or_zero);
    let col_e = emitter.color_end.map(non_neg_or_zero);
    if col_s[3] == 0.0 && col_e[3] == 0.0 {
        return;
    }
    let local_space = emitter.local_space != 0;
    if local_space && !affine.is_finite() {
        return;
    }

    let len = pool.len();
    out.reserve(len);
    let size_d = size_e - size_s;
    let col_d = [col_e[0] - col_s[0], col_e[1] - col_s[1], col_e[2] - col_s[2], col_e[3] - col_s[3]];

    for i in 0..len {
        let life = pool.life[i];
        let age = pool.age[i];
        if !(life.is_finite() && life > 0.0 && age.is_finite()) {
            continue;
        }
        let t = (age / life).clamp(0.0, 1.0);
        let size = size_s + size_d * t;
        if !(size.is_finite() && size > 0.0) {
            continue;
        }
        let alpha = col_s[3] + col_d[3] * t;
        if !(alpha.is_finite() && alpha > 0.0) {
            continue;
        }
        let pos = Vec2::new(pool.pos_x[i], pool.pos_y[i]);
        let angle = pool.angle[i];
        if !(pos.is_finite() && angle.is_finite()) {
            continue;
        }
        let (s, c) = angle.sin_cos();
        let lx = Vec2::new(c, s) * size;
        let ly = Vec2::new(-s, c) * size;
        let (center, ax, ay, radius) = if local_space {
            let center = affine.transform_point2(pos);
            let ax = affine.matrix2 * lx;
            let ay = affine.matrix2 * ly;
            let radius = 0.5 * (ax + ay).length().max((ax - ay).length());
            (center, ax, ay, radius)
        } else {
            (pos, lx, ly, size * std::f32::consts::FRAC_1_SQRT_2)
        };
        if !(center.is_finite() && ax.is_finite() && ay.is_finite() && radius.is_finite()) {
            continue;
        }
        if !cameras.iter().any(|cam| cam.contains_circle(center, radius)) {
            continue;
        }
        let color = [col_s[0] + col_d[0] * t, col_s[1] + col_d[1] * t, col_s[2] + col_d[2] * t, alpha];
        out.push(Quad2D {
            center: center.to_array(),
            axis_x: ax.to_array(),
            axis_y: ay.to_array(),
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            color,
        });
    }
}
