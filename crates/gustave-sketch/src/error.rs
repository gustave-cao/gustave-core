//! Error type.

use crate::ids::{ConstraintId, EntityId, ParamId};
use thiserror::Error;

/// Errors returned by sketch editing operations.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum SketchError {
    /// The entity does not exist (never created or removed).
    #[error("unknown entity {0}")]
    UnknownEntity(EntityId),
    /// The entity exists but is not of the expected kind.
    #[error("entity {entity} is not a {expected}")]
    WrongEntityKind {
        /// The offending entity.
        entity: EntityId,
        /// Expected kind name.
        expected: &'static str,
    },
    /// The constraint does not exist.
    #[error("unknown constraint {0}")]
    UnknownConstraint(ConstraintId),
    /// The parameter does not exist.
    #[error("unknown parameter {0}")]
    UnknownParam(ParamId),
    /// The entity cannot be removed because another entity is built on it.
    #[error("entity {entity} is used by entity {used_by}")]
    EntityInUse {
        /// Entity whose removal was requested.
        entity: EntityId,
        /// An entity that references it.
        used_by: EntityId,
    },
    /// The constraint has no dimensional value.
    #[error("constraint {0} is not a dimension")]
    NotADimension(ConstraintId),
    /// A dimensional value is out of range (negative distance, non-positive radius...).
    #[error("invalid dimension value {0}")]
    InvalidValue(f64),
    /// The constraint would shrink a line to a point.
    #[error("{0}")]
    Degenerate(&'static str),
    /// A coordinate or value is NaN or infinite.
    #[error("non-finite value")]
    NonFinite,
}
