use crate::Value;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// Stable, globally unique object identifier (UUID v7: time-ordered).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObjectId(pub Uuid);

impl ObjectId {
    /// Generates a new identifier.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for ObjectId {
    type Err = uuid::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.parse()?))
    }
}

/// Evaluation state of an object.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "state", content = "message", rename_all = "snake_case")]
pub enum ObjectState {
    /// Needs recompute.
    #[default]
    Dirty,
    /// Evaluated successfully.
    Ok,
    /// Evaluation failed (explicit, never silent).
    Error(String),
    /// Skipped because an input is in error.
    Blocked(String),
}

/// A node of the document graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Object {
    /// Stable identifier.
    pub id: ObjectId,
    /// Kind, e.g. `core.parameter`.
    pub kind: String,
    /// User-visible unique name (used in expressions).
    pub name: String,
    /// Typed properties, in insertion order.
    #[serde(default)]
    pub props: IndexMap<String, Value>,
    /// Explicit inputs (in addition to references found in properties).
    #[serde(default)]
    pub inputs: Vec<ObjectId>,
    /// Suppressed objects are not evaluated.
    #[serde(default)]
    pub suppressed: bool,
}

impl Object {
    /// Creates an object with a fresh id.
    pub fn new(kind: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: ObjectId::new(),
            kind: kind.into(),
            name: name.into(),
            props: IndexMap::new(),
            inputs: Vec::new(),
            suppressed: false,
        }
    }

    /// Builder: sets a property.
    pub fn with(mut self, key: impl Into<String>, value: Value) -> Self {
        self.props.insert(key.into(), value);
        self
    }

    /// Returns `true` if `name` is a valid object name (identifier-like).
    pub fn is_valid_name(name: &str) -> bool {
        let mut chars = name.chars();
        matches!(chars.next(), Some(c) if c.is_alphabetic())
            && chars.all(|c| c.is_alphanumeric() || c == '_')
            && name.len() <= 128
    }
}
