//! `sketch.sketch` objects: a parametric 2D sketch whose dimensions are driven by
//! expressions.
//!
//! Properties:
//! - `sketch` (`json`): the serialized [`gustave_sketch::Sketch`] (geometry kept close to
//!   the last solution so that solving moves things minimally);
//! - `dim_<n>` (`expr` or `quantity`): value of dimensional constraint `n`.
//!
//! Outputs: `status` (English text), `status_code` (stable: `fully_constrained`,
//! `under_constrained`, `over_constrained`; decide on it, never on `status`, ADR-0021),
//! `dof`, `converged`, `max_residual`, `solved` (json), `redundant` and `conflicting`
//! (json arrays of constraint ids, empty unless over-constrained: the interface designates
//! them, revue doc 19 R-105) and the evaluated value of every `dim_<n>`.

use gustave_api::{Created, OpError, Registry, Risk, Session, TypedOp};
use gustave_document::{
    DocError, EvalContext, Fault, Feature, Object, ObjectId, Outputs, Transaction, Value, codes,
};
use gustave_math::Point2;
use gustave_sketch::{Constraint, ConstraintId, PointId, Sketch, SketchStatus, SolveReport};
use gustave_units::{Dimension, Quantity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Kind of the `sketch.sketch` objects.
pub const SKETCH_KIND: &str = "sketch.sketch";
const KIND: &str = SKETCH_KIND;

/// Dimension (length or angle) expected by a dimensional constraint.
pub(crate) fn constraint_dimension(c: &Constraint) -> Option<Dimension> {
    c.value()?;
    Some(if c.is_angular() {
        Dimension::ANGLE
    } else {
        Dimension::LENGTH
    })
}

pub(crate) fn load_sketch(o: &Object) -> Result<Sketch, String> {
    match o.props.get("sketch") {
        Some(Value::Json(j)) => serde_json::from_value(j.clone()).map_err(|e| e.to_string()),
        None => Ok(Sketch::new()),
        Some(other) => Err(format!("`sketch` must be json, got {}", other.type_name())),
    }
}

fn status_text(r: &SolveReport) -> String {
    match &r.status {
        SketchStatus::FullyConstrained => "fully constrained".into(),
        SketchStatus::UnderConstrained { dof } => format!("under-constrained ({dof} DOF)"),
        SketchStatus::OverConstrained {
            redundant,
            conflicting,
        } => format!("over-constrained (redundant: {redundant:?}, conflicting: {conflicting:?})"),
    }
}

/// Evaluator of the value of a dimension: the property value and the named dimensions of
/// the sketch already evaluated (resolved before the document's names, ADR-0024).
pub(crate) type Local<'a> = &'a dyn Fn(&str) -> Option<Quantity>;

/// Applies the `dim_<n>` properties (evaluated through `eval`) to the sketch, the named
/// dimensions before the dimensions that use them (revue doc 19, lot I1, ADR-0024).
pub(crate) fn apply_dimensions(
    sketch: &mut Sketch,
    o: &Object,
    mut eval: impl FnMut(&Value, Local<'_>) -> Result<Value, String>,
) -> Result<Vec<(String, Value)>, Fault> {
    let mut items: Vec<(u32, &String, &Value)> = Vec::new();
    for (k, v) in &o.props {
        let Some(n) = k.strip_prefix("dim_") else {
            continue;
        };
        let id = ConstraintId(
            n.parse()
                .map_err(|_| format!("invalid dimension key `{k}`"))?,
        );
        if sketch.constraint(id).is_none() {
            return Err(format!("{k}: no constraint {n}").into());
        }
        if sketch.is_driven(id) {
            // Cote de référence : sa valeur suit la géométrie (sortie `dim_<n>` mesurée).
            continue;
        }
        items.push((id.0, k, v));
    }
    let ids: Vec<u32> = items.iter().map(|(n, _, _)| *n).collect();
    let order = crate::sketch_refs::evaluation_order(o, sketch, &ids)?;
    // Sources nommées sans propriété `dim_` (valeur portée par la contrainte).
    let mut values: std::collections::BTreeMap<u32, Quantity> = std::collections::BTreeMap::new();
    for (_, c) in crate::sketch_refs::dimension_names(o) {
        let id = ConstraintId(c);
        if ids.contains(&c) || sketch.is_driven(id) {
            continue;
        }
        let known = sketch
            .constraint(id)
            .and_then(|k| Some((k.value()?, constraint_dimension(k)?)));
        if let Some((v, dim)) = known {
            values.insert(c, Quantity::from_base(v, dim));
        }
    }
    let mut out = Vec::new();
    for n in order {
        let Some((_, k, v)) = items.iter().find(|(m, _, _)| *m == n) else {
            continue;
        };
        let id = ConstraintId(n);
        let (expected, is_angle) = {
            let c = sketch
                .constraint(id)
                .ok_or_else(|| format!("{k}: no constraint {n}"))?;
            (
                constraint_dimension(c).ok_or_else(|| format!("{k}: not a dimension"))?,
                matches!(c, Constraint::Angle { .. }),
            )
        };
        let local = crate::sketch_refs::locals(o, &values);
        let value = eval(v, &|p: &str| local.get(p).copied()).map_err(|e| format!("{k}: {e}"))?;
        let q = value
            .as_quantity()
            .ok_or_else(|| format!("{k}: not a quantity"))?;
        if q.dimension() != expected && !q.dimension().is_none() {
            return Err(Fault::new(
                codes::SKETCH_DIMENSION_UNITS,
                format!("{k}: expected {expected}, got {}", q.dimension()),
            )
            .with("key", k.as_str())
            .with("expected", expected.to_string())
            .with("got", q.dimension().to_string()));
        }
        // Règle unique (R-010) : un résultat sans unité est en mm pour une longueur et en
        // **degrés** pour un angle (`90/2`, un paramètre `a = 45`), jamais en radians.
        let base = if q.dimension().is_none() && expected == Dimension::ANGLE {
            q.base_value().to_radians()
        } else {
            q.base_value()
        };
        // Angle entre deux droites : 0 < a < 180° (R-011). 0° et 180° sont des
        // parallélismes ; au-delà, la même forme aurait deux valeurs.
        if is_angle && !(base > 0.0 && base < std::f64::consts::PI) {
            return Err(Fault::new(
                codes::SKETCH_ANGLE_RANGE,
                format!(
                    "{k}: an angle between two lines must lie strictly between 0 and 180 deg, \
                     got {:.2} deg (use a parallel constraint for 0 or 180 deg)",
                    base.to_degrees()
                ),
            )
            .with("key", k.as_str())
            .with("value_deg", base.to_degrees()));
        }
        sketch
            .set_dimension(id, base)
            .map_err(|e| Fault::new(e.code(), format!("{k}: {e}")).with("key", k.as_str()))?;
        let q = Quantity::from_base(base, expected);
        values.insert(n, q);
        out.push(((*k).clone(), Value::Quantity(q)));
    }
    Ok(out)
}

/// Evaluator of `sketch.sketch` objects.
pub struct SketchFeature;

impl Feature for SketchFeature {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn evaluate(&self, ctx: &EvalContext<'_>, object: &Object) -> Result<Outputs, Fault> {
        let sketch = load_sketch(object)?;
        self.evaluate_sketch(ctx, object, sketch)
    }
}

impl SketchFeature {
    /// Evaluates `object` with `sketch` in place of its stored `sketch` property: an
    /// application refreshes the external reference geometry from its sources first
    /// (edges of a part projected on the sketch plane), then solves as usual.
    pub fn evaluate_sketch(
        &self,
        ctx: &EvalContext<'_>,
        object: &Object,
        mut sketch: Sketch,
    ) -> Result<Outputs, Fault> {
        let (report, dims) = solve_checked(&mut sketch, object, |v, local| {
            ctx.eval_value_with(v, local)
        })?;
        let mut out = Outputs::new();
        out.insert("status".into(), Value::Text(status_text(&report)));
        out.insert(
            "status_code".into(),
            Value::Text(report.status.code().into()),
        );
        out.insert("dof".into(), Value::Int(report.dof as i64));
        out.insert("converged".into(), Value::Bool(report.converged));
        out.insert("max_residual".into(), Value::Real(report.max_residual));
        out.insert(
            "solved".into(),
            Value::Json(serde_json::to_value(&sketch).map_err(|e| e.to_string())?),
        );
        out.insert(
            "freedom".into(),
            Value::Json(serde_json::to_value(&report.entity_freedom).map_err(|e| e.to_string())?),
        );
        let (redundant, conflicting) = match &report.status {
            SketchStatus::OverConstrained {
                redundant,
                conflicting,
            } => (
                redundant.iter().map(|c| c.0).collect::<Vec<_>>(),
                conflicting.iter().map(|c| c.0).collect::<Vec<_>>(),
            ),
            _ => (Vec::new(), Vec::new()),
        };
        out.insert("redundant".into(), Value::Json(json!(redundant)));
        out.insert("conflicting".into(), Value::Json(json!(conflicting)));
        out.extend(dims);
        // Cotes de référence (pilotées) : valeur mesurée, lisible dans les expressions.
        for id in sketch.driven() {
            // Pas de `if let` chaînés : MSRV 1.85 du cœur.
            let measured = sketch
                .constraint(*id)
                .and_then(|c| Some((c.value()?, constraint_dimension(c)?)));
            if let Some((v, dim)) = measured {
                out.insert(
                    format!("dim_{}", id.0),
                    Value::Quantity(Quantity::from_base(v, dim)),
                );
            }
        }
        Ok(out)
    }
}

/// Applies the driving dimensions of `object` and solves `sketch`; fails as the evaluation
/// of the sketch object would (bad dimension, conflicting constraints, no convergence).
pub(crate) fn solve_checked(
    sketch: &mut Sketch,
    object: &Object,
    eval: impl FnMut(&Value, Local<'_>) -> Result<Value, String>,
) -> Result<(SolveReport, Vec<(String, Value)>), Fault> {
    let base = sketch.clone();
    let dims = apply_dimensions(sketch, object, eval)?;
    let mut report = sketch.solve();
    if failed(&report) {
        // Grand changement de cote (revue R-802) : suivre la cote par paliers depuis la
        // géométrie enregistrée plutôt que de sauter d'un coup à la valeur visée.
        if let Some((solved, r)) = continuation(&base, sketch) {
            *sketch = solved;
            report = r;
        }
    }
    if let SketchStatus::OverConstrained {
        conflicting,
        redundant,
    } = &report.status
    {
        if !conflicting.is_empty() {
            return Err(over_constrained_fault(
                format!(
                    "conflicting constraints {conflicting:?}: {}",
                    status_text(&report)
                ),
                redundant,
                conflicting,
            ));
        }
    }
    if !report.converged {
        return Err(Fault::new(
            codes::SKETCH_NOT_SOLVED,
            format!(
                "sketch did not converge (max residual {:.3e})",
                report.max_residual
            ),
        )
        .with("max_residual", report.max_residual));
    }
    Ok((report, dims))
}

/// `true` when a solve is unusable: conflicting constraints or no convergence.
fn failed(r: &SolveReport) -> bool {
    let conflict = matches!(&r.status, SketchStatus::OverConstrained { conflicting, .. }
        if !conflicting.is_empty());
    conflict || !r.converged
}

/// Largest ratio between two successive values of a dimension during a continuation.
const STEP_RATIO: f64 = 2.0;
/// Most steps of a continuation.
const MAX_STEPS: usize = 64;

/// Continuation for a large dimension change (review R-802): starting from the stored
/// geometry `base`, every driving dimension of `target` that differs from its value
/// measured on `base` moves towards its target in steps (geometric when both values are
/// positive, at most [`STEP_RATIO`] apart), each step solved from the previous solution.
/// The last step sets the exact targets. `None` when nothing differs or a step fails.
///
/// Conception (français) : Newton converge depuis une géométrie proche ; passer de 60 à
/// 15 000 mm d'un coup l'en éloigne trop et le solveur concluait à tort à un conflit de
/// toutes les contraintes. Le chemin ne sert qu'en cas d'échec de la résolution directe :
/// une esquisse qui se résout déjà donne exactement le même résultat qu'avant
/// (déterminisme bit à bit).
fn continuation(base: &Sketch, target: &Sketch) -> Option<(Sketch, SolveReport)> {
    let moves: Vec<(ConstraintId, f64, f64)> = target
        .constraints()
        .filter(|(id, _)| !target.is_driven(*id))
        .filter_map(|(id, c)| {
            let goal = c.value()?;
            let from = base.measure(base.constraint(id)?)?;
            (from.is_finite() && (goal - from).abs() > 1e-9 * goal.abs().max(1.0))
                .then_some((id, from, goal))
        })
        .collect();
    if moves.is_empty() {
        return None;
    }
    let steps = moves
        .iter()
        .map(|(_, from, goal)| {
            if *from > 0.0 && *goal > 0.0 {
                ((goal / from).ln().abs() / STEP_RATIO.ln()).ceil() as usize
            } else {
                4
            }
        })
        .max()
        .unwrap_or(1)
        .clamp(2, MAX_STEPS);
    let mut cur = base.clone();
    let mut last = None;
    for k in 1..=steps {
        let t = k as f64 / steps as f64;
        for (id, from, goal) in &moves {
            let v = if k == steps {
                *goal
            } else if *from > 0.0 && *goal > 0.0 {
                from * (goal / from).powf(t)
            } else {
                from + (goal - from) * t
            };
            cur.set_dimension(*id, v).ok()?;
        }
        let r = cur.solve();
        if failed(&r) {
            return None;
        }
        last = Some(r);
    }
    last.map(|r| (cur, r))
}

/// [`codes::SKETCH_OVER_CONSTRAINED`] fault with the constraint ids as parameters.
pub(crate) fn over_constrained_fault(
    message: String,
    redundant: &[ConstraintId],
    conflicting: &[ConstraintId],
) -> Fault {
    let ids = |v: &[ConstraintId]| v.iter().map(|c| c.0).collect::<Vec<_>>();
    Fault::new(codes::SKETCH_OVER_CONSTRAINED, message)
        .with("redundant", ids(redundant))
        .with("conflicting", ids(conflicting))
}

/// Evaluates a property outside of a recompute pass (expressions against the last
/// recompute of `doc`).
pub(crate) fn eval_in(
    doc: &gustave_document::Document,
    v: &Value,
    local: Local<'_>,
) -> Result<Value, String> {
    match v {
        Value::Expr(src) => EvalContext::evaluate_in_with(doc, src, local).map(Value::Quantity),
        other => Ok(other.clone()),
    }
}

/// Entities and constraints present in `after` but not in `before`, in the uniform form
/// (`sketch.point`, `sketch.line`, `sketch.circle`, `sketch.arc`, `sketch.constraint`).
pub fn sketch_created(before: &Sketch, after: &Sketch, sketch_name: &str) -> Vec<Created> {
    let mut out: Vec<Created> = after
        .entities()
        .filter(|(id, _)| before.entity(*id).is_none())
        .map(|(id, e)| Created::item(&format!("sketch.{}", e.kind_name()), id.0, sketch_name))
        .collect();
    out.extend(
        after
            .constraints()
            .filter(|(id, _)| before.constraint(*id).is_none())
            .map(|(id, _)| Created::item("sketch.constraint", id.0, sketch_name)),
    );
    out
}

// ---------------------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------------------

pub(crate) fn length(v: &serde_json::Value) -> Result<f64, OpError> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().ok_or_else(|| OpError::failed("bad number")),
        serde_json::Value::String(s) => {
            let q: Quantity = s
                .parse()
                .map_err(|e: gustave_units::UnitError| OpError::failed(e.to_string()))?;
            if q.dimension() != Dimension::LENGTH && !q.dimension().is_none() {
                return Err(OpError::failed(format!("`{s}` is not a length")));
            }
            Ok(q.base_value())
        }
        _ => Err(OpError::failed(
            "expected a number (mm) or a length like \"12 mm\"",
        )),
    }
}

pub(crate) fn sketch_obj(s: &Session, name: &str) -> Result<(ObjectId, Sketch), OpError> {
    let o = s.doc.resolve(name)?;
    if o.kind != KIND {
        return Err(OpError::failed(format!(
            "`{name}` is a {}, not a sketch",
            o.kind
        )));
    }
    Ok((o.id, load_sketch(o).map_err(OpError::failed)?))
}

/// Re-solves with current dimension values (to keep stored geometry near the solution)
/// and stores the sketch.
pub(crate) fn store(
    t: &mut Transaction<'_>,
    id: ObjectId,
    mut sketch: Sketch,
) -> Result<(), DocError> {
    if let Some(o) = t.doc().get(id) {
        let snapshot = o.clone();
        let doc = t.doc();
        let _ = apply_dimensions(&mut sketch, &snapshot, |v, l| eval_in(doc, v, l));
    }
    let _ = sketch.solve();
    let json = serde_json::to_value(&sketch).unwrap_or(serde_json::Value::Null);
    t.set(id, "sketch", Some(Value::Json(json)))
}

/// Edits a sketch in one transaction; returns the closure result and what was created.
pub(crate) fn edit<R>(
    s: &mut Session,
    sketch_name: &str,
    label: &str,
    f: impl FnOnce(&mut Sketch, &mut Vec<(String, Option<Value>)>) -> Result<R, OpError>,
) -> Result<(R, Vec<Created>), OpError> {
    s.doc.recompute(&s.features);
    let (id, mut sketch) = sketch_obj(s, sketch_name)?;
    let before = sketch.clone();
    let mut props = Vec::new();
    let r = f(&mut sketch, &mut props)?;
    let created = sketch_created(&before, &sketch, sketch_name);
    let origin = s.origin.clone();
    s.doc
        .transact(format!("{label} ({sketch_name})"), origin, |t| {
            for (k, v) in props {
                t.set(id, &k, v)?;
            }
            store(t, id, sketch)
        })?;
    Ok((r, created))
}

/// Refuses an edit that would make a solvable sketch unsolvable: `change` modifies a copy
/// of the stored sketch, `props` the copy of the object's properties (dimension
/// expressions); the copy is solved as the recompute would. A sketch already in error is
/// left to the user (no check).
pub(crate) fn check_solvable(
    s: &mut Session,
    sketch_name: &str,
    props: &[(String, Option<Value>)],
    change: impl FnOnce(&mut Sketch) -> Result<(), OpError>,
) -> Result<(), OpError> {
    s.doc.recompute(&s.features);
    let (id, mut sketch) = sketch_obj(s, sketch_name)?;
    change(&mut sketch)?;
    if matches!(s.doc.state(id), gustave_document::ObjectState::Error(_)) {
        return Ok(());
    }
    let mut object = s
        .doc
        .get(id)
        .cloned()
        .ok_or_else(|| OpError::failed("sketch vanished"))?;
    for (k, v) in props {
        match v {
            Some(v) => {
                object.props.insert(k.clone(), v.clone());
            }
            None => {
                object.props.shift_remove(k);
            }
        }
    }
    solve_checked(&mut sketch, &object, |v, l| eval_in(&s.doc, v, l))
        .map(|_| ())
        .map_err(|m| would_break(format!("the sketch would not solve: {m}"), m))
}

/// Source text of a dimension value: a plain number gets the unit of the dimension
/// (`30` → `30 deg` for an angle, `12` → `12 mm` for a length); anything else (quantity,
/// expression, parameter name) is kept as typed. A leading `=` is dropped.
pub fn dim_source(text: &str, angular: bool) -> String {
    let t = text.trim();
    let t = t.strip_prefix('=').map(str::trim).unwrap_or(t);
    if gustave_units::parse_number(t).is_some() {
        format!("{t} {}", if angular { "deg" } else { "mm" })
    } else {
        t.to_string()
    }
}

pub(crate) fn dim_value(v: &str) -> Value {
    match v.trim().strip_prefix('=') {
        Some(e) => Value::Expr(e.trim().to_string()),
        None => Value::Expr(v.trim().to_string()),
    }
}

pub(crate) fn sk(e: gustave_sketch::SketchError) -> OpError {
    OpError::Failed(sketch_fault(&e))
}

/// A sketch editing error as a [`Fault`]: its stable code (`sketch.*`, ADR-0021), the ids
/// it names and its English message.
pub fn sketch_fault(e: &gustave_sketch::SketchError) -> Fault {
    use gustave_sketch::SketchError as E;
    let f = Fault::new(e.code(), e.to_string());
    match e {
        E::UnknownEntity(id) => f.with("entity", id.0),
        E::WrongEntityKind { entity, expected } => {
            f.with("entity", entity.0).with("expected", *expected)
        }
        E::UnknownConstraint(id) | E::NotADimension(id) => f.with("constraint", id.0),
        E::UnknownParam(id) => f.with("param", id.0),
        E::EntityInUse { entity, used_by } => f.with("entity", entity.0).with("used_by", used_by.0),
        E::InvalidValue(v) => f.with("value", *v),
        E::Degenerate(_) | E::NonFinite => f,
    }
}

/// Error of a change refused because the sketch would no longer solve: a solver fault
/// (conflict, no convergence) becomes [`codes::SKETCH_WOULD_BREAK`] (the solver code is
/// kept as parameter `cause`); any other fault (bad dimension value…) keeps its own code
/// and parameters, with `message`.
pub(crate) fn would_break(message: String, cause: Fault) -> OpError {
    if cause.is(codes::SKETCH_OVER_CONSTRAINED) || cause.is(codes::SKETCH_NOT_SOLVED) {
        OpError::Failed(
            Fault::new(codes::SKETCH_WOULD_BREAK, message)
                .with("cause", cause.code.as_str())
                .with(
                    "cause_params",
                    serde_json::to_value(&cause.params).unwrap_or_default(),
                ),
        )
    } else {
        OpError::Failed(Fault { message, ..cause })
    }
}

#[derive(Deserialize, JsonSchema)]
struct CreateParams {
    /// Sketch name (generated when omitted).
    #[serde(default)]
    name: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct SketchCreated {
    /// Sketch name.
    name: String,
    /// The new sketch object (uniform form).
    created: Vec<Created>,
}

#[derive(Deserialize, JsonSchema)]
struct PointParams {
    /// Sketch name.
    sketch: String,
    /// X (number in mm or length string).
    x: serde_json::Value,
    /// Y (number in mm or length string).
    y: serde_json::Value,
    /// Fix the point in place.
    #[serde(default)]
    fixed: bool,
}

#[derive(Deserialize, JsonSchema)]
struct LineParams {
    /// Sketch name.
    sketch: String,
    /// Start `[x, y]` (mm numbers or length strings).
    start: [serde_json::Value; 2],
    /// End `[x, y]`.
    end: [serde_json::Value; 2],
    /// Construction geometry (not part of profiles).
    #[serde(default)]
    construction: bool,
}

#[derive(Deserialize, JsonSchema)]
struct CircleParams {
    /// Sketch name.
    sketch: String,
    /// Centre `[x, y]`.
    center: [serde_json::Value; 2],
    /// Radius.
    radius: serde_json::Value,
    /// Construction geometry (not part of profiles).
    #[serde(default)]
    construction: bool,
}

#[derive(Serialize, JsonSchema)]
struct EntityIds {
    /// Main entity id.
    entity: u32,
    /// Ids of the defining points.
    points: Vec<u32>,
    /// Everything created (uniform form: `sketch.line`, `sketch.point`…).
    created: Vec<Created>,
}

#[derive(Deserialize, JsonSchema)]
struct ConstraintParams {
    /// Sketch name.
    sketch: String,
    /// Constraint, e.g. `{"Horizontal": {"line": 3}}` or
    /// `{"Distance": {"a": 1, "b": 2, "value": 0}}` (ids are entity numbers).
    #[schemars(with = "serde_json::Value")]
    constraint: serde_json::Value,
    /// For dimensional constraints: driving expression, e.g. `"width / 2"` or `"30 deg"`.
    #[serde(default)]
    value: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct ConstraintAdded {
    /// Constraint id.
    constraint: u32,
    /// The constraint (uniform form).
    created: Vec<Created>,
}

#[derive(Deserialize, JsonSchema)]
struct ArcParams {
    /// Sketch name.
    sketch: String,
    /// Centre `[x, y]`.
    center: [serde_json::Value; 2],
    /// Start point `[x, y]` (the arc runs counter-clockwise from start to end).
    start: [serde_json::Value; 2],
    /// End point `[x, y]`.
    end: [serde_json::Value; 2],
    /// Construction geometry.
    #[serde(default)]
    construction: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ConstructionParams {
    /// Sketch name.
    sketch: String,
    /// Entity id.
    entity: u32,
    /// `true` for construction geometry.
    construction: bool,
}

#[derive(Deserialize, JsonSchema)]
struct DimParams {
    /// Sketch name.
    sketch: String,
    /// Constraint id.
    constraint: u32,
    /// Driving expression.
    value: String,
}

#[derive(Deserialize, JsonSchema)]
struct RectParams {
    /// Sketch name.
    sketch: String,
    /// Corner `[x, y]` (fixed when `fix_corner` is true).
    #[serde(default = "zero2")]
    corner: [serde_json::Value; 2],
    /// Width expression, e.g. `"80 mm"` or `"width"`.
    width: String,
    /// Height expression.
    height: String,
    /// Fix the corner (default true).
    #[serde(default = "yes")]
    fix_corner: bool,
}

fn zero2() -> [serde_json::Value; 2] {
    [json!(0.0), json!(0.0)]
}
fn yes() -> bool {
    true
}

#[derive(Serialize, JsonSchema)]
struct RectIds {
    /// Lines (bottom, right, top, left).
    lines: Vec<u32>,
    /// Corner points (counter-clockwise from the first corner).
    corners: Vec<u32>,
    /// Width and height constraint ids.
    dimensions: Vec<u32>,
    /// Everything created: lines, points and constraints (uniform form).
    created: Vec<Created>,
}

#[derive(Deserialize, JsonSchema)]
struct SketchParam {
    /// Sketch name.
    sketch: String,
}

#[derive(Serialize, JsonSchema)]
struct Status {
    /// English status text (for humans and logs).
    status: String,
    /// Stable status code: `fully_constrained`, `under_constrained` or
    /// `over_constrained` (ADR-0021: decide on it, never on `status`).
    status_code: String,
    dof: usize,
    converged: bool,
    entities: Vec<serde_json::Value>,
    constraints: Vec<serde_json::Value>,
    /// Constraints that would remove the remaining degrees of freedom without moving
    /// anything (`constraint` is ready for sketch.add_constraint; `reason`, `removes`);
    /// empty unless under-constrained.
    suggestions: Vec<serde_json::Value>,
}

fn entity_ids(((entity, points), created): ((u32, Vec<u32>), Vec<Created>)) -> EntityIds {
    EntityIds {
        entity,
        points,
        created,
    }
}

/// Registers `sketch.*` operations.
pub fn register_sketch_ops(r: &mut Registry) {
    r.register(TypedOp::new(
        "sketch.create",
        "Create a sketch",
        "Creates an empty 2D sketch (units: mm, radians).",
        Risk::Write,
        vec![("New sketch", json!({"name": "Profile"}))],
        |s, p: CreateParams| {
            let name = p.name.unwrap_or_else(|| s.doc.unique_name("Sketch"));
            let mut o = Object::new(KIND, name.clone());
            o.props.insert(
                "sketch".into(),
                Value::Json(
                    serde_json::to_value(Sketch::new())
                        .map_err(|e| OpError::failed(e.to_string()))?,
                ),
            );
            let created = vec![Created::object(&o)];
            let origin = s.origin.clone();
            s.doc
                .transact(format!("Create {name}"), origin, |t| t.add(o))?;
            Ok(SketchCreated { name, created })
        },
    ));

    r.register(TypedOp::new(
        "sketch.add_point",
        "Add a point",
        "Adds a point to a sketch; returns its entity id.",
        Risk::Write,
        vec![(
            "Fixed origin",
            json!({"sketch": "Profile", "x": 0, "y": 0, "fixed": true}),
        )],
        |s, p: PointParams| {
            let at = Point2::new(length(&p.x)?, length(&p.y)?);
            edit(s, &p.sketch, "Add point", |sk_, _| {
                let id = if p.fixed {
                    sk_.add_fixed_point(at)
                } else {
                    sk_.add_point(at)
                };
                Ok((id.0.0, vec![id.0.0]))
            })
            .map(entity_ids)
        },
    ));

    r.register(TypedOp::new(
        "sketch.add_line",
        "Add a line",
        "Adds a line segment; returns the line id and its two point ids.",
        Risk::Write,
        vec![(
            "Line",
            json!({"sketch": "Profile", "start": [0, 0], "end": ["50 mm", 0]}),
        )],
        |s, p: LineParams| {
            let a = Point2::new(length(&p.start[0])?, length(&p.start[1])?);
            let b = Point2::new(length(&p.end[0])?, length(&p.end[1])?);
            edit(s, &p.sketch, "Add line", |sk_, _| {
                let l = sk_.add_line_xy(a, b);
                sk_.set_construction(l.0, p.construction).map_err(sk)?;
                let (pa, pb) = sk_.line_points(l).map_err(sk)?;
                Ok((l.0.0, vec![pa.0.0, pb.0.0]))
            })
            .map(entity_ids)
        },
    ));

    r.register(TypedOp::new(
        "sketch.add_circle",
        "Add a circle",
        "Adds a circle; returns the circle id and its centre point id.",
        Risk::Write,
        vec![(
            "Hole",
            json!({"sketch": "Profile", "center": [20, 10], "radius": "3 mm"}),
        )],
        |s, p: CircleParams| {
            let c = Point2::new(length(&p.center[0])?, length(&p.center[1])?);
            let r = length(&p.radius)?;
            edit(s, &p.sketch, "Add circle", |sk_, _| {
                let center = sk_.add_point(c);
                let circle = sk_.add_circle(center, r).map_err(sk)?;
                sk_.set_construction(circle.0, p.construction).map_err(sk)?;
                Ok((circle.0.0, vec![center.0.0]))
            })
            .map(entity_ids)
        },
    ));

    r.register(TypedOp::new(
        "sketch.add_constraint",
        "Add a constraint",
        "Adds a geometric or dimensional constraint. Kinds: Coincident, PointOnLine, \
         PointOnCircle, Horizontal, Vertical, Parallel, Perpendicular, TangentLineCircle, \
         TangentCircles, EqualLength, EqualRadius, Symmetric, Midpoint, Distance, \
         PointLineDistance, HorizontalDistance, VerticalDistance, Angle, Radius, Diameter, \
         Fixed. For dimensional constraints, pass `value` as an expression to drive it \
         parametrically.",
        Risk::Write,
        vec![
            ("Horizontal line", json!({"sketch": "Profile", "constraint": {"Horizontal": {"line": 2}}})),
            (
                "Driven distance",
                json!({"sketch": "Profile", "constraint": {"Distance": {"a": 0, "b": 1, "value": 0}}, "value": "width"}),
            ),
        ],
        |s, p: ConstraintParams| {
            let c: Constraint = serde_json::from_value(p.constraint)
                .map_err(|e| OpError::invalid("sketch.add_constraint", e.to_string()))?;
            let is_dim = constraint_dimension(&c).is_some();
            edit(s, &p.sketch, "Add constraint", |sk_, props| {
                let id = sk_.add_constraint(c).map_err(sk)?;
                if let Some(v) = &p.value {
                    if !is_dim {
                        return Err(OpError::failed("`value` is only valid for dimensional constraints"));
                    }
                    props.push((format!("dim_{}", id.0), Some(dim_value(v))));
                }
                Ok(id.0)
            })
            .map(|(constraint, created)| ConstraintAdded {
                constraint,
                created,
            })
        },
    ));

    r.register(TypedOp::new(
        "sketch.add_arc",
        "Add an arc",
        "Adds a counter-clockwise arc from `start` to `end` around `center` (the radius is \
         implied; the solver makes |center-start| = |center-end|). Returns the arc id and its \
         centre, start and end point ids.",
        Risk::Write,
        vec![(
            "Quarter arc",
            json!({"sketch": "Profile", "center": [0, 0], "start": [10, 0], "end": [0, 10]}),
        )],
        |s, p: ArcParams| {
            let pt = |v: &[serde_json::Value; 2]| -> Result<Point2, OpError> {
                Ok(Point2::new(length(&v[0])?, length(&v[1])?))
            };
            let (c, a, b) = (pt(&p.center)?, pt(&p.start)?, pt(&p.end)?);
            edit(s, &p.sketch, "Add arc", |sk_, _| {
                let (pc, pa, pb) = (sk_.add_point(c), sk_.add_point(a), sk_.add_point(b));
                let arc = sk_.add_arc(pc, pa, pb).map_err(sk)?;
                sk_.set_construction(arc.0, p.construction).map_err(sk)?;
                Ok((arc.0.0, vec![pc.0.0, pa.0.0, pb.0.0]))
            })
            .map(entity_ids)
        },
    ));

    r.register(TypedOp::new(
        "sketch.set_construction",
        "Toggle construction geometry",
        "Marks an entity as construction geometry (drawn dashed, ignored by profiles) or not.",
        Risk::Write,
        vec![(
            "Axis line",
            json!({"sketch": "Profile", "entity": 3, "construction": true}),
        )],
        |s, p: ConstructionParams| {
            edit(s, &p.sketch, "Set construction", |sk_, _| {
                sk_.set_construction(gustave_sketch::EntityId(p.entity), p.construction)
                    .map_err(sk)
            })
            .map(|_| ())
        },
    ));

    r.register(TypedOp::new(
        "sketch.set_dimension",
        "Drive a dimension",
        "Sets the driving expression of a dimensional constraint.",
        Risk::Write,
        vec![(
            "Width from a parameter",
            json!({"sketch": "Profile", "constraint": 4, "value": "width * 2"}),
        )],
        |s, p: DimParams| {
            let key = format!("dim_{}", p.constraint);
            // Même règle que sketch.dimension : un nombre seul prend l'unité de la cote.
            let angular = sketch_obj(s, &p.sketch)?
                .1
                .constraint(ConstraintId(p.constraint))
                .is_some_and(|c| c.is_angular());
            let value = dim_value(&dim_source(&p.value, angular));
            check_solvable(s, &p.sketch, &[(key.clone(), Some(value.clone()))], |sk_| {
                let c = sk_
                    .constraint(ConstraintId(p.constraint))
                    .ok_or_else(|| OpError::failed(format!("no constraint {}", p.constraint)))?;
                if constraint_dimension(c).is_none() {
                    return Err(OpError::failed("not a dimensional constraint"));
                }
                if sk_.is_driven(ConstraintId(p.constraint)) {
                    return Err(OpError::failed(format!(
                        "dimension {} is a driven (reference) dimension: use sketch.set_driven \
                         with \"driven\": false to drive it",
                        p.constraint
                    )));
                }
                Ok(())
            })?;
            edit(s, &p.sketch, "Set dimension", |_, props| {
                props.push((key, Some(value)));
                Ok(())
            })
            .map(|_| ())
        },
    ));

    r.register(TypedOp::new(
        "sketch.rectangle",
        "Add a constrained rectangle",
        "Adds a rectangle made of 4 lines with coincident corners, horizontal/vertical \
         constraints and driven width/height dimensions (expressions).",
        Risk::Write,
        vec![(
            "Parametric plate",
            json!({"sketch": "Profile", "width": "width", "height": "40 mm"}),
        )],
        |s, p: RectParams| {
            let (x0, y0) = (length(&p.corner[0])?, length(&p.corner[1])?);
            edit(s, &p.sketch, "Add rectangle", |sk_, props| {
                // Rough initial size; the solver applies the driving dimensions.
                let (w, h) = (10.0, 10.0);
                let pts = [(x0, y0), (x0 + w, y0), (x0 + w, y0 + h), (x0, y0 + h)];
                let mut lines = Vec::new();
                let mut ends: Vec<(PointId, PointId)> = Vec::new();
                for i in 0..4 {
                    let (a, b) = (pts[i], pts[(i + 1) % 4]);
                    let l = sk_.add_line_xy(Point2::new(a.0, a.1), Point2::new(b.0, b.1));
                    ends.push(sk_.line_points(l).map_err(sk)?);
                    lines.push(l);
                }
                for i in 0..4 {
                    let (_, end) = ends[i];
                    let (next_start, _) = ends[(i + 1) % 4];
                    sk_.add_constraint(Constraint::Coincident {
                        a: end,
                        b: next_start,
                    })
                    .map_err(sk)?;
                }
                sk_.add_constraint(Constraint::Horizontal { line: lines[0] })
                    .map_err(sk)?;
                sk_.add_constraint(Constraint::Horizontal { line: lines[2] })
                    .map_err(sk)?;
                sk_.add_constraint(Constraint::Vertical { line: lines[1] })
                    .map_err(sk)?;
                sk_.add_constraint(Constraint::Vertical { line: lines[3] })
                    .map_err(sk)?;
                let (c0, c1) = ends[0];
                let (_, c2) = ends[1];
                let wd = sk_
                    .add_constraint(Constraint::HorizontalDistance {
                        a: c0,
                        b: c1,
                        value: w,
                    })
                    .map_err(sk)?;
                let hd = sk_
                    .add_constraint(Constraint::VerticalDistance {
                        a: c1,
                        b: c2,
                        value: h,
                    })
                    .map_err(sk)?;
                if p.fix_corner {
                    sk_.add_constraint(Constraint::Fixed {
                        point: c0,
                        at: Point2::new(x0, y0),
                    })
                    .map_err(sk)?;
                }
                props.push((format!("dim_{}", wd.0), Some(dim_value(&p.width))));
                props.push((format!("dim_{}", hd.0), Some(dim_value(&p.height))));
                Ok(RectIds {
                    lines: lines.iter().map(|l| l.0.0).collect(),
                    corners: ends.iter().map(|e| e.0.0.0).collect(),
                    dimensions: vec![wd.0, hd.0],
                    created: Vec::new(),
                })
            })
            .map(|(r, created)| RectIds { created, ..r })
        },
    ));

    r.register(TypedOp::new(
        "sketch.status",
        "Sketch status",
        "Solves the sketch with the current dimension values and returns its status \
         (fully/under/over-constrained, DOF), entities with solved coordinates, constraints \
         and, when under-constrained, suggested constraints (current values: applying them \
         with sketch.add_constraint moves nothing).",
        Risk::Read,
        vec![("Status", json!({"sketch": "Profile"}))],
        |s, p: SketchParam| {
            s.doc.recompute(&s.features);
            let (id, _) = sketch_obj(s, &p.sketch)?;
            if let gustave_document::ObjectState::Error(m) = s.doc.state(id) {
                return Err(OpError::failed(m));
            }
            let out = s
                .doc
                .outputs(id)
                .ok_or_else(|| OpError::failed("not evaluated"))?;
            let solved: Sketch = match out.get("solved") {
                Some(Value::Json(j)) => {
                    serde_json::from_value(j.clone()).map_err(|e| OpError::failed(e.to_string()))?
                }
                _ => return Err(OpError::failed("no solution")),
            };
            let entities = solved
                .entities()
                .map(|(eid, e)| {
                    let mut v = serde_json::to_value(e).unwrap_or_default();
                    if let Ok(pt) = solved.point(PointId(eid)) {
                        v["at"] = json!([pt.x, pt.y]);
                    }
                    json!({"id": eid.0, "entity": v})
                })
                .collect();
            let constraints = solved
                .constraints()
                .map(|(cid, c)| json!({"id": cid.0, "constraint": c}))
                .collect();
            let text = |k: &str| {
                out.get(k).map(|v| match v {
                    Value::Text(t) => t.clone(),
                    o => o.to_string(),
                })
            };
            Ok(Status {
                status: text("status").unwrap_or_default(),
                status_code: text("status_code").unwrap_or_default(),
                dof: match out.get("dof") {
                    Some(Value::Int(i)) => *i as usize,
                    _ => 0,
                },
                converged: matches!(out.get("converged"), Some(Value::Bool(true))),
                entities,
                constraints,
                suggestions: solved
                    .suggest_constraints()
                    .into_iter()
                    .filter_map(|x| serde_json::to_value(x).ok())
                    .collect(),
            })
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_api::ExecOptions;

    /// The codes of `gustave-sketch` (which does not depend on the document) are the ones
    /// listed in `gustave_document::codes` (ADR-0021).
    #[test]
    fn sketch_error_codes_are_the_listed_ones() {
        use gustave_sketch::{EntityId, ParamId, SketchError as E};
        let cases = [
            (E::UnknownEntity(EntityId(1)), codes::SKETCH_UNKNOWN_ENTITY),
            (
                E::WrongEntityKind {
                    entity: EntityId(1),
                    expected: "line",
                },
                codes::SKETCH_WRONG_ENTITY_KIND,
            ),
            (
                E::UnknownConstraint(ConstraintId(1)),
                codes::SKETCH_UNKNOWN_CONSTRAINT,
            ),
            (E::UnknownParam(ParamId(1)), codes::SKETCH_UNKNOWN_PARAM),
            (
                E::EntityInUse {
                    entity: EntityId(1),
                    used_by: EntityId(2),
                },
                codes::SKETCH_ENTITY_IN_USE,
            ),
            (
                E::NotADimension(ConstraintId(1)),
                codes::SKETCH_NOT_A_DIMENSION,
            ),
            (E::InvalidValue(-1.0), codes::SKETCH_INVALID_VALUE),
            (E::Degenerate("x"), codes::SKETCH_DEGENERATE),
            (E::NonFinite, codes::SKETCH_NON_FINITE),
        ];
        for (e, code) in cases {
            assert_eq!(e.code(), code);
            assert!(sketch_fault(&e).is(code));
        }
    }

    fn run(s: &mut Session, r: &Registry, op: &str, p: serde_json::Value) -> serde_json::Value {
        let res = r
            .execute(s, op, p, ExecOptions::default())
            .unwrap_or_else(|e| panic!("{op}: {e}"));
        assert!(res.errors.is_empty(), "{op}: {:?}", res.errors);
        res.result
    }

    #[test]
    fn parametric_rectangle_follows_parameters() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(
            &mut s,
            &r,
            "core.parameter.set",
            json!({"name": "width", "value": "80 mm"}),
        );
        run(&mut s, &r, "sketch.create", json!({"name": "Profile"}));
        let ids = run(
            &mut s,
            &r,
            "sketch.rectangle",
            json!({"sketch": "Profile", "width": "width", "height": "width / 4"}),
        );
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "Profile"}));
        assert_eq!(st["status"], "fully constrained", "{st}");
        let corner = |st: &serde_json::Value, id: u64| -> (f64, f64) {
            let e = st["entities"]
                .as_array()
                .expect("entities")
                .iter()
                .find(|e| e["id"] == id)
                .expect("point");
            (
                e["entity"]["at"][0].as_f64().expect("x"),
                e["entity"]["at"][1].as_f64().expect("y"),
            )
        };
        let c2 = ids["corners"][2].as_u64().expect("id");
        let (x, y) = corner(&st, c2);
        assert!(
            (x - 80.0).abs() < 1e-6 && (y - 20.0).abs() < 1e-6,
            "({x}, {y})"
        );

        // Change the parameter: the sketch follows.
        run(
            &mut s,
            &r,
            "core.parameter.set",
            json!({"name": "width", "value": "120 mm"}),
        );
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "Profile"}));
        let (x, y) = corner(&st, c2);
        assert!(
            (x - 120.0).abs() < 1e-6 && (y - 30.0).abs() < 1e-6,
            "({x}, {y})"
        );

        // Dimensions are visible in expressions: Profile.dim_N.
        let dim = ids["dimensions"][0].as_u64().expect("dim");
        let res = r
            .execute(
                &mut s,
                "core.expr.evaluate",
                json!({"expression": format!("Profile.dim_{dim} / 2")}),
                ExecOptions::default(),
            )
            .expect("eval");
        assert_eq!(res.result["value"], "60 mm");
    }

    #[test]
    fn wrong_units_and_conflicts_are_errors() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        let res = r
            .execute(
                &mut s,
                "sketch.rectangle",
                json!({"sketch": "S", "width": "30 deg", "height": "10 mm"}),
                ExecOptions::default(),
            )
            .expect("op runs");
        assert!(
            res.errors[0]
                .1
                .is(gustave_document::codes::SKETCH_DIMENSION_UNITS),
            "{:?}",
            res.errors
        );
        assert_eq!(res.errors[0].1.param_str("expected"), Some("mm"));
        let res = r
            .execute(&mut s, "core.check", json!({}), ExecOptions::default())
            .expect("check");
        assert_eq!(res.result["ok"], false);
        assert_eq!(
            res.result["errors"][0][1]["code"],
            gustave_document::codes::SKETCH_DIMENSION_UNITS
        );

        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        let ids = run(
            &mut s,
            &r,
            "sketch.rectangle",
            json!({"sketch": "S", "width": "30 mm", "height": "10 mm"}),
        );
        let line = ids["lines"][0].as_u64().expect("line");
        // Vertical on a horizontal line would shrink it to a point: refused (R-015).
        let err = r
            .execute(
                &mut s,
                "sketch.add_constraint",
                json!({"sketch": "S", "constraint": {"Vertical": {"line": line}}}),
                ExecOptions::default(),
            )
            .expect_err("refused");
        assert!(err.is(gustave_document::codes::SKETCH_DEGENERATE), "{err}");
    }

    #[test]
    fn construction_freedom_and_preview() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        let l = run(
            &mut s,
            &r,
            "sketch.add_line",
            json!({"sketch": "S", "start": [0, 0], "end": [10, 0], "construction": true}),
        );
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "S"}));
        let line = st["entities"]
            .as_array()
            .expect("entities")
            .iter()
            .find(|e| e["id"] == l["entity"])
            .expect("line");
        assert_eq!(line["entity"]["construction"], true, "{line}");
        run(
            &mut s,
            &r,
            "sketch.set_construction",
            json!({"sketch": "S", "entity": l["entity"], "construction": false}),
        );
        let id = s.doc.by_name("S").expect("S").id;
        let freedom = &s.doc.outputs(id).expect("outputs")["freedom"];
        assert!(matches!(freedom, Value::Json(serde_json::Value::Array(a)) if !a.is_empty()));

        // Preview returns the modified document without applying it.
        let before = s.doc.clone();
        let (res, doc) = r
            .preview(
                &mut s,
                "sketch.add_circle",
                json!({"sketch": "S", "center": [5, 5], "radius": 1}),
            )
            .expect("preview");
        assert!(res.dry_run && !res.changes.is_empty());
        assert_ne!(doc, before);
        assert_eq!(s.doc, before);
    }

    // Revue doc 19, R-105 : les contraintes redondantes sont publiées par l'objet.
    #[test]
    fn redundant_constraints_are_published() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        let a = run(
            &mut s,
            &r,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 0]}}, "horizontal": true}),
        );
        let b = run(
            &mut s,
            &r,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"line": {"start": [0, 5], "end": [10, 5]}}, "horizontal": true}),
        );
        let id = s.doc.by_name("S").expect("S").id;
        let out = |s: &Session, k: &str| match s.doc.outputs(id).and_then(|o| o.get(k)) {
            Some(Value::Json(j)) => j.clone(),
            other => panic!("{k}: {other:?}"),
        };
        assert_eq!(out(&s, "redundant"), json!([]));
        run(
            &mut s,
            &r,
            "sketch.constrain",
            json!({"sketch": "S", "kind": "parallel", "entities": [a["entities"][0], b["entities"][0]]}),
        );
        let redundant = out(&s, "redundant");
        assert!(
            !redundant.as_array().expect("ids").is_empty(),
            "{redundant}"
        );
        assert_eq!(out(&s, "conflicting"), json!([]));
    }

    #[test]
    fn arcs_can_be_added() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        let a = run(
            &mut s,
            &r,
            "sketch.add_arc",
            json!({"sketch": "S", "center": [0, 0], "start": [10, 0], "end": [0, 10]}),
        );
        assert_eq!(a["points"].as_array().expect("points").len(), 3);
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "S"}));
        assert_eq!(st["status_code"], "under_constrained", "{st}");
    }

    #[test]
    fn line_and_driven_distance() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        let l = run(
            &mut s,
            &r,
            "sketch.add_line",
            json!({"sketch": "S", "start": [0, 0], "end": ["1 in", 0]}),
        );
        let (a, b) = (l["points"][0].clone(), l["points"][1].clone());
        run(
            &mut s,
            &r,
            "sketch.add_constraint",
            json!({"sketch": "S", "constraint": {"Fixed": {"point": a, "at": {"x": 0.0, "y": 0.0}}}}),
        );
        let c = run(
            &mut s,
            &r,
            "sketch.add_constraint",
            json!({"sketch": "S", "constraint": {"Distance": {"a": a, "b": b, "value": 1.0}}, "value": "42 mm"}),
        );
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "S"}));
        assert_eq!(st["status_code"], "under_constrained", "{st}");
        run(
            &mut s,
            &r,
            "sketch.set_dimension",
            json!({"sketch": "S", "constraint": c["constraint"], "value": "50 mm"}),
        );
        let res = r
            .execute(
                &mut s,
                "core.expr.evaluate",
                json!({"expression": format!("S.dim_{}", c["constraint"])}),
                ExecOptions::default(),
            )
            .expect("eval");
        assert_eq!(res.result["value"], "50 mm");
    }

    #[test]
    fn status_suggests_missing_constraints() {
        let r = crate::full_registry();
        let mut s = crate::session(gustave_document::Document::new("t"), "test");
        run(&mut s, &r, "sketch.create", json!({"name": "S"}));
        run(
            &mut s,
            &r,
            "sketch.add_line",
            json!({"sketch": "S", "start": [0, 0], "end": [10, 0.05]}),
        );
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "S"}));
        let list = st["suggestions"].as_array().expect("suggestions").clone();
        assert_eq!(list[0]["reason"], "nearly_horizontal", "{st}");
        for x in &list {
            run(
                &mut s,
                &r,
                "sketch.add_constraint",
                json!({"sketch": "S", "constraint": x["constraint"]}),
            );
        }
        let st = run(&mut s, &r, "sketch.status", json!({"sketch": "S"}));
        assert_eq!(st["status"], "fully constrained", "{st}");
        assert!(st["suggestions"].as_array().expect("empty").is_empty());
    }

    /// Direction (degrees) of line `line` in the solved sketch `S`.
    fn solved_direction(s: &Session, line: u64) -> f64 {
        let o = s.doc.by_name("S").expect("S");
        let Some(Value::Json(j)) = s.doc.outputs(o.id).and_then(|out| out.get("solved")) else {
            panic!("S not solved: {:?}", s.doc.state(o.id));
        };
        let sk: Sketch = serde_json::from_value(j.clone()).expect("sketch");
        let (a, b) = sk
            .line(gustave_sketch::LineId(gustave_sketch::EntityId(
                line as u32,
            )))
            .expect("line");
        (b.y - a.y).atan2(b.x - a.x).to_degrees()
    }

    // R-010 : un angle sans unité (nombre, expression, paramètre) est en degrés, partout.
    #[test]
    fn plain_angle_dimensions_are_degrees() {
        let r = crate::full_registry();
        for v in ["45", "90/2", "a", "b", "45 deg", "= 30 + 15"] {
            let mut s = crate::session(gustave_document::Document::new("t"), "test");
            run(
                &mut s,
                &r,
                "core.parameter.set",
                json!({"name": "a", "value": "45"}),
            );
            run(
                &mut s,
                &r,
                "core.parameter.set",
                json!({"name": "b", "value": "45 deg"}),
            );
            run(&mut s, &r, "sketch.create", json!({"name": "S"}));
            let l1 = run(
                &mut s,
                &r,
                "sketch.add_line",
                json!({"sketch": "S", "start": [0, 0], "end": [10, 0]}),
            );
            let l2 = run(
                &mut s,
                &r,
                "sketch.add_line",
                json!({"sketch": "S", "start": [0, 0], "end": [7, 7.5]}),
            );
            let d = run(
                &mut s,
                &r,
                "sketch.dimension",
                json!({"sketch": "S", "kind": "angle", "entities": [l1["entity"], l2["entity"]], "value": v}),
            );
            let dir = solved_direction(&s, l2["entity"].as_u64().expect("id"))
                - solved_direction(&s, l1["entity"].as_u64().expect("id"));
            assert!((dir - 45.0).abs() < 1e-6, "`{v}` → {dir}");
            // sketch.set_dimension: same rule.
            run(
                &mut s,
                &r,
                "sketch.set_dimension",
                json!({"sketch": "S", "constraint": d["constraint"], "value": "120"}),
            );
            let dir = solved_direction(&s, l2["entity"].as_u64().expect("id"))
                - solved_direction(&s, l1["entity"].as_u64().expect("id"));
            assert!((dir - 120.0).abs() < 1e-6, "120 → {dir}");
            // Out of (0, 180): refused with a message.
            for bad in ["0", "180", "200 deg", "-30"] {
                let e = r
                    .execute(
                        &mut s,
                        "sketch.set_dimension",
                        json!({"sketch": "S", "constraint": d["constraint"], "value": bad}),
                        ExecOptions::default(),
                    )
                    .expect_err(bad);
                assert!(
                    e.is(gustave_document::codes::SKETCH_ANGLE_RANGE),
                    "{bad}: {e}"
                );
            }
        }
    }
}
