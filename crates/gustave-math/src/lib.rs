//! Core math types for the Gustave CAD suite.
//!
//! All geometry is computed in `f64`, in document base units (millimetres for lengths,
//! radians for angles). Comparisons that matter for modelling go through [`Tolerance`].

mod bbox;
mod predicates;
mod tolerance;
mod transform;
mod vec;

pub use bbox::{BBox2, BBox3};
pub use predicates::{Orientation, incircle, orient2d};
pub use tolerance::Tolerance;
pub use transform::{Transform2, Transform3};
pub use vec::{Point2, Point3, Vec2, Vec3};
