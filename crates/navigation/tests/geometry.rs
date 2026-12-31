//! Unit and edge-case tests for exact quantized geometry predicates, distances and projections.

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::geometry::distance::{isqrt_ceil_u128, isqrt_floor_u128};
use efeengine_navigation::geometry::predicates::{
    PolygonCheck, div_round_nearest_i128, intersect_segments_rounded, orient2d_i32, segment_on_directed_edge_ccw,
    segments_intersect_closed_i64, validate_convex_ccw_plane,
};
use efeengine_navigation::geometry::projection::{
    closest_point_on_convex_2d, closest_point_on_convex_3d, closest_point_on_segment_2d, closest_point_on_surface_interval,
    interpolate_height_on_convex_3d,
};
use efeengine_navigation::{MAX_COORD_Q, NavError, NavMode, NavPoint, QPoint, QUANTUM_METERS, QUANTUM_PIXELS, Quantizer};

#[test]
fn integer_sqrt_floor_and_ceil_exact_across_boundaries() {
    for n in [0u128, 1, 2, 3, 4, 5, 8, 9, 10, 15, 16, 17, 100, 101, 1024 * 1024] {
        let f = isqrt_floor_u128(n);
        let c = isqrt_ceil_u128(n);
        assert!(f * f <= n && (f + 1) * (f + 1) > n, "floor failed for {n}: {f}");
        assert!(c * c >= n && (c == 0 || (c - 1) * (c - 1) < n), "ceil failed for {n}: {c}");
    }
    let root = (1u128 << 64) - 1;
    assert_eq!(isqrt_floor_u128(u128::MAX), root);
    assert_eq!(isqrt_ceil_u128(u128::MAX), 1u128 << 64);
    let sq = root * root;
    assert_eq!(isqrt_floor_u128(sq), root);
    assert_eq!(isqrt_ceil_u128(sq), root);
    assert_eq!(isqrt_ceil_u128(sq + 1), root + 1);
}

#[test]
fn quantizer_validation_and_roundtrip() {
    assert_eq!(Quantizer::meters().quanta_per_unit(), QUANTUM_METERS);
    assert_eq!(Quantizer::pixels().quanta_per_unit(), QUANTUM_PIXELS);
    assert_eq!(Quantizer::new(Vec3::ZERO, 0), Err(NavError::InvalidArgument));
    assert_eq!(Quantizer::new(Vec3::ZERO, 3), Err(NavError::InvalidArgument));
    assert_eq!(Quantizer::new(Vec3::new(f32::NAN, 0.0, 0.0), 1024), Err(NavError::InvalidArgument));
    assert_eq!(Quantizer::new(Vec3::new(f32::INFINITY, 0.0, 0.0), 1024), Err(NavError::InvalidArgument));

    let q = Quantizer::meters();
    assert_eq!(q.quantize_point(NavMode::Ground3D, NavPoint::Two(Vec2::ZERO)), Err(NavError::WrongDimension));
    assert_eq!(q.quantize_point(NavMode::TopDown2D, NavPoint::Three(Vec3::ZERO)), Err(NavError::WrongDimension));
    assert_eq!(q.quantize_point(NavMode::TopDown2D, NavPoint::Two(Vec2::new(f32::NAN, 0.0))), Err(NavError::InvalidArgument));
    assert_eq!(q.quantize_point(NavMode::TopDown2D, NavPoint::Two(Vec2::new(1e7, 0.0))), Err(NavError::Limit));

    // Large negative coordinate inside representable range works cleanly with origin offset.
    let q_neg = Quantizer::meters().with_origin(Vec3::new(-100_000.0, 0.0, -100_000.0)).unwrap();
    let p = NavPoint::Three(Vec3::new(-99_990.5, 2.25, -100_005.75));
    let qp = q_neg.quantize_point(NavMode::Ground3D, p).unwrap();
    assert!(qp.is_in_range(NavMode::Ground3D));
    assert_eq!(q_neg.dequantize_point(NavMode::Ground3D, qp), p);

    // 2D records store z = 0.
    let q2 = q.quantize_point(NavMode::TopDown2D, NavPoint::Two(Vec2::new(-12.5, 7.5))).unwrap();
    assert_eq!(q2.z, 0);
    assert!(q2.is_in_range(NavMode::TopDown2D));
}

#[test]
fn polygon_validation_accepts_ccw_and_rejects_malformed() {
    let ccw = [QPoint::new(0, 0, 0), QPoint::new(10, 0, 0), QPoint::new(10, 10, 0), QPoint::new(0, 10, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &ccw), PolygonCheck::Valid);

    // Collinear intermediate vertex on straight edge (T-junction) is allowed.
    let tjunc = [QPoint::new(0, 0, 0), QPoint::new(5, 0, 0), QPoint::new(10, 0, 0), QPoint::new(10, 10, 0), QPoint::new(0, 10, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &tjunc), PolygonCheck::Valid);

    // CW square rejected.
    let cw = [QPoint::new(0, 0, 0), QPoint::new(0, 10, 0), QPoint::new(10, 10, 0), QPoint::new(10, 0, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &cw), PolygonCheck::NonConvexOrCw);

    // Bow-tie rejected (T06).
    let bowtie = [QPoint::new(0, 0, 0), QPoint::new(10, 10, 0), QPoint::new(10, 0, 0), QPoint::new(0, 10, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &bowtie), PolygonCheck::SelfIntersecting);

    // Concave quad rejected.
    let concave = [QPoint::new(0, 0, 0), QPoint::new(10, 0, 0), QPoint::new(4, 4, 0), QPoint::new(0, 10, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &concave), PolygonCheck::NonConvexOrCw);

    // Fold-back collinear vertex rejected.
    let fold = [QPoint::new(0, 0, 0), QPoint::new(10, 0, 0), QPoint::new(5, 0, 0), QPoint::new(5, 10, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &fold), PolygonCheck::SelfIntersecting);

    // 9-vertex polygon rejected (max 8).
    let nine: Vec<QPoint> = (0..9)
        .map(|i| {
            let a = (i as f64) * std::f64::consts::TAU / 9.0;
            QPoint::new((a.cos() * 100.0).round() as i32, (a.sin() * 100.0).round() as i32, 0)
        })
        .collect();
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &nine), PolygonCheck::InvalidCount);

    // 2 vertices rejected.
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &ccw[..2]), PolygonCheck::InvalidCount);

    // Duplicate vertices rejected.
    let dup = [QPoint::new(0, 0, 0), QPoint::new(0, 0, 0), QPoint::new(10, 0, 0), QPoint::new(0, 10, 0)];
    assert_eq!(validate_convex_ccw_plane(NavMode::TopDown2D, &dup), PolygonCheck::NonConvexOrCw);
}

#[test]
fn predicates_large_negative_coords_do_not_overflow() {
    let hi = MAX_COORD_Q - 10;
    let lo = -MAX_COORD_Q + 10;
    assert!(orient2d_i32((lo, lo), (hi, lo), (hi, hi)) > 0);
    assert!(segments_intersect_closed_i64((lo as i64, lo as i64), (hi as i64, hi as i64), (lo as i64, hi as i64), (hi as i64, lo as i64)));
    assert_eq!(div_round_nearest_i128(-5, 2), -3);
    assert_eq!(div_round_nearest_i128(5, 2), 3);
    assert!(segment_on_directed_edge_ccw((0, 0), (10, 0), (2, 0), (8, 0)));
    assert!(!segment_on_directed_edge_ccw((0, 0), (10, 0), (8, 0), (2, 0))); // reversed
    assert!(!segment_on_directed_edge_ccw((0, 0), (10, 0), (5, 0), (5, 0))); // zero-width
    assert_eq!(intersect_segments_rounded((0, 0), (10, 10), (0, 10), (10, 0)), Some((5, 5)));
    assert_eq!(intersect_segments_rounded((0, 0), (10, 0), (0, 5), (10, 5)), None);
}

#[test]
fn projections_2d_3d_ramp_and_platformer_downward() {
    assert_eq!(closest_point_on_segment_2d((0, 0), (10, 0), (3, 7)), (3, 0));
    assert_eq!(closest_point_on_segment_2d((0, 0), (10, 0), (-4, 2)), (0, 0));
    assert_eq!(closest_point_on_segment_2d((0, 0), (10, 0), (15, 2)), (10, 0));

    let sq = [QPoint::new(0, 0, 0), QPoint::new(100, 0, 0), QPoint::new(100, 100, 0), QPoint::new(0, 100, 0)];
    assert_eq!(closest_point_on_convex_2d(NavMode::TopDown2D, &sq, QPoint::new(40, 50, 0)), Some(QPoint::new(40, 50, 0)));
    assert_eq!(closest_point_on_convex_2d(NavMode::TopDown2D, &sq, QPoint::new(130, 50, 0)), Some(QPoint::new(100, 50, 0)));

    // 3D ramp rising from y=0 at z=0 to y=100 at z=-100 (CCW viewed from +Y).
    let ramp = [QPoint::new(0, 0, 0), QPoint::new(100, 0, 0), QPoint::new(100, 100, -100), QPoint::new(0, 100, -100)];
    assert_eq!(interpolate_height_on_convex_3d(&ramp, QPoint::new(50, 0, -50)), Some(50));
    assert_eq!(closest_point_on_convex_3d(&ramp, QPoint::new(50, 60, -50), 20, 20, 20), Some(QPoint::new(50, 50, -50)));
    assert_eq!(closest_point_on_convex_3d(&ramp, QPoint::new(50, 400, -50), 20, 20, 20), None);

    // Platformer interval downward-only projection (`up = 0`).
    let a = QPoint::new(0, 100, 0);
    let b = QPoint::new(200, 100, 0);
    // Above floor -> snaps down.
    assert_eq!(closest_point_on_surface_interval(a, b, QPoint::new(50, 150, 0), 10, 0, 100), Some(QPoint::new(50, 100, 0)));
    // Below floor -> rejected because up == 0.
    assert_eq!(closest_point_on_surface_interval(a, b, QPoint::new(50, 50, 0), 10, 0, 100), None);
}
