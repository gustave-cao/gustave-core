//! Named dimensions of a sketch, usable by the other dimensions of the same sketch
//! (revue doc 19, lot I1, R-1702 ; ADR-0024).
//!
//! Conception (français) :
//! - le nom d'une cote est la propriété `dimname_<n>` (texte) de l'objet esquisse ; il est
//!   attribué au premier usage (`d1`, `d2`… : le premier libre) ou saisi ;
//! - dans les expressions des cotes de **cette** esquisse, un nom de cote déclaré passe
//!   avant les noms du document ; un nom non déclaré n'est jamais lu localement, si bien
//!   que les fichiers existants (où une cote peut viser un paramètre `d1`) se relisent à
//!   l'identique ;
//! - les cotes sont évaluées dans l'ordre de leurs dépendances (ordre des propriétés à
//!   dépendances égales : déterministe) ; un cycle ou une source qui est une cote de
//!   référence (mesurée) est une erreur codée ;
//! - supprimer une cote source remplace son nom par sa valeur dans les cotes qui en
//!   dépendaient (elles gardent leur valeur), comme la suppression d'un paramètre.

use crate::sketch::{edit, sketch_obj};
use gustave_api::{OpError, Registry, Risk, Session, TypedOp};
use gustave_document::{Document, Fault, Object, Outputs, Value, codes};
use gustave_sketch::{ConstraintId, Sketch};
use gustave_units::Quantity;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Property holding the name of dimension `n`.
pub fn name_key(n: u32) -> String {
    format!("dimname_{n}")
}

/// Declared dimension names of a sketch object: `(name, constraint)`, in property order.
pub fn dimension_names(o: &Object) -> Vec<(String, u32)> {
    o.props
        .iter()
        .filter_map(|(k, v)| {
            let n = k.strip_prefix("dimname_")?.parse().ok()?;
            match v {
                Value::Text(t) if !t.trim().is_empty() => Some((t.trim().to_string(), n)),
                _ => None,
            }
        })
        .collect()
}

/// Name of dimension `n` of a sketch object, if declared.
pub fn dimension_name(o: &Object, n: u32) -> Option<String> {
    match o.props.get(&name_key(n)) {
        Some(Value::Text(t)) if !t.trim().is_empty() => Some(t.trim().to_string()),
        _ => None,
    }
}

/// Single-segment references of an expression (candidate dimension names).
fn local_refs(src: &str) -> BTreeSet<String> {
    match gustave_expr::parse(src) {
        Ok(e) => e
            .references()
            .into_iter()
            .filter(|r| !r.contains('.'))
            .collect(),
        Err(_) => BTreeSet::new(),
    }
}

/// Names of dimensions of `o` that the expression of `dim_<n>` refers to.
fn refs_of(o: &Object, n: u32, names: &BTreeMap<String, u32>) -> Vec<(String, u32)> {
    match o.props.get(&format!("dim_{n}")) {
        Some(Value::Expr(src)) => local_refs(src)
            .into_iter()
            .filter_map(|r| names.get(&r).map(|c| (r, *c)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Why a name cannot be given to a dimension of `o` (other than `constraint`): already a
/// dimension of the sketch, a document object, or not a valid name.
pub fn name_refusal(doc: &Document, o: &Object, constraint: u32, name: &str) -> Option<Fault> {
    let refuse = |reason: &str, msg: String| {
        Some(
            Fault::new(codes::SKETCH_DIMENSION_NAME_TAKEN, msg)
                .with("name", name)
                .with("reason", reason),
        )
    };
    if !Object::is_valid_name(name) {
        return refuse("invalid", format!("`{name}` is not a valid dimension name"));
    }
    if dimension_names(o)
        .iter()
        .any(|(n, c)| n == name && *c != constraint)
    {
        return refuse(
            "taken",
            format!("another dimension of the sketch is already named `{name}`"),
        );
    }
    if doc.by_name(name).is_some() {
        return refuse(
            "object",
            format!("`{name}` is already the name of an object of the document"),
        );
    }
    None
}

/// First free automatic name (`d1`, `d2`…) for a dimension of `o`, skipping `reserved`
/// (names about to be given in the same operation).
pub fn auto_name(doc: &Document, o: &Object, reserved: &[String]) -> String {
    let taken: BTreeSet<String> = dimension_names(o)
        .into_iter()
        .map(|(n, _)| n)
        .chain(reserved.iter().cloned())
        .collect();
    (1u32..)
        .map(|k| format!("d{k}"))
        .find(|n| !taken.contains(n) && doc.by_name(n).is_none())
        .unwrap_or_else(|| "d".to_string())
}

/// Order in which the driving dimensions `dims` (constraint ids, property order) of `o`
/// are evaluated: every named dimension before the dimensions that use it. Fails on a
/// cycle or on a reference to a driven dimension.
pub(crate) fn evaluation_order(
    o: &Object,
    sketch: &Sketch,
    dims: &[u32],
) -> Result<Vec<u32>, Fault> {
    let names: BTreeMap<String, u32> = dimension_names(o)
        .into_iter()
        .filter(|(_, c)| sketch.constraint(ConstraintId(*c)).is_some())
        .collect();
    if names.is_empty() {
        return Ok(dims.to_vec());
    }
    let deps: BTreeMap<u32, Vec<(String, u32)>> =
        dims.iter().map(|n| (*n, refs_of(o, *n, &names))).collect();
    for n in dims {
        for (name, c) in &deps[n] {
            if sketch.is_driven(ConstraintId(*c)) {
                let key = format!("dim_{n}");
                return Err(Fault::new(
                    codes::SKETCH_DIMENSION_DRIVEN_SOURCE,
                    format!(
                        "{key}: `{name}` is a reference (driven) dimension; a measured value \
                         cannot drive another dimension"
                    ),
                )
                .with("key", key.as_str())
                .with("name", name.as_str()));
            }
        }
    }
    let pending: BTreeSet<u32> = dims.iter().copied().collect();
    let mut done: BTreeSet<u32> = BTreeSet::new();
    let mut order = Vec::with_capacity(dims.len());
    loop {
        let before = order.len();
        for n in dims {
            if done.contains(n) {
                continue;
            }
            // Une source sans valeur propre (cote sans propriété `dim_`) est déjà prête.
            let ready = deps[n]
                .iter()
                .all(|(_, c)| done.contains(c) || !pending.contains(c));
            if ready {
                done.insert(*n);
                order.push(*n);
            }
        }
        if order.len() == dims.len() {
            return Ok(order);
        }
        if order.len() == before {
            break;
        }
    }
    // Cycle : les cotes restantes (nommées quand elles le sont).
    let names_of: BTreeMap<u32, &String> = names.iter().map(|(n, c)| (*c, n)).collect();
    let cycle: Vec<String> = dims
        .iter()
        .filter(|n| !done.contains(n))
        .map(|n| {
            names_of
                .get(n)
                .map_or_else(|| format!("dim_{n}"), |s| (*s).clone())
        })
        .collect();
    Err(Fault::new(
        codes::SKETCH_DIMENSION_CYCLE,
        format!(
            "circular definition: dimensions {} are defined in terms of each other",
            cycle.join(", ")
        ),
    )
    .with("names", cycle))
}

/// Value of the named dimensions already evaluated, by name (`d1` → 80 mm).
pub(crate) fn locals(o: &Object, values: &BTreeMap<u32, Quantity>) -> BTreeMap<String, Quantity> {
    dimension_names(o)
        .into_iter()
        .filter_map(|(n, c)| values.get(&c).map(|q| (n, *q)))
        .collect()
}

/// Literal text of a dimension value (`80 mm`, `45 deg`), shortest exact form.
fn literal(q: &Quantity, angular: bool) -> String {
    if angular {
        format!("{} deg", q.base_value().to_degrees())
    } else {
        format!("{} mm", q.base_value())
    }
}

/// Property changes that unlink the dimensions `removed` of `o` (deleted with their
/// constraints): their names are dropped and, in every other dimension that used them,
/// the name is replaced by the value it had (`outputs`: the last evaluation of the
/// sketch). Returns the changes and the names unlinked that were in use.
pub fn unlink_removed(
    o: &Object,
    outputs: Option<&Outputs>,
    sketch: &Sketch,
    removed: &BTreeSet<u32>,
) -> (Vec<(String, Option<Value>)>, Vec<String>) {
    let mut props = Vec::new();
    let mut unlinked = Vec::new();
    let gone: BTreeMap<String, u32> = dimension_names(o)
        .into_iter()
        .filter(|(_, c)| removed.contains(c))
        .collect();
    for c in gone.values() {
        props.push((name_key(*c), None));
    }
    if gone.is_empty() {
        return (props, unlinked);
    }
    for (k, v) in &o.props {
        let Some(n) = k.strip_prefix("dim_").and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if removed.contains(&n) {
            continue;
        }
        let Value::Expr(src) = v else { continue };
        let Ok(mut e) = gustave_expr::parse(src) else {
            continue;
        };
        let mut used = Vec::new();
        let count = e.replace_references(&mut |p| {
            let name = p.to_string();
            let c = *gone.get(&name)?;
            let q = outputs
                .and_then(|out| out.get(&format!("dim_{c}")))
                .and_then(Value::as_quantity)?;
            let angular = sketch
                .constraint(ConstraintId(c))
                .is_some_and(gustave_sketch::Constraint::is_angular);
            used.push(name);
            gustave_expr::parse(&literal(&q, angular)).ok()
        });
        if count > 0 {
            props.push((k.clone(), Some(Value::Expr(e.to_string()))));
            unlinked.extend(used);
        }
    }
    unlinked.sort();
    unlinked.dedup();
    (props, unlinked)
}

/// Names of the dimensions of `o` that use the dimension named `name` (sorted keys).
pub fn users_of(o: &Object, name: &str) -> Vec<String> {
    let mut out: Vec<String> = o
        .props
        .iter()
        .filter_map(|(k, v)| {
            k.strip_prefix("dim_")?;
            match v {
                Value::Expr(src) if local_refs(src).contains(name) => Some(k.clone()),
                _ => None,
            }
        })
        .collect();
    out.sort();
    out
}

/// Parameters of `sketch.name_dimension`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NameDimensionParams {
    /// Sketch name.
    pub sketch: String,
    /// Constraint id of the dimension.
    pub constraint: u32,
    /// New name; absent: the dimension keeps its name, or gets the first free `d1`, `d2`…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A dimension name given with a drawn shape or a new dimension (`sketch.draw`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DimensionName {
    /// Constraint id of the (existing) dimension.
    pub constraint: u32,
    /// Its name.
    pub name: String,
}

/// Checks the names to give to existing dimensions of sketch `o` in one operation.
pub(crate) fn check_names(
    doc: &Document,
    o: &Object,
    sketch: &Sketch,
    names: &[DimensionName],
) -> Result<(), OpError> {
    for (i, n) in names.iter().enumerate() {
        let c = sketch
            .constraint(ConstraintId(n.constraint))
            .ok_or_else(|| OpError::failed(format!("no constraint {}", n.constraint)))?;
        if c.value().is_none() {
            return Err(OpError::failed(format!(
                "constraint {} is not a dimension",
                n.constraint
            )));
        }
        if dimension_name(o, n.constraint).as_deref() == Some(n.name.as_str()) {
            continue;
        }
        if let Some(f) = name_refusal(doc, o, n.constraint, &n.name) {
            return Err(OpError::Failed(f));
        }
        if names[..i].iter().any(|m| m.name == n.name) {
            return Err(OpError::Failed(
                Fault::new(
                    codes::SKETCH_DIMENSION_NAME_TAKEN,
                    format!("`{}` given twice", n.name),
                )
                .with("name", n.name.as_str())
                .with("reason", "taken"),
            ));
        }
    }
    Ok(())
}

fn name_dimension(s: &mut Session, p: NameDimensionParams) -> Result<serde_json::Value, OpError> {
    s.doc.recompute(&s.features);
    let (id, sketch) = sketch_obj(s, &p.sketch)?;
    let o = s
        .doc
        .get(id)
        .cloned()
        .ok_or_else(|| OpError::failed("sketch vanished"))?;
    let current = dimension_name(&o, p.constraint);
    let name = match (&p.name, &current) {
        (Some(n), _) => n.trim().to_string(),
        (None, Some(c)) => {
            return Ok(json!({"constraint": p.constraint, "name": c}));
        }
        (None, None) => auto_name(&s.doc, &o, &[]),
    };
    if current.as_deref() == Some(name.as_str()) {
        return Ok(json!({"constraint": p.constraint, "name": name}));
    }
    let wanted = [DimensionName {
        constraint: p.constraint,
        name: name.clone(),
    }];
    check_names(&s.doc, &o, &sketch, &wanted)?;
    // Renommage : les cotes qui utilisaient l'ancien nom prennent le nouveau.
    let mut renamed = Vec::new();
    if let Some(old) = &current {
        for (k, v) in &o.props {
            if !k.starts_with("dim_") {
                continue;
            }
            let Value::Expr(src) = v else { continue };
            let Ok(mut e) = gustave_expr::parse(src) else {
                continue;
            };
            if e.rename_reference(old, &name).unwrap_or(0) > 0 {
                renamed.push((k.clone(), Some(Value::Expr(e.to_string()))));
            }
        }
    }
    let key = name_key(p.constraint);
    let value = Value::Text(name.clone());
    edit(s, &p.sketch, "Name dimension", |_, props| {
        props.push((key, Some(value)));
        props.extend(renamed);
        Ok(())
    })?;
    Ok(json!({"constraint": p.constraint, "name": name}))
}

/// Registers `sketch.name_dimension`.
pub fn register_ref_ops(r: &mut Registry) {
    r.register(TypedOp::new(
        "sketch.name_dimension",
        "Name a sketch dimension",
        "Gives a name to a dimension of a sketch so that the other dimensions of the same \
         sketch can use it in their values (e.g. a circle centred at `d1/2` of a width \
         named `d1`). Without `name`, the dimension keeps its name or gets the first free \
         `d1`, `d2`…; renaming updates the dimensions that used the old name. A name must \
         be a valid identifier, not used by another dimension of the sketch nor by an \
         object of the document (code `sketch.dimension_name_taken`). Inside a sketch, a \
         dimension name comes before a document parameter of the same name; deleting a \
         named dimension replaces its name by its value where it was used.",
        Risk::Write,
        vec![
            (
                "Name dimension 12 automatically",
                json!({"sketch": "Profile", "constraint": 12}),
            ),
            (
                "Name the width",
                json!({"sketch": "Profile", "constraint": 12, "name": "largeur"}),
            ),
        ],
        name_dimension,
    ));
}

#[cfg(test)]
#[path = "sketch_refs_tests.rs"]
mod tests;
