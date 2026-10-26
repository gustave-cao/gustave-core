//! `sketch.trim` and `sketch.extend`: the « Ajuster » and « Prolonger » tools of the 2D
//! viewports (revue doc 19, R-109).
//!
//! Conception (français) :
//! - **Ajuster** retire le morceau d'une ligne, d'un cercle ou d'un arc compris entre les
//!   deux intersections (avec les autres courbes de l'esquisse, arêtes projetées
//!   comprises, mais pas les axes : R-1112) qui encadrent le point cliqué. Sans intersection, l'entité entière part.
//!   L'entité garde son identifiant et ses contraintes (une ligne horizontale le reste,
//!   un cercle coté au Ø devient un arc coté au Ø) ; chaque extrémité créée par la coupe
//!   est contrainte sur la courbe qui coupe (`PointOnLine` / `PointOnCircle`). Couper au
//!   milieu d'une ligne ou d'un arc en fait deux, le second aligné sur le premier
//!   (`PointOnLine`) ou de même centre.
//! - **Prolonger** allonge une ligne, par l'extrémité la plus proche du clic, jusqu'à la
//!   première courbe rencontrée ; la nouvelle extrémité est contrainte sur cette courbe.
//! - Une opération = une transaction (un pas d'annulation) ; refusée si l'esquisse ne se
//!   résoudrait plus.

use crate::sketch::{edit, eval_in, sk, sketch_obj, solve_checked};
use gustave_api::{OpError, Registry, Risk, Session, TypedOp};
use gustave_math::{Point2, Vec2};
use gustave_sketch::{
    ArcId, CircleId, CircularId, Constraint, ConstraintId, EntityId, EntityKind, LineId, PointId,
    Sketch,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::f64::consts::TAU;

const EPS: f64 = 1e-9;

/// Parameters of `sketch.trim` and `sketch.extend`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrimParams {
    /// Sketch name.
    pub sketch: String,
    /// Entity id of the line, circle or arc (a line for `sketch.extend`).
    pub entity: u32,
    /// Point clicked on the entity `[x, y]` (mm): the piece around it is removed
    /// (trim), the end nearest to it is extended (extend).
    pub at: [f64; 2],
}

impl TrimParams {
    /// Parameters as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Result of `sketch.trim` and `sketch.extend`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrimResult {
    /// The entity was removed entirely (nothing cuts it).
    pub removed: bool,
    /// Entity created by splitting (cut in the middle of a line or an arc).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<u32>,
    /// Constraints created (cut points on the cutting curves).
    pub constraints: Vec<u32>,
}

/// A curve of the sketch as plain geometry.
#[derive(Debug, Clone, Copy)]
enum Curve {
    /// Segment, or unbounded line (sketch axes).
    Line {
        a: Point2,
        b: Point2,
        unbounded: bool,
    },
    /// Full circle.
    Circle { c: Point2, r: f64 },
    /// Counter-clockwise arc.
    Arc {
        c: Point2,
        r: f64,
        a0: f64,
        sweep: f64,
    },
}

fn angle_of(c: Point2, p: Point2) -> f64 {
    (p.y - c.y).atan2(p.x - c.x).rem_euclid(TAU)
}

impl Curve {
    fn of(s: &Sketch, id: EntityId) -> Option<Curve> {
        let e = s.entity(id)?;
        Some(match e.kind {
            EntityKind::Line { .. } => {
                let (a, b) = s.line(LineId(id)).ok()?;
                Curve::Line {
                    a,
                    b,
                    unbounded: e.is_unbounded(),
                }
            }
            EntityKind::Circle { .. } => {
                let (c, r) = s.circle(CircleId(id)).ok()?;
                Curve::Circle { c, r }
            }
            EntityKind::Arc { .. } => {
                let g = s.arc(ArcId(id)).ok()?;
                Curve::Arc {
                    c: g.center,
                    r: g.radius,
                    a0: g.start_angle.rem_euclid(TAU),
                    sweep: g.sweep,
                }
            }
            EntityKind::Point { .. } => return None,
        })
    }

    /// Parameter of a point on the curve: `t` along a line (0 at the start, 1 at the
    /// end), angle from the start for an arc, absolute angle for a circle.
    fn param(&self, p: Point2) -> f64 {
        match *self {
            Curve::Line { a, b, .. } => {
                let d = b - a;
                (p - a).dot(d) / d.length_squared().max(1e-300)
            }
            Curve::Circle { c, .. } => angle_of(c, p),
            Curve::Arc { c, a0, .. } => (angle_of(c, p) - a0).rem_euclid(TAU),
        }
    }

    /// `true` if `p` (on the underlying line or circle) lies within the curve's extent.
    fn contains(&self, p: Point2) -> bool {
        match *self {
            Curve::Line {
                unbounded: true, ..
            }
            | Curve::Circle { .. } => true,
            Curve::Line { .. } => {
                let t = self.param(p);
                (-EPS..=1.0 + EPS).contains(&t)
            }
            Curve::Arc { sweep, .. } => {
                let t = self.param(p);
                t <= sweep + EPS || t >= TAU - EPS
            }
        }
    }

    fn support(&self) -> Support {
        match *self {
            Curve::Line { a, b, .. } => Support::Line(a, b),
            Curve::Circle { c, r } | Curve::Arc { c, r, .. } => Support::Circle(c, r),
        }
    }
}

/// Infinite line or full circle under a curve.
#[derive(Debug, Clone, Copy)]
enum Support {
    Line(Point2, Point2),
    Circle(Point2, f64),
}

fn cross(a: Vec2, b: Vec2) -> f64 {
    a.x * b.y - a.y * b.x
}

/// Intersections of the supports (infinite lines, full circles).
fn support_hits(a: Support, b: Support) -> Vec<Point2> {
    match (a, b) {
        (Support::Line(p, q), Support::Line(r, s)) => {
            let (d1, d2) = (q - p, s - r);
            let den = cross(d1, d2);
            if den.abs() < 1e-12 * d1.length() * d2.length() {
                return Vec::new();
            }
            let t = cross(r - p, d2) / den;
            vec![p + d1 * t]
        }
        (Support::Line(p, q), Support::Circle(c, r))
        | (Support::Circle(c, r), Support::Line(p, q)) => {
            let d = q - p;
            let f = p - c;
            let (aa, bb, cc) = (d.dot(d), 2.0 * f.dot(d), f.dot(f) - r * r);
            let disc = bb * bb - 4.0 * aa * cc;
            if aa < 1e-300 || disc < -1e-12 * aa * r * r {
                return Vec::new();
            }
            let sq = disc.max(0.0).sqrt();
            let mut out = vec![p + d * ((-bb - sq) / (2.0 * aa))];
            if sq > 1e-12 {
                out.push(p + d * ((-bb + sq) / (2.0 * aa)));
            }
            out
        }
        (Support::Circle(c1, r1), Support::Circle(c2, r2)) => {
            let d = c2 - c1;
            let dist = d.length();
            if dist < 1e-12 || dist > r1 + r2 + 1e-12 || dist < (r1 - r2).abs() - 1e-12 {
                return Vec::new();
            }
            let a = (r1 * r1 - r2 * r2 + dist * dist) / (2.0 * dist);
            let h = (r1 * r1 - a * a).max(0.0).sqrt();
            let u = d * (1.0 / dist);
            let m = c1 + u * a;
            let n = Vec2::new(-u.y, u.x);
            let mut out = vec![m + n * h];
            if h > 1e-12 {
                out.push(m - n * h);
            }
            out
        }
    }
}

/// Cut points on `target`: intersections with every other curve, with their parameter
/// on `target` and the cutting entity, sorted by parameter. The sketch axes (unbounded
/// references) count only when `axes` is set: they never limit a trim, as in the
/// usual modellers (revue doc 19, vague de contrôle, R-1112), but a line may be extended
/// up to them.
fn cuts(s: &Sketch, target: EntityId, curve: &Curve, axes: bool) -> Vec<(f64, Point2, EntityId)> {
    let mut out = Vec::new();
    for (id, e) in s.entities() {
        if id == target || (!axes && e.is_unbounded()) {
            continue;
        }
        let Some(other) = Curve::of(s, id) else {
            continue;
        };
        for p in support_hits(curve.support(), other.support()) {
            if curve.contains(p) && other.contains(p) {
                out.push((curve.param(p), p, id));
            }
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.0.cmp(&b.2.0)));
    out
}

/// Constraint putting `point` on the cutting curve `cutter`.
fn on_cutter(s: &Sketch, point: PointId, cutter: EntityId) -> Option<Constraint> {
    Some(match s.entity(cutter)?.kind {
        EntityKind::Line { .. } => Constraint::PointOnLine {
            point,
            line: LineId(cutter),
        },
        EntityKind::Circle { .. } => Constraint::PointOnCircle {
            point,
            circle: CircularId::Circle(CircleId(cutter)),
        },
        EntityKind::Arc { .. } => Constraint::PointOnCircle {
            point,
            circle: CircularId::Arc(ArcId(cutter)),
        },
        EntityKind::Point { .. } => return None,
    })
}

/// Removes a point if nothing is built on it any more; returns the removed constraints.
fn drop_point(s: &mut Sketch, p: PointId) -> Result<Vec<ConstraintId>, OpError> {
    if s.entity(p.0).is_none() || s.point_used(p, None) {
        return Ok(Vec::new());
    }
    s.remove_entity(p.0).map_err(sk)
}

/// Removes a curve and its points that nothing else uses.
fn drop_curve(s: &mut Sketch, id: EntityId) -> Result<Vec<ConstraintId>, OpError> {
    let points = s
        .entity(id)
        .map(|e| e.referenced_points())
        .unwrap_or_default();
    let mut removed = s.remove_entity(id).map_err(sk)?;
    for p in points {
        removed.extend(drop_point(s, p)?);
    }
    Ok(removed)
}

/// A cut point and the entity that cuts there.
type Cut = (Point2, EntityId);

/// Neighbouring cuts of parameter `t0`: the last one before and the first one after,
/// away from the ends (`lo_end`, `hi_end`) of an open curve.
fn bracket(
    cuts: &[(f64, Point2, EntityId)],
    t0: f64,
    lo_end: f64,
    hi_end: f64,
) -> (Option<Cut>, Option<Cut>) {
    let tol = 1e-7 * (hi_end - lo_end).abs().max(1.0);
    let lo = cuts
        .iter()
        .rev()
        .find(|(t, _, _)| *t < t0 && *t > lo_end + tol)
        .map(|(_, p, e)| (*p, *e));
    let hi = cuts
        .iter()
        .find(|(t, _, _)| *t > t0 && *t < hi_end - tol)
        .map(|(_, p, e)| (*p, *e));
    (lo, hi)
}

/// Applies the trim to `s`; returns the result and the removed constraint ids.
fn trim_sketch(
    s: &mut Sketch,
    id: EntityId,
    at: Point2,
) -> Result<(TrimResult, Vec<ConstraintId>), OpError> {
    let op = "sketch.trim";
    let e = s
        .entity(id)
        .cloned()
        .ok_or_else(|| OpError::invalid(op, format!("no entity {}", id.0)))?;
    if e.is_external() {
        return Err(crate::sketch_draw::reference_refused(op, id.0));
    }
    let curve = Curve::of(s, id)
        .ok_or_else(|| OpError::invalid(op, "only lines, circles and arcs can be trimmed"))?;
    let cuts = cuts(s, id, &curve, false);
    let mut res = TrimResult::default();
    let mut removed = Vec::new();
    let add =
        |s: &mut Sketch, res: &mut TrimResult, c: Option<Constraint>| -> Result<(), OpError> {
            if let Some(c) = c {
                res.constraints.push(s.add_constraint(c).map_err(sk)?.0);
            }
            Ok(())
        };
    let t0 = curve.param(at);
    match (e.kind, curve) {
        (EntityKind::Line { start, end }, _) => {
            let (lo, hi) = bracket(&cuts, t0, 0.0, 1.0);
            match (lo, hi) {
                (None, None) => {
                    removed = drop_curve(s, id)?;
                    res.removed = true;
                }
                (Some((p, cutter)), None) => {
                    let np = s.add_point(p);
                    s.set_line_points(LineId(id), start, np).map_err(sk)?;
                    removed = drop_point(s, end)?;
                    let c = on_cutter(s, np, cutter);
                    add(s, &mut res, c)?;
                }
                (None, Some((p, cutter))) => {
                    let np = s.add_point(p);
                    s.set_line_points(LineId(id), np, end).map_err(sk)?;
                    removed = drop_point(s, start)?;
                    let c = on_cutter(s, np, cutter);
                    add(s, &mut res, c)?;
                }
                (Some((p1, c1)), Some((p2, c2))) => {
                    let (n1, n2) = (s.add_point(p1), s.add_point(p2));
                    s.set_line_points(LineId(id), start, n1).map_err(sk)?;
                    let l2 = s.add_line(n2, end).map_err(sk)?;
                    s.set_construction(l2.0, e.construction).map_err(sk)?;
                    res.split = Some(l2.0.0);
                    for c in [
                        on_cutter(s, n1, c1),
                        on_cutter(s, n2, c2),
                        Some(Constraint::PointOnLine {
                            point: n2,
                            line: LineId(id),
                        }),
                        Some(Constraint::PointOnLine {
                            point: end,
                            line: LineId(id),
                        }),
                    ] {
                        add(s, &mut res, c)?;
                    }
                }
            }
        }
        (EntityKind::Arc { center, start, end }, Curve::Arc { sweep, .. }) => {
            let (lo, hi) = bracket(&cuts, t0, 0.0, sweep);
            match (lo, hi) {
                (None, None) => {
                    removed = drop_curve(s, id)?;
                    res.removed = true;
                }
                (Some((p, cutter)), None) => {
                    let np = s.add_point(p);
                    s.set_arc_points(ArcId(id), start, np).map_err(sk)?;
                    removed = drop_point(s, end)?;
                    let c = on_cutter(s, np, cutter);
                    add(s, &mut res, c)?;
                }
                (None, Some((p, cutter))) => {
                    let np = s.add_point(p);
                    s.set_arc_points(ArcId(id), np, end).map_err(sk)?;
                    removed = drop_point(s, start)?;
                    let c = on_cutter(s, np, cutter);
                    add(s, &mut res, c)?;
                }
                (Some((p1, c1)), Some((p2, c2))) => {
                    let (n1, n2) = (s.add_point(p1), s.add_point(p2));
                    s.set_arc_points(ArcId(id), start, n1).map_err(sk)?;
                    let a2 = s.add_arc(center, n2, end).map_err(sk)?;
                    s.set_construction(a2.0, e.construction).map_err(sk)?;
                    res.split = Some(a2.0.0);
                    for c in [on_cutter(s, n1, c1), on_cutter(s, n2, c2)] {
                        add(s, &mut res, c)?;
                    }
                }
            }
        }
        (EntityKind::Circle { .. }, _) => {
            // Morceau retiré : de la dernière coupe avant le clic à la première après
            // (dans le sens trigonométrique, en faisant le tour).
            let mut angles: Vec<(f64, Point2, EntityId)> = Vec::new();
            for c in &cuts {
                if angles.iter().all(|a| (a.0 - c.0).abs() > 1e-7) {
                    angles.push(*c);
                }
            }
            match angles.len() {
                0 => {
                    removed = drop_curve(s, id)?;
                    res.removed = true;
                }
                1 => {
                    return Err(OpError::invalid(
                        op,
                        "the circle is cut only once: nothing to trim",
                    ));
                }
                _ => {
                    let lo = angles
                        .iter()
                        .rev()
                        .find(|a| a.0 < t0)
                        .or(angles.last())
                        .copied()
                        .unwrap_or(angles[0]);
                    let hi = angles
                        .iter()
                        .find(|a| a.0 > t0)
                        .or(angles.first())
                        .copied()
                        .unwrap_or(angles[0]);
                    // L'arc gardé va de la coupe « après » à la coupe « avant ».
                    let (a, b) = (s.add_point(hi.1), s.add_point(lo.1));
                    s.circle_to_arc(CircleId(id), a, b).map_err(sk)?;
                    for c in [on_cutter(s, a, hi.2), on_cutter(s, b, lo.2)] {
                        add(s, &mut res, c)?;
                    }
                }
            }
        }
        _ => return Err(OpError::invalid(op, "nothing to trim")),
    }
    Ok((res, removed))
}

/// Applies the extension to `s`.
fn extend_sketch(
    s: &mut Sketch,
    id: EntityId,
    at: Point2,
) -> Result<(TrimResult, Vec<ConstraintId>), OpError> {
    let op = "sketch.extend";
    let e = s
        .entity(id)
        .cloned()
        .ok_or_else(|| OpError::invalid(op, format!("no entity {}", id.0)))?;
    let EntityKind::Line { start, end } = e.kind else {
        return Err(OpError::invalid(op, "only lines can be extended"));
    };
    if e.is_external() {
        return Err(crate::sketch_draw::reference_refused(op, id.0));
    }
    let (a, b) = s.line(LineId(id)).map_err(sk)?;
    let at_end = at.distance(b) <= at.distance(a);
    let line = Curve::Line {
        a,
        b,
        unbounded: true,
    };
    let candidates = cuts(s, id, &line, true);
    // Première intersection au-delà de l'extrémité choisie.
    let hit = if at_end {
        candidates.iter().find(|(t, _, _)| *t > 1.0 + 1e-9)
    } else {
        candidates.iter().rev().find(|(t, _, _)| *t < -1e-9)
    };
    let Some(&(_, p, cutter)) = hit else {
        return Err(OpError::InvalidParams {
            op: op.to_string(),
            fault: gustave_document::Fault::new(
                gustave_document::codes::SKETCH_NOTHING_TO_EXTEND,
                "no curve to extend the line to",
            )
            .with("entity", id.0),
        });
    };
    let np = s.add_point(p);
    let (keep, old) = if at_end { (start, end) } else { (end, start) };
    if at_end {
        s.set_line_points(LineId(id), keep, np).map_err(sk)?;
    } else {
        s.set_line_points(LineId(id), np, keep).map_err(sk)?;
    }
    let removed = drop_point(s, old)?;
    let mut res = TrimResult::default();
    if let Some(c) = on_cutter(s, np, cutter) {
        res.constraints.push(s.add_constraint(c).map_err(sk)?.0);
    }
    Ok((res, removed))
}

type Edit = fn(&mut Sketch, EntityId, Point2) -> Result<(TrimResult, Vec<ConstraintId>), OpError>;

fn run_edit(
    s: &mut Session,
    p: TrimParams,
    op: &str,
    label: &str,
    f: Edit,
) -> Result<TrimResult, OpError> {
    if !(p.at[0].is_finite() && p.at[1].is_finite()) {
        return Err(OpError::invalid(op, "non-finite position"));
    }
    s.doc.recompute(&s.features);
    let (oid, mut trial) = sketch_obj(s, &p.sketch)?;
    let trial_base = trial.clone();
    let was_error = matches!(s.doc.state(oid), gustave_document::ObjectState::Error(_));
    let at = Point2::new(p.at[0], p.at[1]);
    // Essai à blanc : refusé si l'esquisse ne se résoudrait plus.
    let (_, removed) = f(&mut trial, EntityId(p.entity), at)?;
    let mut object = s
        .doc
        .get(oid)
        .cloned()
        .ok_or_else(|| OpError::failed("sketch vanished"))?;
    for c in &removed {
        object.props.shift_remove(&format!("dim_{}", c.0));
    }
    if let Err(m) = solve_checked(&mut trial, &object, |v, l| eval_in(&s.doc, v, l)) {
        if !was_error {
            return Err(crate::sketch::would_break(
                format!("this would break the sketch: {m}"),
                m,
            ));
        }
    }
    let snapshot = s.doc.get(oid).cloned();
    let outputs = s.doc.outputs(oid).cloned();
    edit(s, &p.sketch, label, |sk_, props| {
        let (res, removed) = f(sk_, EntityId(p.entity), at)?;
        let ids: std::collections::BTreeSet<u32> = removed.iter().map(|c| c.0).collect();
        for c in removed {
            props.push((format!("dim_{}", c.0), None));
            props.push((format!("dimpos_{}", c.0), None));
        }
        // Cotes nommées supprimées : leurs utilisatrices gardent la valeur (lot I1).
        if let Some(o) = &snapshot {
            let (unlink, _) =
                crate::sketch_refs::unlink_removed(o, outputs.as_ref(), &trial_base, &ids);
            props.extend(unlink);
        }
        Ok(res)
    })
    .map(|(r, _)| r)
}

/// Registers `sketch.trim` and `sketch.extend`.
pub fn register_trim_ops(r: &mut Registry) {
    r.register(TypedOp::new(
        "sketch.trim",
        "Trim a sketch curve",
        "Removes the piece of a line, circle or arc between the two intersections (with the \
         other curves, projected edges included, the sketch axes excepted) around the \
         point `at`; without \
         intersection the whole entity is removed. The entity keeps its id and constraints; \
         every new end point is constrained on the cutting curve. Cutting in the middle of \
         a line or an arc splits it in two (`split`). One undo step.",
        Risk::Write,
        vec![(
            "Trim line 4 near (12, 0)",
            json!({"sketch": "Profile", "entity": 4, "at": [12, 0]}),
        )],
        |s, p: TrimParams| run_edit(s, p, "sketch.trim", "Trim", trim_sketch),
    ));
    r.register(TypedOp::new(
        "sketch.extend",
        "Extend a sketch line",
        "Extends a line, from its end nearest to `at`, to the first curve it meets; the new \
         end point is constrained on that curve (the constraints of the old end point are \
         dropped). One undo step.",
        Risk::Write,
        vec![(
            "Extend line 4 from its end near (30, 0)",
            json!({"sketch": "Profile", "entity": 4, "at": [30, 0]}),
        )],
        |s, p: TrimParams| run_edit(s, p, "sketch.extend", "Extend", extend_sketch),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sketch_draw::{DrawResult, sketch_of};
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

    fn draw(r: &Registry, s: &mut Session, shape: serde_json::Value) -> DrawResult {
        let res = r
            .execute(
                s,
                "sketch.draw",
                json!({"sketch": "S", "shape": shape}),
                ExecOptions::default(),
            )
            .expect("draw");
        serde_json::from_value(res.result).expect("result")
    }

    fn run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> TrimResult {
        let res = r.execute(s, op, p, ExecOptions::default()).expect(op);
        serde_json::from_value(res.result).expect("result")
    }

    /// Revue doc 19, vague de contrôle, R-1112 : les axes de l'esquisse ne limitent pas
    /// l'ajustement (constat ESQ2-4 : un moignon de 0,65 mm restait au-delà de l'axe Y),
    /// mais une ligne se prolonge jusqu'à eux.
    #[test]
    fn axes_do_not_limit_a_trim_but_stop_an_extension() {
        let r = crate::full_registry();
        let mut s = crate::session(Document::new("t"), "test");
        let mut sk = Sketch::new();
        sk.ensure_origin_and_axes();
        let l = sk.add_line_xy(Point2::new(-5.0, 1.0), Point2::new(0.65, 1.0));
        sk.add_line_xy(Point2::new(-2.1, -1.0), Point2::new(-2.1, 3.0));
        let short = sk.add_line_xy(Point2::new(-8.0, 5.0), Point2::new(-6.0, 5.0));
        let mut o = gustave_document::Object::new("sketch.sketch", "S");
        o.props.insert(
            "sketch".into(),
            gustave_document::Value::Json(serde_json::to_value(&sk).expect("json")),
        );
        s.doc.transact("add", "test", |t| t.add(o)).expect("add");
        let t = run(
            &r,
            &mut s,
            "sketch.trim",
            json!({"sketch": "S", "entity": l.0.0, "at": [0.0, 1.0]}),
        );
        assert!(t.split.is_none() && !t.removed, "{t:?}");
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let (a, b) = sk.line(l).expect("line");
        assert!(
            a.distance(Point2::new(-5.0, 1.0)) < 1e-6 && b.distance(Point2::new(-2.1, 1.0)) < 1e-6,
            "the whole right part goes, up to the vertical: {a:?} {b:?}"
        );
        // Prolonger vers la droite : jusqu'à l'axe Y (x = 0).
        run(
            &r,
            &mut s,
            "sketch.extend",
            json!({"sketch": "S", "entity": short.0.0, "at": [-6.2, 5.0]}),
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let (_, b) = sk.line(short).expect("line");
        assert!(b.distance(Point2::new(0.0, 5.0)) < 1e-6, "{b:?}");
    }

    /// Revue doc 19, R-109 : ajuster une ligne coupée par deux autres (coupe au milieu,
    /// puis d'un côté), un cercle coupé par une ligne, et prolonger une ligne.
    #[test]
    fn trim_lines_and_circles_extend_lines() {
        let (r, mut s) = setup();
        let h = draw(
            &r,
            &mut s,
            json!({"line": {"start": [0, 0], "end": [30, 0]}}),
        );
        draw(
            &r,
            &mut s,
            json!({"line": {"start": [10, -5], "end": [10, 5]}}),
        );
        draw(
            &r,
            &mut s,
            json!({"line": {"start": [20, -5], "end": [20, 5]}}),
        );
        let line = h.entities[0];
        let undo = s.doc.undo_labels().len();
        // Au milieu : deux morceaux [0, 10] et [20, 30].
        let t = run(
            &r,
            &mut s,
            "sketch.trim",
            json!({"sketch": "S", "entity": line, "at": [15, 0]}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        let split = t.split.expect("split");
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let (a, b) = sk.line(LineId(EntityId(line))).expect("line");
        assert!(
            a.distance(Point2::new(0.0, 0.0)) < 1e-6 && b.distance(Point2::new(10.0, 0.0)) < 1e-6,
            "{a:?} {b:?}"
        );
        let (c, d) = sk.line(LineId(EntityId(split))).expect("split");
        assert!(
            c.distance(Point2::new(20.0, 0.0)) < 1e-6 && d.distance(Point2::new(30.0, 0.0)) < 1e-6,
            "{c:?} {d:?}"
        );
        // Un côté : le bout [20, 30] au-delà de x = 20 n'est plus coupé que d'un côté.
        let t = run(
            &r,
            &mut s,
            "sketch.trim",
            json!({"sketch": "S", "entity": split, "at": [25, 0]}),
        );
        assert!(t.removed, "nothing cuts [20, 30] beyond its start: removed");
        // Prolonger [0, 10] par son extrémité droite : jusqu'à x = 20.
        run(
            &r,
            &mut s,
            "sketch.extend",
            json!({"sketch": "S", "entity": line, "at": [9, 0]}),
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let (_, b) = sk.line(LineId(EntityId(line))).expect("line");
        assert!(b.distance(Point2::new(20.0, 0.0)) < 1e-6, "{b:?}");

        // Cercle coupé par une ligne : il devient l'arc opposé au clic.
        let c = draw(
            &r,
            &mut s,
            json!({"circle": {"center": [50, 0], "radius": 5}}),
        );
        draw(
            &r,
            &mut s,
            json!({"line": {"start": [50, -10], "end": [50, 10]}}),
        );
        let circle = c.entities[0];
        run(
            &r,
            &mut s,
            "sketch.trim",
            json!({"sketch": "S", "entity": circle, "at": [55, 0]}),
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let g = sk.arc(ArcId(EntityId(circle))).expect("now an arc");
        assert!((g.radius - 5.0).abs() < 1e-6);
        assert!((g.sweep - std::f64::consts::PI).abs() < 1e-6, "{g:?}");
        // The kept half is on the left (x < 50).
        let mid = g.start_angle + g.sweep / 2.0;
        assert!(mid.cos() < -0.99, "{g:?}");
        // Nothing to extend to: refused.
        let e = r.execute(
            &mut s,
            "sketch.extend",
            json!({"sketch": "S", "entity": line, "at": [0, 0]}),
            ExecOptions::default(),
        );
        assert!(e.is_err());
    }
}
