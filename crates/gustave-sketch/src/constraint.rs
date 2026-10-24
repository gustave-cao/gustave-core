//! Geometric and dimensional constraints.

use crate::ids::{ArcId, CircularId, EntityId, LineId, PointId};
use gustave_math::Point2;
use serde::{Deserialize, Serialize};

/// A geometric or dimensional constraint between sketch entities.
///
/// Dimensional values are in document base units: millimetres for lengths, radians for
/// angles. Unit conversion is the responsibility of the document layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Constraint {
    /// Two points share the same position.
    Coincident {
        /// First point.
        a: PointId,
        /// Second point.
        b: PointId,
    },
    /// A point lies on the (infinite) supporting line of a segment.
    PointOnLine {
        /// The point.
        point: PointId,
        /// The line.
        line: LineId,
    },
    /// A point lies on a circle or on the supporting circle of an arc.
    PointOnCircle {
        /// The point.
        point: PointId,
        /// The circle or arc.
        circle: CircularId,
    },
    /// A line is parallel to the X axis.
    Horizontal {
        /// The line.
        line: LineId,
    },
    /// A line is parallel to the Y axis.
    Vertical {
        /// The line.
        line: LineId,
    },
    /// Two lines are parallel.
    Parallel {
        /// First line.
        a: LineId,
        /// Second line.
        b: LineId,
    },
    /// Two lines are perpendicular.
    Perpendicular {
        /// First line.
        a: LineId,
        /// Second line.
        b: LineId,
    },
    /// A line is tangent to a circle or arc (the infinite line touches the supporting circle).
    ///
    /// When the circle is an arc sharing an end point with the line (same point or a
    /// [`Constraint::Coincident`]), the tangency is expressed at that point (radius
    /// perpendicular to the line), which is the usual "smooth joint" case.
    TangentLineCircle {
        /// The line.
        line: LineId,
        /// The circle or arc.
        circle: CircularId,
    },
    /// Two circles/arcs are tangent.
    ///
    /// When both are arcs sharing an end point, the tangency is expressed at that point
    /// (centers collinear with it) and `internal` is ignored.
    TangentCircles {
        /// First circle or arc.
        a: CircularId,
        /// Second circle or arc.
        b: CircularId,
        /// `true` for internal tangency (one inside the other), `false` for external.
        internal: bool,
    },
    /// Two lines have the same length.
    EqualLength {
        /// First line.
        a: LineId,
        /// Second line.
        b: LineId,
    },
    /// Two circles/arcs have the same radius.
    EqualRadius {
        /// First circle or arc.
        a: CircularId,
        /// Second circle or arc.
        b: CircularId,
    },
    /// Two points are mirror images of each other about a line.
    Symmetric {
        /// First point.
        a: PointId,
        /// Second point.
        b: PointId,
        /// Symmetry axis.
        axis: LineId,
    },
    /// A point is the midpoint of a line segment.
    Midpoint {
        /// The point.
        point: PointId,
        /// The line.
        line: LineId,
    },
    /// Euclidean distance between two points.
    Distance {
        /// First point.
        a: PointId,
        /// Second point.
        b: PointId,
        /// Distance in millimetres (must be `>= 0`).
        value: f64,
    },
    /// Unsigned distance between a point and the supporting line of a segment.
    PointLineDistance {
        /// The point.
        point: PointId,
        /// The line.
        line: LineId,
        /// Distance in millimetres (must be `>= 0`).
        value: f64,
    },
    /// Signed horizontal distance `b.x - a.x`.
    HorizontalDistance {
        /// First point.
        a: PointId,
        /// Second point.
        b: PointId,
        /// Signed distance in millimetres.
        value: f64,
    },
    /// Signed vertical distance `b.y - a.y`.
    VerticalDistance {
        /// First point.
        a: PointId,
        /// Second point.
        b: PointId,
        /// Signed distance in millimetres.
        value: f64,
    },
    /// Angle between the directions of two lines (from `a` to `b`, counter-clockwise), modulo π.
    Angle {
        /// First line.
        a: LineId,
        /// Second line.
        b: LineId,
        /// Angle in radians.
        value: f64,
    },
    /// Radius of a circle or arc.
    Radius {
        /// The circle or arc.
        circle: CircularId,
        /// Radius in millimetres (must be `> 0`).
        value: f64,
    },
    /// Diameter of a circle or arc.
    Diameter {
        /// The circle or arc.
        circle: CircularId,
        /// Diameter in millimetres (must be `> 0`).
        value: f64,
    },
    /// Inclination of a line: angle from the X axis to the line direction
    /// (counter-clockwise), modulo π.
    Inclination {
        /// The line.
        line: LineId,
        /// Angle in radians.
        value: f64,
    },
    /// Sweep of an arc: counter-clockwise angle from the start radius to the end radius.
    ArcAngle {
        /// The arc.
        arc: ArcId,
        /// Angle in radians (`0 < value < 2π`).
        value: f64,
    },
    /// Distance from the edge of a circle or arc to a point, a line or the edge of
    /// another circle or arc: the centre distance (centre–line distance for a line) minus
    /// each radius (`max: false`, nearest edges) or plus each radius (`max: true`,
    /// farthest edges).
    EdgeDistance {
        /// The circle or arc.
        circle: CircularId,
        /// What the distance is measured to.
        to: EdgeTarget,
        /// Farthest edges instead of the nearest ones.
        max: bool,
        /// Distance in millimetres.
        value: f64,
    },
    /// A point is locked at a given position.
    Fixed {
        /// The point.
        point: PointId,
        /// Locked position.
        at: Point2,
    },
    /// Developed length of an arc: radius × sweep (revue doc 19, vague de contrôle,
    /// R-1121).
    ArcLength {
        /// The arc.
        arc: ArcId,
        /// Length in millimetres (must be `> 0`).
        value: f64,
    },
}

/// Second item of a [`Constraint::EdgeDistance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeTarget {
    /// A point.
    Point(PointId),
    /// The (infinite) supporting line of a segment.
    Line(LineId),
    /// The edge of a circle or arc.
    Circle(CircularId),
}

impl EdgeTarget {
    /// Entity referenced.
    pub fn entity(&self) -> EntityId {
        match *self {
            EdgeTarget::Point(p) => p.0,
            EdgeTarget::Line(l) => l.0,
            EdgeTarget::Circle(c) => c.entity(),
        }
    }
}

impl Constraint {
    /// Short human-readable name of the constraint kind.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Constraint::Coincident { .. } => "coincident",
            Constraint::PointOnLine { .. } => "point-on-line",
            Constraint::PointOnCircle { .. } => "point-on-circle",
            Constraint::Horizontal { .. } => "horizontal",
            Constraint::Vertical { .. } => "vertical",
            Constraint::Parallel { .. } => "parallel",
            Constraint::Perpendicular { .. } => "perpendicular",
            Constraint::TangentLineCircle { .. } => "tangent-line-circle",
            Constraint::TangentCircles { .. } => "tangent-circles",
            Constraint::EqualLength { .. } => "equal-length",
            Constraint::EqualRadius { .. } => "equal-radius",
            Constraint::Symmetric { .. } => "symmetric",
            Constraint::Midpoint { .. } => "midpoint",
            Constraint::Distance { .. } => "distance",
            Constraint::PointLineDistance { .. } => "point-line-distance",
            Constraint::HorizontalDistance { .. } => "horizontal-distance",
            Constraint::VerticalDistance { .. } => "vertical-distance",
            Constraint::Angle { .. } => "angle",
            Constraint::Radius { .. } => "radius",
            Constraint::Diameter { .. } => "diameter",
            Constraint::Inclination { .. } => "inclination",
            Constraint::ArcAngle { .. } => "arc-angle",
            Constraint::EdgeDistance { .. } => "edge-distance",
            Constraint::Fixed { .. } => "fixed",
            Constraint::ArcLength { .. } => "arc-length",
        }
    }

    /// Dimensional value of the constraint, if it is a dimension.
    pub fn value(&self) -> Option<f64> {
        match *self {
            Constraint::Distance { value, .. }
            | Constraint::PointLineDistance { value, .. }
            | Constraint::HorizontalDistance { value, .. }
            | Constraint::VerticalDistance { value, .. }
            | Constraint::Angle { value, .. }
            | Constraint::Radius { value, .. }
            | Constraint::Diameter { value, .. }
            | Constraint::Inclination { value, .. }
            | Constraint::ArcAngle { value, .. }
            | Constraint::ArcLength { value, .. }
            | Constraint::EdgeDistance { value, .. } => Some(value),
            _ => None,
        }
    }

    /// Mutable access to the dimensional value, if the constraint is a dimension.
    pub(crate) fn value_mut(&mut self) -> Option<&mut f64> {
        match self {
            Constraint::Distance { value, .. }
            | Constraint::PointLineDistance { value, .. }
            | Constraint::HorizontalDistance { value, .. }
            | Constraint::VerticalDistance { value, .. }
            | Constraint::Angle { value, .. }
            | Constraint::Radius { value, .. }
            | Constraint::Diameter { value, .. }
            | Constraint::Inclination { value, .. }
            | Constraint::ArcAngle { value, .. }
            | Constraint::ArcLength { value, .. }
            | Constraint::EdgeDistance { value, .. } => Some(value),
            _ => None,
        }
    }

    /// Entities directly referenced by this constraint.
    pub fn entities(&self) -> Vec<EntityId> {
        match *self {
            Constraint::Coincident { a, b }
            | Constraint::Distance { a, b, .. }
            | Constraint::HorizontalDistance { a, b, .. }
            | Constraint::VerticalDistance { a, b, .. } => vec![a.0, b.0],
            Constraint::PointOnLine { point, line }
            | Constraint::Midpoint { point, line }
            | Constraint::PointLineDistance { point, line, .. } => vec![point.0, line.0],
            Constraint::PointOnCircle { point, circle } => vec![point.0, circle.entity()],
            Constraint::Horizontal { line } | Constraint::Vertical { line } => vec![line.0],
            Constraint::Parallel { a, b }
            | Constraint::Perpendicular { a, b }
            | Constraint::EqualLength { a, b }
            | Constraint::Angle { a, b, .. } => vec![a.0, b.0],
            Constraint::TangentLineCircle { line, circle } => vec![line.0, circle.entity()],
            Constraint::TangentCircles { a, b, .. } | Constraint::EqualRadius { a, b } => {
                vec![a.entity(), b.entity()]
            }
            Constraint::Symmetric { a, b, axis } => vec![a.0, b.0, axis.0],
            Constraint::Radius { circle, .. } | Constraint::Diameter { circle, .. } => {
                vec![circle.entity()]
            }
            Constraint::Fixed { point, .. } => vec![point.0],
            Constraint::Inclination { line, .. } => vec![line.0],
            Constraint::ArcAngle { arc, .. } | Constraint::ArcLength { arc, .. } => vec![arc.0],
            Constraint::EdgeDistance { circle, to, .. } => vec![circle.entity(), to.entity()],
        }
    }

    /// `true` for angular dimensions (value in radians).
    pub fn is_angular(&self) -> bool {
        matches!(
            self,
            Constraint::Angle { .. } | Constraint::Inclination { .. } | Constraint::ArcAngle { .. }
        )
    }

    /// Number of scalar equations this constraint contributes.
    pub fn equation_count(&self) -> usize {
        match self {
            Constraint::Coincident { .. }
            | Constraint::Symmetric { .. }
            | Constraint::Midpoint { .. }
            | Constraint::Fixed { .. } => 2,
            _ => 1,
        }
    }
}
