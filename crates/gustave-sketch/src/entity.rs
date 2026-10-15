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

/// A sketch entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// Geometric definition.
    pub kind: EntityKind,
    /// Construction geometry is used for constraints only and does not produce profiles.
    pub construction: bool,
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
