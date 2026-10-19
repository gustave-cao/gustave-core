use crate::ObjectId;
use thiserror::Error;

/// Errors raised by document operations.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum DocError {
    /// No object with this id.
    #[error("object {0} not found")]
    NotFound(ObjectId),
    /// No object with this name.
    #[error("no object named `{0}`")]
    NameNotFound(String),
    /// Name already used by another object.
    #[error("name `{0}` is already used")]
    DuplicateName(String),
    /// Invalid object name.
    #[error("invalid name `{0}`: use letters, digits and `_`, starting with a letter")]
    InvalidName(String),
    /// The object is still referenced by others.
    #[error("object `{name}` is used by: {users}")]
    InUse {
        /// Name of the object.
        name: String,
        /// Comma-separated names of dependants.
        users: String,
    },
    /// Dependency cycle between objects.
    #[error("dependency cycle: {0}")]
    Cycle(String),
    /// Nothing to undo / redo.
    #[error("nothing to {0}")]
    EmptyHistory(&'static str),
    /// Misuse of grouped transactions (undo inside a group, groups closed out of order).
    #[error("grouped transaction: {0}")]
    Group(String),
    /// A deletion was vetoed by a feature or an application hook.
    #[error("cannot delete `{name}`: {}", reasons.join("; "))]
    DeletionRefused {
        /// Name of the object.
        name: String,
        /// Why (one entry per veto).
        reasons: Vec<String>,
    },
    /// An object would come before an object it depends on: refused when inserting above
    /// the rollback bar, moving an object, or referencing a rolled-back object.
    #[error(
        "`{dependant}` depends on `{dependency}`, which would come after it: an object may \
         only use objects above it in the tree (and above the rollback bar)"
    )]
    DependencyOrder {
        /// Object that uses the other one.
        dependant: String,
        /// Object it uses.
        dependency: String,
    },
    /// Invalid position for the rollback bar or a move.
    #[error("invalid position: {0}")]
    Reorder(String),
    /// Unsupported schema version.
    #[error("unsupported document schema version {found} (this build supports up to {supported})")]
    SchemaVersion {
        /// Version found in the file.
        found: u32,
        /// Highest supported version.
        supported: u32,
    },
}
