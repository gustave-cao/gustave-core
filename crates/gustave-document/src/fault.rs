//! Structured errors: a stable code, named parameters and an English message.
//!
//! Conception (français, ADR-0021) : on ne décide **jamais** sur le texte d'une erreur.
//! Toute erreur sur laquelle un programme doit décider (réparation automatique,
//! affichage « à réparer », catégorie d'un problème, statut d'esquisse…) porte un
//! **code stable** (`domaine.cas`, ex. `profile.invalid_region`, `feature.needs_repair`)
//! et des **paramètres structurés** (noms d'objets, valeurs, candidats) dans un
//! [`Fault`]. Le message anglais reste pour les journaux, le CLI et les modèles de
//! langage ; il peut être reformulé ou traduit librement : aucun code ne le lit. Une
//! interface formule son propre texte (en français) à partir du code et des paramètres.
//!
//! Les codes communs au cœur sont dans [`codes`] ; chaque application définit les siens
//! dans son propre module (`poncelet_core::codes`…), avec le même format. Le code
//! [`codes::GENERIC`] signifie « pas de code particulier » : seul le message décrit
//! l'erreur, et rien ne doit décider dessus.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Stable error codes of the core (ADR-0021). Format: `domain.case`, lowercase ASCII,
/// `_` between words; a code is never renamed once published (add a new one instead).
pub mod codes {
    /// No specific code: only the message describes the error (never decide on it).
    pub const GENERIC: &str = "generic";

    /// Objects defined in terms of each other. Params: `names` (sorted list).
    pub const OBJECT_CYCLE: &str = "object.cycle";
    /// Not evaluated: an input is below the rollback bar. Params: `input`.
    pub const OBJECT_BLOCKED_ROLLBACK: &str = "object.blocked_by_rollback";
    /// Not evaluated: an input is in error. Params: `input`.
    pub const OBJECT_BLOCKED_INPUT: &str = "object.blocked_by_input";
    /// Missing property. Params: `key`.
    pub const OBJECT_MISSING_PROPERTY: &str = "object.missing_property";

    /// A parameter value does not have the dimension of its unit. Params: `unit`,
    /// `expected` (dimension), `got` (dimension or value type).
    pub const PARAM_UNIT_MISMATCH: &str = "param.unit_mismatch";

    /// Expression that cannot be read. Params: `source` when known.
    pub const EXPR_SYNTAX: &str = "expr.syntax";
    /// A reserved word (unit, function, constant) used as a name. Params: `name`.
    pub const EXPR_RESERVED_NAME: &str = "expr.reserved_name";
    /// Unknown name in an expression. Params: `name`.
    pub const EXPR_UNKNOWN_NAME: &str = "expr.unknown_name";
    /// Inconsistent units in an expression.
    pub const EXPR_UNITS: &str = "expr.units";
    /// Other evaluation error (division by zero, domain error…).
    pub const EXPR_EVAL: &str = "expr.eval";

    /// No object with this id. Params: `id`.
    pub const DOC_NOT_FOUND: &str = "doc.not_found";
    /// No object with this name. Params: `name`.
    pub const DOC_NAME_NOT_FOUND: &str = "doc.name_not_found";
    /// Name already used. Params: `name`.
    pub const DOC_DUPLICATE_NAME: &str = "doc.duplicate_name";
    /// Invalid object name (syntax or reserved word). Params: `name`.
    pub const DOC_INVALID_NAME: &str = "doc.invalid_name";
    /// A rename could not rewrite a reference. Params: `old`, `new`, `reason`.
    pub const DOC_RENAME_REFUSED: &str = "doc.rename_refused";
    /// The object is still used. Params: `name`, `users`.
    pub const DOC_IN_USE: &str = "doc.in_use";
    /// Dependency cycle. Params: `detail`.
    pub const DOC_CYCLE: &str = "doc.cycle";
    /// Nothing to undo / redo. Params: `action` (`undo` or `redo`).
    pub const DOC_EMPTY_HISTORY: &str = "doc.empty_history";
    /// Misuse of grouped transactions. Params: `detail`.
    pub const DOC_GROUP: &str = "doc.group";
    /// Deletion vetoed. Params: `name`, `reasons`.
    pub const DOC_DELETION_REFUSED: &str = "doc.deletion_refused";
    /// An object would come before an object it depends on. Params: `dependant`,
    /// `dependency`.
    pub const DOC_DEPENDENCY_ORDER: &str = "doc.dependency_order";
    /// Invalid position for the rollback bar or a move. Params: `detail`.
    pub const DOC_REORDER: &str = "doc.reorder";
    /// Unsupported schema version. Params: `found`, `supported`.
    pub const DOC_SCHEMA_VERSION: &str = "doc.schema_version";

    /// Unknown operation. Params: `op`.
    pub const OP_UNKNOWN: &str = "op.unknown";
    /// Invalid parameters (no more specific code). Params: `op`.
    pub const OP_INVALID_PARAMS: &str = "op.invalid_params";
    /// Confirmation required by the policy. Params: `op`, `risk`.
    pub const OP_PERMISSION_DENIED: &str = "op.permission_denied";
    /// Outside the project scope. Params: `op`, `violation`, `detail`.
    pub const OP_OUT_OF_SCOPE: &str = "op.out_of_scope";
    /// Dry run cancelled. Params: `op`.
    pub const OP_CANCELLED: &str = "op.cancelled";

    /// Plugin (ADR-0031): an operation id is already registered (core, application or
    /// another plugin). Params: `op`, `plugin` when known.
    pub const PLUGIN_ID_CONFLICT: &str = "plugin.id_conflict";
    /// Plugin: invalid `plugin.toml` or folder. Params: `plugin` (id or folder), `detail`.
    pub const PLUGIN_INVALID_MANIFEST: &str = "plugin.invalid_manifest";
    /// Plugin: its process could not be started. Params: `plugin`, `detail`.
    pub const PLUGIN_START_FAILED: &str = "plugin.start_failed";
    /// Plugin: its process exited during a call. Params: `plugin`, `status`, `stderr`
    /// (last lines of its error output).
    pub const PLUGIN_CRASHED: &str = "plugin.crashed";
    /// Plugin: no answer within the delay; the process was stopped. Params: `plugin`,
    /// `method`, `timeout_ms`.
    pub const PLUGIN_TIMEOUT: &str = "plugin.timeout";
    /// Plugin: disabled for this session after repeated failures. Params: `plugin`,
    /// `failures`.
    pub const PLUGIN_UNAVAILABLE: &str = "plugin.unavailable";
    /// Plugin: message outside the `gustave-rpc` protocol. Params: `plugin`, `detail`.
    pub const PLUGIN_PROTOCOL: &str = "plugin.protocol";
    /// Plugin: an operation returned an unusable result (not `{steps, result}`, step
    /// outside the declared risk…). Params: `plugin`, `op`, `detail`.
    pub const PLUGIN_INVALID_RESULT: &str = "plugin.invalid_result";
    /// Plugin: the operation reported an error without a code of its own namespace.
    /// Params: `plugin`, `op`, `plugin_code` when given.
    pub const PLUGIN_FAILED: &str = "plugin.failed";

    /// Sketch error: unknown entity. Params: `entity`.
    pub const SKETCH_UNKNOWN_ENTITY: &str = "sketch.unknown_entity";
    /// Sketch error: entity of the wrong kind. Params: `entity`, `expected`.
    pub const SKETCH_WRONG_ENTITY_KIND: &str = "sketch.wrong_entity_kind";
    /// Sketch error: unknown constraint. Params: `constraint`.
    pub const SKETCH_UNKNOWN_CONSTRAINT: &str = "sketch.unknown_constraint";
    /// Sketch error: unknown parameter. Params: `param`.
    pub const SKETCH_UNKNOWN_PARAM: &str = "sketch.unknown_param";
    /// Sketch error: entity used by another one. Params: `entity`, `used_by`.
    pub const SKETCH_ENTITY_IN_USE: &str = "sketch.entity_in_use";
    /// Sketch error: the constraint is not a dimension. Params: `constraint`.
    pub const SKETCH_NOT_A_DIMENSION: &str = "sketch.not_a_dimension";
    /// Sketch error: dimension value out of range. Params: `value`.
    pub const SKETCH_INVALID_VALUE: &str = "sketch.invalid_value";
    /// Sketch error: the constraint would make the geometry degenerate (shrink a line to
    /// a point, a line perpendicular to itself…).
    pub const SKETCH_DEGENERATE: &str = "sketch.degenerate";
    /// Sketch error: NaN or infinite value.
    pub const SKETCH_NON_FINITE: &str = "sketch.non_finite";
    /// The sketch (or the change asked) has conflicting or redundant constraints.
    /// Params: `sketch` when known, `redundant`, `conflicting` (constraint ids) when
    /// known.
    pub const SKETCH_OVER_CONSTRAINED: &str = "sketch.over_constrained";
    /// The solver did not converge (no solution near the current geometry). Params:
    /// `max_residual`.
    pub const SKETCH_NOT_SOLVED: &str = "sketch.not_solved";
    /// The change would break the sketch (it would no longer solve).
    pub const SKETCH_WOULD_BREAK: &str = "sketch.would_break";
    /// A dimension value has the wrong unit. Params: `key` (`dim_<n>`), `expected`,
    /// `got` (dimensions).
    pub const SKETCH_DIMENSION_UNITS: &str = "sketch.dimension_units";
    /// An angle between two lines outside ]0, 180[ degrees. Params: `key`,
    /// `value_deg`.
    pub const SKETCH_ANGLE_RANGE: &str = "sketch.angle_range";
    /// Reference geometry (sketch origin, axes, projected edges) cannot be deleted,
    /// trimmed or dragged. Params: `entity` (the first one refused).
    pub const SKETCH_REFERENCE_GEOMETRY: &str = "sketch.reference_geometry";
    /// « Extend » finds no curve in the prolongation of the line (review doc 19,
    /// R-1127). Params: `entity`.
    pub const SKETCH_NOTHING_TO_EXTEND: &str = "sketch.nothing_to_extend";
    /// Dimensions of a sketch defined in terms of each other through their names (review
    /// doc 19, lot I1, ADR-0024). Params: `names` (the dimension names in the cycle).
    pub const SKETCH_DIMENSION_CYCLE: &str = "sketch.dimension_cycle";
    /// A dimension refers to a reference (driven) dimension of its sketch: a measured
    /// value cannot drive (ADR-0024). Params: `key`, `name`.
    pub const SKETCH_DIMENSION_DRIVEN_SOURCE: &str = "sketch.dimension_driven_source";
    /// A dimension name already used in the sketch or by a document object, or not a
    /// valid name (ADR-0024). Params: `name`, `reason` (`taken`, `object`, `invalid`).
    pub const SKETCH_DIMENSION_NAME_TAKEN: &str = "sketch.dimension_name_taken";
}

/// A structured error: stable [`code`](Fault::code), named [`params`](Fault::params)
/// and an English [`message`](Fault::message) (ADR-0021).
///
/// Decide on `code` (and `params`), never on `message`. Serialized as
/// `{"code": …, "params": {…}, "message": …}`; a plain string (older files, older
/// peers) reads back as a [`codes::GENERIC`] fault with that message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(from = "FaultRepr")]
pub struct Fault {
    /// Stable code (`domain.case`), e.g. `profile.invalid_region`.
    pub code: String,
    /// Named parameters for an interface to word its own text (object names, values,
    /// candidates), sorted by key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, serde_json::Value>,
    /// English message for logs, the command line and language models.
    pub message: String,
}

/// Serialized forms accepted when reading a [`Fault`].
#[derive(Deserialize)]
#[serde(untagged)]
enum FaultRepr {
    Full {
        code: String,
        #[serde(default)]
        params: BTreeMap<String, serde_json::Value>,
        message: String,
    },
    Text(String),
}

impl From<FaultRepr> for Fault {
    fn from(r: FaultRepr) -> Self {
        match r {
            FaultRepr::Full {
                code,
                params,
                message,
            } => Fault {
                code,
                params,
                message,
            },
            FaultRepr::Text(message) => Fault::generic(message),
        }
    }
}

impl Fault {
    /// A fault with a code and a message (no parameters yet, see [`Fault::with`]).
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            params: BTreeMap::new(),
            message: message.into(),
        }
    }

    /// A fault without a specific code ([`codes::GENERIC`]).
    pub fn generic(message: impl Into<String>) -> Self {
        Self::new(codes::GENERIC, message)
    }

    /// Adds (or replaces) a parameter.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.params.insert(key.to_string(), value.into());
        self
    }

    /// `true` when the fault has this code.
    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }

    /// Text parameter `key`, if present.
    pub fn param_str(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(serde_json::Value::as_str)
    }

    /// Same fault with the message prefixed (`"{prefix}{message}"`); code and parameters
    /// are kept.
    #[must_use]
    pub fn prefixed(mut self, prefix: &str) -> Self {
        self.message = format!("{prefix}{}", self.message);
        self
    }

    /// Same fault with the message rewritten by `f`; code and parameters are kept.
    #[must_use]
    pub fn map_message(mut self, f: impl FnOnce(String) -> String) -> Self {
        self.message = f(self.message);
        self
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Fault {}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Fault::generic(message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        Fault::generic(message)
    }
}

impl From<crate::DocError> for Fault {
    fn from(e: crate::DocError) -> Self {
        e.fault()
    }
}

/// Structured view of an expression error ([`gustave_expr::ExprError`]).
pub fn expr_fault(e: &gustave_expr::ExprError) -> Fault {
    use gustave_expr::{EvalError, ExprError, ParseErrorKind};
    let message = e.to_string();
    match e {
        ExprError::Parse(p) => match &p.kind {
            ParseErrorKind::ReservedWord(w) => {
                Fault::new(codes::EXPR_RESERVED_NAME, message).with("name", w.as_str())
            }
            _ => Fault::new(codes::EXPR_SYNTAX, message),
        },
        ExprError::Eval(ev) => match ev {
            EvalError::UnresolvedReference { path, .. } => {
                Fault::new(codes::EXPR_UNKNOWN_NAME, message).with("name", path.as_str())
            }
            EvalError::IncompatibleDimensions { .. }
            | EvalError::InvalidDimension { .. }
            | EvalError::UnexpectedDimension { .. }
            | EvalError::NonIntegerExponent { .. }
            | EvalError::DimensionOverflow { .. } => Fault::new(codes::EXPR_UNITS, message),
            _ => Fault::new(codes::EXPR_EVAL, message),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_code_params_and_message() {
        let f = Fault::new("profile.open", "open loop").with("profile", "S");
        let j = serde_json::to_value(&f).expect("json");
        assert_eq!(
            j,
            serde_json::json!({"code": "profile.open", "params": {"profile": "S"}, "message": "open loop"})
        );
        let back: Fault = serde_json::from_value(j).expect("back");
        assert_eq!(back, f);
    }

    #[test]
    fn reads_a_plain_string_as_a_generic_fault() {
        let f: Fault = serde_json::from_str("\"boom\"").expect("legacy");
        assert!(f.is(codes::GENERIC));
        assert_eq!(f.message, "boom");
        assert!(f.params.is_empty());
    }

    #[test]
    fn object_states_of_older_peers_still_read() {
        let old: crate::ObjectState =
            serde_json::from_str(r#"{"state": "error", "message": "boom"}"#).expect("old");
        assert_eq!(old, crate::ObjectState::Error(Fault::generic("boom")));
        let new = crate::ObjectState::Blocked(
            Fault::new(codes::OBJECT_BLOCKED_INPUT, "input `a` is in error").with("input", "a"),
        );
        let text = serde_json::to_string(&new).expect("json");
        let back: crate::ObjectState = serde_json::from_str(&text).expect("back");
        assert_eq!(back, new);
    }

    #[test]
    fn rewording_the_message_keeps_the_code() {
        let f = Fault::new(codes::OBJECT_CYCLE, "dependency cycle between a, b")
            .with("names", vec!["a", "b"])
            .map_message(|_| "définition circulaire".into());
        assert!(f.is(codes::OBJECT_CYCLE));
        assert_eq!(f.params["names"], serde_json::json!(["a", "b"]));
    }
}
