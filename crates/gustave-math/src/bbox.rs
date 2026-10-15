use crate::{Point2, Point3};
use serde::{Deserialize, Serialize};

macro_rules! bbox_type {
    ($b:ident, $p:ident, { $($f:ident),+ }, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
        pub struct $b {
            /// Minimum corner.
            pub min: $p,
            /// Maximum corner.
            pub max: $p,
        }

        impl $b {
            /// An empty box (contains nothing; union identity).
            pub const EMPTY: $b = $b {
                min: $p { $($f: f64::INFINITY),+ },
                max: $p { $($f: f64::NEG_INFINITY),+ },
            };
            /// Box spanning the given points (empty for no points).
            pub fn from_points<I: IntoIterator<Item = $p>>(pts: I) -> Self {
                pts.into_iter().fold(Self::EMPTY, |b, p| b.including(p))
            }
            /// Returns `true` if the box contains no point.
            pub fn is_empty(&self) -> bool {
                false $(|| self.min.$f > self.max.$f)+
            }
            /// Box extended to include `p`.
            pub fn including(self, p: $p) -> Self {
                $b { min: $p { $($f: self.min.$f.min(p.$f)),+ }, max: $p { $($f: self.max.$f.max(p.$f)),+ } }
            }
            /// Union of two boxes.
            pub fn union(self, o: $b) -> Self {
                $b { min: $p { $($f: self.min.$f.min(o.min.$f)),+ }, max: $p { $($f: self.max.$f.max(o.max.$f)),+ } }
            }
            /// Returns `true` if `p` lies inside (inclusive).
            pub fn contains(&self, p: $p) -> bool {
                true $(&& p.$f >= self.min.$f && p.$f <= self.max.$f)+
            }
            /// Returns `true` if the boxes overlap (inclusive).
            pub fn intersects(&self, o: &$b) -> bool {
                true $(&& self.min.$f <= o.max.$f && o.min.$f <= self.max.$f)+
            }
            /// Box grown by `d` on every side.
            pub fn inflated(self, d: f64) -> Self {
                $b { min: $p { $($f: self.min.$f - d),+ }, max: $p { $($f: self.max.$f + d),+ } }
            }
            /// Centre of the box.
            pub fn center(&self) -> $p { self.min.midpoint(self.max) }
        }
    };
}

bbox_type!(BBox2, Point2, { x, y }, "Axis-aligned 2D bounding box.");
bbox_type!(BBox3, Point3, { x, y, z }, "Axis-aligned 3D bounding box.");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_union() {
        assert!(BBox2::EMPTY.is_empty());
        let b = BBox2::from_points([Point2::new(0.0, 0.0), Point2::new(2.0, 1.0)]);
        assert!(!b.is_empty());
        assert!(b.contains(Point2::new(1.0, 0.5)));
        assert!(!b.contains(Point2::new(3.0, 0.5)));
        assert_eq!(BBox2::EMPTY.union(b), b);
    }

    #[test]
    fn intersection_3d() {
        let a = BBox3::from_points([Point3::ORIGIN, Point3::new(1.0, 1.0, 1.0)]);
        let b = BBox3::from_points([Point3::new(0.5, 0.5, 0.5), Point3::new(2.0, 2.0, 2.0)]);
        let c = BBox3::from_points([Point3::new(1.5, 1.5, 1.5), Point3::new(2.0, 2.0, 2.0)]);
        assert!(a.intersects(&b));
        assert!(!a.intersects(&c));
        assert!(a.inflated(0.6).intersects(&c));
    }
}
