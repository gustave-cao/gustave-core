//! 2D curve geometry for the Gustave CAD suite (drafting, sketches, DXF).
//!
//! All curves are parameterized on `[0, 1]` through [`Curve2::point_at`]. Angles are in
//! radians, counter-clockwise; arcs always run counter-clockwise from `start` to `end`.

mod curve;
mod intersect;
mod nurbs;

pub use curve::{Arc2, Circle2, Curve2, Line2, Polyline2, bulge_to_arc};
pub use intersect::{intersect, intersect_circles, intersect_line_circle, intersect_lines};
pub use nurbs::{Nurbs2, NurbsError};
