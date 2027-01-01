use efeengine_core::math::DVec2;

use super::super::error::SkipReason;
use crate::units::{MAX_COORD_Q, NavMode, NavPoint, QPoint, Quantizer};

pub(super) fn hull<T: Copy + PartialEq>(
    mut points: Vec<T>,
    cmp: impl Fn(&T, &T) -> std::cmp::Ordering,
    left: impl Fn(T, T, T) -> bool,
) -> Vec<T> {
    points.sort_unstable_by(cmp);
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let mut hull = Vec::with_capacity(points.len());
    for order in [false, true] {
        let start = hull.len();
        for i in 0..points.len() {
            let p = points[if order { points.len() - 1 - i } else { i }];
            while hull.len() >= start + 2 && !left(hull[hull.len() - 2], hull[hull.len() - 1], p) {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

pub(super) fn convex(points: Vec<DVec2>) -> Vec<DVec2> {
    hull(points, |a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)), |a, b, c| (b - a).perp_dot(c - a) > 0.0)
}

// Enclose each point in its grid square. The hull of the corners encloses every original
// edge and face too. Require each corner to round-trip through the baker's f32 API.
pub(super) fn enclose(points: &[DVec2], grid: Quantizer) -> Result<Vec<efeengine_core::math::Vec2>, SkipReason> {
    let origin = grid.origin().truncate().as_dvec2();
    let scale = f64::from(grid.quanta_per_unit());
    let mut corners = Vec::with_capacity(points.len().saturating_mul(4));
    for &point in points {
        let q = (point - origin) * scale;
        let min = q.floor();
        let max = q.ceil();
        if !q.is_finite() || min.min_element() < -f64::from(MAX_COORD_Q) || max.max_element() > f64::from(MAX_COORD_Q) {
            return Err(SkipReason::Invalid("outline is outside the bake grid"));
        }
        corners.extend([
            (min.x as i32, min.y as i32),
            (min.x as i32, max.y as i32),
            (max.x as i32, min.y as i32),
            (max.x as i32, max.y as i32),
        ]);
    }
    let ring = hull(corners, Ord::cmp, |(ax, ay), (bx, by), (cx, cy)| {
        i128::from(bx - ax) * i128::from(cy - ay) > i128::from(by - ay) * i128::from(cx - ax)
    });
    if ring.len() < 3 {
        return Err(SkipReason::Invalid("outline collapsed on the bake grid"));
    }
    ring.into_iter()
        .map(|(x, y)| {
            let q = QPoint::new(x, y, 0);
            let point = grid.dequantize_point(NavMode::TopDown2D, q);
            match (grid.quantize_point(NavMode::TopDown2D, point), point) {
                (Ok(back), NavPoint::Two(v)) if back == q => Ok(v),
                _ => Err(SkipReason::Invalid("outline grid corner cannot be represented by f32")),
            }
        })
        .collect()
}
