//! Parameter table operations: `core.parameter.list`, `core.parameter.rename`,
//! `core.parameter.delete`, `core.parameter.create_from`.
//!
//! Choix de conception (doc 17, E-21 / E-22) :
//! - la table des paramètres d'une interface lit **une** opération qui donne, pour chaque
//!   paramètre, son expression, sa valeur, son unité, son commentaire, ses utilisateurs
//!   à la propriété près (cote `dim_3` d'une esquisse, `distance` d'une extrusion, autre
//!   paramètre) et son erreur en clair ([`gustave_document::explain_state`]) ;
//! - supprimer un paramètre encore utilisé est refusé avec la liste des utilisateurs, sauf
//!   demande explicite de le remplacer par sa valeur (littéral avec unité écrit dans
//!   chaque expression, même transaction) ;
//! - « créer un paramètre depuis cette valeur » est générique : un objet et une propriété
//!   (cote d'esquisse, champ d'une fonction…), le paramètre reçoit la valeur ou
//!   l'expression actuelle et la propriété devient le nom du paramètre.

use crate::{Created, OpError, Registry, Risk, Session, TypedOp};
use gustave_document::{
    DocError, ExprProblem, Object, ObjectId, Value, explain_state, inline_references,
    quantity_literal,
};
use gustave_units::{Dimension, Quantity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

const PARAMETER: &str = "core.parameter";

fn fail(m: impl Into<String>) -> OpError {
    OpError::Failed(m.into())
}

#[derive(Deserialize, JsonSchema)]
struct Empty {}

/// One use of a parameter.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Usage {
    /// Object using the parameter.
    object: String,
    /// Its kind.
    kind: String,
    /// Property holding the expression (`dim_3`, `distance`, `value`…).
    property: String,
    /// `dimension` (sketch dimension), `parameter` (another parameter) or `feature`
    /// (any other object property).
    role: String,
    /// Short label, e.g. `Sketch1.dim_3`.
    label: String,
    /// The expression.
    expression: String,
}

/// One row of the parameter table.
#[derive(Debug, Clone, Serialize, JsonSchema)]
struct ParameterRow {
    /// Name.
    name: String,
    /// Expression (or literal value) as written.
    expression: String,
    /// Expected unit (`unit` property), if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
    /// Evaluated value, formatted (in `unit` when given).
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    /// Evaluated value in base units (mm for lengths, rad for angles).
    #[serde(skip_serializing_if = "Option::is_none")]
    base_value: Option<f64>,
    /// Comment (`comment` property).
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
    /// Names this parameter's expression uses.
    uses: Vec<String>,
    /// Where it is used.
    used_by: Vec<Usage>,
    /// The problem, in plain language (cycle, unknown name, inconsistent units…).
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<ExprProblem>,
}

#[derive(Serialize, JsonSchema)]
struct ParameterTable {
    /// Parameters in document order.
    parameters: Vec<ParameterRow>,
    /// Number of parameters with a problem.
    problems: usize,
}

#[derive(Deserialize, JsonSchema)]
struct RenameParams {
    /// Current name.
    name: String,
    /// New name (letters, digits and `_`, starting with a letter).
    new_name: String,
}

/// A rewritten expression.
#[derive(Debug, Clone, Serialize, JsonSchema)]
struct Rewritten {
    /// Object holding it.
    object: String,
    /// Property.
    property: String,
    /// Expression after the change.
    expression: String,
}

#[derive(Serialize, JsonSchema)]
struct RenameResult {
    /// Former name.
    old_name: String,
    /// New name.
    name: String,
    /// Expressions rewritten to use the new name.
    rewritten: Vec<Rewritten>,
}

#[derive(Deserialize, JsonSchema)]
struct DeleteParams {
    /// Parameter name.
    name: String,
    /// When the parameter is used: write its current value (literal with unit) in every
    /// expression that uses it, then delete it. Default `false`: refused, listing the
    /// users.
    #[serde(default)]
    replace_with_value: bool,
}

#[derive(Serialize, JsonSchema)]
struct DeleteResult {
    /// Deleted parameter.
    deleted: String,
    /// Expressions where the parameter was replaced by its value.
    replaced: Vec<Rewritten>,
}

#[derive(Deserialize, JsonSchema)]
struct CreateFromParams {
    /// Object holding the value (feature, sketch, parameter…).
    object: String,
    /// Property holding the value, e.g. `distance` or `dim_3` (sketch dimension).
    key: String,
    /// Name of the new parameter; default: `Length1`, `Angle1`… after the value's
    /// dimension.
    #[serde(default)]
    name: Option<String>,
    /// Expected unit of the parameter (e.g. `mm`); default: `mm` for a length, `deg`
    /// for an angle, none otherwise.
    #[serde(default)]
    unit: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct CreateFromResult {
    /// The new parameter.
    parameter: String,
    /// Its expression (the former value of the property).
    expression: String,
    /// The linked property, now `= <parameter>`.
    object: String,
    /// Property key.
    key: String,
    /// The parameter (uniform form).
    created: Vec<Created>,
}

fn parameter(s: &Session, name: &str) -> Result<ObjectId, OpError> {
    let o = s.doc.resolve(name)?;
    if o.kind != PARAMETER {
        return Err(fail(format!("`{name}` is a {}, not a parameter", o.kind)));
    }
    Ok(o.id)
}

fn source_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::Expr(e)) => e.clone(),
        Some(Value::Quantity(q)) => {
            quantity_literal(*q).map_or_else(|| q.to_string(), |e| e.to_string())
        }
        Some(Value::Real(r)) => format!("{r}"),
        Some(Value::Int(i)) => format!("{i}"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Uses of the object named `name` in expressions, at property level.
pub(crate) fn usages(s: &Session, name: &str) -> Vec<Usage> {
    s.doc
        .expression_uses(name)
        .into_iter()
        .filter_map(|u| {
            let o = s.doc.get(u.object)?;
            let role = if o.kind == PARAMETER {
                "parameter"
            } else if u.key.starts_with("dim_") {
                "dimension"
            } else {
                "feature"
            };
            Some(Usage {
                label: format!("{}.{}", o.name, u.key),
                object: o.name.clone(),
                kind: o.kind.clone(),
                property: u.key,
                role: role.into(),
                expression: u.source,
            })
        })
        .collect()
}

fn row(s: &Session, o: &Object) -> ParameterRow {
    let unit = match o.props.get("unit") {
        Some(Value::Text(u)) => Some(u.clone()),
        _ => None,
    };
    let value = s
        .doc
        .outputs(o.id)
        .and_then(|out| out.get("value"))
        .and_then(Value::as_quantity);
    let formatted = value.map(|q| match &unit {
        Some(u) => q
            .value_in(u)
            .map_or_else(|_| q.to_string(), |v| format!("{} {u}", trim(v))),
        None => q.to_string(),
    });
    let uses = match o.props.get("value") {
        Some(Value::Expr(src)) => gustave_expr::parse(src)
            .map(|e| {
                let mut names: Vec<String> = e
                    .references()
                    .iter()
                    .map(|p| p.split('.').next().unwrap_or(p).to_string())
                    .collect();
                names.dedup();
                names
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    ParameterRow {
        name: o.name.clone(),
        expression: source_of(o.props.get("value")),
        unit,
        value: formatted,
        base_value: value.map(|q| q.base_value()),
        comment: match o.props.get("comment") {
            Some(Value::Text(c)) => Some(c.clone()),
            _ => None,
        },
        uses,
        used_by: usages(s, &o.name),
        problem: explain_state(&s.doc, o.id),
    }
}

/// Up to 9 decimals, no trailing zeros.
fn trim(v: f64) -> String {
    let t = format!("{v:.9}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    if t == "-0" { "0".into() } else { t.into() }
}

fn default_prefix(d: Dimension) -> &'static str {
    if d == Dimension::LENGTH {
        "Length"
    } else if d == Dimension::ANGLE {
        "Angle"
    } else {
        "Value"
    }
}

/// Registers the parameter table operations.
pub(crate) fn register(r: &mut Registry) {
    r.register(TypedOp::new(
        "core.parameter.list",
        "Parameter table",
        "Lists the parameters in document order with their expression, evaluated value \
         and unit, comment, the names they use, WHERE THEY ARE USED (each sketch \
         dimension, feature property or parameter, with its expression) and their \
         problem in plain language (`cycle`, `unknown_name`, `units`, `syntax`, \
         `input_error`).",
        Risk::Read,
        vec![("Every parameter", json!({}))],
        |s, _: Empty| {
            s.doc.recompute(&s.features);
            let parameters: Vec<ParameterRow> = s
                .doc
                .objects()
                .filter(|o| o.kind == PARAMETER)
                .map(|o| row(s, o))
                .collect();
            Ok(ParameterTable {
                problems: parameters.iter().filter(|p| p.problem.is_some()).count(),
                parameters,
            })
        },
    ));

    r.register(TypedOp::new(
        "core.parameter.rename",
        "Rename a parameter",
        "Renames a parameter and rewrites every expression that uses it (sketch \
         dimensions, feature properties, other parameters), in one undo step. Returns \
         the rewritten expressions.",
        Risk::Write,
        vec![(
            "Rename",
            json!({"name": "Length1", "new_name": "plate_length"}),
        )],
        |s, p: RenameParams| {
            let id = parameter(s, &p.name)?;
            if p.name == p.new_name {
                return Ok(RenameResult {
                    old_name: p.name.clone(),
                    name: p.new_name,
                    rewritten: Vec::new(),
                });
            }
            if s.doc.by_name(&p.new_name).is_some() {
                return Err(DocError::DuplicateName(p.new_name).into());
            }
            let before: Vec<(ObjectId, String)> = s
                .doc
                .expression_uses(&p.name)
                .into_iter()
                .map(|u| (u.object, u.key))
                .collect();
            let origin = s.origin.clone();
            s.doc.transact(
                format!("Rename parameter {} to {}", p.name, p.new_name),
                origin,
                |t| t.rename(id, &p.new_name),
            )?;
            let rewritten = before
                .into_iter()
                .filter_map(|(oid, key)| {
                    let o = s.doc.get(oid)?;
                    Some(Rewritten {
                        object: o.name.clone(),
                        expression: source_of(o.props.get(&key)),
                        property: key,
                    })
                })
                .collect();
            Ok(RenameResult {
                old_name: p.name,
                name: p.new_name,
                rewritten,
            })
        },
    ));

    r.register(TypedOp::new(
        "core.parameter.delete",
        "Delete a parameter",
        "Deletes a parameter. If it is used, the deletion is refused and the error lists \
         every user (`Sketch1.dim_3`, `Extrude1.distance`, other parameters) — unless \
         `replace_with_value` is true: its current value (literal with unit) is then \
         written in every expression that uses it, in the same undo step.",
        Risk::Destructive,
        vec![
            ("Delete an unused parameter", json!({"name": "old_width"})),
            (
                "Delete and keep the values where it was used",
                json!({"name": "width", "replace_with_value": true}),
            ),
        ],
        |s, p: DeleteParams| {
            s.doc.recompute(&s.features);
            let id = parameter(s, &p.name)?;
            let uses = s.doc.expression_uses(&p.name);
            // Autres dépendances (références directes) : non remplaçables par une valeur.
            let others: Vec<String> = s
                .doc
                .dependants(id)
                .into_iter()
                .filter(|d| !uses.iter().any(|u| u.object == *d))
                .filter_map(|d| s.doc.get(d).map(|o| o.name.clone()))
                .collect();
            if !others.is_empty() {
                return Err(fail(format!(
                    "cannot delete parameter `{}`: referenced by {}",
                    p.name,
                    others.join(", ")
                )));
            }
            if !uses.is_empty() && !p.replace_with_value {
                let labels: Vec<String> = usages(s, &p.name)
                    .into_iter()
                    .map(|u| format!("`{}` (= {})", u.label, u.expression))
                    .collect();
                return Err(fail(format!(
                    "cannot delete parameter `{}`: it is used by {} — change these \
                     expressions first, or pass `replace_with_value: true` to write its \
                     value there",
                    p.name,
                    labels.join(", ")
                )));
            }
            let value: Option<Quantity> = s
                .doc
                .outputs(id)
                .and_then(|out| out.get("value"))
                .and_then(Value::as_quantity);
            let mut edits = Vec::new();
            for u in &uses {
                let q = value.ok_or_else(|| {
                    fail(format!(
                        "parameter `{}` has no value (it is in error): fix it before \
                         replacing it by its value",
                        p.name
                    ))
                })?;
                let name = p.name.clone();
                let new = inline_references(&u.source, |path| {
                    (path == name || path == format!("{name}.value")).then_some(q)
                })
                .map_err(fail)?;
                if let Some(new) = new {
                    edits.push((u.object, u.key.clone(), new));
                }
            }
            let origin = s.origin.clone();
            s.doc
                .transact(format!("Delete parameter {}", p.name), origin, |t| {
                    for (oid, key, src) in &edits {
                        t.set(*oid, key, Some(Value::Expr(src.clone())))?;
                    }
                    t.remove(id)
                })?;
            Ok(DeleteResult {
                deleted: p.name,
                replaced: edits
                    .into_iter()
                    .filter_map(|(oid, key, expression)| {
                        Some(Rewritten {
                            object: s.doc.get(oid)?.name.clone(),
                            property: key,
                            expression,
                        })
                    })
                    .collect(),
            })
        },
    ));

    r.register(TypedOp::new(
        "core.parameter.create_from",
        "Create a parameter from a value",
        "\"Create a parameter from this value\": the property `key` of `object` (a sketch \
         dimension `dim_3`, a feature field such as `distance`…) gives its current value \
         or expression to a new parameter, and the property becomes `= <parameter>`. \
         One undo step. The name defaults to `Length1`, `Angle1`… after the value's \
         dimension.",
        Risk::Write,
        vec![
            (
                "Drive an extrusion depth by a new parameter",
                json!({"object": "Extrude1", "key": "distance", "name": "thickness"}),
            ),
            (
                "From a sketch dimension, default name",
                json!({"object": "Sketch1", "key": "dim_3"}),
            ),
        ],
        |s, p: CreateFromParams| {
            s.doc.recompute(&s.features);
            let o = s.doc.resolve(&p.object)?.clone();
            let raw = o
                .props
                .get(&p.key)
                .ok_or_else(|| fail(format!("`{}` has no property `{}`", o.name, p.key)))?;
            let (source, q) = match raw {
                Value::Expr(src) => {
                    if let Ok(e) = gustave_expr::parse(src) {
                        let refs = e.references();
                        if let (Some(only), true) = (refs.iter().next(), refs.len() == 1) {
                            if only == src.trim()
                                && s.doc.by_name(only).is_some_and(|x| x.kind == PARAMETER)
                            {
                                return Err(fail(format!(
                                    "`{}.{}` is already linked to parameter `{only}`",
                                    o.name, p.key
                                )));
                            }
                        }
                    }
                    let q = gustave_document::EvalContext::evaluate_in(&s.doc, src).ok();
                    (src.clone(), q)
                }
                Value::Quantity(q) => (source_of(Some(raw)), Some(*q)),
                Value::Real(_) | Value::Int(_) => (source_of(Some(raw)), raw.as_quantity()),
                other => {
                    return Err(fail(format!(
                        "`{}.{}` holds {}, not a numeric value",
                        o.name,
                        p.key,
                        other.type_name()
                    )));
                }
            };
            let dim = q.map_or(Dimension::NONE, |q| q.dimension());
            let name = match p.name {
                Some(n) => {
                    if s.doc.by_name(&n).is_some() {
                        return Err(DocError::DuplicateName(n).into());
                    }
                    if !Object::is_valid_name(&n) {
                        return Err(DocError::InvalidName(n).into());
                    }
                    n
                }
                None => s.doc.unique_name(default_prefix(dim)),
            };
            let unit = p.unit.or_else(|| {
                if dim == Dimension::LENGTH {
                    Some("mm".into())
                } else if dim == Dimension::ANGLE {
                    Some("deg".into())
                } else {
                    None
                }
            });
            let mut param =
                Object::new(PARAMETER, name.clone()).with("value", Value::Expr(source.clone()));
            if let Some(u) = &unit {
                param = param.with("unit", Value::Text(u.clone()));
            }
            let created = vec![Created::object(&param)];
            let target = o.id;
            let key = p.key.clone();
            let origin = s.origin.clone();
            s.doc.transact(
                format!("Create parameter {name} from {}.{key}", o.name),
                origin,
                |t| {
                    t.add(param)?;
                    t.set(target, &key, Some(Value::Expr(name.clone())))
                },
            )?;
            Ok(CreateFromResult {
                parameter: name,
                expression: source,
                object: o.name,
                key: p.key,
                created,
            })
        },
    ));
}
