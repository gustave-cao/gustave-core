//! Stable identifiers for parameters, entities and constraints.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Index of a scalar parameter (a point coordinate or a radius) in the sketch parameter vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ParamId(pub u32);

/// Stable identifier of a sketch entity (point, line, circle or arc).
///
/// Identifiers are never reused within a sketch, even after removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EntityId(pub u32);

/// Stable identifier of a constraint. Never reused within a sketch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConstraintId(pub u32);

macro_rules! typed_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        pub struct $name(pub EntityId);

        impl $name {
            /// The untyped entity identifier.
            pub const fn entity(self) -> EntityId {
                self.0
            }
        }

        impl From<$name> for EntityId {
            fn from(id: $name) -> EntityId {
                id.0
            }
        }
    };
}

typed_id!(PointId, "Identifier of a point entity.");
typed_id!(LineId, "Identifier of a line segment entity.");
typed_id!(CircleId, "Identifier of a full circle entity.");
typed_id!(ArcId, "Identifier of a circular arc entity.");

/// Identifier of a circular entity: either a full circle or an arc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CircularId {
    /// A full circle.
    Circle(CircleId),
    /// A circular arc.
    Arc(ArcId),
}

impl CircularId {
    /// The untyped entity identifier.
    pub const fn entity(self) -> EntityId {
        match self {
            CircularId::Circle(c) => c.0,
            CircularId::Arc(a) => a.0,
        }
    }
}

impl From<CircleId> for CircularId {
    fn from(c: CircleId) -> Self {
        CircularId::Circle(c)
    }
}

impl From<ArcId> for CircularId {
    fn from(a: ArcId) -> Self {
        CircularId::Arc(a)
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "E{}", self.0)
    }
}

impl fmt::Display for ConstraintId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "C{}", self.0)
    }
}

impl fmt::Display for ParamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "P{}", self.0)
    }
}
