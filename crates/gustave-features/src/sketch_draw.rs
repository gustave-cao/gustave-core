//! `sketch.draw` and `sketch.drag_point`: the operations behind the mouse tools of the 2D
//! viewports (first written in `gustave-sketch-tools`, moved here so that the CLI, the MCP
//! server and scripts know them).
//!
//! Choix de conception :
//! - `sketch.draw` crée **une** entité (point, ligne, rectangle, cercle, arc) avec ses
//!   contraintes inférées (coïncidences avec des points existants, horizontale/verticale) en
//!   **une seule transaction** : une entité tracée = un pas d'annulation. L'esquisse est
//!   modifiée directement (mêmes primitives que `sketch.add_line`, `sketch.add_constraint`…)
//!   puis résolue **une** fois ; l'ancienne version rejouait les opérations élémentaires sur
//!   une copie de la session (un recalcul avant/après chacune). Pour composer des opérations
//!   quelconques, le cœur offre `core.batch` (transaction groupée, voir ADR-0012).
//! - Un tracé qui rendrait l'esquisse non résoluble (contraintes conflictuelles, pas de
//!   convergence) est refusé, sauf si l'esquisse était déjà en erreur.
//! - `sketch.drag_point` déplace un point au plus près d'une cible en respectant toutes les
//!   contraintes (`Sketch::solve_with_drag` : la cible est un objectif souple, au sens des
//!   moindres carrés) et enregistre le résultat en une transaction.
//!
//! Pendant un glisser, l'interface appelle `Registry::preview_interactive` à chaque
//! mouvement (les aperçus consécutifs ne font qu'une entrée d'audit), puis
//! `Registry::execute` une seule fois au relâchement.

use crate::sketch::{
    SKETCH_KIND, dim_source, dim_value, eval_in, sk, sketch_created, sketch_obj, solve_checked,
    store,
};
use gustave_api::{Created, OpError, Registry, Risk, Session, TypedOp};
use gustave_document::{Document, ObjectState, Value};
use gustave_math::Point2;
use gustave_sketch::{Constraint, EntityId, LineId, PointId, Sketch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

/// Smallest accepted size (mm) of a drawn entity: below this the entity is degenerate.
pub const MIN_SIZE: f64 = 1e-9;

/// Geometry of the entity to draw (world coordinates in mm).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// A point.
    Point {
        /// Position `[x, y]`.
        at: [f64; 2],
    },
    /// A line segment.
    Line {
        /// Start `[x, y]`.
        start: [f64; 2],
        /// End `[x, y]`.
        end: [f64; 2],
    },
    /// An axis-aligned rectangle given by two opposite corners: 4 lines, coincident corners,
    /// horizontal and vertical constraints (no dimension).
    Rectangle {
        /// First corner `[x, y]` (handle `corner0`).
        corner: [f64; 2],
        /// Opposite corner `[x, y]` (handle `corner2`).
        opposite: [f64; 2],
    },
    /// A full circle.
    Circle {
        /// Centre `[x, y]`.
        center: [f64; 2],
        /// Radius (mm, > 0).
        radius: f64,
    },
    /// A counter-clockwise arc from `start` to `end` around `center`.
    Arc {
        /// Centre `[x, y]`.
        center: [f64; 2],
        /// Start point `[x, y]` (defines the radius).
        start: [f64; 2],
        /// End point `[x, y]` (the solver puts it on the circle).
        end: [f64; 2],
    },
}

impl Shape {
    /// Short name (`point`, `line`…), used in transaction labels.
    pub fn name(&self) -> &'static str {
        match self {
            Shape::Point { .. } => "point",
            Shape::Line { .. } => "line",
            Shape::Rectangle { .. } => "rectangle",
            Shape::Circle { .. } => "circle",
            Shape::Arc { .. } => "arc",
        }
    }

    /// Handles (named defining points) of this shape.
    pub fn handles(&self) -> &'static [Handle] {
        match self {
            Shape::Point { .. } => &[Handle::Point],
            Shape::Line { .. } => &[Handle::Start, Handle::End],
            Shape::Rectangle { .. } => &[
                Handle::Corner0,
                Handle::Corner1,
                Handle::Corner2,
                Handle::Corner3,
            ],
            Shape::Circle { .. } => &[Handle::Center],
            Shape::Arc { .. } => &[Handle::Center, Handle::Start, Handle::End],
        }
    }

    fn validate(&self) -> Result<(), String> {
        let finite = |p: &[f64; 2]| p.iter().all(|v| v.is_finite());
        let pt = |p: &[f64; 2]| Point2::new(p[0], p[1]);
        let ok = match self {
            Shape::Point { at } => finite(at),
            Shape::Line { start, end } => {
                finite(start) && finite(end) && pt(start).distance(pt(end)) > MIN_SIZE
            }
            Shape::Rectangle { corner, opposite } => {
                finite(corner)
                    && finite(opposite)
                    && (corner[0] - opposite[0]).abs() > MIN_SIZE
                    && (corner[1] - opposite[1]).abs() > MIN_SIZE
            }
            Shape::Circle { center, radius } => {
                finite(center) && radius.is_finite() && *radius > MIN_SIZE
            }
            Shape::Arc { center, start, end } => {
                finite(center)
                    && finite(start)
                    && finite(end)
                    && pt(center).distance(pt(start)) > MIN_SIZE
                    && pt(center).distance(pt(end)) > MIN_SIZE
                    && pt(start).distance(pt(end)) > MIN_SIZE
            }
        };
        if ok {
            Ok(())
        } else {
            Err(format!("degenerate or non-finite {}", self.name()))
        }
    }
}

/// A named defining point of a drawn shape.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Handle {
    /// The point of a `point` shape.
    Point,
    /// Start of a line or an arc.
    Start,
    /// End of a line or an arc.
    End,
    /// Centre of a circle or an arc.
    Center,
    /// First rectangle corner (the `corner` parameter).
    Corner0,
    /// Second rectangle corner (`opposite.x`, `corner.y`).
    Corner1,
    /// Third rectangle corner (the `opposite` parameter).
    Corner2,
    /// Fourth rectangle corner (`corner.x`, `opposite.y`).
    Corner3,
}

impl Handle {
    /// Stable name (`start`, `corner2`…), as used in the result's `handles`.
    pub fn name(self) -> &'static str {
        match self {
            Handle::Point => "point",
            Handle::Start => "start",
            Handle::End => "end",
            Handle::Center => "center",
            Handle::Corner0 => "corner0",
            Handle::Corner1 => "corner1",
            Handle::Corner2 => "corner2",
            Handle::Corner3 => "corner3",
        }
    }
}

/// A handle of the new shape made coincident with an existing point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CoincidentWith {
    /// Handle of the new shape.
    pub handle: Handle,
    /// Entity id of the existing point.
    pub point: u32,
}

/// Kind of a driving dimension created with a drawn shape (dynamic input).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DrawDimKind {
    /// Line: length (distance between its ends).
    Length,
    /// Line: inclination from the X axis.
    Angle,
    /// Rectangle: horizontal side.
    Width,
    /// Rectangle: vertical side.
    Height,
    /// Circle or arc: radius.
    Radius,
    /// Circle or arc: diameter.
    Diameter,
    /// Arc: sweep angle.
    Sweep,
}

impl DrawDimKind {
    /// `true` for angles (a plain number is read in degrees).
    pub fn is_angular(self) -> bool {
        matches!(self, DrawDimKind::Angle | DrawDimKind::Sweep)
    }
}

/// A driving dimension created together with the shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DrawDimension {
    /// What it measures.
    pub kind: DrawDimKind,
    /// Value: number (mm / deg), quantity, expression or parameter name.
    pub value: String,
}

/// Parameters of `sketch.draw`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DrawParams {
    /// Sketch name.
    pub sketch: String,
    /// Entity to create.
    pub shape: Shape,
    /// Coincident constraints with existing points (snapping).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coincident: Vec<CoincidentWith>,
    /// Line only: add a `Horizontal` constraint (inferred alignment).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub horizontal: bool,
    /// Line only: add a `Vertical` constraint (inferred alignment).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vertical: bool,
    /// Construction geometry (lines, circles and arcs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub construction: bool,
    /// Driving dimensions to create with the shape (values typed while drawing): `length`
    /// / `angle` for a line, `width` / `height` for a rectangle, `radius` / `diameter`
    /// for a circle, `radius` / `sweep` for an arc.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dimensions: Vec<DrawDimension>,
}

impl DrawParams {
    /// Parameters as JSON for [`Registry::execute`] / [`Registry::preview`].
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// Checks the geometry and the constraint requests (no document access).
    pub fn validate(&self) -> Result<(), String> {
        self.shape.validate()?;
        for c in &self.coincident {
            if !self.shape.handles().contains(&c.handle) {
                return Err(format!(
                    "a {} has no `{}` handle",
                    self.shape.name(),
                    c.handle.name()
                ));
            }
        }
        if (self.horizontal || self.vertical) && !matches!(self.shape, Shape::Line { .. }) {
            return Err("`horizontal` / `vertical` only apply to lines".into());
        }
        if self.horizontal && self.vertical {
            return Err("a line cannot be both horizontal and vertical".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for d in &self.dimensions {
            use DrawDimKind as K;
            let ok = match self.shape {
                Shape::Line { .. } => matches!(d.kind, K::Length | K::Angle),
                Shape::Rectangle { .. } => matches!(d.kind, K::Width | K::Height),
                Shape::Circle { .. } => matches!(d.kind, K::Radius | K::Diameter),
                Shape::Arc { .. } => matches!(d.kind, K::Radius | K::Diameter | K::Sweep),
                Shape::Point { .. } => false,
            };
            if !ok {
                return Err(format!(
                    "a {:?} dimension does not apply to a {}",
                    d.kind,
                    self.shape.name()
                ));
            }
            if d.value.trim().is_empty() {
                return Err(format!("empty value for the {:?} dimension", d.kind));
            }
            if !seen.insert(d.kind) {
                return Err(format!("{:?} given twice", d.kind));
            }
        }
        if seen.contains(&DrawDimKind::Radius) && seen.contains(&DrawDimKind::Diameter) {
            return Err("give either a radius or a diameter".into());
        }
        if (self.horizontal || self.vertical) && seen.contains(&DrawDimKind::Angle) {
            return Err("an inclined line cannot also be horizontal or vertical".into());
        }
        Ok(())
    }
}

/// Result of `sketch.draw`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DrawResult {
    /// Ids of the created entities (lines, circle, arc or point; points excluded).
    pub entities: Vec<u32>,
    /// Point id of every handle (`start`, `end`, `center`, `corner0`…).
    pub handles: BTreeMap<String, u32>,
    /// Ids of the created constraints.
    pub constraints: Vec<u32>,
    /// Ids of the created driving dimensions, in the order of `dimensions`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dimensions: Vec<u32>,
    /// Everything created, in the uniform form shared by every operation (lines, points,
    /// constraints…).
    #[serde(default)]
    pub created: Vec<Created>,
}

impl DrawResult {
    /// Point id of a handle.
    pub fn handle(&self, h: Handle) -> Option<u32> {
        self.handles.get(h.name()).copied()
    }
}

/// Parameters of `sketch.drag_point`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DragParams {
    /// Sketch name.
    pub sketch: String,
    /// Entity id of the point to move.
    pub point: u32,
    /// Target position `[x, y]` (mm).
    pub to: [f64; 2],
}

impl DragParams {
    /// Parameters as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Result of `sketch.drag_point`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DragResult {
    /// Position reached by the point (as close to the target as the constraints allow).
    pub at: [f64; 2],
    /// Remaining degrees of freedom of the sketch.
    pub dof: usize,
}

/// Solved geometry of a sketch object: the `solved` output when the sketch evaluates, else
/// the stored `sketch` property.
pub fn sketch_of(doc: &Document, name: &str) -> Option<Sketch> {
    let o = doc.resolve(name).ok()?;
    if o.kind != SKETCH_KIND {
        return None;
    }
    let from = |v: Option<&Value>| match v {
        Some(Value::Json(j)) => serde_json::from_value::<Sketch>(j.clone()).ok(),
        _ => None,
    };
    from(doc.outputs(o.id).and_then(|out| out.get("solved")))
        .or_else(|| from(o.props.get("sketch")))
}

fn invalid(op: &str, message: String) -> OpError {
    OpError::invalid(op, message)
}

fn pt(p: &[f64; 2]) -> Point2 {
    Point2::new(p[0], p[1])
}

/// Adds a line with its construction flag; returns `(line, start, end)`.
fn add_line(
    sketch: &mut Sketch,
    construction: bool,
    a: [f64; 2],
    b: [f64; 2],
) -> Result<(LineId, PointId, PointId), OpError> {
    let l = sketch.add_line_xy(pt(&a), pt(&b));
    sketch.set_construction(l.0, construction).map_err(sk)?;
    let (s0, e0) = sketch.line_points(l).map_err(sk)?;
    Ok((l, s0, e0))
}

/// Adds the shape and its inferred constraints to `sketch`.
fn build(sketch: &mut Sketch, p: &DrawParams) -> Result<DrawResult, OpError> {
    let construction = p.construction;
    let mut out = DrawResult::default();
    let handle = |out: &mut DrawResult, h: Handle, id: PointId| {
        out.handles.insert(h.name().into(), id.0.0);
    };
    let mut constraints: Vec<Constraint> = Vec::new();
    match &p.shape {
        Shape::Point { at } => {
            let id = sketch.add_point(pt(at));
            handle(&mut out, Handle::Point, id);
        }
        Shape::Line { start, end } => {
            let (line, a, b) = add_line(sketch, construction, *start, *end)?;
            out.entities.push(line.0.0);
            handle(&mut out, Handle::Start, a);
            handle(&mut out, Handle::End, b);
            if p.horizontal {
                constraints.push(Constraint::Horizontal { line });
            }
            if p.vertical {
                constraints.push(Constraint::Vertical { line });
            }
        }
        Shape::Rectangle { corner, opposite } => {
            let c = [
                *corner,
                [opposite[0], corner[1]],
                *opposite,
                [corner[0], opposite[1]],
            ];
            let mut sides = Vec::new();
            for i in 0..4 {
                sides.push(add_line(sketch, construction, c[i], c[(i + 1) % 4])?);
            }
            for i in 0..4 {
                let (_, _, end) = sides[i];
                let (_, next_start, _) = sides[(i + 1) % 4];
                constraints.push(Constraint::Coincident {
                    a: end,
                    b: next_start,
                });
            }
            for (i, side) in sides.iter().enumerate() {
                constraints.push(if i % 2 == 0 {
                    Constraint::Horizontal { line: side.0 }
                } else {
                    Constraint::Vertical { line: side.0 }
                });
            }
            for (i, h) in [
                Handle::Corner0,
                Handle::Corner1,
                Handle::Corner2,
                Handle::Corner3,
            ]
            .into_iter()
            .enumerate()
            {
                out.entities.push(sides[i].0.0.0);
                handle(&mut out, h, sides[i].1);
            }
        }
        Shape::Circle { center, radius } => {
            let c = sketch.add_point(pt(center));
            let circle = sketch.add_circle(c, *radius).map_err(sk)?;
            sketch
                .set_construction(circle.0, construction)
                .map_err(sk)?;
            out.entities.push(circle.0.0);
            handle(&mut out, Handle::Center, c);
        }
        Shape::Arc { center, start, end } => {
            let (pc, pa, pb) = (
                sketch.add_point(pt(center)),
                sketch.add_point(pt(start)),
                sketch.add_point(pt(end)),
            );
            let arc = sketch.add_arc(pc, pa, pb).map_err(sk)?;
            sketch.set_construction(arc.0, construction).map_err(sk)?;
            out.entities.push(arc.0.0);
            handle(&mut out, Handle::Center, pc);
            handle(&mut out, Handle::Start, pa);
            handle(&mut out, Handle::End, pb);
        }
    }
    for c in &p.coincident {
        let a = out
            .handle(c.handle)
            .ok_or_else(|| OpError::failed(format!("no `{}` handle", c.handle.name())))?;
        constraints.push(Constraint::Coincident {
            a: PointId(EntityId(a)),
            b: PointId(EntityId(c.point)),
        });
    }
    for c in constraints {
        out.constraints
            .push(sketch.add_constraint(c).map_err(sk)?.0);
    }
    for d in &p.dimensions {
        let c = dimension_constraint(sketch, p, &out, d.kind)?;
        let id = sketch.add_constraint(c).map_err(sk)?;
        out.constraints.push(id.0);
        out.dimensions.push(id.0);
    }
    Ok(out)
}

/// The dimensional constraint of a typed value, on the handles of the new shape.
fn dimension_constraint(
    sketch: &Sketch,
    p: &DrawParams,
    out: &DrawResult,
    kind: DrawDimKind,
) -> Result<Constraint, OpError> {
    use DrawDimKind as K;
    use gustave_sketch::{ArcId, CircleId, CircularId};
    let h = |h: Handle| -> Result<PointId, OpError> {
        out.handle(h)
            .map(|id| PointId(EntityId(id)))
            .ok_or_else(|| OpError::failed(format!("no `{}` handle", h.name())))
    };
    let first = || -> Result<EntityId, OpError> {
        out.entities
            .first()
            .map(|id| EntityId(*id))
            .ok_or_else(|| OpError::failed("nothing drawn"))
    };
    let circular = || -> Result<CircularId, OpError> {
        let e = first()?;
        Ok(match p.shape {
            Shape::Arc { .. } => CircularId::Arc(ArcId(e)),
            _ => CircularId::Circle(CircleId(e)),
        })
    };
    // Valeur provisoire : la mesure (la cote pilotante impose ensuite la sienne).
    let c = match (kind, &p.shape) {
        (K::Length, _) => Constraint::Distance {
            a: h(Handle::Start)?,
            b: h(Handle::End)?,
            value: 0.0,
        },
        (K::Angle, _) => Constraint::Inclination {
            line: LineId(first()?),
            value: 0.0,
        },
        (K::Width, Shape::Rectangle { corner, opposite }) => {
            let (a, b) = (h(Handle::Corner0)?, h(Handle::Corner1)?);
            let (a, b) = if opposite[0] >= corner[0] {
                (a, b)
            } else {
                (b, a)
            };
            Constraint::HorizontalDistance { a, b, value: 0.0 }
        }
        (K::Height, Shape::Rectangle { corner, opposite }) => {
            let (a, b) = (h(Handle::Corner1)?, h(Handle::Corner2)?);
            let (a, b) = if opposite[1] >= corner[1] {
                (a, b)
            } else {
                (b, a)
            };
            Constraint::VerticalDistance { a, b, value: 0.0 }
        }
        (K::Radius, _) => Constraint::Radius {
            circle: circular()?,
            value: 1.0,
        },
        (K::Diameter, _) => Constraint::Diameter {
            circle: circular()?,
            value: 1.0,
        },
        (K::Sweep, _) => Constraint::ArcAngle {
            arc: ArcId(first()?),
            value: 1.0,
        },
        (k, _) => {
            return Err(OpError::failed(format!(
                "a {k:?} dimension does not apply to a {}",
                p.shape.name()
            )));
        }
    };
    let measured = sketch.measure(&c).unwrap_or(1.0);
    Ok(with_value(c, measured))
}

/// `c` with its dimensional value replaced (radii and sweeps kept valid).
fn with_value(c: Constraint, v: f64) -> Constraint {
    let pos = |v: f64| if v > 0.0 { v } else { 1.0 };
    match c {
        Constraint::Distance { a, b, .. } => Constraint::Distance {
            a,
            b,
            value: v.abs(),
        },
        Constraint::HorizontalDistance { a, b, .. } => {
            Constraint::HorizontalDistance { a, b, value: v }
        }
        Constraint::VerticalDistance { a, b, .. } => {
            Constraint::VerticalDistance { a, b, value: v }
        }
        Constraint::Inclination { line, .. } => Constraint::Inclination { line, value: v },
        Constraint::Radius { circle, .. } => Constraint::Radius {
            circle,
            value: pos(v),
        },
        Constraint::Diameter { circle, .. } => Constraint::Diameter {
            circle,
            value: pos(v),
        },
        Constraint::ArcAngle { arc, .. } => Constraint::ArcAngle {
            arc,
            value: if v > 0.0 && v < std::f64::consts::TAU {
                v
            } else {
                1.0
            },
        },
        other => other,
    }
}

/// `dimpos_<n>` of the typed dimensions of a drawn shape (solved geometry `sketch`):
/// widths below the shape, heights at its right, lengths beside the line, at a gap
/// proportional to the shape (revue doc 19, R-118).
fn typed_placements(sketch: &Sketch, out: &DrawResult) -> Vec<(String, Value)> {
    let mut lo = Point2::new(f64::INFINITY, f64::INFINITY);
    let mut hi = Point2::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
    for id in &out.entities {
        let Some(e) = sketch.entity(EntityId(*id)) else {
            continue;
        };
        for p in e.referenced_points() {
            if let Ok(q) = sketch.point(p) {
                lo = Point2::new(lo.x.min(q.x), lo.y.min(q.y));
                hi = Point2::new(hi.x.max(q.x), hi.y.max(q.y));
            }
        }
    }
    if !(lo.x.is_finite() && hi.x.is_finite()) {
        return Vec::new();
    }
    let gap = (0.2 * (hi.x - lo.x).max(hi.y - lo.y)).clamp(2.0, 15.0);
    let round = |v: f64| (v * 1e6).round() / 1e6 + 0.0;
    let mut placed = Vec::new();
    for id in &out.dimensions {
        let Some(c) = sketch.constraint(gustave_sketch::ConstraintId(*id)) else {
            continue;
        };
        let pt = |p: PointId| sketch.point(p).ok();
        let at = match *c {
            Constraint::HorizontalDistance { a, b, .. } => pt(a)
                .zip(pt(b))
                .map(|(a, b)| Point2::new(a.midpoint(b).x, lo.y - gap)),
            Constraint::VerticalDistance { a, b, .. } => pt(a)
                .zip(pt(b))
                .map(|(a, b)| Point2::new(hi.x + gap, a.midpoint(b).y)),
            Constraint::Distance { a, b, .. } => pt(a).zip(pt(b)).and_then(|(a, b)| {
                let n = gustave_math::Vec2::new(a.y - b.y, b.x - a.x).normalized()?;
                Some(a.midpoint(b) + n * gap)
            }),
            _ => None,
        };
        let (Some(at), Some(anchor)) = (at, sketch.dimension_anchor(c)) else {
            continue;
        };
        placed.push((
            format!("dimpos_{id}"),
            Value::Json(json!([round(at.x - anchor.x), round(at.y - anchor.y)])),
        ));
    }
    placed
}

fn draw(s: &mut Session, p: DrawParams) -> Result<DrawResult, OpError> {
    p.validate().map_err(|m| invalid("sketch.draw", m))?;
    s.doc.recompute(&s.features);
    let (id, mut sketch) = sketch_obj(s, &p.sketch)?;
    let was_error = matches!(s.doc.state(id), ObjectState::Error(_));
    let before = sketch.clone();
    let mut out = build(&mut sketch, &p)?;

    // Refuse ce qui rendrait l'esquisse non résoluble (contraintes conflictuelles) : on
    // résout une copie comme le ferait le recalcul de l'objet.
    let object = s
        .doc
        .get(id)
        .cloned()
        .ok_or_else(|| OpError::failed("sketch vanished"))?;
    let props: Vec<(String, Value)> = p
        .dimensions
        .iter()
        .zip(&out.dimensions)
        .map(|(d, id)| {
            (
                format!("dim_{id}"),
                dim_value(&dim_source(&d.value, d.kind.is_angular())),
            )
        })
        .collect();
    let mut object = object;
    for (k, v) in &props {
        object.props.insert(k.clone(), v.clone());
    }
    let mut trial = sketch.clone();
    let solved = solve_checked(&mut trial, &object, |v| eval_in(&s.doc, v));
    if let Err(m) = &solved {
        if !was_error {
            return Err(crate::sketch::would_break(
                format!(
                    "drawing this {} would break the sketch: {m}",
                    p.shape.name()
                ),
                m.clone(),
            ));
        }
    }
    // Cotes tapées placées contre la forme (revue doc 19, R-118) : sans position,
    // l'affichage les rangerait au bord de toute l'esquisse, loin de la forme.
    let mut props = props;
    if solved.is_ok() {
        props.extend(typed_placements(&trial, &out));
    }
    out.created = sketch_created(&before, &sketch, &p.sketch);
    let origin = s.origin.clone();
    s.doc.transact(
        format!("Draw {} ({})", p.shape.name(), p.sketch),
        origin,
        |t| {
            for (k, v) in props {
                t.set(id, &k, Some(v))?;
            }
            store(t, id, sketch)
        },
    )?;
    Ok(out)
}

fn drag_point(s: &mut Session, p: DragParams) -> Result<DragResult, OpError> {
    if !(p.to[0].is_finite() && p.to[1].is_finite()) {
        return Err(invalid("sketch.drag_point", "non-finite target".into()));
    }
    s.doc.recompute(&s.features);
    let (id, _) = sketch_obj(s, &p.sketch)?;
    if let ObjectState::Error(m) = s.doc.state(id) {
        return Err(OpError::failed(m));
    }
    let mut sk_ = match s.doc.outputs(id).and_then(|o| o.get("solved")) {
        Some(Value::Json(j)) => serde_json::from_value::<Sketch>(j.clone())
            .map_err(|e| OpError::failed(e.to_string()))?,
        _ => return Err(OpError::failed("the sketch is not evaluated")),
    };
    let point = PointId(EntityId(p.point));
    sk_.point(point)
        .map_err(|e| invalid("sketch.drag_point", e.to_string()))?;
    let report = sk_
        .solve_with_drag(point, Point2::new(p.to[0], p.to[1]))
        .map_err(|e| OpError::failed(e.to_string()))?;
    if !report.converged {
        return Err(OpError::failed(format!(
            "the constraints cannot be satisfied there (max residual {:.3e})",
            report.max_residual
        )));
    }
    let at = sk_.point(point).map_err(sk)?;
    let json = serde_json::to_value(&sk_).map_err(|e| OpError::failed(e.to_string()))?;
    let origin = s.origin.clone();
    s.doc.transact(
        format!("Drag point {} ({})", p.point, p.sketch),
        origin,
        |t| t.set(id, "sketch", Some(Value::Json(json))),
    )?;
    Ok(DragResult {
        at: [at.x, at.y],
        dof: report.dof,
    })
}

/// Registers `sketch.draw` and `sketch.drag_point`.
pub fn register_draw_ops(r: &mut Registry) {
    r.register(TypedOp::new(
        "sketch.draw",
        "Draw a sketch entity",
        "Creates one entity (point, line, rectangle, circle or counter-clockwise arc given by \
         centre, start and end) together with its inferred constraints, as a single undoable \
         transaction: `coincident` ties handles of the new entity (`start`, `end`, `center`, \
         `point`, `corner0`…`corner3`) to existing points, `horizontal`/`vertical` constrain a \
         line. A rectangle gets coincident corners and horizontal/vertical sides, without \
         dimensions. Coordinates are numbers in mm. Fails if the new constraints would make \
         the sketch unsolvable. Returns the created entity, handle point and constraint ids, \
         and everything created in `created`. \
         This is what the mouse tools of the 2D viewport run (preview with a dry run).",
        Risk::Write,
        vec![
            (
                "Line continuing a polyline, inferred horizontal",
                json!({"sketch": "Profile", "shape": {"line": {"start": [40, 0], "end": [40, 25]}},
                       "coincident": [{"handle": "start", "point": 2}], "vertical": true}),
            ),
            (
                "Rectangle from two corners",
                json!({"sketch": "Profile", "shape": {"rectangle": {"corner": [0, 0], "opposite": [80, 40]}}}),
            ),
            (
                "Circle centred on an existing point",
                json!({"sketch": "Profile", "shape": {"circle": {"center": [40, 20], "radius": 6}},
                       "coincident": [{"handle": "center", "point": 9}]}),
            ),
        ],
        draw,
    ));
    r.register(TypedOp::new(
        "sketch.drag_point",
        "Drag a sketch point",
        "Moves a point as close as possible to `to` while keeping every constraint satisfied \
         (the target is a soft goal; other geometry moves as little as possible), then stores \
         the solved sketch as one undoable transaction. Fully constrained points do not move.",
        Risk::Write,
        vec![(
            "Drag point 3",
            json!({"sketch": "Profile", "point": 3, "to": [12.5, 30]}),
        )],
        drag_point,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_api::ExecOptions;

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

    fn draw_json(r: &Registry, s: &mut Session, p: serde_json::Value) -> DrawResult {
        let res = r
            .execute(s, "sketch.draw", p, ExecOptions::default())
            .expect("draw");
        assert!(res.errors.is_empty(), "{:?}", res.errors);
        serde_json::from_value(res.result).expect("result")
    }

    #[test]
    fn rectangle_is_one_undo_step_with_uniform_created_ids() {
        let (r, mut s) = setup();
        let undo = s.doc.undo_labels().len();
        let d = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [80, 40]}}}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        assert_eq!(d.entities.len(), 4);
        assert_eq!(d.constraints.len(), 8);
        let count = |k: &str| d.created.iter().filter(|c| c.kind == k).count();
        assert_eq!(count("sketch.line"), 4);
        assert_eq!(count("sketch.point"), 8);
        assert_eq!(count("sketch.constraint"), 8);
        assert!(d.created.iter().all(|c| c.within.as_deref() == Some("S")));
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let c2 = sk
            .point(PointId(EntityId(
                d.handle(Handle::Corner2).expect("corner2"),
            )))
            .expect("point");
        assert!((c2.x - 80.0).abs() < 1e-6 && (c2.y - 40.0).abs() < 1e-6);
        r.execute(
            &mut s,
            "core.history.undo",
            json!({}),
            ExecOptions::default(),
        )
        .expect("undo");
        assert_eq!(sketch_of(&s.doc, "S").expect("s").entities().count(), 0);
    }

    #[test]
    fn typed_values_become_driving_dimensions_in_the_same_step() {
        let (r, mut s) = setup();
        let undo = s.doc.undo_labels().len();
        // Drawn roughly towards the lower left, typed 40 × 20.
        let d = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [-37, -22]}},
                   "dimensions": [{"kind": "width", "value": "40"}, {"kind": "height", "value": "2 cm"}]}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1);
        assert_eq!(d.dimensions.len(), 2);
        let o = s.doc.by_name("S").expect("S");
        assert_eq!(
            o.props.get(&format!("dim_{}", d.dimensions[0])),
            Some(&Value::Expr("40 mm".into()))
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let c0 = sk
            .point(PointId(EntityId(d.handle(Handle::Corner0).expect("c0"))))
            .expect("p");
        let c2 = sk
            .point(PointId(EntityId(d.handle(Handle::Corner2).expect("c2"))))
            .expect("p");
        assert!(((c0.x - c2.x).abs() - 40.0).abs() < 1e-6, "{c0:?} {c2:?}");
        assert!(((c0.y - c2.y).abs() - 20.0).abs() < 1e-6, "{c0:?} {c2:?}");
        assert!(c2.x < c0.x && c2.y < c0.y, "drawing direction kept");
        // R-118 : cotes placées contre la forme — largeur sous le rectangle, hauteur à sa
        // droite, à quelques millimètres.
        let at = |id: u32| {
            let c = sk
                .constraint(gustave_sketch::ConstraintId(id))
                .expect("dim");
            let anchor = sk.dimension_anchor(c).expect("anchor");
            match o.props.get(&format!("dimpos_{id}")) {
                Some(Value::Json(j)) => Point2::new(
                    anchor.x + j[0].as_f64().expect("x"),
                    anchor.y + j[1].as_f64().expect("y"),
                ),
                other => panic!("{other:?}"),
            }
        };
        let (w, h) = (at(d.dimensions[0]), at(d.dimensions[1]));
        assert!(w.y < c2.y && w.y > c2.y - 16.0, "{w:?}");
        assert!(h.x > c0.x && h.x < c0.x + 16.0, "{h:?}");

        // Line with length and angle, circle with a diameter, arc with radius and sweep.
        let l = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [50, 0], "end": [60, 5]}},
                   "dimensions": [{"kind": "length", "value": "10"}, {"kind": "angle", "value": "30"}]}),
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let (a, b) = sk.line(LineId(EntityId(l.entities[0]))).expect("line");
        assert!((a.distance(b) - 10.0).abs() < 1e-6);
        assert!(((b.y - a.y).atan2(b.x - a.x).to_degrees() - 30.0).abs() < 1e-6);
        let a = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"arc": {"center": [0, 50], "start": [8, 50], "end": [0, 58]}},
                   "dimensions": [{"kind": "radius", "value": "10"}, {"kind": "sweep", "value": "120 deg"}]}),
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let g = sk
            .arc(gustave_sketch::ArcId(EntityId(a.entities[0])))
            .expect("arc");
        assert!((g.radius - 10.0).abs() < 1e-6 && (g.sweep.to_degrees() - 120.0).abs() < 1e-6);
        // Invalid combinations.
        for p in [
            json!({"sketch": "S", "shape": {"circle": {"center": [0, 0], "radius": 2}}, "dimensions": [{"kind": "width", "value": "3"}]}),
            json!({"sketch": "S", "shape": {"circle": {"center": [0, 0], "radius": 2}}, "dimensions": [{"kind": "radius", "value": "3"}, {"kind": "diameter", "value": "3"}]}),
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [1, 0]}}, "horizontal": true, "dimensions": [{"kind": "angle", "value": "3"}]}),
        ] {
            let e = r
                .execute(&mut s, "sketch.draw", p, ExecOptions::default())
                .expect_err("invalid");
            assert!(matches!(e, OpError::InvalidParams { .. }), "{e}");
        }
    }

    #[test]
    fn coincidences_and_conflicts() {
        let (r, mut s) = setup();
        let a = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 0]}}, "horizontal": true}),
        );
        let end = a.handle(Handle::End).expect("end");
        let b = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [10, 0], "end": [10, 8]}},
                   "coincident": [{"handle": "start", "point": end}], "vertical": true}),
        );
        assert_eq!(b.constraints.len(), 2);
        // A fully dimensioned rectangle: a horizontal line between opposite corners
        // conflicts. Refused, nothing kept.
        let rect = r
            .execute(
                &mut s,
                "sketch.rectangle",
                json!({"sketch": "S", "corner": [50, 0], "width": "30 mm", "height": "10 mm"}),
                ExecOptions::default(),
            )
            .expect("rectangle")
            .result;
        let before = s.doc.clone();
        let err = r
            .execute(
                &mut s,
                "sketch.draw",
                json!({"sketch": "S", "shape": {"line": {"start": [50, 0], "end": [80, 10]}},
                       "coincident": [{"handle": "start", "point": rect["corners"][0]},
                                      {"handle": "end", "point": rect["corners"][2]}],
                       "horizontal": true}),
                ExecOptions::default(),
            )
            .expect_err("conflict");
        assert!(err.is(gustave_document::codes::SKETCH_WOULD_BREAK), "{err}");
        assert_eq!(s.doc, before);
        // Invalid requests.
        for p in [
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [0, 0]}}}),
            json!({"sketch": "S", "shape": {"circle": {"center": [0, 0], "radius": 2}}, "horizontal": true}),
            json!({"sketch": "S", "shape": {"point": {"at": [0, 0]}}, "coincident": [{"handle": "end", "point": 1}]}),
        ] {
            let e = r
                .execute(&mut s, "sketch.draw", p, ExecOptions::default())
                .expect_err("invalid");
            assert!(matches!(e, OpError::InvalidParams { .. }), "{e}");
        }
    }

    #[test]
    fn drag_point_keeps_constraints() {
        let (r, mut s) = setup();
        let a = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 0]}}, "horizontal": true}),
        );
        let end = a.handle(Handle::End).expect("end");
        let res = r
            .execute(
                &mut s,
                "sketch.drag_point",
                DragParams {
                    sketch: "S".into(),
                    point: end,
                    to: [20.0, 5.0],
                }
                .to_json(),
                ExecOptions::default(),
            )
            .expect("drag");
        let d: DragResult = serde_json::from_value(res.result).expect("result");
        // Horizontal: both ends share y; the dragged end gets as close as possible.
        let sk = sketch_of(&s.doc, "S").expect("s");
        let (p0, p1) = (
            sk.point(PointId(EntityId(a.handle(Handle::Start).expect("s"))))
                .expect("p0"),
            sk.point(PointId(EntityId(end))).expect("p1"),
        );
        assert!((p0.y - p1.y).abs() < 1e-6);
        assert!((d.at[0] - p1.x).abs() < 1e-9 && p1.x > 15.0);
        assert!(
            r.execute(
                &mut s,
                "sketch.drag_point",
                json!({"sketch": "S", "point": 999, "to": [0, 0]}),
                ExecOptions::default()
            )
            .is_err()
        );
    }
}
