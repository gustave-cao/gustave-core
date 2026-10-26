//! Expressions seen from the document: who uses a name, problems explained in plain
//! language, and inlining of values (to delete a parameter that is still used).
//!
//! Choix de conception :
//! - l'index des références ([`crate::index`]) donne déjà les objets qui citent un nom ;
//!   [`Document::expression_uses`] descend à la **propriété** (cote `dim_3` d'une esquisse,
//!   `distance` d'une extrusion, valeur d'un autre paramètre) pour la colonne « utilisé
//!   par » de la table des paramètres ;
//! - les messages bruts du moteur d'expressions restent ceux des objets (journaux, tests,
//!   modèles de langage) ; [`explain_state`] et [`explain_expression`] les traduisent en
//!   une catégorie stable ([`ProblemKind`]) et une phrase lisible par un humain, pour
//!   l'interface ;
//! - remplacer une référence par sa valeur écrit un littéral avec unité (`12.5 mm`,
//!   `30 deg`) que l'analyseur relit à l'identique ([`quantity_literal`]).

use crate::index::{parsed_expr, path_head};
use crate::{Document, EvalContext, ObjectId, ObjectState, Value, codes};
use gustave_expr::{EvalError, Expr, ExprError};
use gustave_units::{Dimension, Quantity};
use serde::Serialize;

/// One expression property that uses a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionUse {
    /// Object holding the expression.
    pub object: ObjectId,
    /// Property key (e.g. `dim_3`, `distance`, `value`).
    pub key: String,
    /// Expression source.
    pub source: String,
}

impl Document {
    /// Expression properties that reference the object named `name` (as `name` or
    /// `name.key`), in document order then property order. The object itself is
    /// skipped.
    pub fn expression_uses(&self, name: &str) -> Vec<ExpressionUse> {
        let mut users: Vec<ObjectId> = self.index.name_users(name).collect();
        users.sort_by_key(|u| self.objects.get_index_of(u).unwrap_or(usize::MAX));
        let mut out = Vec::new();
        for u in users {
            let Some(o) = self.objects.get(&u) else {
                continue;
            };
            if o.name == name {
                continue;
            }
            for (k, v) in &o.props {
                if let Value::Expr(src) = v {
                    if parsed_expr(src).refs.iter().any(|p| path_head(p) == name) {
                        out.push(ExpressionUse {
                            object: u,
                            key: k.clone(),
                            source: src.clone(),
                        });
                    }
                }
            }
        }
        out
    }
}

/// Category of an expression problem (stable identifiers for interfaces).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// Objects defined in terms of each other.
    Cycle,
    /// A name that no object has (or an object without that value).
    UnknownName,
    /// Inconsistent units (adding a length and an angle, wrong unit for a parameter…).
    Units,
    /// The expression cannot be read.
    Syntax,
    /// Uses an object that is itself in error.
    InputError,
    /// Anything else (division by zero, domain error…).
    Other,
}

/// An expression problem in plain language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct ExprProblem {
    /// Category.
    pub kind: ProblemKind,
    /// One sentence for a human.
    pub message: String,
}

impl ExprProblem {
    fn new(kind: ProblemKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// Plain name of a dimension: `a length`, `an angle`, `a plain number`…
pub fn describe_dimension(d: Dimension) -> String {
    let name = match d {
        _ if d.is_none() => "a plain number",
        _ if d == Dimension::LENGTH => "a length",
        _ if d == Dimension::ANGLE => "an angle",
        _ if d == Dimension::AREA => "an area",
        _ if d == Dimension::VOLUME => "a volume",
        _ if d == Dimension::MASS => "a mass",
        _ if d == Dimension::TIME => "a time",
        _ if d == Dimension::FORCE => "a force",
        _ if d == Dimension::PRESSURE => "a pressure",
        _ if d == Dimension::DENSITY => "a density",
        _ => return format!("a quantity of dimension {d}"),
    };
    name.to_string()
}

/// Edit distance (insertions, deletions, substitutions), case-insensitive.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Closest object name to `name` (at most two edits away), for "did you mean".
fn closest_name(doc: &Document, name: &str) -> Option<String> {
    let max = if name.chars().count() <= 3 { 1 } else { 2 };
    doc.objects()
        .map(|o| (distance(&o.name, name), o.name.clone()))
        .filter(|(d, n)| *d <= max && n != name)
        .min()
        .map(|(_, n)| n)
}

/// Explains why `src` cannot be evaluated against the (recomputed) document, or `None`
/// when it evaluates.
pub fn explain_expression(doc: &Document, src: &str) -> Option<ExprProblem> {
    let err = EvalContext::evaluate_detailed(doc, src).err()?;
    Some(match err {
        ExprError::Parse(e) => ExprProblem::new(
            ProblemKind::Syntax,
            format!("cannot read `{src}`: {}", e.kind),
        ),
        ExprError::Eval(e) => match e {
            EvalError::UnresolvedReference { path, .. } => {
                let head = path_head(&path);
                match doc.by_name(head) {
                    Some(o) if head != path => ExprProblem::new(
                        ProblemKind::UnknownName,
                        format!("`{}` has no value `{}`", o.name, &path[head.len() + 1..]),
                    ),
                    Some(o) => ExprProblem::new(
                        ProblemKind::InputError,
                        format!("`{}` has no value yet (is it in error?)", o.name),
                    ),
                    None => {
                        let hint = closest_name(doc, head)
                            .map(|n| format!(" (did you mean `{n}`?)"))
                            .unwrap_or_default();
                        ExprProblem::new(
                            ProblemKind::UnknownName,
                            format!(
                                "unknown name `{head}`: no parameter or object has this name{hint}"
                            ),
                        )
                    }
                }
            }
            EvalError::IncompatibleDimensions {
                operation,
                left,
                right,
                ..
            } => ExprProblem::new(
                ProblemKind::Units,
                format!(
                    "inconsistent units: `{operation}` combines {} and {}",
                    describe_dimension(left),
                    describe_dimension(right)
                ),
            ),
            EvalError::InvalidDimension {
                context,
                expected,
                found,
                ..
            } => ExprProblem::new(
                ProblemKind::Units,
                format!(
                    "inconsistent units: {context} must be {expected}, not {}",
                    describe_dimension(found)
                ),
            ),
            EvalError::UnexpectedDimension {
                expected, found, ..
            } => ExprProblem::new(
                ProblemKind::Units,
                format!(
                    "inconsistent units: {} was expected, the expression gives {}",
                    describe_dimension(expected),
                    describe_dimension(found)
                ),
            ),
            EvalError::NonIntegerExponent { .. } => {
                ExprProblem::new(ProblemKind::Units, strip_span(&e.to_string()))
            }
            other => ExprProblem::new(ProblemKind::Other, strip_span(&other.to_string())),
        },
    })
}

/// Removes the trailing ` (at a..b)` of an expression error message.
fn strip_span(m: &str) -> String {
    match m.rfind(" (at ") {
        Some(i) if m.ends_with(')') => m[..i].to_string(),
        _ => m.to_string(),
    }
}

/// Explains, in plain language, the error state of an object after a recompute: a
/// dependency cycle, an unknown name, inconsistent units, a syntax error or an input in
/// error. `None` when the object is not in error.
pub fn explain_state(doc: &Document, id: ObjectId) -> Option<ExprProblem> {
    let o = doc.get(id)?;
    match doc.state(id) {
        ObjectState::Ok | ObjectState::Dirty => None,
        ObjectState::Blocked(f) => {
            let input = f.param_str("input").map(str::to_string);
            Some(ExprProblem::new(
                ProblemKind::InputError,
                match input {
                    Some(n) if f.is(codes::OBJECT_BLOCKED_ROLLBACK) => {
                        format!("uses `{n}`, which is below the rollback bar")
                    }
                    Some(n) => format!("uses `{n}`, which has an error"),
                    None => f.message,
                },
            ))
        }
        ObjectState::Error(f) => {
            if f.is(codes::OBJECT_CYCLE) {
                let names: Vec<&str> = f
                    .params
                    .get("names")
                    .and_then(serde_json::Value::as_array)
                    .map(|a| a.iter().filter_map(serde_json::Value::as_str).collect())
                    .unwrap_or_default();
                return Some(ExprProblem::new(
                    ProblemKind::Cycle,
                    format!(
                        "circular definition: {} are defined in terms of each other",
                        names.join(", ")
                    ),
                ));
            }
            // Cotes d'esquisse nommées (lot I1, ADR-0024) : un nom de cote n'est pas un nom
            // du document, la relecture des expressions le dirait inconnu à tort.
            if f.is(codes::SKETCH_DIMENSION_CYCLE) {
                return Some(ExprProblem::new(ProblemKind::Cycle, f.message));
            }
            if f.is(codes::SKETCH_DIMENSION_DRIVEN_SOURCE) {
                return Some(ExprProblem::new(ProblemKind::Other, f.message));
            }
            // Expressions de l'objet, dans l'ordre des propriétés : la première qui échoue.
            for (k, v) in &o.props {
                if let Value::Expr(src) = v {
                    if let Some(mut p) = explain_expression(doc, src) {
                        if o.kind != "core.parameter" {
                            p.message = format!("`{k}`: {}", p.message);
                        }
                        return Some(p);
                    }
                }
            }
            if let (true, Some(Value::Text(unit))) =
                (f.is(codes::PARAM_UNIT_MISMATCH), o.props.get("unit"))
            {
                let got = f.param_str("got").unwrap_or("");
                let got = match doc.outputs(id).and_then(|out| out.get("value")) {
                    Some(v) => v
                        .as_quantity()
                        .map_or_else(|| got.to_string(), |q| describe_dimension(q.dimension())),
                    None => parse_dimension_name(got),
                };
                return Some(ExprProblem::new(
                    ProblemKind::Units,
                    format!("inconsistent units: the value is {got}, but the unit is {unit}"),
                ));
            }
            Some(ExprProblem::new(ProblemKind::Other, f.message))
        }
    }
}

/// Plain name of a dimension printed by the parameter check (`mm`, `rad`…), best effort.
fn parse_dimension_name(text: &str) -> String {
    let probe = format!("1 {text}");
    match probe.parse::<Quantity>() {
        Ok(q) => describe_dimension(q.dimension()),
        Err(_) if text.is_empty() || text == "1" => describe_dimension(Dimension::NONE),
        Err(_) => format!("of dimension {text}"),
    }
}

/// Literal expression for a quantity, read back exactly by the parser: `12.5 mm`,
/// `30 deg`, `0.25` (lengths in mm, angles in degrees, other common dimensions in their
/// usual unit, otherwise in base units). `None` for a non-finite value.
pub fn quantity_literal(q: Quantity) -> Option<Expr> {
    if !q.base_value().is_finite() {
        return None;
    }
    let text = match q.default_unit() {
        Some("") => format!("{:?}", q.base_value()),
        Some(unit) => format!("{:?} {unit}", q.value_in(unit).ok()?),
        None => format!("{:?} {}", q.base_value(), q.dimension()),
    };
    let e = gustave_expr::parse(&text).ok()?;
    // Le littéral doit redonner la même grandeur (unités composées mal relues…).
    let back = e.evaluate(&()).ok()?;
    let same = back.dimension() == q.dimension()
        && (back.base_value() - q.base_value()).abs()
            <= 1e-12 * q.base_value().abs().max(f64::MIN_POSITIVE);
    same.then_some(e)
}

/// Rewrites `src`, replacing the references for which `value` returns a quantity by
/// literals ([`quantity_literal`]). Returns the new source, or `None` when nothing was
/// replaced; fails when the source does not parse or a value cannot be written.
pub fn inline_references(
    src: &str,
    mut value: impl FnMut(&str) -> Option<Quantity>,
) -> Result<Option<String>, String> {
    let mut e = gustave_expr::parse(src).map_err(|e| e.to_string())?;
    let mut failed = None;
    let n = e.replace_references(&mut |p| {
        let path = p.segments().join(".");
        let q = value(&path)?;
        match quantity_literal(q) {
            Some(lit) => Some(lit),
            None => {
                failed = Some(path);
                None
            }
        }
    });
    if let Some(p) = failed {
        return Err(format!("the value of `{p}` cannot be written as a literal"));
    }
    Ok((n > 0).then(|| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_read_back_exactly() {
        for q in [
            Quantity::mm(12.5),
            Quantity::deg(30.0),
            Quantity::scalar(0.1),
            Quantity::mm(-1.0 / 3.0),
            Quantity::from_base(7850.0, Dimension::DENSITY),
        ] {
            let e = quantity_literal(q).expect("literal");
            let back = e.evaluate(&()).expect("eval");
            assert_eq!(back.dimension(), q.dimension(), "{e}");
            assert!((back.base_value() - q.base_value()).abs() < 1e-12, "{e}");
        }
    }

    #[test]
    fn inline_replaces_only_the_named_references() {
        let out =
            inline_references("L / 2 + W", |p| (p == "L").then(|| Quantity::mm(80.0))).expect("ok");
        assert_eq!(out.as_deref(), Some("80 mm / 2 + W"));
        assert_eq!(inline_references("W", |_| None).expect("ok"), None);
    }

    #[test]
    fn edit_distance() {
        assert_eq!(distance("Width", "width"), 0);
        assert_eq!(distance("Lenght", "Length"), 2);
        assert_eq!(distance("", "ab"), 2);
    }
}
