use crate::{Point2, Point3, Vec2, Vec3};
use serde::{Deserialize, Serialize};

/// A 2D rigid/similarity transform stored as a 2×3 affine matrix (row-major).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform2 {
    /// Row-major affine coefficients `[a, b, tx, c, d, ty]`.
    pub m: [f64; 6],
}

impl Default for Transform2 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform2 {
    /// Identity transform.
    pub const IDENTITY: Self = Self {
        m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
    };

    /// Translation.
    pub fn translation(v: Vec2) -> Self {
        Self {
            m: [1.0, 0.0, v.x, 0.0, 1.0, v.y],
        }
    }
    /// Rotation about the origin by `angle` radians (counter-clockwise).
    pub fn rotation(angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self {
            m: [c, -s, 0.0, s, c, 0.0],
        }
    }
    /// Uniform scale about the origin.
    pub fn scale(s: f64) -> Self {
        Self {
            m: [s, 0.0, 0.0, 0.0, s, 0.0],
        }
    }
    /// Composition: `self.then(o)` applies `self` first, then `o`.
    pub fn then(&self, o: &Transform2) -> Transform2 {
        let a = &o.m;
        let b = &self.m;
        Transform2 {
            m: [
                a[0] * b[0] + a[1] * b[3],
                a[0] * b[1] + a[1] * b[4],
                a[0] * b[2] + a[1] * b[5] + a[2],
                a[3] * b[0] + a[4] * b[3],
                a[3] * b[1] + a[4] * b[4],
                a[3] * b[2] + a[4] * b[5] + a[5],
            ],
        }
    }
    /// Transforms a point.
    pub fn apply_point(&self, p: Point2) -> Point2 {
        let m = &self.m;
        Point2::new(
            m[0] * p.x + m[1] * p.y + m[2],
            m[3] * p.x + m[4] * p.y + m[5],
        )
    }
    /// Transforms a vector (ignores translation).
    pub fn apply_vec(&self, v: Vec2) -> Vec2 {
        let m = &self.m;
        Vec2::new(m[0] * v.x + m[1] * v.y, m[3] * v.x + m[4] * v.y)
    }
    /// Inverse transform, or `None` if singular.
    pub fn inverse(&self) -> Option<Transform2> {
        let m = &self.m;
        let det = m[0] * m[4] - m[1] * m[3];
        if det.abs() < 1e-300 {
            return None;
        }
        let i = 1.0 / det;
        let (a, b, c, d) = (m[4] * i, -m[1] * i, -m[3] * i, m[0] * i);
        Some(Transform2 {
            m: [a, b, -(a * m[2] + b * m[5]), c, d, -(c * m[2] + d * m[5])],
        })
    }
}

/// A 3D affine transform stored as a 3×4 matrix (row-major).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform3 {
    /// Row-major 3×4 coefficients.
    pub m: [[f64; 4]; 3],
}

impl Default for Transform3 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform3 {
    /// Identity transform.
    pub const IDENTITY: Self = Self {
        m: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
    };

    /// Translation.
    pub fn translation(v: Vec3) -> Self {
        let mut t = Self::IDENTITY;
        t.m[0][3] = v.x;
        t.m[1][3] = v.y;
        t.m[2][3] = v.z;
        t
    }
    /// Rotation of `angle` radians about a unit `axis` through the origin (Rodrigues).
    pub fn rotation(axis: Vec3, angle: f64) -> Self {
        let a = axis.normalized().unwrap_or(Vec3::Z);
        let (s, c) = angle.sin_cos();
        let t = 1.0 - c;
        Self {
            m: [
                [
                    t * a.x * a.x + c,
                    t * a.x * a.y - s * a.z,
                    t * a.x * a.z + s * a.y,
                    0.0,
                ],
                [
                    t * a.x * a.y + s * a.z,
                    t * a.y * a.y + c,
                    t * a.y * a.z - s * a.x,
                    0.0,
                ],
                [
                    t * a.x * a.z - s * a.y,
                    t * a.y * a.z + s * a.x,
                    t * a.z * a.z + c,
                    0.0,
                ],
            ],
        }
    }
    /// Builds a frame transform from an origin and two orthogonal axes (local → world).
    pub fn from_frame(origin: Point3, x_axis: Vec3, y_axis: Vec3) -> Option<Self> {
        let x = x_axis.normalized()?;
        let z = x.cross(y_axis).normalized()?;
        let y = z.cross(x);
        Some(Self {
            m: [
                [x.x, y.x, z.x, origin.x],
                [x.y, y.y, z.y, origin.y],
                [x.z, y.z, z.z, origin.z],
            ],
        })
    }
    /// Composition: `self.then(o)` applies `self` first, then `o`.
    pub fn then(&self, o: &Transform3) -> Transform3 {
        let mut r = [[0.0; 4]; 3];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                let mut v = (0..3).map(|k| o.m[i][k] * self.m[k][j]).sum::<f64>();
                if j == 3 {
                    v += o.m[i][3];
                }
                *cell = v;
            }
        }
        Transform3 { m: r }
    }
    /// Determinant of the linear part (negative for mirror transforms).
    pub fn determinant(&self) -> f64 {
        let m = &self.m;
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }

    /// Inverse transform, or `None` if the linear part is singular.
    pub fn inverse(&self) -> Option<Transform3> {
        let det = self.determinant();
        if det.abs() < 1e-300 || !det.is_finite() {
            return None;
        }
        let m = &self.m;
        let inv_det = 1.0 / det;
        let mut r = [[0.0; 4]; 3];
        // Inverse of the 3×3 linear part via the adjugate, then translation -R⁻¹ t.
        for (i, row) in r.iter_mut().enumerate() {
            let (c, d) = ((i + 1) % 3, (i + 2) % 3);
            for (j, cell) in row.iter_mut().take(3).enumerate() {
                let (a, b) = ((j + 1) % 3, (j + 2) % 3);
                *cell = (m[a][c] * m[b][d] - m[a][d] * m[b][c]) * inv_det;
            }
            row[3] = -(0..3).map(|k| row[k] * m[k][3]).sum::<f64>();
        }
        Some(Transform3 { m: r })
    }

    /// Transforms a point.
    pub fn apply_point(&self, p: Point3) -> Point3 {
        let v = self.apply_vec(p.to_vec());
        Point3::new(v.x + self.m[0][3], v.y + self.m[1][3], v.z + self.m[2][3])
    }
    /// Transforms a vector (ignores translation).
    pub fn apply_vec(&self, v: Vec3) -> Vec3 {
        let m = &self.m;
        Vec3::new(
            m[0][0] * v.x + m[0][1] * v.y + m[0][2] * v.z,
            m[1][0] * v.x + m[1][1] * v.y + m[1][2] * v.z,
            m[2][0] * v.x + m[2][1] * v.y + m[2][2] * v.z,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use std::f64::consts::FRAC_PI_2;

    #[test]
    fn transform2_inverse_roundtrip() {
        let t = Transform2::rotation(0.3)
            .then(&Transform2::scale(2.0))
            .then(&Transform2::translation(Vec2::new(5.0, -1.0)));
        let p = Point2::new(1.5, -2.0);
        let inv = t.inverse().expect("invertible");
        let q = inv.apply_point(t.apply_point(p));
        assert_relative_eq!(q.x, p.x, epsilon = 1e-12);
        assert_relative_eq!(q.y, p.y, epsilon = 1e-12);
    }

    #[test]
    fn transform2_order() {
        let t = Transform2::translation(Vec2::new(1.0, 0.0)).then(&Transform2::rotation(FRAC_PI_2));
        let p = t.apply_point(Point2::ORIGIN);
        assert_relative_eq!(p.x, 0.0, epsilon = 1e-12);
        assert_relative_eq!(p.y, 1.0, epsilon = 1e-12);
    }

    #[test]
    fn rotation3_about_z() {
        let r = Transform3::rotation(Vec3::Z, FRAC_PI_2);
        let v = r.apply_vec(Vec3::X);
        assert_relative_eq!(v.y, 1.0, epsilon = 1e-12);
        assert_relative_eq!(v.x, 0.0, epsilon = 1e-12);
    }

    #[test]
    fn transform3_composition() {
        let t = Transform3::rotation(Vec3::Z, FRAC_PI_2)
            .then(&Transform3::translation(Vec3::new(0.0, 0.0, 10.0)));
        let p = t.apply_point(Point3::new(1.0, 0.0, 0.0));
        assert_relative_eq!(p.x, 0.0, epsilon = 1e-12);
        assert_relative_eq!(p.y, 1.0, epsilon = 1e-12);
        assert_relative_eq!(p.z, 10.0, epsilon = 1e-12);
    }

    #[test]
    fn transform3_inverse_roundtrip() {
        let t = Transform3::rotation(Vec3::new(1.0, 2.0, 3.0), 0.7)
            .then(&Transform3::translation(Vec3::new(5.0, -2.0, 1.0)));
        let inv = t.inverse().expect("invertible");
        let p = Point3::new(0.3, -4.0, 2.5);
        let q = inv.apply_point(t.apply_point(p));
        assert_relative_eq!(q.x, p.x, epsilon = 1e-12);
        assert_relative_eq!(q.y, p.y, epsilon = 1e-12);
        assert_relative_eq!(q.z, p.z, epsilon = 1e-12);
        assert_relative_eq!(t.determinant(), 1.0, epsilon = 1e-12);
        let mut mirror = Transform3::IDENTITY;
        mirror.m[0][0] = -1.0;
        assert_relative_eq!(mirror.determinant(), -1.0);
        let mut flat = Transform3::IDENTITY;
        flat.m[2][2] = 0.0;
        assert!(flat.inverse().is_none());
    }

    #[test]
    fn frame_is_orthonormal() {
        let f = Transform3::from_frame(Point3::ORIGIN, Vec3::new(1.0, 1.0, 0.0), Vec3::Z)
            .expect("valid frame");
        let x = f.apply_vec(Vec3::X);
        let y = f.apply_vec(Vec3::Y);
        assert_relative_eq!(x.dot(y), 0.0, epsilon = 1e-12);
        assert_relative_eq!(x.length(), 1.0, epsilon = 1e-12);
    }
}
