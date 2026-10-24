//! Core operations (`core.*`), available in every application.

use crate::batch::{BATCH_OP, BatchParams, BatchResult};
use crate::summary::{DocumentSummary, document_summary, summary_markdown};
use crate::{Created, OpError, Registry, Risk, Session, TypedOp};
use gustave_document::{DocError, Object, ObjectId, ObjectState, Value};
use gustave_units::Quantity;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

fn find(s: &Session, name_or_id: &str) -> Result<ObjectId, OpError> {
    Ok(s.doc.resolve(name_or_id)?.id)
}

/// Converts a JSON value given by a caller into a document value. Strings starting with `=`
/// are expressions; other strings that parse as quantities with a unit become quantities.
fn value_from_json(v: &serde_json::Value) -> Result<Value, OpError> {
    if let serde_json::Value::String(s) = v {
        if let Some(e) = s.strip_prefix('=') {
            return Ok(Value::Expr(e.trim().to_string()));
        }
        if let Ok(q) = s.parse::<Quantity>() {
            if !q.dimension().is_none() {
                return Ok(Value::Quantity(q));
            }
        }
    }
    Value::from_json(v).map_err(OpError::failed)
}

fn origin(s: &Session) -> String {
    s.origin.clone()
}

#[derive(Deserialize, JsonSchema)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
struct SummaryParams {
    /// `json` (default) or `markdown`.
    #[serde(default)]
    format: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum SummaryResult {
    Json(DocumentSummary),
    Markdown { markdown: String },
}

#[derive(Deserialize, JsonSchema)]
struct CreateParams {
    /// Object kind, e.g. `core.parameter`, `design.box`.
    kind: String,
    /// Unique name (identifier). Generated from the kind when omitted.
    #[serde(default)]
    name: Option<String>,
    /// Properties. Strings starting with `=` are expressions (`"= width / 2"`); strings
    /// like `"12 mm"` become quantities; `{"ref": "<name or id>"}` references an object;
    /// `{"text": "..."}` forces plain text.
    #[serde(default)]
    props: BTreeMap<String, serde_json::Value>,
}

#[derive(Serialize, JsonSchema)]
struct CreatedResult {
    /// Id of the new object.
    id: String,
    /// Name of the new object.
    name: String,
    /// The new object (uniform form shared by every operation).
    created: Vec<Created>,
}

#[derive(Serialize, JsonSchema)]
struct DeleteResult {
    /// Names of the deleted objects: the requested one first, then those deleted with it
    /// by a deletion hook.
    deleted: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
struct ParamSetResult {
    /// The parameter, when it was created by this call.
    created: Vec<Created>,
}

#[derive(Deserialize, JsonSchema)]
struct ObjectParam {
    /// Object name or id.
    object: String,
}

#[derive(Deserialize, JsonSchema)]
struct RenameParams {
    /// Object name or id.
    object: String,
    /// New name.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct SetPropParams {
    /// Object name or id.
    object: String,
    /// Property key.
    key: String,
    /// New value (same conventions as `core.object.create` props).
    value: serde_json::Value,
}

#[derive(Deserialize, JsonSchema)]
struct RemovePropParams {
    /// Object name or id.
    object: String,
    /// Property key.
    key: String,
}

#[derive(Deserialize, JsonSchema)]
struct SuppressParams {
    /// Object name or id.
    object: String,
    /// `true` to suppress.
    suppressed: bool,
}

#[derive(Deserialize, JsonSchema)]
struct RollbackSetParams {
    /// Put the bar right above this object (name or id): it and every later object are
    /// rolled back. `"end"` puts the bar at the end (everything evaluated). Give
    /// `position` or `after`.
    #[serde(default)]
    position: Option<String>,
    /// Put the bar right below this object (name or id): every later object is rolled
    /// back (the bar goes to the end after the last object).
    #[serde(default)]
    after: Option<String>,
}

/// State of the rollback bar.
#[derive(Serialize, JsonSchema)]
pub(crate) struct RollbackResult {
    /// `"end"`, or the name of the first object below the bar.
    pub position: String,
    /// Number of objects above the bar (= where new objects are inserted).
    pub index: usize,
    /// Names of the rolled-back objects (below the bar, not evaluated; parameters are
    /// never rolled back), in tree order.
    pub rolled_back: Vec<String>,
}

pub(crate) fn rollback_state(doc: &gustave_document::Document) -> RollbackResult {
    RollbackResult {
        position: doc
            .rollback()
            .and_then(|r| doc.get(r))
            .map_or_else(|| "end".to_string(), |o| o.name.clone()),
        index: doc.rollback_index(),
        rolled_back: doc
            .rolled_back()
            .into_iter()
            .filter_map(|id| doc.get(id).map(|o| o.name.clone()))
            .collect(),
    }
}

#[derive(Deserialize, JsonSchema)]
struct MoveParams {
    /// Object to move (name or id).
    object: String,
    /// Move it right before this object. Give `before` or `after`.
    #[serde(default)]
    before: Option<String>,
    /// Move it right after this object.
    #[serde(default)]
    after: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct MoveResult {
    /// Name of the moved object.
    object: String,
    /// Its new position in the tree (0-based, parameters included).
    index: usize,
    /// `true` if it is now below the rollback bar (not evaluated).
    rolled_back: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ParamSetParams {
    /// Parameter name.
    name: String,
    /// Expression, e.g. `"80 mm"` or `"width / 2 + 3 mm"`.
    value: String,
    /// Expected unit (dimension check), e.g. `"mm"` or `"deg"`.
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct ObjectDetails {
    id: String,
    name: String,
    kind: String,
    state: String,
    message: Option<String>,
    /// Stable code of the error (ADR-0021), with `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    /// Parameters of the error (object names, values…).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    params: BTreeMap<String, serde_json::Value>,
    suppressed: bool,
    /// Below the rollback bar (not evaluated).
    rolled_back: bool,
    props: BTreeMap<String, String>,
    outputs: BTreeMap<String, String>,
    used_by: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ListParams {
    /// Only objects of this kind.
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct ListEntry {
    name: String,
    kind: String,
    id: String,
    /// Below the rollback bar (omitted when false).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    rolled_back: bool,
}

#[derive(Serialize, JsonSchema)]
struct CheckResult {
    /// `true` when no object is in error.
    ok: bool,
    /// Objects in error: `(name, fault)` (code, parameters, English message).
    errors: Vec<(String, gustave_document::Fault)>,
    /// Rebuild profile: slowest objects first `(name, microseconds)`.
    slowest: Vec<(String, u128)>,
}

#[derive(Deserialize, JsonSchema)]
struct EvalParams {
    /// Expression evaluated in the document context, e.g. `"width * 2"`.
    expression: String,
    /// Unit for the result (default: the natural unit of the dimension).
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct EvalResult {
    /// Formatted value.
    value: String,
    /// Dimension in base units.
    dimension: String,
}

#[derive(Deserialize, JsonSchema)]
struct ConvertParams {
    /// Quantity, e.g. `"1 in"`.
    value: String,
    /// Target unit, e.g. `"mm"`.
    to: String,
}

#[derive(Serialize, JsonSchema)]
struct ConvertResult {
    /// Numeric value in the target unit.
    value: f64,
    /// Formatted.
    text: String,
}

#[derive(Serialize, JsonSchema)]
struct HistoryResult {
    /// Label of the transaction undone/redone (English).
    label: String,
    /// The operation call of that transaction, when known (an interface words its own
    /// label from it, R-403).
    #[serde(skip_serializing_if = "Option::is_none")]
    call: Option<gustave_document::OpCall>,
}

fn tx<R>(
    s: &mut Session,
    label: String,
    f: impl FnOnce(&mut gustave_document::Transaction<'_>) -> Result<R, DocError>,
) -> Result<R, OpError> {
    let o = origin(s);
    Ok(s.doc.transact(label, o, f)?)
}

/// Registers the `core.*` operations.
pub fn register_core(r: &mut Registry) {
    crate::param_ops::register(r);
    r.register(TypedOp::new(
        "core.document.summary",
        "Summarize the document",
        "Returns a structured overview: parameters with evaluated values, objects with their \
         state and the list of errors. Use it first to understand a document.",
        Risk::Read,
        vec![("Markdown summary", json!({"format": "markdown"}))],
        |s, p: SummaryParams| {
            s.doc.recompute(&s.features);
            Ok(match p.format.as_deref() {
                Some("markdown") => SummaryResult::Markdown {
                    markdown: summary_markdown(&s.doc),
                },
                Some("json") | None => SummaryResult::Json(document_summary(&s.doc)),
                Some(other) => {
                    return Err(OpError::failed(format!("unknown format `{other}`")));
                }
            })
        },
    ));

    r.register(TypedOp::new(
        "core.object.create",
        "Create an object",
        "Creates an object of the given kind with properties (inserted right above the \
         rollback bar when the tree is rolled back). Property conventions: strings \
         starting with `=` are expressions (`\"= width / 2\"`), strings with a unit are \
         quantities (`\"12 mm\"`), `{\"ref\": \"Name\"}` references another object.",
        Risk::Write,
        vec![(
            "Box driven by a parameter",
            json!({"kind": "design.box", "name": "Box1", "props": {"width": "= width", "height": "10 mm"}}),
        )],
        |s, p: CreateParams| {
            let name = match p.name {
                Some(n) => n,
                None => {
                    let base = p.kind.rsplit('.').next().unwrap_or("Object");
                    let mut prefix: Vec<char> = base.chars().collect();
                    if let Some(c) = prefix.first_mut() {
                        *c = c.to_ascii_uppercase();
                    }
                    s.doc.unique_name(&prefix.into_iter().collect::<String>())
                }
            };
            let mut obj = Object::new(p.kind, name);
            for (k, v) in p.props {
                let v = match &v {
                    serde_json::Value::Object(m) if m.len() == 1 && m.contains_key("ref") => {
                        let target = m["ref"].as_str().unwrap_or_default();
                        Value::Ref(find(s, target)?)
                    }
                    _ => value_from_json(&v)?,
                };
                obj.props.insert(k, v);
            }
            let name = obj.name.clone();
            let created = vec![Created::object(&obj)];
            let id = tx(s, format!("Create {name}"), |t| t.add(obj))?;
            Ok(CreatedResult {
                id: id.to_string(),
                name,
                created,
            })
        },
    ));

    r.register(TypedOp::new(
        "core.object.delete",
        "Delete an object",
        "Deletes an object. Fails if other objects depend on it (the error lists them), or if \
         the application refuses it (e.g. an electrical device still placed on a folio): the \
         error lists every reason. Applications may also delete related objects with it; the \
         result lists everything deleted (use a dry run to see it first).",
        Risk::Destructive,
        vec![("Delete Box1", json!({"object": "Box1"}))],
        |s, p: ObjectParam| {
            let id = find(s, &p.object)?;
            let plan = s.features.plan_delete(&s.doc, id)?;
            let removed = tx(s, format!("Delete {}", p.object), |t| {
                t.remove_planned(&plan)
            })?;
            Ok(DeleteResult {
                deleted: removed.into_iter().map(|o| o.name).collect(),
            })
        },
    ));

    r.register(TypedOp::new(
        "core.object.rename",
        "Rename an object",
        "Renames an object; expressions referencing the old name are rewritten.",
        Risk::Write,
        vec![("Rename", json!({"object": "d1", "name": "width"}))],
        |s, p: RenameParams| {
            let id = find(s, &p.object)?;
            tx(s, format!("Rename {} to {}", p.object, p.name), |t| {
                t.rename(id, &p.name)
            })
        },
    ));

    r.register(TypedOp::new(
        "core.object.get",
        "Get an object",
        "Returns an object's properties, evaluated outputs, state and dependants.",
        Risk::Read,
        vec![("Inspect", json!({"object": "Box1"}))],
        |s, p: ObjectParam| {
            s.doc.recompute(&s.features);
            let id = find(s, &p.object)?;
            let o = s.doc.get(id).ok_or(DocError::NotFound(id))?;
            let rolled_back = s.doc.is_rolled_back(id);
            let (state, fault) = match s.doc.state(id) {
                _ if rolled_back => ("rolled_back", None),
                ObjectState::Ok => ("ok", None),
                ObjectState::Dirty => ("dirty", None),
                ObjectState::Error(f) => ("error", Some(f)),
                ObjectState::Blocked(f) => ("blocked", Some(f)),
            };
            let (message, code, params) = match fault {
                Some(f) => (Some(f.message), Some(f.code), f.params),
                None => (None, None, BTreeMap::new()),
            };
            Ok(ObjectDetails {
                id: id.to_string(),
                name: o.name.clone(),
                kind: o.kind.clone(),
                state: state.into(),
                message,
                code,
                params,
                suppressed: o.suppressed,
                rolled_back,
                props: o
                    .props
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_string()))
                    .collect(),
                outputs: s
                    .doc
                    .outputs(id)
                    .map(|out| {
                        out.iter()
                            .map(|(k, v)| (k.clone(), v.to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
                used_by: s
                    .doc
                    .dependants(id)
                    .iter()
                    .filter_map(|d| s.doc.get(*d).map(|o| o.name.clone()))
                    .collect(),
            })
        },
    ));

    r.register(TypedOp::new(
        "core.object.list",
        "List objects",
        "Lists objects in document order (the construction tree), optionally filtered by \
         kind. Objects below the rollback bar are flagged `rolled_back`.",
        Risk::Read,
        vec![("All parameters", json!({"kind": "core.parameter"}))],
        |s, p: ListParams| {
            Ok(s.doc
                .objects()
                .filter(|o| p.kind.as_ref().is_none_or(|k| &o.kind == k))
                .map(|o| ListEntry {
                    name: o.name.clone(),
                    kind: o.kind.clone(),
                    id: o.id.to_string(),
                    rolled_back: s.doc.is_rolled_back(o.id),
                })
                .collect::<Vec<_>>())
        },
    ));

    r.register(TypedOp::new(
        "core.property.set",
        "Set a property",
        "Sets a property value (same conventions as `core.object.create`).",
        Risk::Write,
        vec![(
            "Drive a property by an expression",
            json!({"object": "Box1", "key": "width", "value": "= width * 2"}),
        )],
        |s, p: SetPropParams| {
            let id = find(s, &p.object)?;
            let v = value_from_json(&p.value)?;
            tx(s, format!("Set {}.{}", p.object, p.key), |t| {
                t.set(id, &p.key, Some(v))
            })
        },
    ));

    r.register(TypedOp::new(
        "core.property.remove",
        "Remove a property",
        "Removes a property from an object.",
        Risk::Write,
        vec![("Remove a note", json!({"object": "Box1", "key": "note"}))],
        |s, p: RemovePropParams| {
            let id = find(s, &p.object)?;
            tx(s, format!("Remove {}.{}", p.object, p.key), |t| {
                t.set(id, &p.key, None)
            })
        },
    ));

    r.register(TypedOp::new(
        "core.object.suppress",
        "Suppress or unsuppress",
        "Suppressed objects are kept but not evaluated.",
        Risk::Write,
        vec![("Suppress", json!({"object": "Fillet1", "suppressed": true}))],
        |s, p: SuppressParams| {
            let id = find(s, &p.object)?;
            tx(s, format!("Suppress {}", p.object), |t| {
                t.set_suppressed(id, p.suppressed)
            })
        },
    ));

    r.register(TypedOp::new(
        "core.rollback.set",
        "Move the rollback bar",
        "Moves the rollback bar of the construction tree (the document order). Objects \
         below the bar are rolled back: kept, not recomputed, without outputs (parameters \
         are global and never rolled back). While the bar is up, every object created (by \
         any operation, batches included) is INSERTED right above the bar, and may only \
         use objects above it. `{\"position\": \"end\"}` rolls forward: later objects are \
         recomputed in order on top of the inserted ones. One undo step; saved with the \
         document.",
        Risk::Write,
        vec![
            (
                "Roll back before the fillet (to insert a feature there)",
                json!({"position": "Fillet1"}),
            ),
            (
                "Roll back to just after Extrude1",
                json!({"after": "Extrude1"}),
            ),
            ("Roll forward to the end", json!({"position": "end"})),
        ],
        |s, p: RollbackSetParams| {
            let target = match (p.position.as_deref(), p.after.as_deref()) {
                (Some(_), Some(_)) | (None, None) => {
                    return Err(OpError::invalid(
                        "core.rollback.set",
                        "give exactly one of `position` and `after`",
                    ));
                }
                (Some("end"), None) if s.doc.by_name("end").is_none() => None,
                (Some(name), None) => Some(find(s, name)?),
                (None, Some(name)) => {
                    let id = find(s, name)?;
                    let i = s.doc.position(id).unwrap_or(0);
                    s.doc.objects().nth(i + 1).map(|o| o.id)
                }
            };
            let label = match target.and_then(|t| s.doc.get(t)) {
                Some(o) => format!("Roll back before {}", o.name),
                None => "Roll forward to the end".to_string(),
            };
            tx(s, label, |t| t.set_rollback(target))?;
            Ok(rollback_state(&s.doc))
        },
    ));

    r.register(TypedOp::new(
        "core.rollback.get",
        "Where is the rollback bar",
        "Returns the rollback bar: `position` (`end` or the first object below the bar), \
         `index` (objects above it: where new objects are inserted) and the rolled-back \
         objects.",
        Risk::Read,
        vec![("Bar state", json!({}))],
        |s, _: Empty| Ok(rollback_state(&s.doc)),
    ));

    r.register(TypedOp::new(
        "core.object.move",
        "Reorder an object in the tree",
        "Moves an object right `before` or `after` another one in the construction tree \
         (document order). Refused, with an error naming the dependency, if the object \
         would come before something it uses or after something that uses it (parameters \
         are global and exempt). The rollback bar keeps its place: moving an object right \
         before the first rolled-back object puts it above the bar. One undo step.",
        Risk::Write,
        vec![
            (
                "Move the hole before the fillet",
                json!({"object": "Hole1", "before": "Fillet1"}),
            ),
            (
                "Move a sketch right after the base extrusion",
                json!({"object": "Sketch3", "after": "Extrude1"}),
            ),
        ],
        |s, p: MoveParams| {
            let id = find(s, &p.object)?;
            let (other, before) = match (p.before.as_deref(), p.after.as_deref()) {
                (Some(b), None) => (find(s, b)?, true),
                (None, Some(a)) => (find(s, a)?, false),
                _ => {
                    return Err(OpError::invalid(
                        "core.object.move",
                        "give exactly one of `before` and `after`",
                    ));
                }
            };
            let label = format!(
                "Move {} {} {}",
                p.object,
                if before { "before" } else { "after" },
                p.before
                    .as_deref()
                    .or(p.after.as_deref())
                    .unwrap_or_default()
            );
            tx(s, label, |t| {
                if before {
                    t.move_before(id, other)
                } else {
                    t.move_after(id, other)
                }
            })?;
            let o = s.doc.get(id).ok_or(DocError::NotFound(id))?;
            Ok(MoveResult {
                object: o.name.clone(),
                index: s.doc.position(id).unwrap_or(0),
                rolled_back: s.doc.is_rolled_back(id),
            })
        },
    ));

    r.register(TypedOp::new(
        "core.parameter.set",
        "Create or update a parameter",
        "Creates the parameter if needed, then sets its expression. Use `unit` to enforce a \
         dimension (e.g. `mm`, `deg`).",
        Risk::Write,
        vec![
            (
                "Length parameter",
                json!({"name": "width", "value": "80 mm", "unit": "mm"}),
            ),
            (
                "Derived parameter",
                json!({"name": "half", "value": "width / 2"}),
            ),
        ],
        |s, p: ParamSetParams| {
            let existing = s.doc.by_name(&p.name).map(|o| o.id);
            let label = format!("Set parameter {}", p.name);
            let mut created = Vec::new();
            tx(s, label, |t| {
                let id = match existing {
                    Some(id) => id,
                    None => {
                        let o = Object::new("core.parameter", p.name.clone());
                        created.push(Created::object(&o));
                        t.add(o)?
                    }
                };
                t.set(id, "value", Some(Value::Expr(p.value.clone())))?;
                t.set(id, "unit", p.unit.clone().map(Value::Text))
            })?;
            Ok(ParamSetResult { created })
        },
    ));

    r.register(TypedOp::new(
        "core.check",
        "Recompute and check",
        "Recomputes the document and reports errors plus the slowest objects (rebuild \
         profiler). `ok` is false if any object is in error.",
        Risk::Read,
        vec![("Check", json!({}))],
        |s, _: Empty| {
            s.doc.mark_all_dirty();
            let mut report = s.doc.recompute(&s.features);
            report.timings_us.sort_by_key(|t| std::cmp::Reverse(t.1));
            report.timings_us.truncate(10);
            Ok(CheckResult {
                ok: report.errors.is_empty(),
                errors: report.errors,
                slowest: report.timings_us,
            })
        },
    ));

    r.register(TypedOp::new(
        "core.expr.evaluate",
        "Evaluate an expression",
        "Evaluates an expression in the document context without modifying anything.",
        Risk::Read,
        vec![(
            "Compute",
            json!({"expression": "width * 2 + 5 mm", "unit": "mm"}),
        )],
        |s, p: EvalParams| {
            s.doc.recompute(&s.features);
            let q = gustave_document::EvalContext::evaluate_in(&s.doc, &p.expression)
                .map_err(OpError::failed)?;
            let value = match &p.unit {
                Some(u) => q
                    .format_in(u, 6)
                    .map_err(|e| OpError::failed(e.to_string()))?,
                None => q.to_string(),
            };
            Ok(EvalResult {
                value,
                dimension: q.dimension().to_string(),
            })
        },
    ));

    r.register(TypedOp::new(
        "core.units.convert",
        "Convert units",
        "Converts a quantity to another unit of the same dimension.",
        Risk::Read,
        vec![(
            "Inches to millimetres",
            json!({"value": "1 in", "to": "mm"}),
        )],
        |_, p: ConvertParams| {
            let q: Quantity = p
                .value
                .parse()
                .map_err(|e: gustave_units::UnitError| OpError::failed(e.to_string()))?;
            let v = q
                .value_in(&p.to)
                .map_err(|e| OpError::failed(e.to_string()))?;
            Ok(ConvertResult {
                value: v,
                text: format!("{v} {}", p.to),
            })
        },
    ));

    r.register(TypedOp::new(
        BATCH_OP,
        "Run several operations as one transaction",
        "Runs `steps` (a list of `{op, params}`) in order as ONE undoable transaction: if a \
         step fails, nothing is applied. The document is recomputed once at the end. Every \
         step is checked against the permission policy (the batch needs the highest risk of \
         its steps). A step can reuse a value from an earlier step's result with \
         `{\"$from\": \"<step>/<json pointer>\"}`, e.g. `{\"$from\": \"1/points/0\"}`. \
         `core.batch` and `core.history.*` cannot be steps. Use a dry run to preview the \
         whole batch. Returns every step result and everything created.",
        Risk::Write,
        vec![
            (
                "Two parameters in one undo step",
                json!({"label": "Plate size", "steps": [
                    {"op": "core.parameter.set", "params": {"name": "width", "value": "80 mm"}},
                    {"op": "core.parameter.set", "params": {"name": "height", "value": "width / 2"}}
                ]}),
            ),
            (
                "Line, then a constraint on the line just created",
                json!({"steps": [
                    {"op": "sketch.add_line", "params": {"sketch": "Profile", "start": [0, 0], "end": [40, 0]}},
                    {"op": "sketch.add_constraint", "params": {"sketch": "Profile",
                        "constraint": {"Horizontal": {"line": {"$from": "0/entity"}}}}}
                ]}),
            ),
        ],
        // Exécuté par le registre lui-même (il a besoin du registre pour lancer les étapes).
        |_, _: BatchParams| -> Result<BatchResult, OpError> {
            Err(OpError::failed(
                "core.batch must be run through Registry::execute",
            ))
        },
    ));

    r.register(TypedOp::new(
        "core.history.undo",
        "Undo",
        "Undoes the last transaction.",
        Risk::Write,
        vec![("Undo", json!({}))],
        |s, _: Empty| {
            let label = s.doc.undo()?;
            let call = s
                .doc
                .redo_records()
                .next_back()
                .and_then(|r| r.call.clone());
            Ok(HistoryResult { label, call })
        },
    ));

    r.register(TypedOp::new(
        "core.history.redo",
        "Redo",
        "Redoes the last undone transaction.",
        Risk::Write,
        vec![("Redo", json!({}))],
        |s, _: Empty| {
            let label = s.doc.redo()?;
            let call = s
                .doc
                .undo_records()
                .next_back()
                .and_then(|r| r.call.clone());
            Ok(HistoryResult { label, call })
        },
    ));
}
