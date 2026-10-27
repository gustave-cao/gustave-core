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
///
/// Modes de construction (revue doc 19, lot I1, R-1701) : chaque mode d'un outil se ramène
/// à l'une de ces formes ; les variantes et les champs ajoutés ont une valeur par défaut,
/// les requêtes déjà écrites (scripts, journaux) se relisent à l'identique.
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
    /// A line drawn from its middle: the segment from `2 middle - end` to `end`, with a
    /// point at its middle (handle `center`, `Midpoint` constraint).
    MidLine {
        /// Middle `[x, y]` (handle `center`).
        middle: [f64; 2],
        /// End `[x, y]` (handle `end`; the start is its mirror image).
        end: [f64; 2],
    },
    /// An axis-aligned rectangle given by two opposite corners: 4 lines, coincident corners,
    /// horizontal and vertical constraints (no dimension). `centered`: two construction
    /// diagonals and a centre point at the middle of the first one (handle `center`).
    Rectangle {
        /// First corner `[x, y]` (handle `corner0`).
        corner: [f64; 2],
        /// Opposite corner `[x, y]` (handle `corner2`).
        opposite: [f64; 2],
        /// Drawn from its centre (diagonals and centre point).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        centered: bool,
    },
    /// A rectangle at any angle: first side from `corner` to `next`, the opposite side at
    /// the signed distance `height` on the left of it (negative: on the right). Opposite
    /// sides parallel, first angle right. `centered`: construction diagonals and centre
    /// point as for [`Shape::Rectangle`].
    InclinedRectangle {
        /// First corner `[x, y]` (handle `corner0`).
        corner: [f64; 2],
        /// Second corner `[x, y]` (handle `corner1`).
        next: [f64; 2],
        /// Signed length of the second side (mm, left of `corner` → `next` when positive).
        height: f64,
        /// Drawn from its centre (diagonals and centre point).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        centered: bool,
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
    /// A regular polygon: `sides` lines with coincident corners and equal lengths, their
    /// corners on a construction circle around `center` (handle `center`); `vertex` is
    /// the first corner (handle `start`), the next one is handle `end`.
    /// `circumscribed`: a second construction circle, inside, tangent to the sides (the
    /// polygon is dimensioned across flats).
    Polygon {
        /// Centre `[x, y]`.
        center: [f64; 2],
        /// First corner `[x, y]`.
        vertex: [f64; 2],
        /// Number of sides (3 to 64).
        sides: u32,
        /// Inner construction circle tangent to the sides.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        circumscribed: bool,
    },
    /// A straight slot: two half circles of radius `radius` centred on `start` and
    /// `end` (handles), joined by two tangent lines.
    Slot {
        /// First centre `[x, y]`.
        start: [f64; 2],
        /// Second centre `[x, y]`.
        end: [f64; 2],
        /// Radius (half the width, mm).
        radius: f64,
    },
    /// A slot along an arc: its centre line goes counter-clockwise around `center` from
    /// `start` to `end` (handles); two concentric arcs at `radius` on each side of it,
    /// closed by two tangent half circles centred on `start` and `end`.
    ArcSlot {
        /// Centre of the centre-line arc `[x, y]` (handle `center`).
        center: [f64; 2],
        /// First end of the centre line `[x, y]` (handle `start`).
        start: [f64; 2],
        /// Second end of the centre line `[x, y]` (handle `end`, brought on the arc).
        end: [f64; 2],
        /// Half the width (mm).
        radius: f64,
    },
}

/// Corners of an inclined rectangle (see [`Shape::InclinedRectangle`]), counter-clockwise
/// when `height` is positive.
pub fn inclined_corners(corner: [f64; 2], next: [f64; 2], height: f64) -> Option<[[f64; 2]; 4]> {
    let (a, b) = (pt(&corner), pt(&next));
    let u = (b - a).normalized()?;
    let n = gustave_math::Vec2::new(-u.y, u.x) * height;
    let xy = |p: Point2| [p.x, p.y];
    Some([corner, next, xy(b + n), xy(a + n)])
}

impl Shape {
    /// Short name (`point`, `line`…), used in transaction labels.
    pub fn name(&self) -> &'static str {
        match self {
            Shape::Point { .. } => "point",
            Shape::Line { .. } | Shape::MidLine { .. } => "line",
            Shape::Rectangle { .. } | Shape::InclinedRectangle { .. } => "rectangle",
            Shape::Circle { .. } => "circle",
            Shape::Arc { .. } => "arc",
            Shape::Polygon { .. } => "polygon",
            Shape::Slot { .. } | Shape::ArcSlot { .. } => "slot",
        }
    }

    /// Handles (named defining points) of this shape.
    pub fn handles(&self) -> &'static [Handle] {
        const CORNERS: [Handle; 4] = [
            Handle::Corner0,
            Handle::Corner1,
            Handle::Corner2,
            Handle::Corner3,
        ];
        const CENTERED: [Handle; 5] = [
            Handle::Corner0,
            Handle::Corner1,
            Handle::Corner2,
            Handle::Corner3,
            Handle::Center,
        ];
        match self {
            Shape::Point { .. } => &[Handle::Point],
            Shape::Line { .. } => &[Handle::Start, Handle::End],
            Shape::MidLine { .. } => &[Handle::Center, Handle::Start, Handle::End],
            Shape::Rectangle { centered: true, .. }
            | Shape::InclinedRectangle { centered: true, .. } => &CENTERED,
            Shape::Rectangle { .. } | Shape::InclinedRectangle { .. } => &CORNERS,
            Shape::Circle { .. } => &[Handle::Center],
            Shape::Arc { .. } | Shape::ArcSlot { .. } | Shape::Polygon { .. } => {
                &[Handle::Center, Handle::Start, Handle::End]
            }
            Shape::Slot { .. } => &[Handle::Start, Handle::End],
        }
    }

    /// `true` for the shapes made of one line (horizontal / vertical inference).
    fn is_line(&self) -> bool {
        matches!(self, Shape::Line { .. } | Shape::MidLine { .. })
    }

    fn validate(&self) -> Result<(), String> {
        let finite = |p: &[f64; 2]| p.iter().all(|v| v.is_finite());
        let pt = |p: &[f64; 2]| Point2::new(p[0], p[1]);
        let ok = match self {
            Shape::Point { at } => finite(at),
            Shape::Line { start, end } => {
                finite(start) && finite(end) && pt(start).distance(pt(end)) > MIN_SIZE
            }
            Shape::MidLine { middle, end } => {
                finite(middle) && finite(end) && pt(middle).distance(pt(end)) > MIN_SIZE
            }
            Shape::Rectangle {
                corner, opposite, ..
            } => {
                finite(corner)
                    && finite(opposite)
                    && (corner[0] - opposite[0]).abs() > MIN_SIZE
                    && (corner[1] - opposite[1]).abs() > MIN_SIZE
            }
            Shape::InclinedRectangle {
                corner,
                next,
                height,
                ..
            } => {
                finite(corner)
                    && finite(next)
                    && height.is_finite()
                    && height.abs() > MIN_SIZE
                    && pt(corner).distance(pt(next)) > MIN_SIZE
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
            Shape::Polygon {
                center,
                vertex,
                sides,
                ..
            } => {
                finite(center)
                    && finite(vertex)
                    && (3..=64).contains(sides)
                    && pt(center).distance(pt(vertex)) > MIN_SIZE
            }
            Shape::Slot { start, end, radius } => {
                finite(start)
                    && finite(end)
                    && radius.is_finite()
                    && *radius > MIN_SIZE
                    && pt(start).distance(pt(end)) > MIN_SIZE
            }
            Shape::ArcSlot {
                center,
                start,
                end,
                radius,
            } => {
                let r = pt(center).distance(pt(start));
                finite(center)
                    && finite(start)
                    && finite(end)
                    && radius.is_finite()
                    && *radius > MIN_SIZE
                    // Arc intérieur non dégénéré, extrémités distinctes.
                    && r - *radius > MIN_SIZE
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

/// A handle of the new shape tied to an existing curve (snapping on a curve, at the
/// middle of a line, at an intersection).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OnCurve {
    /// Handle of the new shape.
    pub handle: Handle,
    /// Entity id of the existing line, circle or arc.
    pub curve: u32,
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
    /// Handles put on existing curves (`PointOnLine` / `PointOnCircle`): snapping on a
    /// curve, or on two curves at their intersection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_curve: Vec<OnCurve>,
    /// Handles put at the middle of existing lines (`Midpoint`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midpoint: Vec<OnCurve>,
    /// Circle or arc only: existing points the new curve passes through
    /// (`PointOnCircle`), e.g. the points clicked by a circle through two or three points
    /// (revue doc 19, lot I1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub through: Vec<u32>,
    /// Arc only: existing line or arc the new arc is tangent to at one of its ends (the
    /// end is made coincident with the curve's end through `coincident`), e.g. the arc
    /// tangent to the end of a line (revue doc 19, lot I1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangent: Option<OnCurve>,
    /// Names given in the same step to existing dimensions of the sketch that the typed
    /// values use (`d1/2`), see `sketch.name_dimension` (revue doc 19, lot I1, ADR-0024).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<crate::sketch_refs::DimensionName>,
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
    /// Gap (mm) between the shape and its typed dimensions; the interface passes a fixed
    /// distance on screen at the current zoom (revue doc 19, vague de contrôle, R-1118).
    /// By default, a gap proportional to the shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension_gap: Option<f64>,
    /// Point (mm, sketch coordinates) the typed dimensions are placed toward: the cursor
    /// (revue doc 19, lot F, R-1118). By default, below and to the right of the shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension_toward: Option<[f64; 2]>,
    /// Visible area `[min x, min y, max x, max y]` (mm): a typed dimension that would be
    /// placed outside goes to the other side of the shape, so that it is never cut by the
    /// edge of the view (revue doc 19, lot F, R-1118).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension_within: Option<[f64; 4]>,
}

impl DrawParams {
    /// Parameters as JSON for [`Registry::execute`] / [`Registry::preview`].
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// Checks the geometry and the constraint requests (no document access).
    pub fn validate(&self) -> Result<(), String> {
        self.shape.validate()?;
        let handles = self
            .coincident
            .iter()
            .map(|c| c.handle)
            .chain(self.on_curve.iter().map(|c| c.handle))
            .chain(self.midpoint.iter().map(|c| c.handle))
            .chain(self.tangent.iter().map(|c| c.handle));
        for h in handles {
            if !self.shape.handles().contains(&h) {
                return Err(format!(
                    "a {} has no `{}` handle",
                    self.shape.name(),
                    h.name()
                ));
            }
        }
        if (self.horizontal || self.vertical) && !self.shape.is_line() {
            return Err("`horizontal` / `vertical` only apply to lines".into());
        }
        if !self.through.is_empty()
            && !matches!(self.shape, Shape::Circle { .. } | Shape::Arc { .. })
        {
            return Err("`through` only applies to circles and arcs".into());
        }
        if self.tangent.is_some() && !matches!(self.shape, Shape::Arc { .. }) {
            return Err("`tangent` only applies to arcs".into());
        }
        if self.horizontal && self.vertical {
            return Err("a line cannot be both horizontal and vertical".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for d in &self.dimensions {
            use DrawDimKind as K;
            let ok = match self.shape {
                Shape::Line { .. } | Shape::MidLine { .. } => {
                    matches!(d.kind, K::Length | K::Angle)
                }
                Shape::Rectangle { .. } => matches!(d.kind, K::Width | K::Height),
                Shape::InclinedRectangle { .. } => {
                    matches!(d.kind, K::Length | K::Angle | K::Height)
                }
                Shape::Circle { .. } => matches!(d.kind, K::Radius | K::Diameter),
                Shape::Arc { .. } => matches!(d.kind, K::Radius | K::Diameter | K::Sweep),
                // Diamètre du cercle de construction : sur angles (inscrit) ou sur plats
                // (circonscrit) ; longueur du premier côté (mode « par un côté », lot J, J1,
                // R-1907).
                Shape::Polygon { .. } => matches!(d.kind, K::Diameter | K::Length),
                Shape::Point { .. } | Shape::Slot { .. } | Shape::ArcSlot { .. } => false,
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
    /// Existing point the dragged point was dropped on: a `Coincident` constraint is
    /// added in the same transaction (snapping while dragging).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coincident_with: Option<u32>,
}

/// Parameters of `sketch.drag_entity`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DragEntityParams {
    /// Sketch name.
    pub sketch: String,
    /// Entity id of the line, circle or arc to drag.
    pub entity: u32,
    /// Where the drag started `[x, y]` (mm): a line moves by `to - from`.
    pub from: [f64; 2],
    /// Where the pointer is `[x, y]` (mm): the rim of a circle or an arc passes there.
    pub to: [f64; 2],
}

impl DragEntityParams {
    /// Parameters as JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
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

/// Refusal to change reference geometry (code `sketch.reference_geometry`).
pub(crate) fn reference_refused(op: &str, entity: u32) -> OpError {
    OpError::InvalidParams {
        op: op.to_string(),
        fault: gustave_document::Fault::new(
            gustave_document::codes::SKETCH_REFERENCE_GEOMETRY,
            format!(
                "entity {entity} is reference geometry (origin, axes, projected edges): \
                 it cannot be changed"
            ),
        )
        .with("entity", entity),
    }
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

/// Adds a closed chain of lines through `corners` (coincident corners); returns the sides
/// `(line, start, end)`, side `i` going from corner `i` to corner `i + 1`.
fn add_loop(
    sketch: &mut Sketch,
    construction: bool,
    corners: &[[f64; 2]],
    constraints: &mut Vec<Constraint>,
) -> Result<Vec<(LineId, PointId, PointId)>, OpError> {
    let n = corners.len();
    let mut sides = Vec::new();
    for i in 0..n {
        sides.push(add_line(
            sketch,
            construction,
            corners[i],
            corners[(i + 1) % n],
        )?);
    }
    for i in 0..n {
        let (_, _, end) = sides[i];
        let (_, next_start, _) = sides[(i + 1) % n];
        constraints.push(Constraint::Coincident {
            a: end,
            b: next_start,
        });
    }
    Ok(sides)
}

/// Rectangle drawn from its centre: two construction diagonals and a centre point at the
/// middle of the first one (the second one passes there by symmetry: no redundant
/// constraint); returns the centre point.
fn add_center(
    sketch: &mut Sketch,
    corners: &[[f64; 2]; 4],
    sides: &[(LineId, PointId, PointId)],
    constraints: &mut Vec<Constraint>,
) -> Result<PointId, OpError> {
    let c = pt(&corners[0]).midpoint(pt(&corners[2]));
    let center = sketch.add_point(c);
    for (a, b) in [(0usize, 2usize), (1, 3)] {
        let (d, s, e) = add_line(sketch, true, corners[a], corners[b])?;
        constraints.push(Constraint::Coincident {
            a: s,
            b: sides[a].1,
        });
        constraints.push(Constraint::Coincident {
            a: e,
            b: sides[b].1,
        });
        if a == 0 {
            constraints.push(Constraint::Midpoint {
                point: center,
                line: d,
            });
        }
    }
    Ok(center)
}

/// Adds the shape and its inferred constraints to `sketch`.
fn build(sketch: &mut Sketch, p: &DrawParams) -> Result<DrawResult, OpError> {
    use gustave_sketch::{ArcId, CircleId, CircularId};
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
        Shape::MidLine { middle, end } => {
            let start = [2.0 * middle[0] - end[0], 2.0 * middle[1] - end[1]];
            let (line, a, b) = add_line(sketch, construction, start, *end)?;
            let m = sketch.add_point(pt(middle));
            constraints.push(Constraint::Midpoint { point: m, line });
            out.entities.push(line.0.0);
            handle(&mut out, Handle::Center, m);
            handle(&mut out, Handle::Start, a);
            handle(&mut out, Handle::End, b);
            if p.horizontal {
                constraints.push(Constraint::Horizontal { line });
            }
            if p.vertical {
                constraints.push(Constraint::Vertical { line });
            }
        }
        Shape::Rectangle {
            corner,
            opposite,
            centered,
        } => {
            let c = [
                *corner,
                [opposite[0], corner[1]],
                *opposite,
                [corner[0], opposite[1]],
            ];
            let sides = add_loop(sketch, construction, &c, &mut constraints)?;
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
            if *centered {
                let center = add_center(sketch, &c, &sides, &mut constraints)?;
                handle(&mut out, Handle::Center, center);
            }
        }
        Shape::InclinedRectangle {
            corner,
            next,
            height,
            centered,
        } => {
            let c = inclined_corners(*corner, *next, *height)
                .ok_or_else(|| OpError::failed("degenerate rectangle"))?;
            let sides = add_loop(sketch, construction, &c, &mut constraints)?;
            // Côtés opposés parallèles et un angle droit : un rectangle, sans redondance.
            constraints.extend([
                Constraint::Parallel {
                    a: sides[0].0,
                    b: sides[2].0,
                },
                Constraint::Parallel {
                    a: sides[1].0,
                    b: sides[3].0,
                },
                Constraint::Perpendicular {
                    a: sides[0].0,
                    b: sides[1].0,
                },
            ]);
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
            if *centered {
                let center = add_center(sketch, &c, &sides, &mut constraints)?;
                handle(&mut out, Handle::Center, center);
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
        Shape::Polygon {
            center,
            vertex,
            sides,
            circumscribed,
        } => {
            let (c, v) = (pt(center), pt(vertex));
            let r = c.distance(v);
            let a0 = (v.y - c.y).atan2(v.x - c.x);
            let n = *sides as usize;
            let corner = |k: usize| {
                let a = a0 + std::f64::consts::TAU * k as f64 / n as f64;
                [c.x + r * a.cos(), c.y + r * a.sin()]
            };
            let pc = sketch.add_point(c);
            let circle = sketch.add_circle(pc, r).map_err(sk)?;
            sketch.set_construction(circle.0, true).map_err(sk)?;
            let mut lines = Vec::new();
            for k in 0..n {
                lines.push(add_line(
                    sketch,
                    construction,
                    corner(k),
                    corner((k + 1) % n),
                )?);
            }
            for k in 0..n {
                let (l, start, _) = lines[k];
                let (_, _, prev_end) = lines[(k + n - 1) % n];
                constraints.push(Constraint::Coincident {
                    a: prev_end,
                    b: start,
                });
                constraints.push(Constraint::PointOnCircle {
                    point: start,
                    circle: CircularId::Circle(CircleId(circle.0)),
                });
                if k > 0 {
                    constraints.push(Constraint::EqualLength {
                        a: lines[0].0,
                        b: l,
                    });
                }
                out.entities.push(l.0.0);
            }
            out.entities.push(circle.0.0);
            if *circumscribed {
                // Cercle intérieur concentrique (même centre), tangent à un côté : les
                // autres le sont par régularité (aucune contrainte redondante). Sa cote
                // est la cote sur plats.
                let apothem = r * (std::f64::consts::PI / n as f64).cos();
                let inner = sketch.add_circle(pc, apothem).map_err(sk)?;
                sketch.set_construction(inner.0, true).map_err(sk)?;
                constraints.push(Constraint::TangentLineCircle {
                    line: lines[0].0,
                    circle: CircularId::Circle(CircleId(inner.0)),
                });
                out.entities.push(inner.0.0);
            }
            handle(&mut out, Handle::Center, pc);
            handle(&mut out, Handle::Start, lines[0].1);
            handle(&mut out, Handle::End, lines[0].2);
        }
        Shape::Slot { start, end, radius } => {
            let (c1, c2) = (pt(start), pt(end));
            let u = (c2 - c1)
                .normalized()
                .ok_or_else(|| OpError::failed("degenerate slot"))?;
            let nrm = gustave_math::Vec2::new(-u.y, u.x) * *radius;
            let xy = |p: Point2| [p.x, p.y];
            let (p1, p2) = (sketch.add_point(c1), sketch.add_point(c2));
            // Côté gauche c1 → c2, côté droit c2 → c1 ; demi-cercles en sens trigonométrique.
            let top = add_line(sketch, construction, xy(c1 + nrm), xy(c2 + nrm))?;
            let bottom = add_line(sketch, construction, xy(c2 - nrm), xy(c1 - nrm))?;
            let (a1s, a1e) = (sketch.add_point(c1 + nrm), sketch.add_point(c1 - nrm));
            let (a2s, a2e) = (sketch.add_point(c2 - nrm), sketch.add_point(c2 + nrm));
            let arc1 = sketch.add_arc(p1, a1s, a1e).map_err(sk)?;
            let arc2 = sketch.add_arc(p2, a2s, a2e).map_err(sk)?;
            for a in [arc1, arc2] {
                sketch.set_construction(a.0, construction).map_err(sk)?;
            }
            constraints.extend([
                Constraint::Coincident { a: top.1, b: a1s },
                Constraint::Coincident {
                    a: bottom.2,
                    b: a1e,
                },
                Constraint::Coincident {
                    a: bottom.1,
                    b: a2s,
                },
                Constraint::Coincident { a: top.2, b: a2e },
                Constraint::TangentLineCircle {
                    line: top.0,
                    circle: CircularId::Arc(arc1),
                },
                Constraint::TangentLineCircle {
                    line: top.0,
                    circle: CircularId::Arc(arc2),
                },
                Constraint::TangentLineCircle {
                    line: bottom.0,
                    circle: CircularId::Arc(arc1),
                },
                Constraint::TangentLineCircle {
                    line: bottom.0,
                    circle: CircularId::Arc(arc2),
                },
                Constraint::EqualRadius {
                    a: CircularId::Arc(arc1),
                    b: CircularId::Arc(arc2),
                },
            ]);
            out.entities
                .extend([top.0.0.0, arc2.0.0, bottom.0.0.0, arc1.0.0]);
            handle(&mut out, Handle::Start, p1);
            handle(&mut out, Handle::End, p2);
        }
        Shape::ArcSlot {
            center,
            start,
            end,
            radius,
        } => {
            let (o, s0, e0) = (pt(center), pt(start), pt(end));
            let w = *radius;
            let rs = o.distance(s0);
            // Extrémité ramenée à la distance du départ (rayon de la ligne médiane).
            let ue = (e0 - o)
                .normalized()
                .ok_or_else(|| OpError::failed("degenerate slot"))?;
            let us = (s0 - o)
                .normalized()
                .ok_or_else(|| OpError::failed("degenerate slot"))?;
            let e0 = o + ue * rs;
            let po = sketch.add_point(o);
            let (ps, pe) = (sketch.add_point(s0), sketch.add_point(e0));
            let at = |u: gustave_math::Vec2, r: f64| o + u * r;
            let (s_out, s_in) = (at(us, rs + w), at(us, rs - w));
            let (e_out, e_in) = (at(ue, rs + w), at(ue, rs - w));
            let mut arc = |c: PointId, a: Point2, b: Point2| -> Result<ArcId, OpError> {
                let (pa, pb) = (sketch.add_point(a), sketch.add_point(b));
                let id = sketch.add_arc(c, pa, pb).map_err(sk)?;
                sketch.set_construction(id.0, construction).map_err(sk)?;
                Ok(id)
            };
            // Arcs extérieur et intérieur concentriques (même point centre), embouts en
            // sens trigonométrique autour des extrémités de la ligne médiane.
            let outer = arc(po, s_out, e_out)?;
            let cap_e = arc(pe, e_out, e_in)?;
            let inner = arc(po, s_in, e_in)?;
            let cap_s = arc(ps, s_in, s_out)?;
            let ends = |sk: &Sketch, a: ArcId| sk.arc_points(a).map_err(sk_err);
            let (_, o_s, o_e) = ends(sketch, outer)?;
            let (_, ce_s, ce_e) = ends(sketch, cap_e)?;
            let (_, i_s, i_e) = ends(sketch, inner)?;
            let (_, cs_s, cs_e) = ends(sketch, cap_s)?;
            let arc_id = CircularId::Arc;
            constraints.extend([
                Constraint::Coincident { a: o_e, b: ce_s },
                Constraint::Coincident { a: ce_e, b: i_e },
                Constraint::Coincident { a: i_s, b: cs_s },
                Constraint::Coincident { a: cs_e, b: o_s },
                Constraint::TangentCircles {
                    a: arc_id(outer),
                    b: arc_id(cap_e),
                    internal: true,
                },
                Constraint::TangentCircles {
                    a: arc_id(inner),
                    b: arc_id(cap_e),
                    internal: false,
                },
                // Quatre tangences et rien d'autre : les centres des embouts sont alors
                // au milieu de la bande, à même distance du centre, et leurs rayons
                // égaux. Un arc médian de construction ou une égalité de rayons
                // seraient redondants (le solveur les signalait).
                Constraint::TangentCircles {
                    a: arc_id(inner),
                    b: arc_id(cap_s),
                    internal: false,
                },
                Constraint::TangentCircles {
                    a: arc_id(outer),
                    b: arc_id(cap_s),
                    internal: true,
                },
            ]);
            out.entities
                .extend([outer.0.0, cap_e.0.0, inner.0.0, cap_s.0.0]);
            handle(&mut out, Handle::Center, po);
            handle(&mut out, Handle::Start, ps);
            handle(&mut out, Handle::End, pe);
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
    for (c, middle) in p
        .on_curve
        .iter()
        .map(|c| (c, false))
        .chain(p.midpoint.iter().map(|c| (c, true)))
    {
        let point = out
            .handle(c.handle)
            .map(|a| PointId(EntityId(a)))
            .ok_or_else(|| OpError::failed(format!("no `{}` handle", c.handle.name())))?;
        constraints.push(on_curve_constraint(sketch, point, c.curve, middle)?);
    }
    // Cercle ou arc passant par des points existants (lot I1) ; arc tangent à une courbe.
    let new_curve = || -> Result<CircularId, OpError> {
        let e = out
            .entities
            .first()
            .map(|id| EntityId(*id))
            .ok_or_else(|| OpError::failed("nothing drawn"))?;
        Ok(match p.shape {
            Shape::Arc { .. } => CircularId::Arc(ArcId(e)),
            _ => CircularId::Circle(CircleId(e)),
        })
    };
    for point in &p.through {
        constraints.push(Constraint::PointOnCircle {
            point: PointId(EntityId(*point)),
            circle: new_curve()?,
        });
    }
    if let Some(t) = &p.tangent {
        constraints.push(tangent_constraint(sketch, new_curve()?, t.curve)?);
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

fn sk_err(e: gustave_sketch::SketchError) -> OpError {
    sk(e)
}

/// Tangency of the new arc `arc` with the existing line or arc `curve` (lot I1): the
/// joint is the shared end point, so the solver expresses it there.
fn tangent_constraint(
    sketch: &Sketch,
    arc: gustave_sketch::CircularId,
    curve: u32,
) -> Result<Constraint, OpError> {
    use gustave_sketch::{ArcId, CircularId, EntityKind};
    let e = sketch
        .entity(EntityId(curve))
        .ok_or_else(|| OpError::failed(format!("no entity {curve}")))?;
    Ok(match &e.kind {
        EntityKind::Line { .. } => Constraint::TangentLineCircle {
            line: LineId(EntityId(curve)),
            circle: arc,
        },
        EntityKind::Arc { .. } => Constraint::TangentCircles {
            a: arc,
            b: CircularId::Arc(ArcId(EntityId(curve))),
            internal: false,
        },
        _ => {
            return Err(OpError::failed(format!(
                "entity {curve} ({}) is neither a line nor an arc: no tangent arc",
                e.kind_name()
            )));
        }
    })
}

/// `PointOnLine` / `PointOnCircle` (or `Midpoint` of a line when `middle`) tying `point`
/// to the existing curve `curve`.
fn on_curve_constraint(
    sketch: &Sketch,
    point: PointId,
    curve: u32,
    middle: bool,
) -> Result<Constraint, OpError> {
    use gustave_sketch::{ArcId, CircleId, CircularId, EntityKind};
    let e = sketch
        .entity(EntityId(curve))
        .ok_or_else(|| OpError::failed(format!("no entity {curve}")))?;
    let line = LineId(EntityId(curve));
    Ok(match (&e.kind, middle) {
        (EntityKind::Line { .. }, true) => Constraint::Midpoint { point, line },
        (EntityKind::Line { .. }, false) => Constraint::PointOnLine { point, line },
        (EntityKind::Circle { .. }, false) => Constraint::PointOnCircle {
            point,
            circle: CircularId::Circle(CircleId(EntityId(curve))),
        },
        (EntityKind::Arc { .. }, false) => Constraint::PointOnCircle {
            point,
            circle: CircularId::Arc(ArcId(EntityId(curve))),
        },
        _ => {
            return Err(OpError::failed(format!(
                "entity {curve} ({}) cannot hold a point{}",
                e.kind_name(),
                if middle { " at its middle" } else { "" }
            )));
        }
    })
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
        Ok(match p.shape {
            Shape::Arc { .. } => CircularId::Arc(ArcId(first()?)),
            // Polygone : le dernier cercle de construction (extérieur s'il est inscrit,
            // intérieur s'il est circonscrit).
            Shape::Polygon { .. } => CircularId::Circle(CircleId(
                out.entities
                    .last()
                    .map(|id| EntityId(*id))
                    .ok_or_else(|| OpError::failed("nothing drawn"))?,
            )),
            _ => CircularId::Circle(CircleId(first()?)),
        })
    };
    // Valeur provisoire : la mesure (la cote pilotante impose ensuite la sienne).
    let c = match (kind, &p.shape) {
        (K::Length, Shape::InclinedRectangle { .. }) => Constraint::Distance {
            a: h(Handle::Corner0)?,
            b: h(Handle::Corner1)?,
            value: 0.0,
        },
        (K::Height, Shape::InclinedRectangle { .. }) => Constraint::Distance {
            a: h(Handle::Corner1)?,
            b: h(Handle::Corner2)?,
            value: 0.0,
        },
        (K::Length, _) => Constraint::Distance {
            a: h(Handle::Start)?,
            b: h(Handle::End)?,
            value: 0.0,
        },
        (K::Angle, _) => Constraint::Inclination {
            line: LineId(first()?),
            value: 0.0,
        },
        (
            K::Width,
            Shape::Rectangle {
                corner, opposite, ..
            },
        ) => {
            let (a, b) = (h(Handle::Corner0)?, h(Handle::Corner1)?);
            let (a, b) = if opposite[0] >= corner[0] {
                (a, b)
            } else {
                (b, a)
            };
            Constraint::HorizontalDistance { a, b, value: 0.0 }
        }
        (
            K::Height,
            Shape::Rectangle {
                corner, opposite, ..
            },
        ) => {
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
        Constraint::ArcLength { arc, .. } => Constraint::ArcLength { arc, value: pos(v) },
        other => other,
    }
}

/// `dimpos_<n>` of the typed dimensions of a drawn shape (solved geometry `sketch`):
/// widths below the shape, heights at its right, lengths beside the line, at a gap
/// proportional to the shape (revue doc 19, R-118).
/// Side of a typed dimension (R-1118, lot F): `preferred` unless `toward` points to the
/// other side, then the other side when the chosen one falls outside `within` and the
/// other one does not.
fn pick_side(
    first: Point2,
    second: Point2,
    toward_second: Option<bool>,
    within: Option<[f64; 4]>,
) -> Point2 {
    let inside = |p: Point2| {
        within.is_none_or(|[x0, y0, x1, y1]| p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1)
    };
    let (chosen, other) = if toward_second == Some(true) {
        (second, first)
    } else {
        (first, second)
    };
    if !inside(chosen) && inside(other) {
        other
    } else {
        chosen
    }
}

fn typed_placements(sketch: &Sketch, out: &DrawResult, p: &DrawParams) -> Vec<(String, Value)> {
    let (gap, toward, within) = (p.dimension_gap, p.dimension_toward, p.dimension_within);
    let toward = toward.map(|[x, y]| Point2::new(x, y));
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
    let gap = match gap {
        Some(g) if g.is_finite() && g > 0.0 => g,
        _ => (0.2 * (hi.x - lo.x).max(hi.y - lo.y)).clamp(2.0, 15.0),
    };
    let round = |v: f64| (v * 1e6).round() / 1e6 + 0.0;
    let mut placed = Vec::new();
    for id in &out.dimensions {
        let Some(c) = sketch.constraint(gustave_sketch::ConstraintId(*id)) else {
            continue;
        };
        let pt = |p: PointId| sketch.point(p).ok();
        // Côté de la forme : vers le curseur, sinon sous la forme et à sa droite ; jamais
        // hors de la zone visible quand l'autre côté y est (R-1118, lot F).
        let centre = lo.midpoint(hi);
        let at = match *c {
            Constraint::HorizontalDistance { a, b, .. } => pt(a).zip(pt(b)).map(|(a, b)| {
                let x = a.midpoint(b).x;
                pick_side(
                    Point2::new(x, lo.y - gap),
                    Point2::new(x, hi.y + gap),
                    toward.map(|t| t.y > centre.y),
                    within,
                )
            }),
            Constraint::VerticalDistance { a, b, .. } => pt(a).zip(pt(b)).map(|(a, b)| {
                let y = a.midpoint(b).y;
                pick_side(
                    Point2::new(hi.x + gap, y),
                    Point2::new(lo.x - gap, y),
                    toward.map(|t| t.x < centre.x),
                    within,
                )
            }),
            Constraint::Distance { a, b, .. } => pt(a).zip(pt(b)).and_then(|(a, b)| {
                let n = gustave_math::Vec2::new(a.y - b.y, b.x - a.x).normalized()?;
                let m = a.midpoint(b);
                // Curseur sur la ligne (ou presque) : côté par défaut.
                let side = toward
                    .map(|t| (t - m).dot(n))
                    .filter(|d| d.abs() > 1e-9)
                    .map(|d| d < 0.0);
                Some(pick_side(m + n * gap, m - n * gap, side, within))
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
    // Noms des cotes utilisées par les valeurs tapées (lot I1) : même étape d'annulation.
    crate::sketch_refs::check_names(&s.doc, &object, &before, &p.names)?;
    let mut props = props;
    props.extend(p.names.iter().map(|n| {
        (
            crate::sketch_refs::name_key(n.constraint),
            Value::Text(n.name.clone()),
        )
    }));
    for (k, v) in &props {
        object.props.insert(k.clone(), v.clone());
    }
    let mut trial = sketch.clone();
    let solved = solve_checked(&mut trial, &object, |v, l| eval_in(&s.doc, v, l));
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
        props.extend(typed_placements(&trial, &out, &p));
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
    let mut report = sk_
        .solve_with_drag(point, Point2::new(p.to[0], p.to[1]))
        .map_err(|e| OpError::failed(e.to_string()))?;
    // Lâché sur un point existant : coïncidence dans la même transaction (R-108).
    if let Some(other) = p.coincident_with.filter(|o| *o != p.point) {
        sk_.add_constraint(Constraint::Coincident {
            a: point,
            b: PointId(EntityId(other)),
        })
        .map_err(|e| invalid("sketch.drag_point", e.to_string()))?;
        report = sk_.solve();
        if let gustave_sketch::SketchStatus::OverConstrained { conflicting, .. } = &report.status {
            if !conflicting.is_empty() {
                return Err(OpError::failed(format!(
                    "point {} cannot be made coincident with point {other}: conflicting \
                     constraints {conflicting:?}",
                    p.point
                )));
            }
        }
    }
    if !report.converged {
        return Err(OpError::failed(format!(
            "the constraints cannot be satisfied there (max residual {:.3e})",
            report.max_residual
        )));
    }
    let at = sk_.point(point).map_err(sk)?;
    store_dragged(
        s,
        id,
        &sk_,
        format!("Drag point {} ({})", p.point, p.sketch),
    )?;
    Ok(DragResult {
        at: [at.x, at.y],
        dof: report.dof,
    })
}

/// Stores a sketch solved by a drag, in one transaction.
fn store_dragged(
    s: &mut Session,
    id: gustave_document::ObjectId,
    sketch: &Sketch,
    label: String,
) -> Result<(), OpError> {
    let json = serde_json::to_value(sketch).map_err(|e| OpError::failed(e.to_string()))?;
    let origin = s.origin.clone();
    s.doc.transact(label, origin, |t| {
        t.set(id, "sketch", Some(Value::Json(json)))
    })?;
    Ok(())
}

/// Soft targets of a drag of `entity` from `from` to `to`: a line translates (its two
/// end points), a circle or an arc keeps its centre and passes through `to`.
fn entity_drag_targets(
    sk_: &Sketch,
    entity: EntityId,
    from: Point2,
    to: Point2,
) -> Result<Vec<(gustave_sketch::ParamId, f64)>, String> {
    use gustave_sketch::EntityKind;
    let e = sk_
        .entity(entity)
        .ok_or_else(|| format!("no entity {}", entity.0))?;
    let pt =
        |p: PointId| -> Result<(gustave_sketch::ParamId, gustave_sketch::ParamId, Point2), String> {
            let (x, y) = sk_.point_params(p).map_err(|e| e.to_string())?;
            Ok((x, y, sk_.point(p).map_err(|e| e.to_string())?))
        };
    let mut out = Vec::new();
    match e.kind {
        EntityKind::Line { start, end } => {
            let d = to - from;
            for p in [start, end] {
                let (x, y, at) = pt(p)?;
                out.push((x, at.x + d.x));
                out.push((y, at.y + d.y));
            }
        }
        EntityKind::Circle { center, radius } => {
            let (x, y, c) = pt(center)?;
            out.push((x, c.x));
            out.push((y, c.y));
            out.push((radius, c.distance(to).max(MIN_SIZE * 10.0)));
        }
        EntityKind::Arc { center, start, end } => {
            let (x, y, c) = pt(center)?;
            out.push((x, c.x));
            out.push((y, c.y));
            let r = c.distance(to).max(MIN_SIZE * 10.0);
            for p in [start, end] {
                let (px, py, at) = pt(p)?;
                let u = (at - c)
                    .normalized()
                    .unwrap_or(gustave_math::Vec2::new(1.0, 0.0));
                out.push((px, c.x + u.x * r));
                out.push((py, c.y + u.y * r));
            }
        }
        EntityKind::Point { .. } => {
            return Err("drag a point with sketch.drag_point".into());
        }
    }
    Ok(out)
}

fn drag_entity(s: &mut Session, p: DragEntityParams) -> Result<DragResult, OpError> {
    let op = "sketch.drag_entity";
    if !p.from.iter().chain(p.to.iter()).all(|v| v.is_finite()) {
        return Err(invalid(op, "non-finite position".into()));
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
    let entity = EntityId(p.entity);
    if sk_.is_external(entity) {
        return Err(reference_refused(op, p.entity));
    }
    let targets =
        entity_drag_targets(&sk_, entity, pt(&p.from), pt(&p.to)).map_err(|m| invalid(op, m))?;
    let report = sk_
        .solve_with_targets(&targets)
        .map_err(|e| OpError::failed(e.to_string()))?;
    if !report.converged {
        return Err(OpError::failed(format!(
            "the constraints cannot be satisfied there (max residual {:.3e})",
            report.max_residual
        )));
    }
    store_dragged(
        s,
        id,
        &sk_,
        format!("Drag entity {} ({})", p.entity, p.sketch),
    )?;
    Ok(DragResult {
        at: p.to,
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
         dimensions. Construction modes (review doc 19, lot I1): `mid_line` (line from its \
         middle), `rectangle` with `centered` (diagonals and centre point), \
         `inclined_rectangle` (three points, optionally `centered`), `polygon` with \
         `circumscribed` (dimensioned across flats), `arc_slot`; `through` puts existing \
         points on a new circle or arc, `tangent` makes a new arc tangent to an existing \
         line or arc at one of its ends. Coordinates are numbers in mm. Fails if the new \
         constraints would make \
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
         the solved sketch as one undoable transaction. Fully constrained points do not move. \
         `coincident_with` (a point id) also makes the point coincident with that point \
         (dropped on it), in the same transaction.",
        Risk::Write,
        vec![
            (
                "Drag point 3",
                json!({"sketch": "Profile", "point": 3, "to": [12.5, 30]}),
            ),
            (
                "Drop point 3 on point 7",
                json!({"sketch": "Profile", "point": 3, "to": [40, 0], "coincident_with": 7}),
            ),
        ],
        drag_point,
    ));
    r.register(TypedOp::new(
        "sketch.drag_entity",
        "Drag a sketch line, circle or arc",
        "Drags a whole entity while keeping every constraint satisfied (soft goal, like \
         sketch.drag_point): a line is translated by `to - from` (its two end points), the \
         rim of a circle or an arc is pulled through `to` (radius change, centre held). \
         Stores the solved sketch as one undoable transaction. Reference geometry cannot \
         be dragged.",
        Risk::Write,
        vec![
            (
                "Move line 2 by 10 mm along X",
                json!({"sketch": "Profile", "entity": 2, "from": [5, 0], "to": [15, 0]}),
            ),
            (
                "Pull circle 5 to a 12 mm radius",
                json!({"sketch": "Profile", "entity": 5, "from": [46, 20], "to": [52, 20]}),
            ),
        ],
        drag_entity,
    ));
}

#[cfg(test)]
#[path = "sketch_draw_lot_i1_tests.rs"]
mod lot_i1_tests;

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
                    coincident_with: None,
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

    /// Revue doc 19, R-107 : accrochage au milieu d'une ligne et sur une courbe →
    /// contraintes `Midpoint` et `PointOnCircle`, dans la transaction du tracé.
    #[test]
    fn snaps_on_curves_become_constraints() {
        let (r, mut s) = setup();
        let l = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [20, 0]}}}),
        );
        let c = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"circle": {"center": [40, 0], "radius": 5}}}),
        );
        let undo = s.doc.undo_labels().len();
        let res = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [10, 0], "end": [40, 5]}},
                   "midpoint": [{"handle": "start", "curve": l.entities[0]}],
                   "on_curve": [{"handle": "end", "curve": c.entities[0]}]}),
        );
        assert_eq!(s.doc.undo_labels().len(), undo + 1, "one undo step");
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let kinds: Vec<&str> = res
            .constraints
            .iter()
            .filter_map(|id| sk.constraint(gustave_sketch::ConstraintId(*id)))
            .map(|c| c.kind_name())
            .collect();
        assert!(kinds.contains(&"midpoint"), "{kinds:?}");
        assert!(kinds.contains(&"point-on-circle"), "{kinds:?}");
        // Bad curve kinds are refused.
        let bad = r.execute(
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"point": {"at": [40, 5]}},
                   "midpoint": [{"handle": "point", "curve": c.entities[0]}]}),
            ExecOptions::default(),
        );
        assert!(bad.is_err());
    }

    /// Revue doc 19, R-109 : polygone régulier et rainure, une étape d'annulation chacun,
    /// sans contrainte redondante (degrés de liberté : centre, taille, rotation).
    #[test]
    fn polygon_and_slot_are_well_constrained() {
        for (shape, dof, curves) in [
            (
                json!({"polygon": {"center": [0, 0], "vertex": [10, 0], "sides": 6}}),
                4,
                7,
            ),
            (
                json!({"slot": {"start": [0, 0], "end": [30, 10], "radius": 4}}),
                5,
                4,
            ),
        ] {
            let (r, mut s) = setup();
            let undo = s.doc.undo_labels().len();
            let res = draw_json(&r, &mut s, json!({"sketch": "S", "shape": shape}));
            assert_eq!(s.doc.undo_labels().len(), undo + 1);
            assert_eq!(res.entities.len(), curves, "{res:?}");
            let st = r
                .execute(
                    &mut s,
                    "sketch.status",
                    json!({"sketch": "S"}),
                    ExecOptions::default(),
                )
                .expect("status")
                .result;
            assert_eq!(st["dof"], dof, "{shape}: {st}");
            assert_eq!(st["status_code"], "under_constrained", "{shape}: {st}");
        }
        let (r, mut s) = setup();
        let bad = r.execute(
            &mut s,
            "sketch.draw",
            json!({"sketch": "S", "shape": {"polygon": {"center": [0, 0], "vertex": [1, 0], "sides": 2}}}),
            ExecOptions::default(),
        );
        assert!(bad.is_err());
    }

    /// Revue doc 19, R-108 : glisser une ligne (translation) et le bord d'un cercle
    /// (rayon) ; lâcher un point sur un autre crée la coïncidence.
    #[test]
    fn drag_lines_circles_and_drop_on_points() {
        let (r, mut s) = setup();
        let l = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 0]}}}),
        );
        let c = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"circle": {"center": [30, 0], "radius": 5}}}),
        );
        let undo = s.doc.undo_labels().len();
        r.execute(
            &mut s,
            "sketch.drag_entity",
            json!({"sketch": "S", "entity": l.entities[0], "from": [5, 0], "to": [5, 7]}),
            ExecOptions::default(),
        )
        .expect("drag line");
        r.execute(
            &mut s,
            "sketch.drag_entity",
            json!({"sketch": "S", "entity": c.entities[0], "from": [35, 0], "to": [38, 0]}),
            ExecOptions::default(),
        )
        .expect("drag circle");
        assert_eq!(s.doc.undo_labels().len(), undo + 2);
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        let (a, b) = sk
            .line(gustave_sketch::LineId(EntityId(l.entities[0])))
            .expect("line");
        assert!(
            (a.y - 7.0).abs() < 1e-6 && (b.y - 7.0).abs() < 1e-6,
            "{a:?} {b:?}"
        );
        assert!((b.x - a.x - 10.0).abs() < 1e-6, "length kept");
        let (center, radius) = sk
            .circle(gustave_sketch::CircleId(EntityId(c.entities[0])))
            .expect("circle");
        assert!((radius - 8.0).abs() < 1e-6 && center.distance(Point2::new(30.0, 0.0)) < 1e-6);
        // Dropping the line end on the circle centre.
        let end = l.handle(Handle::End).expect("end");
        let centre = c.handle(Handle::Center).expect("center");
        r.execute(
            &mut s,
            "sketch.drag_point",
            json!({"sketch": "S", "point": end, "to": [30, 0], "coincident_with": centre}),
            ExecOptions::default(),
        )
        .expect("drop");
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        assert!(sk.constraints().any(|(_, c)| matches!(c,
            Constraint::Coincident { a, b } if a.0.0 == end && b.0.0 == centre)));
        let p = sk.point(PointId(EntityId(end))).expect("end");
        let q = sk.point(PointId(EntityId(centre))).expect("centre");
        assert!(p.distance(q) < 1e-6);
    }

    /// Revue doc 19, lot F (R-1118) : les cotes tapées vont du côté du curseur
    /// (`dimension_toward`) et passent de l'autre côté quand le côté choisi sort de la
    /// zone visible (`dimension_within`).
    #[test]
    fn typed_dimensions_follow_the_cursor_and_stay_in_view() {
        // Position (absolue) de la cote `id` de l'esquisse `S`.
        fn at(s: &Session, id: u32) -> Point2 {
            let o = s.doc.by_name("S").expect("S");
            let sk = sketch_of(&s.doc, "S").expect("sketch");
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
        }
        let (r, mut s) = setup();
        let rect = |extra: serde_json::Value| {
            let mut p = json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [40, 20]}},
                   "dimensions": [{"kind": "width", "value": "40"}, {"kind": "height", "value": "20"}],
                   "dimension_gap": 5.0});
            if let (Some(m), Some(e)) = (p.as_object_mut(), extra.as_object()) {
                m.extend(e.clone());
            }
            p
        };
        // Sans indication : largeur dessous, hauteur à droite (comportement d'origine).
        let d = draw_json(&r, &mut s, rect(json!({})));
        let (w, h) = (at(&s, d.dimensions[0]), at(&s, d.dimensions[1]));
        assert!(
            (w.y + 5.0).abs() < 1e-6 && (h.x - 45.0).abs() < 1e-6,
            "{w:?} {h:?}"
        );
        // Curseur en haut à gauche : largeur dessus, hauteur à gauche.
        let d = draw_json(&r, &mut s, rect(json!({"dimension_toward": [-10.0, 30.0]})));
        let (w, h) = (at(&s, d.dimensions[0]), at(&s, d.dimensions[1]));
        assert!(
            (w.y - 25.0).abs() < 1e-6 && (h.x + 5.0).abs() < 1e-6,
            "{w:?} {h:?}"
        );
        // Forme collée au bord droit et au bord bas de la vue : la hauteur passe à gauche
        // et la largeur dessus, même sans curseur.
        let d = draw_json(
            &r,
            &mut s,
            rect(json!({"dimension_within": [-50.0, -2.0, 42.0, 60.0]})),
        );
        let (w, h) = (at(&s, d.dimensions[0]), at(&s, d.dimensions[1]));
        assert!(
            (w.y - 25.0).abs() < 1e-6 && (h.x + 5.0).abs() < 1e-6,
            "{w:?} {h:?}"
        );
        // Ligne : la longueur va du côté du curseur.
        let l = draw_json(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"line": {"start": [100, 0], "end": [120, 0]}},
                   "dimensions": [{"kind": "length", "value": "20"}],
                   "dimension_gap": 5.0, "dimension_toward": [110.0, -8.0]}),
        );
        let p = at(&s, l.dimensions[0]);
        assert!((p.y + 5.0).abs() < 1e-6, "{p:?}");
    }
}
