//! 2D sketch entities and geometric constraint solver for the Gustave CAD suite.
//!
//! A [`Sketch`] stores a flat vector of scalar parameters (point coordinates and circle
//! radii), entities defined on those parameters ([`EntityKind`]: points, lines, circles,
//! arcs) and [`Constraint`]s between entities. [`Sketch::solve`] moves the free parameters
//! so that every constraint holds and returns a [`SolveReport`] with UX diagnostics:
//! remaining degrees of freedom, redundant or conflicting constraints, and the remaining
//! freedom of each entity. [`Sketch::solve_with_drag`] supports interactive dragging.
//!
//! All values are in document base units: millimetres and radians.
//!
//! ```
//! use gustave_math::Point2;
//! use gustave_sketch::{Constraint, Sketch, SketchStatus};
//!
//! let mut s = Sketch::new();
//! let origin = s.add_fixed_point(Point2::new(0.0, 0.0));
//! let line = s.add_line_xy(Point2::new(0.1, 0.2), Point2::new(9.0, 1.0));
//! let (a, b) = s.line_points(line)?;
//! s.add_constraint(Constraint::Coincident { a, b: origin })?;
//! s.add_constraint(Constraint::Horizontal { line })?;
//! s.add_constraint(Constraint::Distance { a, b, value: 10.0 })?;
//! let report = s.solve();
//! assert_eq!(report.status, SketchStatus::FullyConstrained);
//! assert!((s.point(b)?.x - 10.0).abs() < 1e-9);
//! # Ok::<(), gustave_sketch::SketchError>(())
//! ```

mod constraint;
mod entity;
mod equation;
mod error;
mod external;
mod ids;
mod linalg;
mod rewire;
mod sketch;
mod solver;
mod suggest;

pub use constraint::{Constraint, EdgeTarget};
pub use entity::{EXTERNAL_ORIGIN, EXTERNAL_X_AXIS, EXTERNAL_Y_AXIS, Entity, EntityKind};
pub use error::SketchError;
pub use external::ExternalGeometry;
pub use ids::{ArcId, CircleId, CircularId, ConstraintId, EntityId, LineId, ParamId, PointId};
pub use sketch::{ArcGeometry, Sketch};
pub use solver::{Dependency, EntityFreedom, SketchStatus, SolveReport, SolverOptions};
pub use suggest::{SuggestOptions, Suggestion, SuggestionReason};
