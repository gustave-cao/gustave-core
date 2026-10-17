//! Tolerant comparison of 2D/3D points, curves and point chains.

use gustave_geom::Curve2;
use gustave_math::{Point2, Point3};

/// Absolute distance between two 2D points must not exceed `tol`.
#[track_caller]
pub fn assert_point2_close(actual: Point2, expected: Point2, tol: f64) {
    let d = actual.distance(expected);
    assert!(
        d <= tol,
        "points differ by {d:e} (> {tol:e}): actual ({}, {}), expected ({}, {})",
        actual.x,
        actual.y,
        expected.x,
        expected.y
    );
}

/// Absolute distance between two 3D points must not exceed `tol`.
#[track_caller]
pub fn assert_point3_close(actual: Point3, expected: Point3, tol: f64) {
    let d = actual.distance(expected);
    assert!(
        d <= tol,
        "points differ by {d:e} (> {tol:e}): actual ({}, {}, {}), expected ({}, {}, {})",
        actual.x,
        actual.y,
        actual.z,
        expected.x,
        expected.y,
        expected.z
    );
}

/// Distance from `p` to the segment `a–b`.
pub fn point_segment_distance(p: Point2, a: Point2, b: Point2) -> f64 {
    let d = b - a;
    let len2 = d.length_squared();
    if len2 == 0.0 {
        return p.distance(a);
    }
    let t = ((p - a).dot(d) / len2).clamp(0.0, 1.0);
    p.distance(a.lerp(b, t))
}

/// Largest distance from a point of `from` to the chain `to` (segments between consecutive
/// points; a single point is a degenerate chain), with the offending point.
fn directed_hausdorff(from: &[Point2], to: &[Point2]) -> (f64, Option<Point2>) {
    let mut worst = (0.0, None);
    for &p in from {
        let d = match to {
            [] => f64::INFINITY,
            [q] => p.distance(*q),
            _ => to
                .windows(2)
                .map(|w| point_segment_distance(p, w[0], w[1]))
                .fold(f64::INFINITY, f64::min),
        };
        if d > worst.0 || worst.1.is_none() {
            worst = (d, Some(p));
        }
    }
    worst
}

/// Symmetric Hausdorff distance between two point chains (each read as a polyline).
/// `0` for two empty chains, infinite if only one is empty.
pub fn hausdorff2(a: &[Point2], b: &[Point2]) -> f64 {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => 0.0,
        (true, false) | (false, true) => f64::INFINITY,
        _ => directed_hausdorff(a, b).0.max(directed_hausdorff(b, a).0),
    }
}

/// Compares two point chains read as polylines: same end points (within `tol`) and
/// symmetric Hausdorff distance `≤ tol`. Vertex counts may differ.
pub fn compare_polylines(actual: &[Point2], expected: &[Point2], tol: f64) -> Result<(), String> {
    match (
        actual.first(),
        expected.first(),
        actual.last(),
        expected.last(),
    ) {
        (None, None, ..) => return Ok(()),
        (Some(a0), Some(e0), Some(a1), Some(e1)) => {
            if a0.distance(*e0) > tol {
                return Err(format!(
                    "start points differ by {:e}: ({}, {}) vs ({}, {})",
                    a0.distance(*e0),
                    a0.x,
                    a0.y,
                    e0.x,
                    e0.y
                ));
            }
            if a1.distance(*e1) > tol {
                return Err(format!(
                    "end points differ by {:e}: ({}, {}) vs ({}, {})",
                    a1.distance(*e1),
                    a1.x,
                    a1.y,
                    e1.x,
                    e1.y
                ));
            }
        }
        _ => {
            return Err(format!(
                "one chain is empty ({} vs {} points)",
                actual.len(),
                expected.len()
            ));
        }
    }
    for (label, from, to) in [("actual", actual, expected), ("expected", expected, actual)] {
        let (d, p) = directed_hausdorff(from, to);
        if d > tol {
            let p = p.unwrap_or(Point2::ORIGIN);
            return Err(format!(
                "{label} point ({}, {}) is {d:e} away from the other chain (> {tol:e})",
                p.x, p.y
            ));
        }
    }
    Ok(())
}

/// Panicking form of [`compare_polylines`].
#[track_caller]
pub fn assert_polylines_close(actual: &[Point2], expected: &[Point2], tol: f64) {
    if let Err(e) = compare_polylines(actual, expected, tol) {
        panic!("polylines differ: {e}");
    }
}

/// Compares two curves **geometrically and directionally**: same start and end points,
/// lengths within `tol` (plus `1e-9` relative) and symmetric Hausdorff distance between
/// fine tessellations `≤ tol`. Parameterizations may differ (an arc equals the bulge
/// polyline that draws it).
///
/// Use [`Curve2::reversed`] on one side to compare regardless of direction.
pub fn compare_curves(actual: &Curve2, expected: &Curve2, tol: f64) -> Result<(), String> {
    let (la, le) = (actual.length(), expected.length());
    if (la - le).abs() > tol + 1e-9 * la.abs().max(le.abs()) {
        return Err(format!(
            "lengths differ: {la} vs {le} (Δ = {:e})",
            (la - le).abs()
        ));
    }
    let fine = (tol / 10.0).max(1e-9);
    compare_polylines(&actual.tessellate(fine), &expected.tessellate(fine), tol)
}

/// Panicking form of [`compare_curves`].
#[track_caller]
pub fn assert_curves_close(actual: &Curve2, expected: &Curve2, tol: f64) {
    if let Err(e) = compare_curves(actual, expected, tol) {
        panic!("curves differ: {e}\n  actual:   {actual:?}\n  expected: {expected:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_geom::{Arc2, Line2, Polyline2};
    use std::f64::consts::PI;

    #[test]
    fn hausdorff_of_offset_chains() {
        let a = [Point2::new(0.0, 0.0), Point2::new(10.0, 0.0)];
        let b = [
            Point2::new(0.0, 0.1),
            Point2::new(5.0, 0.1),
            Point2::new(10.0, 0.1),
        ];
        assert!((hausdorff2(&a, &b) - 0.1).abs() < 1e-12);
        assert!(compare_polylines(&a, &b, 0.2).is_ok());
        let err = compare_polylines(&a, &b, 0.05).expect_err("too far");
        assert!(err.contains("start points"), "{err}");
    }

    #[test]
    fn arc_equals_its_polyline() {
        let arc = Curve2::Arc(Arc2 {
            center: Point2::ORIGIN,
            radius: 1.0,
            start_angle: 0.0,
            end_angle: PI,
        });
        let mut p =
            Polyline2::from_points(vec![Point2::new(1.0, 0.0), Point2::new(-1.0, 0.0)], false);
        p.bulges[0] = 1.0;
        assert_curves_close(&arc, &Curve2::Polyline(p), 1e-6);
        // Opposite direction is detected…
        let err = compare_curves(&arc, &arc.reversed(), 1e-6).expect_err("direction");
        assert!(err.contains("start"), "{err}");
        // …and an actually different curve too.
        let line = Curve2::Line(Line2 {
            start: Point2::new(1.0, 0.0),
            end: Point2::new(-1.0, 0.0),
        });
        assert!(compare_curves(&arc, &line, 1e-3).is_err());
    }
}
