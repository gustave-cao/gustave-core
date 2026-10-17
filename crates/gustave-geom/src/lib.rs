//! 2D curve geometry for the Gustave CAD suite (drafting, sketches, DXF).
//!
//! All curves are parameterized on `[0, 1]` through [`Curve2::point_at`]. Angles are in
//! radians, counter-clockwise. An [`Arc2`] always describes its geometry counter-clockwise
//! (`start_angle → end_angle`); the traversal direction is given by the curve variant
//! ([`Curve2::Arc`] counter-clockwise, [`Curve2::ArcCw`] clockwise). See [`Arc2`] for the
//! sweep convention (null arc `0`, full circle `2π`).

mod curve;
mod intersect;
mod nurbs;

pub use curve::{
    Arc2, Circle2, Curve2, CurveSampler, Line2, Polyline2, PolylineParam, SWEEP_EPS, bulge_to_arc,
};
pub use intersect::{intersect, intersect_circles, intersect_line_circle, intersect_lines};
pub use nurbs::{Nurbs2, NurbsError};
