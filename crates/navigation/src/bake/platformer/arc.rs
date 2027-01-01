//! Fixed-step gravity-first ballistic simulation matching
//! `crates/physics2d/src/scripting/character.rs:107-130`.

use crate::bake::platformer::settings::PlatformSettingsQ;
use crate::bake::platformer::sweep::{SweepHit, SweepIgnore, SweepWorld};

/// Current fixed-step airborne or walk-off simulation state.
#[derive(Clone, Copy, Debug)]
pub struct ArcState {
    /// Capsule bottom-sphere center `(x, y)` in origin-relative world coordinates.
    pub pos: (f64, f64),
    /// Constant horizontal velocity (world units/s).
    pub vx: f32,
    /// Vertical velocity (world units/s). Updated by `vy -= gravity * dt` at the start of every tick.
    pub vy: f32,
    /// Elapsed fixed ticks.
    pub ticks: u32,
    /// True while separating from the takeoff support edge.
    pub separating_takeoff: bool,
    /// Exact takeoff surface segment `(a, b)` in origin-relative world coordinates.
    pub takeoff_seg: ((f64, f64), (f64, f64)),
    /// Source ID of the takeoff surface.
    pub takeoff_source_id: u64,
    /// Excluded source ID for `DropThrough` (matches `QueryFilter2D::exclude`).
    pub exclude_source_id: Option<u64>,
    /// The edge that a walk-off drop is still rolling over.
    pub ledge: Option<Ledge>,
}

/// End of a takeoff surface that a character walks over.
#[derive(Clone, Copy, Debug)]
pub struct Ledge {
    /// The corner.
    pub corner: (f64, f64),
    /// Upward unit normal of the surface that ends there.
    pub normal: (f64, f64),
    /// The controller's slide response at the corner lies between two simple models: the horizontal
    /// speed is kept (`false`), or only the movement along the contact's tangent is kept (`true`).
    pub slow: bool,
}

impl Ledge {
    /// Lowest height of the bottom-sphere center at `x` and the contact normal's `y`, or `None` past
    /// the corner. `dir` is the walking direction and `r` the capsule radius with its skin.
    fn support(&self, x: f64, dir: f64, r: f64) -> Option<(f64, f64)> {
        let past_corner = (x - r * self.normal.0 - self.corner.0) * dir;
        if past_corner <= 0.0 {
            let surface_y = self.corner.1 - (x - self.corner.0) * self.normal.0 / self.normal.1;
            return Some((surface_y + r / self.normal.1, self.normal.1));
        }
        let dx = x - self.corner.0;
        if dx * dir >= r {
            return None;
        }
        let up = libm::sqrt((r * r - dx * dx).max(0.0));
        Some((self.corner.1 + up, up / r))
    }
}

/// Outcome of advancing [`ArcState`] by one fixed tick.
#[derive(Clone, Copy, Debug)]
pub enum TickResult {
    /// Tick completed cleanly in free air.
    Free,
    /// Capsule hit geometry at `hit` after applying partial translation.
    Hit(SweepHit),
}

impl ArcState {
    /// Start a jump or drop from foot position `foot` resting on surface normal `normal_y`.
    pub fn start(
        world: &SweepWorld,
        foot: (f64, f64),
        normal_y: f64,
        vx: f32,
        vy0: f32,
        takeoff_seg: ((f64, f64), (f64, f64)),
        takeoff_source_id: u64,
        exclude_source_id: Option<u64>,
    ) -> Self {
        let lift_y = (world.radius + world.skin) / normal_y.max(1.0e-6);
        Self {
            pos: (foot.0, foot.1 + lift_y),
            vx,
            vy: vy0,
            ticks: 0,
            separating_takeoff: true,
            takeoff_seg,
            takeoff_source_id,
            exclude_source_id,
            ledge: None,
        }
    }

    /// Free-air position after `n` ticks (matches `character.rs` gravity-first `f32` accumulation).
    ///
    /// Computes `vy = vy0 - g*dt` then `pos += (vx*dt, vy*dt)` identically to `step_characters`.
    pub fn free_air_after(start_pos: (f32, f32), vx: f32, vy0: f32, gravity: f32, dt: f32, ticks: u32) -> ((f32, f32), f32) {
        let mut x = start_pos.0;
        let mut y = start_pos.1;
        let mut vy = vy0;
        for _ in 0..ticks {
            vy += (-gravity) * dt;
            x += vx * dt;
            y += vy * dt;
        }
        ((x, y), vy)
    }

    /// Advance exactly one fixed simulation tick (`gravity` first, then swept capsule move).
    ///
    /// Matches `crates/physics2d/src/scripting/character.rs:113-114`:
    /// `vy += -gravity * dt; desired = (vx * dt, vy * dt)`.
    pub fn step_one(&mut self, world: &SweepWorld, settings: PlatformSettingsQ) -> TickResult {
        let gravity = f32::from_bits(settings.gravity_bits);
        let dt = f32::from_bits(settings.fixed_dt_bits);

        if self.separating_takeoff && !world.near_takeoff_segment(self.pos, self.takeoff_seg) {
            self.separating_takeoff = false;
        }

        // Exact gravity-before-move integration order in f32 matching physics2d/src/scripting/character.rs.
        self.vy += (-gravity) * dt;
        let desired = (f64::from(self.vx * dt), f64::from(self.vy * dt));
        self.ticks = self.ticks.saturating_add(1);

        let ignore = if self.exclude_source_id.is_some() {
            SweepIgnore { takeoff_segment: None, takeoff_source_id: None, exclude_source_id: self.exclude_source_id }
        } else if self.separating_takeoff {
            SweepIgnore {
                takeoff_segment: Some(self.takeoff_seg),
                takeoff_source_id: Some(self.takeoff_source_id),
                exclude_source_id: None,
            }
        } else {
            SweepIgnore::default()
        };

        if let Some(ledge) = self.ledge {
            return self.step_off_ledge(world, ledge, desired, settings.cos_max_slope());
        }

        if let Some(hit) = world.sweep_capsule(self.pos, desired, ignore) {
            self.pos = (self.pos.0 + desired.0 * hit.toi, self.pos.1 + desired.1 * hit.toi);
            TickResult::Hit(hit)
        } else {
            let start = self.pos;
            self.pos = (self.pos.0 + desired.0, self.pos.1 + desired.1);
            self.probe_ground(world, start, desired, settings.cos_max_slope(), ignore)
        }
    }

    /// While falling, ground just below the feet ends the flight like a hit does.
    fn probe_ground(
        &mut self,
        world: &SweepWorld,
        start: (f64, f64),
        desired: (f64, f64),
        cos_max_slope: f64,
        ignore: SweepIgnore,
    ) -> TickResult {
        if self.vy >= 0.0 {
            return TickResult::Free;
        }
        match world.ground_below(self.pos, start, desired, cos_max_slope, ignore) {
            Some(hit) => {
                self.pos.1 -= world.ground_probe_len() * hit.toi;
                TickResult::Hit(hit)
            }
            None => TickResult::Free,
        }
    }

    /// One tick of walking over the edge of the takeoff platform. The capsule stays on the surface,
    /// then rolls around the corner; it is grounded (fall speed cleared) as long as the contact is
    /// not steeper than the slope limit, and falls freely once it is past the corner.
    fn step_off_ledge(&mut self, world: &SweepWorld, ledge: Ledge, desired: (f64, f64), cos_max_slope: f64) -> TickResult {
        let r = world.eff_radius();
        let dir = if self.vx >= 0.0 { 1.0 } else { -1.0 };
        let (from_y, from_ny) = ledge.support(self.pos.0, dir, r).unwrap_or((f64::NEG_INFINITY, 0.0));
        let mut dx = desired.0;
        if ledge.slow && self.pos.1 <= from_y + 1.0e-9 {
            // The part of the movement along the contact's tangent.
            let sin = libm::sqrt((1.0 - from_ny * from_ny).max(0.0));
            dx = dir * (desired.0.abs() * from_ny * from_ny + desired.1.abs() * sin * from_ny).min(desired.0.abs());
        }
        let start = self.pos;
        let x = start.0 + dx;
        let mut y = start.1 + desired.1;
        let support = ledge.support(x, dir, r);
        if let Some((support_y, _)) = support {
            y = y.max(support_y);
        }
        let ignore = SweepIgnore { exclude_source_id: Some(self.takeoff_source_id), ..SweepIgnore::default() };
        let moved = (x - start.0, y - start.1);
        if let Some(hit) = world.sweep_capsule(start, moved, ignore) {
            self.pos = (start.0 + moved.0 * hit.toi, start.1 + moved.1 * hit.toi);
            return TickResult::Hit(hit);
        }
        self.pos = (x, y);
        match support {
            None => {
                self.ledge = None;
                self.separating_takeoff = false;
            }
            Some((support_y, ny)) if ny >= cos_max_slope && y - support_y <= world.ground_probe_len() => {
                self.vy = 0.0;
                return TickResult::Free;
            }
            Some(_) => {}
        }
        self.probe_ground(world, start, moved, cos_max_slope, ignore)
    }

    /// Convert current capsule bottom-sphere center back to a foot position above a surface of `normal_y`.
    pub fn foot_pos(&self, world: &SweepWorld, normal_y: f64) -> (f64, f64) {
        let lift_y = (world.radius + world.skin) / normal_y.max(1.0e-6);
        (self.pos.0, self.pos.1 - lift_y)
    }

    /// Continuous time estimate for descending onto height difference `dy = y_land - y_takeoff`.
    ///
    /// Returns `None` when `dy` exceeds the continuous jump apex (`disc < 0`).
    pub fn continuous_land_time(vy0: f64, gravity: f64, dy: f64) -> Option<f64> {
        let disc = vy0 * vy0 - 2.0 * gravity * dy;
        if disc < 0.0 || gravity <= 0.0 {
            return None;
        }
        Some((vy0 + libm::sqrt(disc)) / gravity)
    }
}
