use crate::{Object, ObjectId, Value};
use serde::{Deserialize, Serialize};

/// An elementary, reversible change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    /// An object was inserted at position `index` of the object order.
    InsertObject {
        /// The object.
        object: Object,
        /// Position in the object order.
        index: usize,
    },
    /// An object was removed from position `index`.
    RemoveObject {
        /// The removed object.
        object: Object,
        /// Its position in the object order.
        index: usize,
    },
    /// A property was set (`old: None` = created, `new: None` = removed).
    SetProperty {
        /// Target object.
        id: ObjectId,
        /// Property key.
        key: String,
        /// Previous value.
        old: Option<Value>,
        /// New value.
        new: Option<Value>,
    },
    /// An object was renamed.
    Rename {
        /// Target object.
        id: ObjectId,
        /// Previous name.
        old: String,
        /// New name.
        new: String,
    },
    /// Explicit inputs changed.
    SetInputs {
        /// Target object.
        id: ObjectId,
        /// Previous inputs.
        old: Vec<ObjectId>,
        /// New inputs.
        new: Vec<ObjectId>,
    },
    /// Suppression flag changed.
    SetSuppressed {
        /// Target object.
        id: ObjectId,
        /// New flag.
        value: bool,
    },
}

impl Change {
    /// The inverse change.
    pub fn inverse(&self) -> Change {
        match self.clone() {
            Change::InsertObject { object, index } => Change::RemoveObject { object, index },
            Change::RemoveObject { object, index } => Change::InsertObject { object, index },
            Change::SetProperty { id, key, old, new } => Change::SetProperty {
                id,
                key,
                old: new,
                new: old,
            },
            Change::Rename { id, old, new } => Change::Rename {
                id,
                old: new,
                new: old,
            },
            Change::SetInputs { id, old, new } => Change::SetInputs {
                id,
                old: new,
                new: old,
            },
            Change::SetSuppressed { id, value } => Change::SetSuppressed { id, value: !value },
        }
    }

    /// Object touched by this change.
    pub fn touched(&self) -> ObjectId {
        match self {
            Change::InsertObject { object, .. } | Change::RemoveObject { object, .. } => object.id,
            Change::SetProperty { id, .. }
            | Change::Rename { id, .. }
            | Change::SetInputs { id, .. }
            | Change::SetSuppressed { id, .. } => *id,
        }
    }
}

/// A committed transaction: a labelled list of changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransactionRecord {
    /// Human-readable label (shown in the undo history).
    pub label: String,
    /// Origin of the transaction (e.g. `gui`, `cli`, `mcp`, `ai:<provider>`).
    pub origin: String,
    /// Changes in application order.
    pub changes: Vec<Change>,
}

/// Builder handed to [`crate::Document::transact`]: every edit is applied immediately and
/// recorded; if the closure returns an error, all changes are rolled back.
pub struct Transaction<'a> {
    pub(crate) doc: &'a mut crate::Document,
    pub(crate) changes: Vec<Change>,
}
