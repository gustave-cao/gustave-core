//! Robust geometric predicates.
//!
//! Uses a floating-point filter with a conservative error bound and falls back to exact
//! evaluation with expansion arithmetic (two-sum / two-product) when the sign is uncertain.

use crate::Point2;

/// Result of an orientation test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Counter-clockwise (positive).
    CounterClockwise,
    /// Clockwise (negative).
    Clockwise,
    /// Collinear (exactly zero).
    Collinear,
}

fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let bb = s - a;
    let err = (a - (s - bb)) + (b - bb);
    (s, err)
}

fn two_product(a: f64, b: f64) -> (f64, f64) {
    let p = a * b;
    (p, a.mul_add(b, -p))
}

/// Exact sum of a list of floating-point terms, returned as an expansion's sign.
fn exact_sign(terms: &[f64]) -> f64 {
    // Grow-expansion: accumulate all terms into a non-overlapping expansion.
    let mut exp: Vec<f64> = Vec::with_capacity(terms.len() * 2);
    for &t in terms {
        let mut q = t;
        let mut next = Vec::with_capacity(exp.len() + 1);
        for &e in &exp {
            let (s, err) = two_sum(q, e);
            if err != 0.0 {
                next.push(err);
            }
            q = s;
        }
        if q != 0.0 {
            next.push(q);
        }
        exp = next;
    }
    // The most significant component is the last one; its sign is the sign of the sum.
    exp.last().copied().unwrap_or(0.0)
}

/// Orientation of the triangle `(a, b, c)`.
pub fn orient2d(a: Point2, b: Point2, c: Point2) -> Orientation {
    let detleft = (a.x - c.x) * (b.y - c.y);
    let detright = (a.y - c.y) * (b.x - c.x);
    let det = detleft - detright;
    let bound = (3.0 + 16.0 * f64::EPSILON) * f64::EPSILON * (detleft.abs() + detright.abs());
    let sign = if det.abs() > bound {
        det
    } else {
        // Exact: expand (ax*by - ax*cy - cx*by + cx*cy) - (ay*bx - ay*cx - cy*bx + cy*cx).
        let mut terms = Vec::with_capacity(16);
        for (u, v, s) in [
            (a.x, b.y, 1.0),
            (a.x, c.y, -1.0),
            (c.x, b.y, -1.0),
            (c.x, c.y, 1.0),
            (a.y, b.x, -1.0),
            (a.y, c.x, 1.0),
            (c.y, b.x, 1.0),
            (c.y, c.x, -1.0),
        ] {
            let (p, e) = two_product(u, v);
            terms.push(s * p);
            terms.push(s * e);
        }
        exact_sign(&terms)
    };
    if sign > 0.0 {
        Orientation::CounterClockwise
    } else if sign < 0.0 {
        Orientation::Clockwise
    } else {
        Orientation::Collinear
    }
}

/// In-circle test: positive if `d` lies inside the circle through `a, b, c` (CCW order).
///
/// Uses a plain floating-point evaluation (sufficient for meshing heuristics); callers
/// needing exactness on degenerate inputs must handle near-zero results.
pub fn incircle(a: Point2, b: Point2, c: Point2, d: Point2) -> f64 {
    let (adx, ady) = (a.x - d.x, a.y - d.y);
    let (bdx, bdy) = (b.x - d.x, b.y - d.y);
    let (cdx, cdy) = (c.x - d.x, c.y - d.y);
    let alift = adx * adx + ady * ady;
    let blift = bdx * bdx + bdy * bdy;
    let clift = cdx * cdx + cdy * cdy;
    alift * (bdx * cdy - cdx * bdy)
        + blift * (cdx * ady - adx * cdy)
        + clift * (adx * bdy - bdx * ady)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn basic_orientation() {
        let a = Point2::new(0.0, 0.0);
        let b = Point2::new(1.0, 0.0);
        assert_eq!(
            orient2d(a, b, Point2::new(0.0, 1.0)),
            Orientation::CounterClockwise
        );
        assert_eq!(
            orient2d(a, b, Point2::new(0.0, -1.0)),
            Orientation::Clockwise
        );
        assert_eq!(
            orient2d(a, b, Point2::new(2.0, 0.0)),
            Orientation::Collinear
        );
    }

    #[test]
    fn near_degenerate_is_exact() {
        // Classic failure case for naive evaluation: points nearly on the line y = x.
        let a = Point2::new(0.5, 0.5);
        let b = Point2::new(12.0, 12.0);
        let c = Point2::new(24.0, 24.0);
        assert_eq!(orient2d(a, b, c), Orientation::Collinear);
        let c2 = Point2::new(24.0, 24.000000000000004);
        assert_eq!(orient2d(a, b, c2), Orientation::CounterClockwise);
    }

    proptest! {
        #[test]
        fn orientation_is_antisymmetric(ax in -1e3..1e3f64, ay in -1e3..1e3f64,
                                         bx in -1e3..1e3f64, by in -1e3..1e3f64,
                                         cx in -1e3..1e3f64, cy in -1e3..1e3f64) {
            let (a, b, c) = (Point2::new(ax, ay), Point2::new(bx, by), Point2::new(cx, cy));
            let o1 = orient2d(a, b, c);
            let o2 = orient2d(b, a, c);
            let flipped = match o1 {
                Orientation::CounterClockwise => Orientation::Clockwise,
                Orientation::Clockwise => Orientation::CounterClockwise,
                Orientation::Collinear => Orientation::Collinear,
            };
            prop_assert_eq!(o2, flipped);
        }
    }

    #[test]
    fn incircle_sign() {
        let a = Point2::new(0.0, 0.0);
        let b = Point2::new(1.0, 0.0);
        let c = Point2::new(0.0, 1.0);
        assert!(incircle(a, b, c, Point2::new(0.4, 0.4)) > 0.0);
        assert!(incircle(a, b, c, Point2::new(2.0, 2.0)) < 0.0);
    }
}
