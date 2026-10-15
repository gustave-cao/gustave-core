use gustave_math::Point2;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors when building a NURBS curve.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum NurbsError {
    /// Inconsistent sizes.
    #[error("invalid NURBS: {0}")]
    Invalid(String),
}

/// A rational B-spline curve in 2D.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Nurbs2 {
    /// Degree (≥ 1).
    pub degree: usize,
    /// Knot vector (non-decreasing, length = control points + degree + 1).
    pub knots: Vec<f64>,
    /// Control points.
    pub control_points: Vec<Point2>,
    /// Weights (same length as control points, > 0).
    pub weights: Vec<f64>,
}

impl Nurbs2 {
    /// Validates and builds a curve. Empty `weights` means non-rational (all ones).
    pub fn new(
        degree: usize,
        knots: Vec<f64>,
        control_points: Vec<Point2>,
        weights: Vec<f64>,
    ) -> Result<Self, NurbsError> {
        let n = control_points.len();
        let weights = if weights.is_empty() {
            vec![1.0; n]
        } else {
            weights
        };
        if degree == 0 || n <= degree {
            return Err(NurbsError::Invalid(format!(
                "{n} control points for degree {degree}"
            )));
        }
        if knots.len() != n + degree + 1 {
            return Err(NurbsError::Invalid(format!(
                "expected {} knots, got {}",
                n + degree + 1,
                knots.len()
            )));
        }
        if knots.windows(2).any(|w| w[1] < w[0] || !w[0].is_finite()) {
            return Err(NurbsError::Invalid(
                "knots must be finite and non-decreasing".into(),
            ));
        }
        if weights.len() != n || weights.iter().any(|w| w.is_nan() || *w <= 0.0) {
            return Err(NurbsError::Invalid(
                "weights must be positive, one per control point".into(),
            ));
        }
        if knots[degree] >= knots[n] {
            return Err(NurbsError::Invalid("empty parameter domain".into()));
        }
        Ok(Self {
            degree,
            knots,
            control_points,
            weights,
        })
    }

    /// Clamped uniform B-spline through the given control points.
    pub fn clamped_uniform(degree: usize, control_points: Vec<Point2>) -> Result<Self, NurbsError> {
        let n = control_points.len();
        if n <= degree {
            return Err(NurbsError::Invalid(format!(
                "{n} control points for degree {degree}"
            )));
        }
        let inner = n - degree;
        let mut knots = vec![0.0; degree + 1];
        knots.extend((1..inner).map(|i| i as f64 / inner as f64));
        knots.extend(vec![1.0; degree + 1]);
        Self::new(degree, knots, control_points, Vec::new())
    }

    /// Parameter domain `[u_min, u_max]`.
    pub fn domain(&self) -> (f64, f64) {
        (
            self.knots[self.degree],
            self.knots[self.control_points.len()],
        )
    }

    fn span(&self, u: f64) -> usize {
        let n = self.control_points.len() - 1;
        if u >= self.knots[n + 1] {
            return n;
        }
        let (mut lo, mut hi) = (self.degree, n + 1);
        let mut mid = (lo + hi) / 2;
        while u < self.knots[mid] || u >= self.knots[mid + 1] {
            if u < self.knots[mid] {
                hi = mid
            } else {
                lo = mid
            }
            mid = (lo + hi) / 2;
        }
        mid
    }

    /// Evaluates the curve at parameter `u` (de Boor's algorithm in homogeneous coordinates).
    pub fn point_at(&self, u: f64) -> Point2 {
        let (a, b) = self.domain();
        let u = u.clamp(a, b);
        let p = self.degree;
        let k = self.span(u);
        let mut d: Vec<(f64, f64, f64)> = (0..=p)
            .map(|j| {
                let i = k - p + j;
                let w = self.weights[i];
                (
                    self.control_points[i].x * w,
                    self.control_points[i].y * w,
                    w,
                )
            })
            .collect();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = k - p + j;
                let denom = self.knots[i + p + 1 - r] - self.knots[i];
                let alpha = if denom == 0.0 {
                    0.0
                } else {
                    (u - self.knots[i]) / denom
                };
                d[j] = (
                    (1.0 - alpha) * d[j - 1].0 + alpha * d[j].0,
                    (1.0 - alpha) * d[j - 1].1 + alpha * d[j].1,
                    (1.0 - alpha) * d[j - 1].2 + alpha * d[j].2,
                );
            }
        }
        let (x, y, w) = d[p];
        Point2::new(x / w, y / w)
    }

    /// Adaptive tessellation by recursive midpoint subdivision.
    pub fn tessellate(&self, tol: f64) -> Vec<Point2> {
        let (a, b) = self.domain();
        // Start from one sample per knot span to catch all features.
        let mut params: Vec<f64> = self.knots[self.degree..=self.control_points.len()].to_vec();
        params.dedup();
        let mut out = vec![self.point_at(params[0])];
        for w in params.windows(2) {
            self.subdivide(w[0], w[1], tol, 0, &mut out);
        }
        if out.len() < 2 {
            out.push(self.point_at(b));
        }
        let _ = a;
        out
    }

    fn subdivide(&self, u0: f64, u1: f64, tol: f64, depth: u32, out: &mut Vec<Point2>) {
        let (p0, p1) = (self.point_at(u0), self.point_at(u1));
        let quarter = [0.25, 0.5, 0.75].map(|f| self.point_at(u0 + (u1 - u0) * f));
        let chord = p1 - p0;
        let len = chord.length();
        let dev = quarter
            .iter()
            .map(|q| {
                if len > 0.0 {
                    (*q - p0).cross(chord).abs() / len
                } else {
                    q.distance(p0)
                }
            })
            .fold(0.0, f64::max);
        if dev <= tol || depth >= 20 {
            out.push(p1);
        } else {
            let um = 0.5 * (u0 + u1);
            self.subdivide(u0, um, tol, depth + 1, out);
            self.subdivide(um, u1, tol, depth + 1, out);
        }
    }

    /// Curve with reversed direction.
    pub fn reversed(&self) -> Nurbs2 {
        let (a, b) = self.domain();
        let knots = self.knots.iter().rev().map(|k| a + b - k).collect();
        let mut cp = self.control_points.clone();
        cp.reverse();
        let mut w = self.weights.clone();
        w.reverse();
        Nurbs2 {
            degree: self.degree,
            knots,
            control_points: cp,
            weights: w,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn rational_quadratic_is_exact_quarter_circle() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let n = Nurbs2::new(
            2,
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            vec![
                Point2::new(1.0, 0.0),
                Point2::new(1.0, 1.0),
                Point2::new(0.0, 1.0),
            ],
            vec![1.0, w, 1.0],
        )
        .expect("valid");
        for i in 0..=20 {
            let p = n.point_at(i as f64 / 20.0);
            assert_relative_eq!(p.to_vec().length(), 1.0, epsilon = 1e-12);
        }
    }

    #[test]
    fn endpoints_interpolated_when_clamped() {
        let pts = vec![
            Point2::new(0.0, 0.0),
            Point2::new(1.0, 2.0),
            Point2::new(3.0, 2.0),
            Point2::new(4.0, 0.0),
        ];
        let n = Nurbs2::clamped_uniform(3, pts.clone()).expect("valid");
        assert_eq!(n.point_at(0.0), pts[0]);
        let e = n.point_at(1.0);
        assert_relative_eq!(e.x, 4.0, epsilon = 1e-12);
        let r = n.reversed();
        let (a, b) = (n.point_at(0.3), r.point_at(0.7));
        assert_relative_eq!(a.x, b.x, epsilon = 1e-12);
        assert_relative_eq!(a.y, b.y, epsilon = 1e-12);
    }

    #[test]
    fn invalid_inputs_rejected() {
        assert!(Nurbs2::new(2, vec![0.0; 3], vec![Point2::ORIGIN; 3], vec![]).is_err());
        assert!(
            Nurbs2::new(
                1,
                vec![0.0, 0.0, 1.0, 1.0],
                vec![Point2::ORIGIN; 2],
                vec![1.0, -1.0]
            )
            .is_err()
        );
        assert!(Nurbs2::new(1, vec![1.0, 0.0, 1.0, 1.0], vec![Point2::ORIGIN; 2], vec![]).is_err());
    }
}
