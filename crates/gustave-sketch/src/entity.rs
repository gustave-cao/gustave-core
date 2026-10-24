//! Sketch entities.

use crate::ids::{EntityId, ParamId, PointId};
use serde::{Deserialize, Serialize};

/// Geometric definition of an entity, in terms of parameters and other entities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EntityKind {
    /// A point with two coordinate parameters.
    Point {
        /// X coordinate parameter.
        x: ParamId,
        /// Y coordinate parameter.
        y: ParamId,
    },
    /// A line segment between two points.
    Line {
        /// Start point.
        start: PointId,
        /// End point.
        end: PointId,
    },
    /// A full circle.
    Circle {
        /// Center point.
        center: PointId,
        /// Radius parameter.
        radius: ParamId,
    },
    /// A circular arc running counter-clockwise from `start` to `end` around `center`.
    ///
    /// The solver implicitly enforces `|center - start| = |center - end|`.
    Arc {
        /// Center point.
        center: PointId,
        /// Start point (the arc runs counter-clockwise from here).
        start: PointId,
        /// End point.
        end: PointId,
    },
}

/// Key of the external point at the sketch origin (see [`Entity::external`]).
pub const EXTERNAL_ORIGIN: &str = "origin";
/// Key of the external line along the sketch X axis (an unbounded reference: its two end
/// points only give its direction).
pub const EXTERNAL_X_AXIS: &str = "x_axis";
/// Key of the external line along the sketch Y axis (unbounded, like
/// [`EXTERNAL_X_AXIS`]).
pub const EXTERNAL_Y_AXIS: &str = "y_axis";

/// A sketch entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// Geometric definition.
    pub kind: EntityKind,
    /// Construction geometry is used for constraints only and does not produce profiles.
    pub construction: bool,
    /// Reference geometry coming from outside the sketch (sketch origin and axes, edges of
    /// the part projected on the sketch plane): `Some(key)` names its source. External
    /// entities are construction geometry with **fixed** parameters: other entities can
    /// be constrained or dimensioned to them, they never move with the solver and are
    /// not edited by the user; the application holding the sketch refreshes their
    /// position from the source (see [`crate::Sketch::set_external_geometry`]).
    ///
    /// Keys: [`EXTERNAL_ORIGIN`], [`EXTERNAL_X_AXIS`], [`EXTERNAL_Y_AXIS`], or a key
    /// defined by the application (e.g. a persistent edge name). The end points and
    /// centre of an external curve carry the key of the curve followed by `|start`,
    /// `|end` or `|center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<String>,
}

impl Entity {
    /// Point entities referenced directly by this entity.
    pub fn referenced_points(&self) -> Vec<PointId> {
        match self.kind {
            EntityKind::Point { .. } => Vec::new(),
            EntityKind::Line { start, end } => vec![start, end],
            EntityKind::Circle { center, .. } => vec![center],
            EntityKind::Arc { center, start, end } => vec![center, start, end],
        }
    }

    /// Returns `true` if this entity references the given entity.
    pub fn references(&self, id: EntityId) -> bool {
        self.referenced_points().iter().any(|p| p.0 == id)
    }

    /// `true` for reference geometry from outside the sketch ([`Entity::external`]).
    pub fn is_external(&self) -> bool {
        self.external.is_some()
    }

    /// `true` for an unbounded external line (sketch axes) or one of its end points:
    /// drawn and picked as an infinite line, its end points are not targets.
    pub fn is_unbounded(&self) -> bool {
        self.external.as_deref().is_some_and(|k| {
            let base = k.split('|').next().unwrap_or(k);
            base == EXTERNAL_X_AXIS || base == EXTERNAL_Y_AXIS
        })
    }

    /// Short human-readable name of the entity kind.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            EntityKind::Point { .. } => "point",
            EntityKind::Line { .. } => "line",
            EntityKind::Circle { .. } => "circle",
            EntityKind::Arc { .. } => "arc",
        }
    }
}
