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
///
/// Errors carry a [`Fault`](crate::Fault): decide on its code, never on its message
/// (ADR-0021). Serialized as `{"state": "error", "message": {"code": …, "message": …}}`;
/// the older form `{"state": "error", "message": "text"}` still reads back (as a
/// [`codes::GENERIC`](crate::codes::GENERIC) fault).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "state", content = "message", rename_all = "snake_case")]
pub enum ObjectState {
    /// Needs recompute.
    #[default]
    Dirty,
    /// Evaluated successfully.
    Ok,
    /// Evaluation failed (explicit, never silent).
    Error(crate::Fault),
    /// Skipped because an input is in error or below the rollback bar
    /// ([`codes::OBJECT_BLOCKED_INPUT`](crate::codes::OBJECT_BLOCKED_INPUT),
    /// [`codes::OBJECT_BLOCKED_ROLLBACK`](crate::codes::OBJECT_BLOCKED_ROLLBACK)).
    Blocked(crate::Fault),
}

impl ObjectState {
    /// The fault of an object in error or blocked.
    pub fn fault(&self) -> Option<&crate::Fault> {
        match self {
            ObjectState::Error(f) | ObjectState::Blocked(f) => Some(f),
            ObjectState::Dirty | ObjectState::Ok => None,
        }
    }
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

    /// Returns `true` if `name` is a valid object name: identifier-like and not
    /// reserved ([`Object::is_reserved_name`]).
    pub fn is_valid_name(name: &str) -> bool {
        let mut chars = name.chars();
        matches!(chars.next(), Some(c) if c.is_alphabetic())
            && chars.all(|c| c.is_alphanumeric() || c == '_')
            && name.len() <= 128
            && !Self::is_reserved_name(name)
    }

    /// Returns `true` if `name` is reserved by the expression language: a keyword or
    /// constant (`pi`, `and`, `true`…), a function (`sin`, `sqrt`, `min`…) or a length or
    /// angle unit (`mm`, `in`, `deg`, `rad`…).
    pub fn is_reserved_name(name: &str) -> bool {
        // Conception : un nom d'objet est utilisable dans les expressions (`h + 1 mm`) ;
        // `pi` y serait masqué par la constante, `sin` par la fonction, et `mm + 1 mm`
        // serait illisible. On ne réserve que les unités de longueur et d'angle (celles
        // qu'on tape dans une cote) : `h`, `L`, `t` ou `N` restent des noms courants de
        // paramètres et l'analyseur ne lit une unité qu'après un nombre.
        const UNIT_WORDS: &[&str] = &[
            "nm", "µm", "um", "mm", "cm", "dm", "m", "km", "in", "ft", "yd", "mil", "thou", "rad",
            "mrad", "deg", "arcmin", "arcsec", "grad", "gon", "rev", "turn",
        ];
        gustave_expr::is_reserved(name)
            || gustave_expr::Function::from_name(name).is_some()
            || UNIT_WORDS.contains(&name)
    }
}
