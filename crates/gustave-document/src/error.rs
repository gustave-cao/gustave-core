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
    #[error(
        "invalid name `{0}`: use letters, digits and `_`, starting with a letter, and avoid \
         the words of the expression language (units such as `mm` or `deg`, `pi`, functions \
         such as `sin`)"
    )]
    InvalidName(String),
    /// A rename could not rewrite a reference to the old name.
    #[error("cannot rename `{old}` to `{new}`: {reason}")]
    RenameRefused {
        /// Old name.
        old: String,
        /// New name.
        new: String,
        /// Why.
        reason: String,
    },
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

impl DocError {
    /// Stable code of the error ([`crate::codes`], ADR-0021).
    pub fn code(&self) -> &'static str {
        use crate::codes as c;
        match self {
            DocError::NotFound(_) => c::DOC_NOT_FOUND,
            DocError::NameNotFound(_) => c::DOC_NAME_NOT_FOUND,
            DocError::DuplicateName(_) => c::DOC_DUPLICATE_NAME,
            DocError::InvalidName(_) => c::DOC_INVALID_NAME,
            DocError::RenameRefused { .. } => c::DOC_RENAME_REFUSED,
            DocError::InUse { .. } => c::DOC_IN_USE,
            DocError::Cycle(_) => c::DOC_CYCLE,
            DocError::EmptyHistory(_) => c::DOC_EMPTY_HISTORY,
            DocError::Group(_) => c::DOC_GROUP,
            DocError::DeletionRefused { .. } => c::DOC_DELETION_REFUSED,
            DocError::DependencyOrder { .. } => c::DOC_DEPENDENCY_ORDER,
            DocError::Reorder(_) => c::DOC_REORDER,
            DocError::SchemaVersion { .. } => c::DOC_SCHEMA_VERSION,
        }
    }

    /// The error as a [`crate::Fault`]: code, parameters and English message.
    pub fn fault(&self) -> crate::Fault {
        let f = crate::Fault::new(self.code(), self.to_string());
        match self {
            DocError::NotFound(id) => f.with("id", id.to_string()),
            DocError::NameNotFound(n) | DocError::DuplicateName(n) | DocError::InvalidName(n) => {
                f.with("name", n.as_str())
            }
            DocError::RenameRefused { old, new, reason } => f
                .with("old", old.as_str())
                .with("new", new.as_str())
                .with("reason", reason.as_str()),
            DocError::InUse { name, users } => {
                f.with("name", name.as_str()).with("users", users.as_str())
            }
            DocError::Cycle(d) | DocError::Group(d) | DocError::Reorder(d) => {
                f.with("detail", d.as_str())
            }
            DocError::EmptyHistory(a) => f.with("action", *a),
            DocError::DeletionRefused { name, reasons } => f
                .with("name", name.as_str())
                .with("reasons", reasons.clone()),
            DocError::DependencyOrder {
                dependant,
                dependency,
            } => f
                .with("dependant", dependant.as_str())
                .with("dependency", dependency.as_str()),
            DocError::SchemaVersion { found, supported } => {
                f.with("found", *found).with("supported", *supported)
            }
        }
    }
}
