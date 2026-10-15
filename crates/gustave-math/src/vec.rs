use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

macro_rules! impl_vec_ops {
    ($t:ident { $($f:ident),+ }) => {
        impl Add for $t { type Output = $t; fn add(self, o: $t) -> $t { $t { $($f: self.$f + o.$f),+ } } }
        impl Sub for $t { type Output = $t; fn sub(self, o: $t) -> $t { $t { $($f: self.$f - o.$f),+ } } }
        impl AddAssign for $t { fn add_assign(&mut self, o: $t) { $(self.$f += o.$f;)+ } }
        impl SubAssign for $t { fn sub_assign(&mut self, o: $t) { $(self.$f -= o.$f;)+ } }
        impl Neg for $t { type Output = $t; fn neg(self) -> $t { $t { $($f: -self.$f),+ } } }
        impl Mul<f64> for $t { type Output = $t; fn mul(self, s: f64) -> $t { $t { $($f: self.$f * s),+ } } }
        impl Mul<$t> for f64 { type Output = $t; fn mul(self, v: $t) -> $t { v * self } }
        impl Div<f64> for $t { type Output = $t; fn div(self, s: f64) -> $t { $t { $($f: self.$f / s),+ } } }
    };
}

/// A 2D vector (direction or displacement).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Vec2 {
    /// X component.
    pub x: f64,
    /// Y component.
    pub y: f64,
}

/// A 3D vector (direction or displacement).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Vec3 {
    /// X component.
    pub x: f64,
    /// Y component.
    pub y: f64,
    /// Z component.
    pub z: f64,
}

impl_vec_ops!(Vec2 { x, y });
impl_vec_ops!(Vec3 { x, y, z });

impl Vec2 {
    /// Zero vector.
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };
    /// Unit X.
    pub const X: Vec2 = Vec2 { x: 1.0, y: 0.0 };
    /// Unit Y.
    pub const Y: Vec2 = Vec2 { x: 0.0, y: 1.0 };

    /// Creates a vector.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    /// Dot product.
    pub fn dot(self, o: Vec2) -> f64 {
        self.x * o.x + self.y * o.y
    }
    /// 2D cross product (z component of the 3D cross product).
    pub fn cross(self, o: Vec2) -> f64 {
        self.x * o.y - self.y * o.x
    }
    /// Euclidean length.
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }
    /// Squared length.
    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }
    /// Unit vector in the same direction, or `None` for a (near) zero vector.
    pub fn normalized(self) -> Option<Vec2> {
        let l = self.length();
        (l > f64::EPSILON).then(|| self / l)
    }
    /// Vector rotated by +90°.
    pub fn perp(self) -> Vec2 {
        Vec2::new(-self.y, self.x)
    }
    /// Angle from the X axis, in radians, in `(-π, π]`.
    pub fn angle(self) -> f64 {
        self.y.atan2(self.x)
    }
    /// Signed angle from `self` to `o`, in radians.
    pub fn angle_to(self, o: Vec2) -> f64 {
        self.cross(o).atan2(self.dot(o))
    }
    /// Extends to 3D with the given z.
    pub fn extend(self, z: f64) -> Vec3 {
        Vec3::new(self.x, self.y, z)
    }
}

impl Vec3 {
    /// Zero vector.
    pub const ZERO: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    /// Unit X.
    pub const X: Vec3 = Vec3 {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };
    /// Unit Y.
    pub const Y: Vec3 = Vec3 {
        x: 0.0,
        y: 1.0,
        z: 0.0,
    };
    /// Unit Z.
    pub const Z: Vec3 = Vec3 {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    };

    /// Creates a vector.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
    /// Dot product.
    pub fn dot(self, o: Vec3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    /// Cross product.
    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    /// Euclidean length.
    pub fn length(self) -> f64 {
        self.length_squared().sqrt()
    }
    /// Squared length.
    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }
    /// Unit vector in the same direction, or `None` for a (near) zero vector.
    pub fn normalized(self) -> Option<Vec3> {
        let l = self.length();
        (l > f64::EPSILON).then(|| self / l)
    }
    /// Unsigned angle between two vectors, in radians.
    pub fn angle_to(self, o: Vec3) -> f64 {
        self.cross(o).length().atan2(self.dot(o))
    }
    /// Drops the z component.
    pub fn truncate(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }
    /// Any unit vector orthogonal to `self` (which must be non-zero).
    pub fn any_orthogonal(self) -> Vec3 {
        let other = if self.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
        self.cross(other).normalized().unwrap_or(Vec3::Z)
    }
}

macro_rules! point_type {
    ($p:ident, $v:ident, { $($f:ident),+ }, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
        pub struct $p { $(#[doc = concat!(stringify!($f), " coordinate.")] pub $f: f64),+ }

        impl $p {
            /// The origin.
            pub const ORIGIN: $p = $p { $($f: 0.0),+ };
            /// Position vector from the origin.
            pub fn to_vec(self) -> $v { $v { $($f: self.$f),+ } }
            /// Distance to another point.
            pub fn distance(self, o: $p) -> f64 { (o - self).length() }
            /// Midpoint between two points.
            pub fn midpoint(self, o: $p) -> $p { $p { $($f: 0.5 * (self.$f + o.$f)),+ } }
            /// Linear interpolation (`t = 0` → `self`, `t = 1` → `o`).
            pub fn lerp(self, o: $p, t: f64) -> $p { $p { $($f: self.$f + (o.$f - self.$f) * t),+ } }
        }
        impl From<$v> for $p { fn from(v: $v) -> $p { $p { $($f: v.$f),+ } } }
        impl Sub for $p { type Output = $v; fn sub(self, o: $p) -> $v { $v { $($f: self.$f - o.$f),+ } } }
        impl Add<$v> for $p { type Output = $p; fn add(self, v: $v) -> $p { $p { $($f: self.$f + v.$f),+ } } }
        impl Sub<$v> for $p { type Output = $p; fn sub(self, v: $v) -> $p { $p { $($f: self.$f - v.$f),+ } } }
        impl AddAssign<$v> for $p { fn add_assign(&mut self, v: $v) { $(self.$f += v.$f;)+ } }
    };
}

point_type!(Point2, Vec2, { x, y }, "A 2D point.");
point_type!(Point3, Vec3, { x, y, z }, "A 3D point.");

impl Point2 {
    /// Creates a point.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

impl Point3 {
    /// Creates a point.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn cross_is_orthogonal() {
        let a = Vec3::new(1.0, 2.0, 3.0);
        let b = Vec3::new(-4.0, 0.5, 2.0);
        let c = a.cross(b);
        assert_relative_eq!(c.dot(a), 0.0, epsilon = 1e-12);
        assert_relative_eq!(c.dot(b), 0.0, epsilon = 1e-12);
    }

    #[test]
    fn signed_angle() {
        assert_relative_eq!(Vec2::X.angle_to(Vec2::Y), std::f64::consts::FRAC_PI_2);
        assert_relative_eq!(Vec2::Y.angle_to(Vec2::X), -std::f64::consts::FRAC_PI_2);
    }

    #[test]
    fn zero_vector_has_no_direction() {
        assert!(Vec3::ZERO.normalized().is_none());
    }

    #[test]
    fn any_orthogonal_is_unit_and_orthogonal() {
        for v in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(1.0, 1.0, 1.0)] {
            let o = v.any_orthogonal();
            assert_relative_eq!(o.length(), 1.0, epsilon = 1e-12);
            assert_relative_eq!(o.dot(v), 0.0, epsilon = 1e-12);
        }
    }

    #[test]
    fn point_arithmetic() {
        let a = Point2::new(1.0, 1.0);
        let b = Point2::new(4.0, 5.0);
        assert_relative_eq!(a.distance(b), 5.0);
        assert_eq!(a.midpoint(b), Point2::new(2.5, 3.0));
        assert_eq!(a + (b - a), b);
    }
}
