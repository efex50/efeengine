//! Deterministic integer square roots and squared-distance helpers.

use crate::error::NavError;
use crate::units::{AabbQ, NavMode, Q2Point, QPoint};

/// Exact integer floor square root `⌊√n⌋` for all `u128` values without floating-point math.
pub const fn isqrt_floor_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros()).div_ceil(2);
    let mut x = 1u128 << shift;
    loop {
        let q = n / x;
        // Compute floor((x + q) / 2) without overflowing `x + q`.
        let y = (x >> 1) + (q >> 1) + (x & q & 1);
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// Exact integer ceiling square root `⌈√n⌉` for all `u128` values without floating-point math.
pub const fn isqrt_ceil_u128(n: u128) -> u128 {
    let s = isqrt_floor_u128(n);
    if s * s == n { s } else { s + 1 }
}

/// Squared 2D Euclidean distance between integer plane coordinates.
pub const fn dist_sq_2d_i128(a: (i64, i64), b: (i64, i64)) -> u128 {
    let dx = a.0 as i128 - b.0 as i128;
    let dy = a.1 as i128 - b.1 as i128;
    (dx * dx + dy * dy) as u128
}

/// Squared Euclidean distance in the navigation plane between two [`QPoint`]s.
pub const fn dist_sq_plane_q(mode: NavMode, a: QPoint, b: QPoint) -> u128 {
    let pa = a.plane(mode);
    let pb = b.plane(mode);
    dist_sq_2d_i128((pa.0 as i64, pa.1 as i64), (pb.0 as i64, pb.1 as i64))
}

/// Squared Euclidean distance between two [`QPoint`]s respecting `mode`.
pub const fn dist_sq_qpoint(mode: NavMode, a: QPoint, b: QPoint) -> u128 {
    let dx = a.x as i128 - b.x as i128;
    let dy = a.y as i128 - b.y as i128;
    match mode {
        NavMode::Ground3D => {
            let dz = a.z as i128 - b.z as i128;
            (dx * dx + dy * dy + dz * dz) as u128
        }
        NavMode::TopDown2D | NavMode::Platform2D => (dx * dx + dy * dy) as u128,
    }
}

/// Squared Euclidean distance between two doubled-quantum points respecting `mode`.
pub const fn dist_sq_q2point(mode: NavMode, a: Q2Point, b: Q2Point) -> u128 {
    let dx = a.x as i128 - b.x as i128;
    let dy = a.y as i128 - b.y as i128;
    match mode {
        NavMode::Ground3D => {
            let dz = a.z as i128 - b.z as i128;
            (dx * dx + dy * dy + dz * dz) as u128
        }
        NavMode::TopDown2D | NavMode::Platform2D => (dx * dx + dy * dy) as u128,
    }
}

/// `⌈‖a - b‖⌉` in doubled coordinate quanta, returning `NavError::Limit` if the value exceeds `u64::MAX`.
pub fn dist_ceil_doubled(mode: NavMode, a: Q2Point, b: Q2Point) -> Result<u64, NavError> {
    let d2 = dist_sq_q2point(mode, a, b);
    let d = isqrt_ceil_u128(d2);
    u64::try_from(d).map_err(|_| NavError::Limit)
}

/// `⌊‖a - b‖⌋` in doubled coordinate quanta.
pub fn dist_floor_doubled(mode: NavMode, a: Q2Point, b: Q2Point) -> Result<u64, NavError> {
    let d2 = dist_sq_q2point(mode, a, b);
    let d = isqrt_floor_u128(d2);
    u64::try_from(d).map_err(|_| NavError::Limit)
}

/// Minimum squared horizontal distance from `p` to `bounds` in the active navigation plane.
pub const fn point_to_aabb_dist_sq_plane(mode: NavMode, p: QPoint, bounds: AabbQ) -> u128 {
    let dx = axis_gap(p.x, bounds.min.x, bounds.max.x);
    match mode {
        NavMode::Ground3D => {
            let dz = axis_gap(p.z, bounds.min.z, bounds.max.z);
            (dx * dx + dz * dz) as u128
        }
        NavMode::TopDown2D => {
            let dy = axis_gap(p.y, bounds.min.y, bounds.max.y);
            (dx * dx + dy * dy) as u128
        }
        NavMode::Platform2D => (dx * dx) as u128,
    }
}

/// Returns `true` if any point in `bounds` can lie within the horizontal and vertical search extents.
pub const fn point_to_aabb_within_extent(mode: NavMode, p: QPoint, bounds: AabbQ, h_ext: i64, up: i64, down: i64) -> bool {
    let h_sq = (h_ext as i128) * (h_ext as i128);
    if point_to_aabb_dist_sq_plane(mode, p, bounds) > h_sq as u128 {
        return false;
    }
    match mode {
        NavMode::TopDown2D => true,
        NavMode::Ground3D | NavMode::Platform2D => {
            let min_y = p.y as i64 - down;
            let max_y = p.y as i64 + up;
            (bounds.max.y as i64) >= min_y && (bounds.min.y as i64) <= max_y
        }
    }
}

const fn axis_gap(v: i32, lo: i32, hi: i32) -> i128 {
    if v < lo {
        lo as i128 - v as i128
    } else if v > hi {
        v as i128 - hi as i128
    } else {
        0
    }
}
