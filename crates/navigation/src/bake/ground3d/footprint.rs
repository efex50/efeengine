//! The disc check of the radius erosion: may the agent stand anywhere in the cell of a span?
//!
//! Names: `cs` = cell side, `R` = radius + skin, `C` = height + 2 * skin rounded up, all in quanta.
//! The disc of a span `P` holds every cell whose closed square comes closer than `R` to the closed
//! square of `P`; `d` is that smallest distance and `drop(d) = floor(R - sqrt(R^2 - d^2))` is how
//! much the round end of a capsule rises at distance `d` from its axis. `P` stays when
//!
//! 1. every cell of the disc holds a span that is linked to `P` in every way the grid allows (no
//!    wall, no ledge, no second layer), and none of these spans has a ledge inside its own cell;
//! 2. with `need = max(q.y_max - drop(d))` and `room = min(q.ceiling + drop(d))` over those spans
//!    `q`, `room >= need + C`;
//! 3. no higher `q` lifts the resting capsule more than a step (plus a cell, plus what a slope
//!    adds) above the floor of `P`.
//!
//! Why this is enough. Rasterization puts every source point into a solid span of each closed cell
//! that contains it, so between `q.y_max` and `q.ceiling` the column of `q` is empty. A capsule with
//! radius `R` whose axis is anywhere in the closed cell of `P` only reaches cells of the disc. At
//! horizontal distance `x` its body covers `[feet + drop(x), feet + height - drop(x)]`, and `x` is at
//! least `d`. By 2, with `feet = need` this range is inside the empty part of every column. So the
//! capsule touches nothing.
//!
//! Moving between neighboring spans `P` and `P'`: on the shared edge both closed cells contain the
//! point, so the capsule is free there at both feet heights. The free space of every column is one
//! interval, so it is free at every height in between: the step up or down is swept clear.
//!
//! The loss: a cell can be removed although the nearest wall or ledge is up to
//! `R + 2 * sqrt(2) * cs` away (the diagonals of both cells), never more. Under a ceiling the free
//! height also has to hold the rounding of `C` and what floor and ceiling rise inside their cells, so
//! below a nearly flat ceiling just above the agent's height the loss reaches further.

use crate::bake::ground3d::memory::check_scratch;
use crate::bake::ground3d::spans::{NO_SPAN, WalkGrid, WalkSpan};
use crate::bake::ground3d::types::GroundSettingsQ;
use crate::bake::types::{BakeError, BakeLimits};
use crate::geometry::distance::isqrt_ceil_u128;

/// Cells one work unit checks at most, unless a single row is longer.
const CELLS_PER_UNIT: usize = 128;

/// `floor(R - sqrt(R^2 - d2))` for `d2 < R^2`.
const fn drop_q(r: i64, d2: i64) -> i64 {
    let left = r * r - d2;
    let mut root = left.isqrt();
    if root * root != left {
        root += 1;
    }
    r - root
}

/// Largest column offset of the disc `dz` rows away from the center, for `(|dz| - 1) * cs < r`.
const fn half_width(r: i64, cs: i64, dz: i64) -> i64 {
    let ez = if dz > 1 { (dz - 1) * cs } else { 0 };
    1 + (r * r - ez * ez - 1).isqrt() / cs
}

/// `ceil(R * (sqrt(1 + tan^2) - 1))`: how much higher than its contact point a capsule rests on the
/// steepest walkable slope.
fn slope_lift_q(r: i64, tan_q30: u64) -> i64 {
    let tan = u128::from(tan_q30.min(1 << 40));
    let secant_q30 = isqrt_ceil_u128((1u128 << 60) + tan * tan);
    let lift = (r as u128 * (secant_q30 - (1u128 << 30))).div_ceil(1u128 << 30);
    i64::try_from(lift).unwrap_or(i64::MAX / 4)
}

/// Resumable check of one span at a time against its disc.
pub(super) struct FootprintCheck {
    cs: i64,
    r: i64,
    /// Height of the agent, `C`.
    height: i64,
    /// Highest allowed rest above the floor of `P` on flat surfaces, and on sloped ones.
    flat_lift: i64,
    slope_lift: i64,
    /// Half widths by `|dz|`, `0..=m`.
    widths: Vec<u32>,
    /// Span ids of the row `dz = 0`, indexed by `dx + widths[0]`.
    center_row: Vec<u32>,
    /// Span ids of the last other row.
    row: Vec<u32>,
    span: u32,
    /// `0` is `dz = 0`, `1..=m` are positive rows, `m+1..=2m` negative ones.
    row_seq: usize,
    need: i64,
    room: i64,
}

impl FootprintCheck {
    /// Rows on each side of the center, `m = ceil(R / cs)`.
    fn rows(settings: GroundSettingsQ) -> u64 {
        (settings.total_radius_q as u64).div_ceil(settings.cell_size_q as u64)
    }

    /// Heap bytes [`Self::new`] allocates.
    pub(super) fn bytes(settings: GroundSettingsQ) -> u64 {
        let m = Self::rows(settings);
        (m + 1 + 2 * (2 * m + 1)) * size_of::<u32>() as u64
    }

    /// `other_bytes` is the scratch memory already in use.
    pub(super) fn new(settings: GroundSettingsQ, limits: BakeLimits, other_bytes: u64) -> Result<Self, BakeError> {
        let value = other_bytes.saturating_add(Self::bytes(settings));
        check_scratch(value, limits)?;
        let error = || BakeError::Limit { what: "scratch_bytes", value, limit: limits.max_scratch_bytes };
        let m = usize::try_from(Self::rows(settings)).map_err(|_| error())?;
        let (cs, r) = (i64::from(settings.cell_size_q), settings.total_radius_q);
        let filled = |len: usize, value: u32| -> Result<Vec<u32>, BakeError> {
            let mut out = Vec::new();
            out.try_reserve_exact(len).map_err(|_| error())?;
            out.resize(len, value);
            Ok(out)
        };
        let mut widths = filled(m + 1, 0)?;
        for (dz, w) in widths.iter_mut().enumerate() {
            *w = u32::try_from(half_width(r, cs, dz as i64)).map_err(|_| error())?;
        }
        let side = 2 * m + 1;
        let flat_lift = settings.climb_q + cs;
        Ok(Self {
            cs,
            r,
            height: settings.clearance_q,
            flat_lift,
            slope_lift: flat_lift + 2 * settings.max_slope_dy_per_cell_q() + slope_lift_q(r, settings.tan_max_slope_q30),
            widths,
            center_row: filled(side, NO_SPAN)?,
            row: filled(side, NO_SPAN)?,
            span: 0,
            row_seq: 0,
            need: i64::MIN,
            room: i64::MAX,
        })
    }

    /// Cells of a whole disc.
    pub(super) fn disc_cells(&self) -> u64 {
        let all: u64 = self.widths.iter().map(|&w| 2 * u64::from(w) + 1).sum();
        2 * all - (2 * u64::from(self.widths[0]) + 1)
    }

    /// Start the check of `span`.
    pub(super) fn begin(&mut self, span: u32) {
        self.span = span;
        self.row_seq = 0;
        self.need = i64::MIN;
        self.room = i64::MAX;
    }

    /// One work unit. `Some(true)`: the span of [`Self::begin`] is eroded; `Some(false)`: it stays.
    pub(super) fn step(&mut self, grid: &WalkGrid) -> Option<bool> {
        let m = self.widths.len() - 1;
        let mut checked = 0;
        loop {
            let (dz, dir) = if self.row_seq <= m { (self.row_seq as i64, 3) } else { (-((self.row_seq - m) as i64), 2) };
            let w = self.widths[dz.unsigned_abs() as usize] as usize;
            if checked > 0 && checked + 2 * w + 1 > CELLS_PER_UNIT {
                return None;
            }
            if !self.check_row(grid, dz, dir, w) {
                return Some(true);
            }
            checked += 2 * w + 1;
            self.row_seq += 1;
            if self.row_seq > 2 * m {
                return Some(false);
            }
        }
    }

    /// Collect the spans of row `dz` (reached from the row before over direction `dir`) and test
    /// each. Returns `false` when `P` is eroded.
    fn check_row(&mut self, grid: &WalkGrid, dz: i64, dir: usize, w: usize) -> bool {
        let spans = &grid.spans;
        let mid = self.widths[0] as usize;
        if dz == 0 {
            self.center_row[mid] = self.span;
            for (side, sign) in [(0, -1isize), (1, 1)] {
                let mut at = self.span;
                for i in 1..=w as isize {
                    at = spans[at as usize].neighbors[side];
                    if at == NO_SPAN {
                        return false;
                    }
                    self.center_row[mid.wrapping_add_signed(sign * i)] = at;
                }
            }
        } else {
            // Rows never get wider away from the center, so a row can be built over the one before.
            for i in mid - w..=mid + w {
                let before = if dz.unsigned_abs() == 1 { self.center_row[i] } else { self.row[i] };
                let at = spans[before as usize].neighbors[dir];
                if at == NO_SPAN || (i > mid - w && spans[self.row[i - 1] as usize].neighbors[1] != at) {
                    return false;
                }
                self.row[i] = at;
            }
        }
        let p = spans[self.span as usize];
        for i in mid - w..=mid + w {
            let id = if dz == 0 { self.center_row[i] } else { self.row[i] };
            if !self.fits(p, &spans[id as usize], i as i64 - mid as i64, dz) {
                return false;
            }
        }
        true
    }

    /// Add the disc span `q` at cell offset `(dx, dz)` to the tests of `P`.
    fn fits(&mut self, p: WalkSpan, q: &WalkSpan, dx: i64, dz: i64) -> bool {
        if q.open_edge() {
            return false;
        }
        let ex = (dx.abs() - 1).max(0) * self.cs;
        let ez = (dz.abs() - 1).max(0) * self.cs;
        let cell_d2 = ex * ex + ez * ez;
        let y = i64::from(q.y_max_q);
        let mut changed = false;
        // The drop is never negative, so most spans cannot change anything.
        if y > self.need {
            let rest = y - drop_q(self.r, cell_d2);
            changed = rest > self.need;
            self.need = self.need.max(rest);
        }
        if let Some(ceiling) = q.ceiling_y_q()
            && i64::from(ceiling) < self.room
        {
            let top = i64::from(ceiling) + drop_q(self.r, cell_d2);
            changed |= top < self.room;
            self.room = self.room.min(top);
        }
        if changed && self.room.saturating_sub(self.need) < self.height {
            return false;
        }

        let limit = i64::from(p.walk_y_q) + if p.sloped() || q.sloped() { self.slope_lift } else { self.flat_lift };
        if y <= limit {
            return true;
        }
        let d2 = if q.sloped() {
            cell_d2
        } else {
            // Distance from the closed cell of `P` to the top rectangle of `q`, so the real edge of
            // a stair counts and not the border of its cell.
            let gap = |offset: i64, lo: u16, hi: u16| {
                let start = offset * self.cs;
                (start + i64::from(lo) - self.cs).max(-(start + i64::from(hi))).max(0)
            };
            let (x, z) = (gap(dx, q.top_x0, q.top_x1), gap(dz, q.top_z0, q.top_z1));
            x * x + z * z
        };
        d2 >= self.r * self.r || y - drop_q(self.r, d2) <= limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_is_rounded_down() {
        assert_eq!(drop_q(100, 0), 0);
        assert_eq!(drop_q(100, 60 * 60), 20);
        assert_eq!(drop_q(100, 80 * 80), 40);
        assert_eq!(drop_q(100, 100 * 100 - 1), 99);
        for r in [1, 7, 420, 5_000] {
            for d in 0..r {
                let exact = r as f64 - ((r * r - d * d) as f64).sqrt();
                assert_eq!(drop_q(r, d * d), exact.floor() as i64, "r {r}, d {d}");
            }
        }
        // The largest radius does not overflow.
        let r = 1 << 29;
        assert_eq!(drop_q(r, r * r - 1), r - 1);
    }

    #[test]
    fn half_widths_match_the_disc() {
        for (r, cs) in [(420, 128), (420, 105), (384, 128), (1, 128), (128, 128), (129, 128), (2059, 10)] {
            let m = (r + cs - 1) / cs;
            assert_eq!(half_width(r, cs, 0), m, "r {r}, cs {cs}");
            let inside = |dx: i64, dz: i64| {
                let (ex, ez) = ((dx - 1).max(0) * cs, (dz - 1).max(0) * cs);
                ex * ex + ez * ez < r * r
            };
            let mut before = m;
            for dz in 0..=m {
                let w = half_width(r, cs, dz);
                assert!(w <= before && inside(w, dz) && !inside(w + 1, dz), "r {r}, cs {cs}, dz {dz}: {w}");
                before = w;
            }
            assert!(!inside(0, m + 1));
        }
    }

    #[test]
    fn slope_lift_is_rounded_up() {
        assert_eq!(slope_lift_q(1000, 0), 0);
        // 45 degrees: 1000 * (sqrt(2) - 1) = 414.21
        assert_eq!(slope_lift_q(1000, 1 << 30), 415);
    }
}
