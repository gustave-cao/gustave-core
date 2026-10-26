//! Editing operations behind the interactive sketch tools: smart dimension
//! (`sketch.dimension`), dimension placement (`sketch.dimension.place`), driving / driven
//! toggle (`sketch.set_driven`), multi-selection constraints (`sketch.constrain`) and
//! deletion of several entities and dimensions at once (`sketch.delete`).
//!
//! Choix de conception :
//! - **Cote intelligente** : `sketch.dimension` déduit la cote de la sélection (une ligne →
//!   longueur, deux points → distance, point + ligne → distance point-ligne, deux lignes →
//!   distance si parallèles, angle sinon, cercle → diamètre, arc → rayon ; un cercle ou un
//!   arc associé à un point ou une ligne compte pour son centre ; une ligne et sa propre
//!   extrémité → longueur de la ligne). Les distances bord à bord d'un cercle
//!   (`min_distance`, `max_distance`) et l'angle (inclinaison d'une ligne, ouverture d'un
//!   arc, secteur entre deux lignes selon leur ordre) se demandent par `kind`. Sans valeur, la cote prend
//!   la mesure courante (rien ne bouge) ; avec une valeur (nombre, quantité, expression ou
//!   nom de paramètre), elle est **pilotante** et déplace la géométrie, le tout en une
//!   seule transaction.
//! - **Sur-contrainte** : une cote déjà déterminée par les autres contraintes (redondante
//!   ou contradictoire) est refusée avec un message qui commence par `over-constrained`,
//!   et `"driven": true` l'ajoute comme **cote pilotée** (de référence) : elle reste dans
//!   la liste des contraintes de l'esquisse (identifiant stable, affichage), hors des
//!   équations, et sa valeur suit la géométrie (`Sketch::set_driven`).
//! - **Placement** : la position du texte de cote est enregistrée dans la propriété
//!   `dimpos_<n>` de l'objet esquisse, comme un décalage (mm) depuis l'ancre de la cote
//!   (`Sketch::dimension_anchor`) : la cote suit la géométrie quand elle bouge.
//! - Une opération = une transaction = une étape d'annulation, y compris pour les
//!   suppressions et contraintes multiples.

use crate::sketch::{
    check_solvable, constraint_dimension, dim_source, dim_value, edit, eval_in, sk, sketch_obj,
    solve_checked,
};
use gustave_api::{Created, OpError, Registry, Risk, Session, TypedOp};
use gustave_document::{Fault, ObjectState, Value, codes};
use gustave_math::Point2;
use gustave_sketch::{
    ArcId, CircleId, CircularId, Constraint, ConstraintId, EdgeTarget, EntityId, EntityKind,
    LineId, PointId, Sketch, SketchStatus, SolveReport,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

/// Kind of dimension asked for by `sketch.dimension`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionKind {
    /// Deduced from the selection.
    #[default]
    Auto,
    /// Aligned distance (length of a line, distance between points).
    Distance,
    /// Horizontal distance.
    Horizontal,
    /// Vertical distance.
    Vertical,
    /// Angle between two lines, inclination of one line, sweep of an arc.
    Angle,
    /// Radius of a circle or arc.
    Radius,
    /// Diameter of a circle or arc.
    Diameter,
    /// Distance from the nearest edge of a circle or arc (to a point, a line or the
    /// nearest edge of another circle or arc).
    MinDistance,
    /// Distance from the farthest edge of a circle or arc (to a point, a line or the
    /// farthest edge of another circle or arc).
    MaxDistance,
    /// Developed length of an arc (revue doc 19, vague de contrôle, R-1121).
    ArcLength,
}

/// Parameters of `sketch.dimension`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DimensionParams {
    /// Sketch name.
    pub sketch: String,
    /// Selected entities (1 or 2 ids: points, lines, circles, arcs).
    pub entities: Vec<u32>,
    /// Kind of dimension (`auto` by default).
    #[serde(default, skip_serializing_if = "is_auto")]
    pub kind: DimensionKind,
    /// Driving value: number (mm / deg), quantity, expression or parameter name. Omitted:
    /// the current measurement (nothing moves).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Add a driven (reference) dimension: measured, never moves the geometry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub driven: bool,
    /// Position `[x, y]` of the dimension text (mm, sketch coordinates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
}

fn is_auto(k: &DimensionKind) -> bool {
    *k == DimensionKind::Auto
}

impl DimensionParams {
    /// Parameters as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Result of `sketch.dimension`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DimensionResult {
    /// Id of the new dimensional constraint.
    pub constraint: u32,
    /// The constraint (solver form).
    #[schemars(with = "serde_json::Value")]
    pub definition: Constraint,
    /// Driving expression (`dim_<n>`), or the measured value of a driven dimension.
    pub value: String,
    /// `true` for a driven (reference) dimension.
    pub driven: bool,
    /// Everything created (uniform form).
    #[serde(default)]
    pub created: Vec<Created>,
}

#[derive(Debug, Clone, Copy)]
enum Sel {
    Point(PointId),
    Line(LineId),
    Circular(CircularId),
}

fn classify(s: &Sketch, id: u32) -> Result<Sel, String> {
    let e = s
        .entity(EntityId(id))
        .ok_or_else(|| format!("no entity {id}"))?;
    Ok(match e.kind {
        EntityKind::Point { .. } => Sel::Point(PointId(EntityId(id))),
        EntityKind::Line { .. } => Sel::Line(LineId(EntityId(id))),
        EntityKind::Circle { .. } => Sel::Circular(CircularId::Circle(CircleId(EntityId(id)))),
        EntityKind::Arc { .. } => Sel::Circular(CircularId::Arc(ArcId(EntityId(id)))),
    })
}

fn center(s: &Sketch, c: CircularId) -> Option<PointId> {
    match c {
        CircularId::Circle(id) => s.circle_parts(id).ok().map(|(p, _)| p),
        CircularId::Arc(id) => s.arc_points(id).ok().map(|(p, _, _)| p),
    }
}

/// Orders two points so that the signed horizontal (`x = true`) or vertical distance
/// from the first to the second is non-negative.
fn ordered(s: &Sketch, a: PointId, b: PointId, x: bool) -> (PointId, PointId) {
    let (pa, pb) = (s.point(a).ok(), s.point(b).ok());
    match (pa, pb) {
        (Some(pa), Some(pb)) if (if x { pb.x < pa.x } else { pb.y < pa.y }) => (b, a),
        _ => (a, b),
    }
}

fn points_dim(
    s: &Sketch,
    a: PointId,
    b: PointId,
    kind: DimensionKind,
) -> Result<Constraint, String> {
    Ok(match kind {
        DimensionKind::Auto | DimensionKind::Distance => Constraint::Distance { a, b, value: 0.0 },
        DimensionKind::Horizontal => {
            let (a, b) = ordered(s, a, b, true);
            Constraint::HorizontalDistance { a, b, value: 0.0 }
        }
        DimensionKind::Vertical => {
            let (a, b) = ordered(s, a, b, false);
            Constraint::VerticalDistance { a, b, value: 0.0 }
        }
        k => return Err(format!("a {k:?} dimension does not apply to two points")),
    })
}

/// The dimensional constraint (value still to measure) a selection of 1 or 2 entities
/// calls for.
pub fn infer_dimension(
    s: &Sketch,
    entities: &[u32],
    kind: DimensionKind,
) -> Result<Constraint, String> {
    use DimensionKind as K;
    let sel = entities
        .iter()
        .map(|id| classify(s, *id))
        .collect::<Result<Vec<_>, _>>()?;
    // Un cercle associé à autre chose compte pour son centre.
    let as_point = |x: Sel| -> Option<PointId> {
        match x {
            Sel::Point(p) => Some(p),
            Sel::Circular(c) => center(s, c),
            Sel::Line(_) => None,
        }
    };
    match sel.as_slice() {
        [Sel::Line(l)] => {
            let (a, b) = s.line_points(*l).map_err(|e| e.to_string())?;
            match kind {
                K::Angle => Ok(Constraint::Inclination {
                    line: *l,
                    value: 0.0,
                }),
                _ => points_dim(s, a, b, kind),
            }
        }
        [Sel::Circular(c)] => Ok(match (kind, c) {
            (K::Radius, _) | (K::Auto, CircularId::Arc(_)) => Constraint::Radius {
                circle: *c,
                value: 1.0,
            },
            (K::Diameter, _) | (K::Auto, CircularId::Circle(_)) => Constraint::Diameter {
                circle: *c,
                value: 1.0,
            },
            (K::Angle, CircularId::Arc(arc)) => Constraint::ArcAngle {
                arc: *arc,
                value: 1.0,
            },
            (K::ArcLength, CircularId::Arc(arc)) => Constraint::ArcLength {
                arc: *arc,
                value: 1.0,
            },
            (k, _) => return Err(format!("a {k:?} dimension does not apply to a circle")),
        }),
        [Sel::Point(_)] => Err("select a second point, a line or a circle".into()),
        [Sel::Line(a), Sel::Line(b)] => {
            let (da, db) = (
                s.line_direction(*a).map_err(|e| e.to_string())?,
                s.line_direction(*b).map_err(|e| e.to_string())?,
            );
            let parallel = match (da, db) {
                (Some(u), Some(w)) => (u.x * w.y - u.y * w.x).abs() < 1e-9,
                _ => false,
            };
            match kind {
                K::Angle => Ok(Constraint::Angle {
                    a: *a,
                    b: *b,
                    value: 0.0,
                }),
                K::Auto | K::Distance if parallel => {
                    let (p, _) = s.line_points(*a).map_err(|e| e.to_string())?;
                    Ok(Constraint::PointLineDistance {
                        point: p,
                        line: *b,
                        value: 0.0,
                    })
                }
                K::Auto => Ok(Constraint::Angle {
                    a: *a,
                    b: *b,
                    value: 0.0,
                }),
                k => Err(format!(
                    "a {k:?} dimension between two non-parallel lines is not supported"
                )),
            }
        }
        [x, Sel::Line(l)] | [Sel::Line(l), x] => {
            // Une ligne et sa propre extrémité : la longueur de la ligne (R-117), jamais
            // une distance point-ligne nulle.
            let (start, end) = s.line_points(*l).map_err(|e| e.to_string())?;
            if let Sel::Point(p) = x {
                if *p == start || *p == end {
                    return points_dim(s, start, end, kind);
                }
            }
            if let (Sel::Circular(c), K::MinDistance | K::MaxDistance) = (x, kind) {
                return Ok(Constraint::EdgeDistance {
                    circle: *c,
                    to: EdgeTarget::Line(*l),
                    max: kind == K::MaxDistance,
                    value: 0.0,
                });
            }
            let p = as_point(*x).ok_or("unsupported selection")?;
            match kind {
                K::Auto | K::Distance => Ok(Constraint::PointLineDistance {
                    point: p,
                    line: *l,
                    value: 0.0,
                }),
                k => Err(format!(
                    "a {k:?} dimension between a point and a line is not supported"
                )),
            }
        }
        [x, y] if matches!(kind, K::MinDistance | K::MaxDistance) => {
            let (circle, other) = match (x, y) {
                (Sel::Circular(c), o) | (o, Sel::Circular(c)) => (*c, *o),
                _ => return Err("an edge distance needs a circle or an arc".into()),
            };
            let to = match other {
                Sel::Point(p) => EdgeTarget::Point(p),
                Sel::Circular(o) => EdgeTarget::Circle(o),
                Sel::Line(l) => EdgeTarget::Line(l),
            };
            Ok(Constraint::EdgeDistance {
                circle,
                to,
                max: kind == K::MaxDistance,
                value: 0.0,
            })
        }
        [x, y] => {
            let (a, b) = (
                as_point(*x).ok_or("unsupported selection")?,
                as_point(*y).ok_or("unsupported selection")?,
            );
            if a == b {
                return Err("the two selected items are the same point".into());
            }
            points_dim(s, a, b, kind)
        }
        [] => Err("select what to dimension".into()),
        _ => Err("select at most two items to dimension".into()),
    }
}

/// Number of redundant or conflicting constraints reported by a solve.
fn dependencies(r: &SolveReport) -> usize {
    match &r.status {
        SketchStatus::OverConstrained {
            redundant,
            conflicting,
        } => redundant.len() + conflicting.len(),
        _ => 0,
    }
}

fn round6(v: f64) -> f64 {
    let r = (v * 1e6).round() / 1e6;
    if r == 0.0 { 0.0 } else { r }
}

fn trim(v: f64) -> String {
    let s = format!("{:.6}", round6(v));
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Text of a measured value: `40 mm`, `30 deg` (rounded to 1e-6).
pub fn measured_text(v: f64, angular: bool) -> String {
    if angular {
        format!("{} deg", trim(v.to_degrees()))
    } else {
        format!("{} mm", trim(v))
    }
}

fn placement(s: &Sketch, c: &Constraint, at: [f64; 2]) -> Result<Value, OpError> {
    if !(at[0].is_finite() && at[1].is_finite()) {
        return Err(OpError::failed("non-finite dimension position"));
    }
    let anchor = s
        .dimension_anchor(c)
        .ok_or_else(|| OpError::failed("this dimension has no anchor"))?;
    Ok(Value::Json(json!([
        round6(at[0] - anchor.x),
        round6(at[1] - anchor.y)
    ])))
}

/// Error of a dimension already determined by the other constraints
/// ([`codes::SKETCH_OVER_CONSTRAINED`]; the parameters of `cause`, when given, are kept).
fn over_constrained(detail: &str, cause: Option<Fault>) -> OpError {
    let message = format!(
        "over-constrained: this dimension is already determined by the other constraints \
         ({detail}); pass \"driven\": true to add it as a driven (reference) dimension"
    );
    OpError::Failed(match cause {
        Some(f) => Fault {
            code: codes::SKETCH_OVER_CONSTRAINED.into(),
            message,
            ..f
        },
        None => Fault::new(codes::SKETCH_OVER_CONSTRAINED, message),
    })
}

/// Checks that adding the driving dimension `c` (property `key` = `value`) keeps the sketch
/// solvable and adds no redundancy.
fn check_driving(
    s: &mut Session,
    sketch_name: &str,
    sketch: &Sketch,
    c: &Constraint,
    value: &Value,
    replace: Option<ConstraintId>,
) -> Result<(), OpError> {
    let (id, _) = sketch_obj(s, sketch_name)?;
    if matches!(s.doc.state(id), ObjectState::Error(_)) {
        return Ok(());
    }
    let object = s
        .doc
        .get(id)
        .cloned()
        .ok_or_else(|| OpError::failed("sketch vanished"))?;
    let mut before = sketch.clone();
    let r0 = solve_checked(&mut before, &object, |v, l| eval_in(&s.doc, v, l))
        .map(|(r, _)| dependencies(&r))
        .unwrap_or(0);
    let mut trial = sketch.clone();
    let cid = match replace {
        Some(cid) => {
            trial.set_driven(cid, false).map_err(sk)?;
            cid
        }
        None => trial.add_constraint(c.clone()).map_err(sk)?,
    };
    let mut obj = object.clone();
    obj.props.insert(format!("dim_{}", cid.0), value.clone());
    match solve_checked(&mut trial, &obj, |v, l| eval_in(&s.doc, v, l)) {
        Err(f) if f.is(codes::SKETCH_OVER_CONSTRAINED) => {
            let detail = f.message.clone();
            Err(over_constrained(&detail, Some(f)))
        }
        Err(m) => Err(OpError::failed(m)),
        Ok((r, _)) if dependencies(&r) > r0 => Err(over_constrained("redundant", None)),
        Ok(_) => Ok(()),
    }
}

fn dimension(s: &mut Session, p: DimensionParams) -> Result<DimensionResult, OpError> {
    s.doc.recompute(&s.features);
    let (_, sketch) = sketch_obj(s, &p.sketch)?;
    let mut c = infer_dimension(&sketch, &p.entities, p.kind)
        .map_err(|m| OpError::invalid("sketch.dimension", m))?;
    let measured = sketch
        .measure(&c)
        .ok_or_else(|| OpError::failed("cannot measure this dimension"))?;
    if matches!(c, Constraint::Radius { .. } | Constraint::Diameter { .. }) && measured <= 0.0 {
        return Err(OpError::failed("degenerate circle"));
    }
    let angular = c.is_angular();
    if let Some(v) = gustave_sketch_value_mut(&mut c) {
        *v = measured;
    }
    let text = match (&p.value, p.driven) {
        (Some(v), false) => dim_source(v, angular),
        _ => measured_text(measured, angular),
    };
    if p.value.is_some() && p.driven {
        return Err(OpError::invalid(
            "sketch.dimension",
            "a driven dimension takes no value (it is measured)",
        ));
    }
    if !p.driven {
        check_driving(s, &p.sketch, &sketch, &c, &dim_value(&text), None)?;
    }
    let def = c.clone();
    let at = p.at;
    let driven = p.driven;
    let value_text = text.clone();
    let (constraint, created) = edit(s, &p.sketch, "Add dimension", |sk_, props| {
        let id = sk_.add_constraint(c).map_err(sk)?;
        if driven {
            sk_.set_driven(id, true).map_err(sk)?;
        } else {
            props.push((format!("dim_{}", id.0), Some(dim_value(&value_text))));
        }
        if let Some(at) = at {
            let c = sk_.constraint(id).cloned().unwrap_or(def.clone());
            props.push((format!("dimpos_{}", id.0), Some(placement(sk_, &c, at)?)));
        }
        Ok(id.0)
    })?;
    Ok(DimensionResult {
        constraint,
        definition: def,
        value: text,
        driven,
        created,
    })
}

/// Mutable dimension value (the solver's accessor is private to `gustave-sketch`).
fn gustave_sketch_value_mut(c: &mut Constraint) -> Option<&mut f64> {
    match c {
        Constraint::Distance { value, .. }
        | Constraint::PointLineDistance { value, .. }
        | Constraint::HorizontalDistance { value, .. }
        | Constraint::VerticalDistance { value, .. }
        | Constraint::Angle { value, .. }
        | Constraint::Radius { value, .. }
        | Constraint::Diameter { value, .. }
        | Constraint::Inclination { value, .. }
        | Constraint::ArcAngle { value, .. }
        | Constraint::ArcLength { value, .. }
        | Constraint::EdgeDistance { value, .. } => Some(value),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
struct PlaceParams {
    /// Sketch name.
    sketch: String,
    /// Dimension (constraint id).
    constraint: u32,
    /// New position `[x, y]` of the dimension text (mm, sketch coordinates).
    at: [f64; 2],
}

/// Parameters of `sketch.set_driven`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetDrivenParams {
    /// Sketch name.
    pub sketch: String,
    /// Dimension (constraint id).
    pub constraint: u32,
    /// `true`: driven (reference, measured); `false`: driving.
    pub driven: bool,
    /// Driving value when `driven` is false (default: the current measurement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Parameters of `sketch.delete`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteParams {
    /// Sketch name.
    pub sketch: String,
    /// Entities to delete (points, lines, circles, arcs). Deleting a point also deletes
    /// the curves built on it; deleting a curve deletes its points unless another entity
    /// uses them.
    #[serde(default)]
    pub entities: Vec<u32>,
    /// Constraints (and dimensions) to delete.
    #[serde(default)]
    pub constraints: Vec<u32>,
}

impl DeleteParams {
    /// Parameters as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Result of `sketch.delete`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteResult {
    /// Deleted entities.
    pub entities: Vec<u32>,
    /// Deleted constraints (explicitly or because their entities went away).
    pub constraints: Vec<u32>,
    /// Names of deleted dimensions that other dimensions used: their name was replaced
    /// by the value it had (revue doc 19, lot I1, ADR-0024).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlinked: Vec<String>,
}

/// Constraint kinds applied to a selection by `sketch.constrain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConstrainKind {
    /// Every selected line horizontal.
    Horizontal,
    /// Every selected line vertical.
    Vertical,
    /// Lines parallel to the first one.
    Parallel,
    /// Lines perpendicular to the first one.
    Perpendicular,
    /// Lines of equal length, or circles / arcs of equal radius (to the first one).
    Equal,
    /// Points coincident with the first one, or a point on a line / circle.
    Coincident,
    /// A line tangent to a circle / arc, or two circles / arcs tangent.
    Tangent,
    /// A point at the middle of a line.
    Midpoint,
    /// Two points symmetric about a line.
    Symmetric,
    /// Selected points (and points of selected curves) fixed where they are.
    Fix,
}

/// Parameters of `sketch.constrain`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConstrainParams {
    /// Sketch name.
    pub sketch: String,
    /// Kind of constraint.
    pub kind: ConstrainKind,
    /// Selected entities, in selection order.
    pub entities: Vec<u32>,
}

impl ConstrainParams {
    /// Parameters as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// The constraints `kind` adds to a selection (in order, without duplicates of existing
/// ones). Pure: used by the operation and by the interface to know which kinds apply.
pub fn constraints_for(
    s: &Sketch,
    kind: ConstrainKind,
    entities: &[u32],
) -> Result<Vec<Constraint>, String> {
    let mut out = constraint_candidates(s, kind, entities)?;
    // Pas de doublon d'une contrainte déjà présente.
    out.retain(|c| !s.constraints().any(|(_, x)| x == c));
    if out.is_empty() {
        return Err("these constraints are already there".into());
    }
    Ok(out)
}

/// The constraints `kind` makes of a selection, existing ones included: `Err` only when
/// the selection does not fit the kind. The interface tells a wrong selection from a
/// constraint already there with it (revue doc 19, vague de contrôle, R-1114).
pub fn constraint_candidates(
    s: &Sketch,
    kind: ConstrainKind,
    entities: &[u32],
) -> Result<Vec<Constraint>, String> {
    use ConstrainKind as K;
    let sel = entities
        .iter()
        .map(|id| classify(s, *id))
        .collect::<Result<Vec<_>, _>>()?;
    let points: Vec<PointId> = sel
        .iter()
        .filter_map(|x| match x {
            Sel::Point(p) => Some(*p),
            _ => None,
        })
        .collect();
    let lines: Vec<LineId> = sel
        .iter()
        .filter_map(|x| match x {
            Sel::Line(l) => Some(*l),
            _ => None,
        })
        .collect();
    let circles: Vec<CircularId> = sel
        .iter()
        .filter_map(|x| match x {
            Sel::Circular(c) => Some(*c),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    let pairs = |n: usize| (1..n).map(|i| (0, i));
    match kind {
        K::Horizontal | K::Vertical => {
            if lines.is_empty() {
                return Err("select one or more lines".into());
            }
            for &line in &lines {
                out.push(if kind == K::Horizontal {
                    Constraint::Horizontal { line }
                } else {
                    Constraint::Vertical { line }
                });
            }
        }
        K::Parallel | K::Perpendicular => {
            if lines.len() < 2 {
                return Err("select two or more lines".into());
            }
            for (i, j) in pairs(lines.len()) {
                let (a, b) = (lines[i], lines[j]);
                out.push(if kind == K::Parallel {
                    Constraint::Parallel { a, b }
                } else {
                    Constraint::Perpendicular { a, b }
                });
            }
        }
        K::Equal => {
            if lines.len() >= 2 {
                for (i, j) in pairs(lines.len()) {
                    out.push(Constraint::EqualLength {
                        a: lines[i],
                        b: lines[j],
                    });
                }
            }
            if circles.len() >= 2 {
                for (i, j) in pairs(circles.len()) {
                    out.push(Constraint::EqualRadius {
                        a: circles[i],
                        b: circles[j],
                    });
                }
            }
            if out.is_empty() {
                return Err("select two or more lines, or two or more circles / arcs".into());
            }
        }
        K::Coincident => match (points.as_slice(), lines.as_slice(), circles.as_slice()) {
            (ps, [], []) if ps.len() >= 2 => {
                for (i, j) in pairs(ps.len()) {
                    out.push(Constraint::Coincident { a: ps[i], b: ps[j] });
                }
            }
            ([p], [l], []) => out.push(Constraint::PointOnLine {
                point: *p,
                line: *l,
            }),
            ([p], [], [c]) => out.push(Constraint::PointOnCircle {
                point: *p,
                circle: *c,
            }),
            _ => return Err("select two points, or a point and a line / circle".into()),
        },
        K::Tangent => match (lines.as_slice(), circles.as_slice()) {
            ([l], [c]) if points.is_empty() => out.push(Constraint::TangentLineCircle {
                line: *l,
                circle: *c,
            }),
            ([], [a, b]) if points.is_empty() => out.push(Constraint::TangentCircles {
                a: *a,
                b: *b,
                internal: false,
            }),
            _ => return Err("select a line and a circle, or two circles".into()),
        },
        K::Midpoint => match (points.as_slice(), lines.as_slice()) {
            ([p], [l]) if circles.is_empty() => out.push(Constraint::Midpoint {
                point: *p,
                line: *l,
            }),
            _ => return Err("select a point and a line".into()),
        },
        K::Symmetric => match (points.as_slice(), lines.as_slice()) {
            ([a, b], [l]) if circles.is_empty() => out.push(Constraint::Symmetric {
                a: *a,
                b: *b,
                axis: *l,
            }),
            _ => return Err("select two points and a line".into()),
        },
        K::Fix => {
            let mut fixed: BTreeSet<u32> = points.iter().map(|p| p.0.0).collect();
            for x in &sel {
                if let Some(e) = s.entity(match x {
                    Sel::Line(l) => l.0,
                    Sel::Circular(c) => c.entity(),
                    Sel::Point(p) => p.0,
                }) {
                    fixed.extend(e.referenced_points().iter().map(|p| p.0.0));
                }
            }
            if fixed.is_empty() {
                return Err("select points or curves to fix".into());
            }
            for id in fixed {
                let point = PointId(EntityId(id));
                let at = s.point(point).map_err(|e| e.to_string())?;
                out.push(Constraint::Fixed {
                    point,
                    at: Point2::new(round6(at.x), round6(at.y)),
                });
            }
        }
    }
    out.dedup();
    Ok(out)
}

/// Entities removed with `ids`: curves built on a removed point, then points of removed
/// curves that nothing else uses.
fn deletion_set(s: &Sketch, ids: &[u32]) -> Result<BTreeSet<u32>, String> {
    let mut set = BTreeSet::new();
    for id in ids {
        let e = s
            .entity(EntityId(*id))
            .ok_or_else(|| format!("no entity {id}"))?;
        // Références externes (origine, axes, arêtes projetées) : jamais supprimées par
        // l'utilisateur, ignorées dans une sélection mêlée (revue doc 19, R-102).
        if !e.is_external() {
            set.insert(*id);
        }
    }
    // Courbes construites sur un point supprimé.
    for (eid, e) in s.entities() {
        if e.referenced_points().iter().any(|p| set.contains(&p.0.0)) {
            set.insert(eid.0);
        }
    }
    // Points des courbes supprimées que plus rien n'utilise.
    let curves: Vec<u32> = set
        .iter()
        .copied()
        .filter(|id| {
            s.entity(EntityId(*id))
                .is_some_and(|e| !matches!(e.kind, EntityKind::Point { .. }))
        })
        .collect();
    for c in curves {
        if let Some(e) = s.entity(EntityId(c)) {
            for p in e.referenced_points() {
                let used = s
                    .entities()
                    .any(|(eid, x)| !set.contains(&eid.0) && x.references(p.0));
                if !used {
                    set.insert(p.0.0);
                }
            }
        }
    }
    Ok(set)
}

fn delete(s: &mut Session, p: DeleteParams) -> Result<DeleteResult, OpError> {
    if p.entities.is_empty() && p.constraints.is_empty() {
        return Err(OpError::invalid("sketch.delete", "nothing to delete"));
    }
    s.doc.recompute(&s.features);
    let (_, sketch) = sketch_obj(s, &p.sketch)?;
    // Seules des références externes sélectionnées : refus explicite (revue doc 19).
    if let Some(first) = p.entities.first() {
        if p.entities
            .iter()
            .all(|id| sketch.is_external(EntityId(*id)))
        {
            return Err(crate::sketch_draw::reference_refused(
                "sketch.delete",
                *first,
            ));
        }
    }
    let set =
        deletion_set(&sketch, &p.entities).map_err(|m| OpError::invalid("sketch.delete", m))?;
    for c in &p.constraints {
        if sketch.constraint(ConstraintId(*c)).is_none() {
            return Err(OpError::invalid(
                "sketch.delete",
                format!("no constraint {c}"),
            ));
        }
    }
    let label = "Delete";
    // Cotes nommées supprimées : leurs utilisatrices gardent la valeur (lot I1).
    let object = s.doc.resolve(&p.sketch)?.clone();
    let outputs = s.doc.outputs(object.id).cloned();
    edit(s, &p.sketch, label, |sk_, props| {
        let mut removed: BTreeSet<u32> = BTreeSet::new();
        for c in &p.constraints {
            sk_.remove_constraint(ConstraintId(*c)).map_err(sk)?;
            removed.insert(*c);
        }
        // Courbes d'abord, puis les points.
        let (points, curves): (Vec<u32>, Vec<u32>) = set.iter().partition(|id| {
            sk_.entity(EntityId(**id))
                .is_some_and(|e| matches!(e.kind, EntityKind::Point { .. }))
        });
        for id in curves.iter().chain(points.iter()) {
            for c in sk_.remove_entity(EntityId(*id)).map_err(sk)? {
                removed.insert(c.0);
            }
        }
        for c in &removed {
            props.push((format!("dim_{c}"), None));
            props.push((format!("dimpos_{c}"), None));
        }
        let (unlink, unlinked) =
            crate::sketch_refs::unlink_removed(&object, outputs.as_ref(), &sketch, &removed);
        props.extend(unlink);
        Ok(DeleteResult {
            entities: set.iter().copied().collect(),
            constraints: removed.into_iter().collect(),
            unlinked,
        })
    })
    .map(|(r, _)| r)
}

fn set_driven(s: &mut Session, p: SetDrivenParams) -> Result<serde_json::Value, OpError> {
    s.doc.recompute(&s.features);
    let (_, sketch) = sketch_obj(s, &p.sketch)?;
    let cid = ConstraintId(p.constraint);
    let c = sketch
        .constraint(cid)
        .cloned()
        .ok_or_else(|| OpError::failed(format!("no constraint {}", p.constraint)))?;
    constraint_dimension(&c).ok_or_else(|| OpError::failed("not a dimensional constraint"))?;
    let angular = c.is_angular();
    let key = format!("dim_{}", p.constraint);
    if p.driven {
        if p.value.is_some() {
            return Err(OpError::invalid(
                "sketch.set_driven",
                "a driven dimension takes no value (it is measured)",
            ));
        }
        // Une cote nommée utilisée par d'autres ne devient pas une cote mesurée (lot I1).
        if let Some(o) = s.doc.by_name(&p.sketch) {
            if let Some(name) = crate::sketch_refs::dimension_name(o, p.constraint) {
                let users = crate::sketch_refs::users_of(o, &name);
                if !users.is_empty() {
                    return Err(OpError::Failed(
                        gustave_document::Fault::new(
                            gustave_document::codes::SKETCH_DIMENSION_DRIVEN_SOURCE,
                            format!(
                                "`{name}` is used by {}: it cannot become a reference \
                                 (driven) dimension",
                                users.join(", ")
                            ),
                        )
                        .with("key", users[0].as_str())
                        .with("name", name.as_str()),
                    ));
                }
            }
        }
        edit(s, &p.sketch, "Driven dimension", |sk_, props| {
            sk_.set_driven(cid, true).map_err(sk)?;
            props.push((key, None));
            Ok(())
        })?;
        return Ok(json!({"constraint": p.constraint, "driven": true}));
    }
    let measured = sketch.measure(&c).unwrap_or(0.0);
    let text = match &p.value {
        Some(v) => dim_source(v, angular),
        None => measured_text(measured, angular),
    };
    let value = dim_value(&text);
    check_driving(s, &p.sketch, &sketch, &c, &value, Some(cid))?;
    edit(s, &p.sketch, "Driving dimension", |sk_, props| {
        sk_.set_driven(cid, false).map_err(sk)?;
        props.push((key, Some(value)));
        Ok(())
    })?;
    Ok(json!({"constraint": p.constraint, "driven": false, "value": text}))
}

fn constrain(s: &mut Session, p: ConstrainParams) -> Result<serde_json::Value, OpError> {
    s.doc.recompute(&s.features);
    let (_, sketch) = sketch_obj(s, &p.sketch)?;
    let list = constraints_for(&sketch, p.kind, &p.entities)
        .map_err(|m| OpError::invalid("sketch.constrain", m))?;
    let to_add = list.clone();
    check_solvable(s, &p.sketch, &[], |sk_| {
        for c in to_add {
            sk_.add_constraint(c).map_err(sk)?;
        }
        Ok(())
    })?;
    let (ids, created) = edit(s, &p.sketch, "Constrain", |sk_, _| {
        list.into_iter()
            .map(|c| sk_.add_constraint(c).map(|id| id.0).map_err(sk))
            .collect::<Result<Vec<u32>, _>>()
    })?;
    Ok(json!({"constraints": ids, "created": created}))
}

fn place(s: &mut Session, p: PlaceParams) -> Result<(), OpError> {
    s.doc.recompute(&s.features);
    let (_, sketch) = sketch_obj(s, &p.sketch)?;
    let c = sketch
        .constraint(ConstraintId(p.constraint))
        .cloned()
        .ok_or_else(|| OpError::failed(format!("no constraint {}", p.constraint)))?;
    if c.value().is_none() {
        return Err(OpError::failed("not a dimension"));
    }
    // Position relative to the solved geometry (what the user sees).
    let solved = crate::sketch_draw::sketch_of(&s.doc, &p.sketch).unwrap_or(sketch);
    let v = placement(&solved, &c, p.at)?;
    edit(s, &p.sketch, "Move dimension", |_, props| {
        props.push((format!("dimpos_{}", p.constraint), Some(v)));
        Ok(())
    })
    .map(|_| ())
}

/// Registers `sketch.dimension`, `sketch.dimension.place`, `sketch.set_driven`,
/// `sketch.constrain` and `sketch.delete`.
pub fn register_edit_ops(r: &mut Registry) {
    r.register(TypedOp::new(
        "sketch.dimension",
        "Dimension a selection",
        "Smart dimension of 1 or 2 selected entities: a line → its length, two points → \
         their distance, a point and a line → point-line distance, two lines → distance if \
         parallel, else the angle between them, a circle → diameter, an arc → radius (a \
         circle combined with something else counts as its centre; a line and one of its \
         own end points → the length of the line). `kind` forces `distance`, `horizontal`, \
         `vertical`, `angle` (inclination of one line, sweep of an arc, angle between two \
         lines from the first to the second, counter-clockwise), `radius`, `diameter`, \
         `min_distance` or `max_distance` (from the nearest / farthest edge of a circle or \
         arc to a point, a line or the nearest / farthest edge of another circle). `value` (number in mm / deg, quantity, expression \
         or parameter name) drives the geometry; without it the current measurement is \
         used (nothing moves). A dimension already determined by the other constraints is \
         refused (`over-constrained`): pass `driven: true` to add a driven (reference) \
         dimension instead. `at` places the text. One undoable transaction.",
        Risk::Write,
        vec![
            (
                "Length of line 4 = parameter Longueur",
                json!({"sketch": "Profile", "entities": [4], "value": "Longueur"}),
            ),
            (
                "Horizontal distance between two points",
                json!({"sketch": "Profile", "entities": [1, 9], "kind": "horizontal", "value": "25 mm", "at": [12, -8]}),
            ),
            (
                "Reference diameter",
                json!({"sketch": "Profile", "entities": [12], "driven": true}),
            ),
        ],
        dimension,
    ));
    r.register(TypedOp::new(
        "sketch.dimension.place",
        "Move a dimension",
        "Moves the text of a dimension to `at` (sketch coordinates, mm). The position is \
         stored relative to the dimension's anchor, so the dimension follows the geometry.",
        Risk::Write,
        vec![(
            "Move dimension 9",
            json!({"sketch": "Profile", "constraint": 9, "at": [40, -12]}),
        )],
        place,
    ));
    r.register(TypedOp::new(
        "sketch.set_driven",
        "Driving / driven dimension",
        "Turns a dimension into a driven (reference) one — measured, never moves the \
         geometry — or back into a driving one (`value`, or the current measurement). \
         Driving a dimension already determined by the other constraints is refused \
         (`over-constrained`).",
        Risk::Write,
        vec![
            (
                "Reference",
                json!({"sketch": "Profile", "constraint": 9, "driven": true}),
            ),
            (
                "Drive again",
                json!({"sketch": "Profile", "constraint": 9, "driven": false, "value": "30 mm"}),
            ),
        ],
        set_driven,
    ));
    r.register(TypedOp::new(
        "sketch.constrain",
        "Constrain a selection",
        "Applies one constraint kind to a selection, in one transaction: `horizontal` / \
         `vertical` (every selected line), `parallel` / `perpendicular` / `equal` (to the \
         first selected line or circle), `coincident` (points, or a point on a line / \
         circle), `tangent`, `midpoint`, `symmetric` (two points and a line), `fix` (points \
         and points of curves, where they are). Existing identical constraints are skipped; \
         refused if the sketch would not solve.",
        Risk::Write,
        vec![
            (
                "Two lines horizontal",
                json!({"sketch": "Profile", "kind": "horizontal", "entities": [2, 8]}),
            ),
            (
                "Equal circles",
                json!({"sketch": "Profile", "kind": "equal", "entities": [12, 15, 18]}),
            ),
        ],
        constrain,
    ));
    r.register(TypedOp::new(
        "sketch.delete",
        "Delete sketch items",
        "Deletes entities and constraints of a sketch in one undoable transaction. \
         Deleting a point also deletes the curves built on it; deleting a curve deletes its \
         points unless another entity uses them; constraints and dimensions of deleted \
         entities go with them.",
        Risk::Write,
        vec![(
            "Delete a line and a dimension",
            json!({"sketch": "Profile", "entities": [4], "constraints": [9]}),
        )],
        delete,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_api::ExecOptions;
    use gustave_document::Document;

    fn setup() -> (Registry, Session) {
        let r = crate::full_registry();
        let mut s = crate::session(Document::new("t"), "test");
        r.execute(
            &mut s,
            "sketch.create",
            json!({"name": "S"}),
            ExecOptions::default(),
        )
        .expect("sketch");
        (r, s)
    }

    fn run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> serde_json::Value {
        let res = r
            .execute(s, op, p, ExecOptions::default())
            .unwrap_or_else(|e| panic!("{op}: {e}"));
        assert!(res.errors.is_empty(), "{op}: {:?}", res.errors);
        res.result
    }

    fn rect(r: &Registry, s: &mut Session) -> crate::DrawResult {
        serde_json::from_value(run(
            r,
            s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [40, 20]}}}),
        ))
        .expect("draw")
    }

    fn pt(s: &Session, id: u32) -> Point2 {
        crate::sketch_of(&s.doc, "S")
            .expect("sketch")
            .point(PointId(EntityId(id)))
            .expect("point")
    }

    #[test]
    fn smart_dimension_drives_the_geometry_in_one_step() {
        let (r, mut s) = setup();
        let d = rect(&r, &mut s);
        let bottom = d.entities[0];
        let undo = s.doc.undo_labels().len();
        let res = run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [bottom], "value": "50", "at": [20, -8]}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        assert_eq!(res["value"], "50 mm");
        let c1 = d.handle(crate::Handle::Corner1).expect("c1");
        let c0 = d.handle(crate::Handle::Corner0).expect("c0");
        assert!(
            (pt(&s, c1).distance(pt(&s, c0)) - 50.0).abs() < 1e-6,
            "{:?}",
            pt(&s, c1)
        );
        let o = s.doc.by_name("S").expect("S");
        assert!(
            o.props
                .contains_key(&format!("dimpos_{}", res["constraint"]))
        );
        // Undo removes the dimension and restores the geometry.
        run(&r, &mut s, "core.history.undo", json!({}));
        assert!((pt(&s, c1).x - 40.0).abs() < 1e-6);
    }

    // Revue doc 19, R-117 et R-110.
    #[test]
    fn line_and_own_end_point_give_the_length_and_edge_distances_are_inferred() {
        let (r, mut s) = setup();
        let d = rect(&r, &mut s);
        let bottom = d.entities[0];
        let c0 = d.handle(crate::Handle::Corner0).expect("c0");
        let sk = crate::sketch_of(&s.doc, "S").expect("sketch");
        let c = infer_dimension(&sk, &[bottom, c0], DimensionKind::Auto).expect("length");
        assert!(matches!(c, Constraint::Distance { .. }), "{c:?}");
        assert!((sk.measure(&c).expect("m") - 40.0).abs() < 1e-9);
        let c = infer_dimension(&sk, &[c0, bottom], DimensionKind::Horizontal).expect("h");
        assert!(matches!(c, Constraint::HorizontalDistance { .. }), "{c:?}");
        // A circle 10 mm above the top side (y = 20), radius 4: centre at y = 34.
        let circle = run(
            &r,
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"circle": {"center": [20, 34], "radius": 4}}}),
        )["entities"][0]
            .as_u64()
            .expect("circle") as u32;
        let top = d.entities[2];
        let sk = crate::sketch_of(&s.doc, "S").expect("sketch");
        let near = infer_dimension(&sk, &[circle, top], DimensionKind::MinDistance).expect("min");
        assert!((sk.measure(&near).expect("m") - 10.0).abs() < 1e-9);
        let far = infer_dimension(&sk, &[top, circle], DimensionKind::MaxDistance).expect("max");
        assert!((sk.measure(&far).expect("m") - 18.0).abs() < 1e-9);
        assert!(infer_dimension(&sk, &[top, bottom], DimensionKind::MinDistance).is_err());
        // Driving the nearest-edge distance moves the circle: one undo step.
        let undo = s.doc.undo_labels().len();
        run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [circle, top], "kind": "min_distance", "value": "6"}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        let sk = crate::sketch_of(&s.doc, "S").expect("sketch");
        let (center, radius) = sk
            .circle(gustave_sketch::CircleId(EntityId(circle)))
            .expect("circle");
        let (t0, _) = sk.line(LineId(EntityId(top))).expect("top");
        assert!(
            (center.y - radius - t0.y - 6.0).abs() < 1e-6,
            "{center:?} {radius} {t0:?}"
        );
    }

    #[test]
    fn redundant_dimension_is_refused_then_added_as_driven() {
        let (r, mut s) = setup();
        let d = rect(&r, &mut s);
        let (bottom, top) = (d.entities[0], d.entities[2]);
        run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [bottom], "value": "40 mm"}),
        );
        // The top side has the same length (rectangle): a driving dimension is redundant.
        let before = s.doc.clone();
        let err = r
            .execute(
                &mut s,
                "sketch.dimension",
                json!({"sketch": "S", "entities": [top], "value": "40 mm"}),
                ExecOptions::default(),
            )
            .expect_err("redundant");
        assert!(err.is(codes::SKETCH_OVER_CONSTRAINED), "{err}");
        assert_eq!(s.doc, before);
        let res = run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [top], "driven": true}),
        );
        assert_eq!(res["driven"], true);
        // The driven dimension follows a change of the driving one.
        let c = res["constraint"].as_u64().expect("id");
        let st = run(&r, &mut s, "sketch.status", json!({"sketch": "S"}));
        assert_ne!(st["status_code"], "over_constrained", "{st}");
        let ids: Vec<u64> = st["constraints"]
            .as_array()
            .expect("list")
            .iter()
            .map(|c| c["id"].as_u64().expect("id"))
            .collect();
        let driving = ids
            .iter()
            .copied()
            .find(|i| {
                s.doc
                    .by_name("S")
                    .is_some_and(|o| o.props.contains_key(&format!("dim_{i}")))
            })
            .expect("driving dim");
        run(
            &r,
            &mut s,
            "sketch.set_dimension",
            json!({"sketch": "S", "constraint": driving, "value": "55 mm"}),
        );
        let id = s.doc.by_name("S").expect("S").id;
        let out = s.doc.outputs(id).expect("outputs");
        assert_eq!(
            out.get(&format!("dim_{c}")).map(|v| v.to_string()),
            Some("55 mm".to_string())
        );
        // Driving it again is refused (redundant), conflicting edits too.
        let err = r
            .execute(
                &mut s,
                "sketch.set_driven",
                json!({"sketch": "S", "constraint": c, "driven": false}),
                ExecOptions::default(),
            )
            .expect_err("redundant");
        assert!(err.is(codes::SKETCH_OVER_CONSTRAINED), "{err}");
    }

    #[test]
    fn inference_rules() {
        let (r, mut s) = setup();
        let d = rect(&r, &mut s);
        let circle = run(
            &r,
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"circle": {"center": [20, 10], "radius": 4}}}),
        );
        let arc = run(
            &r,
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"arc": {"center": [60, 0], "start": [65, 0], "end": [60, 5]}}}),
        );
        let sk = crate::sketch_of(&s.doc, "S").expect("sketch");
        let e = |v: &serde_json::Value| v["entities"][0].as_u64().expect("id") as u32;
        let kind = |ids: &[u32], k| {
            infer_dimension(&sk, ids, k)
                .map(|c| c.kind_name())
                .unwrap_or("error")
        };
        let (b, rt, t) = (d.entities[0], d.entities[1], d.entities[2]);
        let c0 = d.handle(crate::Handle::Corner0).expect("c0");
        let c2 = d.handle(crate::Handle::Corner2).expect("c2");
        assert_eq!(kind(&[b], DimensionKind::Auto), "distance");
        assert_eq!(kind(&[b, t], DimensionKind::Auto), "point-line-distance");
        assert_eq!(kind(&[b, rt], DimensionKind::Auto), "angle");
        assert_eq!(
            kind(&[c0, c2], DimensionKind::Horizontal),
            "horizontal-distance"
        );
        assert_eq!(kind(&[c2, b], DimensionKind::Auto), "point-line-distance");
        // R-117 : une ligne et sa propre extrémité → longueur, pas une distance nulle.
        assert_eq!(kind(&[c0, b], DimensionKind::Auto), "distance");
        assert_eq!(kind(&[e(&circle)], DimensionKind::Auto), "diameter");
        assert_eq!(kind(&[e(&arc)], DimensionKind::Auto), "radius");
        assert_eq!(kind(&[e(&arc)], DimensionKind::Angle), "arc-angle");
        assert_eq!(kind(&[e(&circle), c0], DimensionKind::Auto), "distance");
        assert_eq!(kind(&[b], DimensionKind::Angle), "inclination");
        assert_eq!(kind(&[], DimensionKind::Auto), "error");
        // Signed horizontal distance ordered to be positive.
        match infer_dimension(&sk, &[c2, c0], DimensionKind::Horizontal).expect("h") {
            Constraint::HorizontalDistance { a, b, .. } => {
                assert!(sk.point(b).expect("b").x >= sk.point(a).expect("a").x)
            }
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn multiple_delete_and_constrain_are_single_steps() {
        let (r, mut s) = setup();
        let a = run(
            &r,
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 1]}}}),
        );
        let b = run(
            &r,
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"line": {"start": [0, 5], "end": [10, 5.5]}}}),
        );
        let (la, lb) = (
            a["entities"][0].as_u64().expect("a"),
            b["entities"][0].as_u64().expect("b"),
        );
        let undo = s.doc.undo_labels().len();
        let res = run(
            &r,
            &mut s,
            "sketch.constrain",
            json!({"sketch": "S", "kind": "horizontal", "entities": [la, lb]}),
        );
        assert_eq!(res["constraints"].as_array().expect("ids").len(), 2);
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        // Again: nothing new to add.
        assert!(
            r.execute(
                &mut s,
                "sketch.constrain",
                json!({"sketch": "S", "kind": "horizontal", "entities": [la]}),
                ExecOptions::default()
            )
            .is_err()
        );
        // Equal lengths against two different driving lengths conflicts: refused.
        let res = run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [lb], "value": "20 mm"}),
        );
        let dim_b = res["constraint"].as_u64().expect("dim");
        run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [la], "value": "10 mm"}),
        );
        let before = s.doc.clone();
        let err = r
            .execute(
                &mut s,
                "sketch.constrain",
                json!({"sketch": "S", "kind": "equal", "entities": [la, lb]}),
                ExecOptions::default(),
            )
            .expect_err("conflict");
        assert!(err.is(codes::SKETCH_WOULD_BREAK), "{err}");
        assert_eq!(s.doc, before);
        run(
            &r,
            &mut s,
            "sketch.delete",
            json!({"sketch": "S", "constraints": [dim_b]}),
        );
        let res = run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [lb]}),
        );
        let dim = res["constraint"].as_u64().expect("dim");
        let undo = s.doc.undo_labels().len();
        let del = run(
            &r,
            &mut s,
            "sketch.delete",
            json!({"sketch": "S", "entities": [la, lb]}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        assert_eq!(del["entities"].as_array().expect("e").len(), 6, "{del}");
        assert!(
            del["constraints"]
                .as_array()
                .expect("c")
                .contains(&json!(dim))
        );
        let o = s.doc.by_name("S").expect("S");
        assert!(!o.props.contains_key(&format!("dim_{dim}")));
        assert_eq!(
            crate::sketch_of(&s.doc, "S").expect("s").entities().count(),
            0
        );
        run(&r, &mut s, "core.history.undo", json!({}));
        assert_eq!(
            crate::sketch_of(&s.doc, "S").expect("s").entities().count(),
            6
        );
    }

    #[test]
    fn dimension_linked_to_a_parameter_follows_it() {
        let (r, mut s) = setup();
        run(
            &r,
            &mut s,
            "core.parameter.set",
            json!({"name": "Longueur", "value": "30 mm"}),
        );
        let a = run(
            &r,
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 0]}}, "horizontal": true}),
        );
        let (l, p0, p1) = (
            a["entities"][0].as_u64().expect("l"),
            a["handles"]["start"].as_u64().expect("p0") as u32,
            a["handles"]["end"].as_u64().expect("p1") as u32,
        );
        run(
            &r,
            &mut s,
            "sketch.dimension",
            json!({"sketch": "S", "entities": [l], "value": "Longueur"}),
        );
        assert!((pt(&s, p0).distance(pt(&s, p1)) - 30.0).abs() < 1e-6);
        run(
            &r,
            &mut s,
            "core.parameter.set",
            json!({"name": "Longueur", "value": "45 mm"}),
        );
        s.doc.recompute(&s.features);
        assert!((pt(&s, p0).distance(pt(&s, p1)) - 45.0).abs() < 1e-6);
    }
}
