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
    /// The rollback bar moved (`None` = end of the document).
    SetRollback {
        /// First rolled-back object before the change.
        old: Option<ObjectId>,
        /// First rolled-back object after the change.
        new: Option<ObjectId>,
    },
    /// An object moved in the object order (positions before and after the move, as in
    /// `IndexMap::move_index`).
    MoveObject {
        /// The object.
        id: ObjectId,
        /// Position before the move.
        from: usize,
        /// Position after the move.
        to: usize,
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
            Change::SetRollback { old, new } => Change::SetRollback { old: new, new: old },
            Change::MoveObject { id, from, to } => Change::MoveObject {
                id,
                from: to,
                to: from,
            },
        }
    }

    /// Object touched by this change (`None` for a move of the rollback bar, which
    /// concerns every object it crosses).
    pub fn touched(&self) -> Option<ObjectId> {
        match self {
            Change::InsertObject { object, .. } | Change::RemoveObject { object, .. } => {
                Some(object.id)
            }
            Change::SetProperty { id, .. }
            | Change::Rename { id, .. }
            | Change::SetInputs { id, .. }
            | Change::SetSuppressed { id, .. }
            | Change::MoveObject { id, .. } => Some(*id),
            Change::SetRollback { .. } => None,
        }
    }
}

/// A committed transaction: a labelled list of changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransactionRecord {
    /// Human-readable label (English; logs, command line, language models).
    pub label: String,
    /// Origin of the transaction (e.g. `gui`, `cli`, `mcp`, `ai:<provider>`).
    pub origin: String,
    /// Changes in application order.
    pub changes: Vec<Change>,
    /// The operation call that made this undo step, when it went through the operation
    /// registry: an interface words its own label from it (review doc 19, R-403).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<OpCall>,
}

/// Structured description of an undo step: the operation, its parameters and the names
/// of the objects it created. Interfaces build a localised label from it
/// (`operation title (object)`), the English [`TransactionRecord::label`] staying for
/// logs and the command line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OpCall {
    /// Operation id (`sketch.draw`, `core.property.set`…).
    pub op: String,
    /// Call parameters (as given to the operation).
    #[serde(default)]
    pub params: serde_json::Value,
    /// Names of the document objects the call created.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created: Vec<String>,
}

/// Builder handed to [`crate::Document::transact`]: every edit is applied immediately and
/// recorded; if the closure returns an error, all changes are rolled back.
pub struct Transaction<'a> {
    pub(crate) doc: &'a mut crate::Document,
    pub(crate) changes: Vec<Change>,
}
