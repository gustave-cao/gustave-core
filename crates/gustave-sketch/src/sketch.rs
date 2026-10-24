//! The [`Sketch`] container: parameters, entities and constraints.

use crate::constraint::{Constraint, EdgeTarget};
use crate::entity::{Entity, EntityKind};
use crate::equation::{EqKind, EqSource, Equation, Rad, SlotBuilder};
use crate::error::SketchError;
use crate::ids::{ArcId, CircleId, CircularId, ConstraintId, EntityId, LineId, ParamId, PointId};
use gustave_math::{Point2, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Resolved geometry of an arc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArcGeometry {
    /// Center.
    pub center: Point2,
    /// Start point.
    pub start: Point2,
    /// End point.
    pub end: Point2,
    /// Radius (`|start - center|`).
    pub radius: f64,
    /// Start angle in radians.
    pub start_angle: f64,
    /// Counter-clockwise sweep in radians, in `(0, 2π]`.
    pub sweep: f64,
}

/// A 2D sketch: a flat parameter vector, entities defined on it, and constraints.
///
/// All identifiers are stable: removing an entity or constraint never renumbers others.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sketch {
    pub(crate) params: Vec<f64>,
    pub(crate) fixed: Vec<bool>,
    pub(crate) entities: Vec<Option<Entity>>,
    pub(crate) constraints: Vec<Option<Constraint>>,
    /// Driven (reference) dimensions: kept in `constraints` for stable ids and display,
    /// left out of the equations, their value follows the geometry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) driven: Vec<ConstraintId>,
    /// Oriented angle constraints (`Angle`, `Inclination`) with, for an `Angle`, whether
    /// the second line points the other way (wanted oriented angle = value + π). Angles
    /// created before this list existed are solved modulo π, as they always were.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) oriented: Vec<(ConstraintId, bool)>,
}

fn check_finite(v: f64) -> Result<f64, SketchError> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(SketchError::NonFinite)
    }
}

impl Sketch {
    /// Creates an empty sketch.
    pub fn new() -> Self {
        Self::default()
    }

    // ----------------------------------------------------------------- parameters

    fn new_param(&mut self, v: f64) -> ParamId {
        self.params.push(v);
        self.fixed.push(false);
        ParamId((self.params.len() - 1) as u32)
    }

    /// The full parameter vector (point coordinates and radii).
    pub fn params(&self) -> &[f64] {
        &self.params
    }

    /// Value of a parameter.
    pub fn param(&self, p: ParamId) -> Result<f64, SketchError> {
        self.params
            .get(p.0 as usize)
            .copied()
            .ok_or(SketchError::UnknownParam(p))
    }

    /// Sets the value of a parameter (no solving).
    pub fn set_param(&mut self, p: ParamId, v: f64) -> Result<(), SketchError> {
        let v = check_finite(v)?;
        let slot = self
            .params
            .get_mut(p.0 as usize)
            .ok_or(SketchError::UnknownParam(p))?;
        *slot = v;
        Ok(())
    }

    /// Marks a parameter as fixed (excluded from the unknowns) or free.
    pub fn set_param_fixed(&mut self, p: ParamId, fixed: bool) -> Result<(), SketchError> {
        let slot = self
            .fixed
            .get_mut(p.0 as usize)
            .ok_or(SketchError::UnknownParam(p))?;
        *slot = fixed;
        Ok(())
    }

    /// Returns `true` if a parameter is fixed.
    pub fn is_param_fixed(&self, p: ParamId) -> Result<bool, SketchError> {
        self.fixed
            .get(p.0 as usize)
            .copied()
            .ok_or(SketchError::UnknownParam(p))
    }

    // ----------------------------------------------------------------- entities

    fn push_entity(&mut self, kind: EntityKind) -> EntityId {
        self.entities.push(Some(Entity {
            kind,
            construction: false,
            external: None,
        }));
        EntityId((self.entities.len() - 1) as u32)
    }

    /// Adds a free point.
    pub fn add_point(&mut self, at: Point2) -> PointId {
        let x = self.new_param(if at.x.is_finite() { at.x } else { 0.0 });
        let y = self.new_param(if at.y.is_finite() { at.y } else { 0.0 });
        PointId(self.push_entity(EntityKind::Point { x, y }))
    }

    /// Adds a point whose coordinates are fixed parameters (e.g. the sketch origin).
    pub fn add_fixed_point(&mut self, at: Point2) -> PointId {
        let p = self.add_point(at);
        if let Ok((x, y)) = self.point_params(p) {
            self.fixed[x.0 as usize] = true;
            self.fixed[y.0 as usize] = true;
        }
        p
    }

    /// Adds a line segment between two existing points.
    pub fn add_line(&mut self, start: PointId, end: PointId) -> Result<LineId, SketchError> {
        self.point_params(start)?;
        self.point_params(end)?;
        Ok(LineId(self.push_entity(EntityKind::Line { start, end })))
    }

    /// Adds a line segment together with two new end points.
    pub fn add_line_xy(&mut self, start: Point2, end: Point2) -> LineId {
        let a = self.add_point(start);
        let b = self.add_point(end);
        LineId(self.push_entity(EntityKind::Line { start: a, end: b }))
    }

    /// Adds a circle around an existing center point.
    pub fn add_circle(&mut self, center: PointId, radius: f64) -> Result<CircleId, SketchError> {
        self.point_params(center)?;
        let radius = check_finite(radius)?;
        let r = self.new_param(radius);
        Ok(CircleId(
            self.push_entity(EntityKind::Circle { center, radius: r }),
        ))
    }

    /// Adds a counter-clockwise arc from `start` to `end` around `center` (existing points).
    pub fn add_arc(
        &mut self,
        center: PointId,
        start: PointId,
        end: PointId,
    ) -> Result<ArcId, SketchError> {
        self.point_params(center)?;
        self.point_params(start)?;
        self.point_params(end)?;
        Ok(ArcId(self.push_entity(EntityKind::Arc {
            center,
            start,
            end,
        })))
    }

    /// Marks an entity as construction geometry (or not).
    pub fn set_construction(
        &mut self,
        id: EntityId,
        construction: bool,
    ) -> Result<(), SketchError> {
        let e = self
            .entities
            .get_mut(id.0 as usize)
            .and_then(Option::as_mut)
            .ok_or(SketchError::UnknownEntity(id))?;
        e.construction = construction;
        Ok(())
    }

    /// Looks up an entity.
    pub fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.entities.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// Iterates over live entities.
    pub fn entities(&self) -> impl Iterator<Item = (EntityId, &Entity)> {
        self.entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.as_ref().map(|e| (EntityId(i as u32), e)))
    }

    /// Removes an entity and every constraint that references it.
    ///
    /// Fails with [`SketchError::EntityInUse`] if another entity is built on it (e.g. a point
    /// used as a line end); remove the dependent entity first.
    pub fn remove_entity(&mut self, id: EntityId) -> Result<Vec<ConstraintId>, SketchError> {
        self.entity(id).ok_or(SketchError::UnknownEntity(id))?;
        if let Some((user, _)) = self.entities().find(|(_, e)| e.references(id)) {
            return Err(SketchError::EntityInUse {
                entity: id,
                used_by: user,
            });
        }
        let mut removed = Vec::new();
        for (i, c) in self.constraints.iter_mut().enumerate() {
            if c.as_ref().is_some_and(|c| c.entities().contains(&id)) {
                *c = None;
                removed.push(ConstraintId(i as u32));
            }
        }
        self.entities[id.0 as usize] = None;
        self.driven.retain(|d| !removed.contains(d));
        self.oriented.retain(|(d, _)| !removed.contains(d));
        Ok(removed)
    }

    /// Parameters of a point.
    pub fn point_params(&self, p: PointId) -> Result<(ParamId, ParamId), SketchError> {
        match self.entity(p.0).map(|e| &e.kind) {
            Some(EntityKind::Point { x, y }) => Ok((*x, *y)),
            Some(_) => Err(SketchError::WrongEntityKind {
                entity: p.0,
                expected: "point",
            }),
            None => Err(SketchError::UnknownEntity(p.0)),
        }
    }

    /// Current position of a point.
    pub fn point(&self, p: PointId) -> Result<Point2, SketchError> {
        let (x, y) = self.point_params(p)?;
        Ok(Point2::new(
            self.params[x.0 as usize],
            self.params[y.0 as usize],
        ))
    }

    /// Moves a point (no solving).
    pub fn set_point(&mut self, p: PointId, at: Point2) -> Result<(), SketchError> {
        let (x, y) = self.point_params(p)?;
        check_finite(at.x)?;
        check_finite(at.y)?;
        self.params[x.0 as usize] = at.x;
        self.params[y.0 as usize] = at.y;
        Ok(())
    }

    /// End points of a line.
    pub fn line_points(&self, l: LineId) -> Result<(PointId, PointId), SketchError> {
        match self.entity(l.0).map(|e| &e.kind) {
            Some(EntityKind::Line { start, end }) => Ok((*start, *end)),
            Some(_) => Err(SketchError::WrongEntityKind {
                entity: l.0,
                expected: "line",
            }),
            None => Err(SketchError::UnknownEntity(l.0)),
        }
    }

    /// Current end positions of a line.
    pub fn line(&self, l: LineId) -> Result<(Point2, Point2), SketchError> {
        let (a, b) = self.line_points(l)?;
        Ok((self.point(a)?, self.point(b)?))
    }

    /// Center point and radius parameter of a circle.
    pub fn circle_parts(&self, c: CircleId) -> Result<(PointId, ParamId), SketchError> {
        match self.entity(c.0).map(|e| &e.kind) {
            Some(EntityKind::Circle { center, radius }) => Ok((*center, *radius)),
            Some(_) => Err(SketchError::WrongEntityKind {
                entity: c.0,
                expected: "circle",
            }),
            None => Err(SketchError::UnknownEntity(c.0)),
        }
    }

    /// Current center and radius of a circle.
    pub fn circle(&self, c: CircleId) -> Result<(Point2, f64), SketchError> {
        let (center, r) = self.circle_parts(c)?;
        Ok((self.point(center)?, self.params[r.0 as usize]))
    }

    /// Center, start and end points of an arc.
    pub fn arc_points(&self, a: ArcId) -> Result<(PointId, PointId, PointId), SketchError> {
        match self.entity(a.0).map(|e| &e.kind) {
            Some(EntityKind::Arc { center, start, end }) => Ok((*center, *start, *end)),
            Some(_) => Err(SketchError::WrongEntityKind {
                entity: a.0,
                expected: "arc",
            }),
            None => Err(SketchError::UnknownEntity(a.0)),
        }
    }

    /// Current geometry of an arc.
    pub fn arc(&self, a: ArcId) -> Result<ArcGeometry, SketchError> {
        let (c, s, e) = self.arc_points(a)?;
        let (center, start, end) = (self.point(c)?, self.point(s)?, self.point(e)?);
        let start_angle = (start - center).angle();
        let end_angle = (end - center).angle();
        let mut sweep = end_angle - start_angle;
        while sweep <= 0.0 {
            sweep += std::f64::consts::TAU;
        }
        Ok(ArcGeometry {
            center,
            start,
            end,
            radius: center.distance(start),
            start_angle,
            sweep,
        })
    }

    /// Current radius of a circle or arc.
    pub fn radius(&self, c: CircularId) -> Result<f64, SketchError> {
        match c {
            CircularId::Circle(c) => Ok(self.circle(c)?.1),
            CircularId::Arc(a) => Ok(self.arc(a)?.radius),
        }
    }

    /// Parameters owned by or reachable from an entity (points: x, y; lines: both end
    /// points; circles: center and radius; arcs: center, start and end).
    pub fn entity_params(&self, id: EntityId) -> Result<Vec<ParamId>, SketchError> {
        let e = self.entity(id).ok_or(SketchError::UnknownEntity(id))?;
        let mut out = Vec::new();
        if let EntityKind::Point { x, y } = e.kind {
            out.extend([x, y]);
        }
        for p in e.referenced_points() {
            let (x, y) = self.point_params(p)?;
            out.extend([x, y]);
        }
        if let EntityKind::Circle { radius, .. } = e.kind {
            out.push(radius);
        }
        Ok(out)
    }

    // ----------------------------------------------------------------- constraints

    /// Adds a constraint after validating its references and value.
    ///
    /// Constraints that would shrink a line to a point (horizontal **and** vertical, the
    /// two ends of a line made coincident, a line perpendicular to itself) are refused
    /// with [`SketchError::Degenerate`]. Angle and inclination dimensions are oriented:
    /// the branch matching the current geometry is remembered, so that the same value
    /// always gives the same shape.
    pub fn add_constraint(&mut self, c: Constraint) -> Result<ConstraintId, SketchError> {
        self.validate(&c)?;
        self.check_degenerate(&c)?;
        let orientation = match c {
            Constraint::Angle { a, b, value } => {
                let reversed = match (self.line_direction(a), self.line_direction(b)) {
                    (Ok(Some(u)), Ok(Some(w))) => {
                        let theta = (u.x * w.y - u.y * w.x).atan2(u.x * w.x + u.y * w.y);
                        (theta - value).cos() < 0.0
                    }
                    _ => false,
                };
                Some(reversed)
            }
            Constraint::Inclination { .. } => Some(false),
            _ => None,
        };
        self.constraints.push(Some(c));
        let id = ConstraintId((self.constraints.len() - 1) as u32);
        if let Some(r) = orientation {
            self.oriented.push((id, r));
        }
        Ok(id)
    }

    /// For an oriented angle constraint, whether its second line is reversed (`None`:
    /// not oriented — legacy angle solved modulo π — or not an angle).
    pub fn angle_orientation(&self, id: ConstraintId) -> Option<bool> {
        self.oriented
            .iter()
            .find(|(c, _)| *c == id)
            .map(|(_, r)| *r)
    }

    /// Refuses a constraint that would shrink a line to a point.
    fn check_degenerate(&self, c: &Constraint) -> Result<(), SketchError> {
        use Constraint as C;
        let has = |want: &dyn Fn(&Constraint) -> bool| {
            self.constraints()
                .any(|(id, x)| !self.driven.contains(&id) && want(x))
        };
        match *c {
            C::Horizontal { line }
                if has(&|x| matches!(x, C::Vertical { line: l } if *l == line)) =>
            {
                Err(SketchError::Degenerate(
                    "the line is already vertical: horizontal as well would shrink it to a point",
                ))
            }
            C::Vertical { line }
                if has(&|x| matches!(x, C::Horizontal { line: l } if *l == line)) =>
            {
                Err(SketchError::Degenerate(
                    "the line is already horizontal: vertical as well would shrink it to a point",
                ))
            }
            C::Perpendicular { a, b } if a == b => Err(SketchError::Degenerate(
                "a line cannot be perpendicular to itself (it would shrink to a point)",
            )),
            C::Coincident { a, b } => {
                let same_line = self.entities().any(|(id, _)| {
                    self.line_points(LineId(id))
                        .is_ok_and(|(p, q)| (p == a && q == b) || (p == b && q == a))
                });
                if same_line {
                    Err(SketchError::Degenerate(
                        "the two ends of a line cannot be coincident (it would shrink to a point)",
                    ))
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        }
    }

    /// Looks up a constraint.
    pub fn constraint(&self, id: ConstraintId) -> Option<&Constraint> {
        self.constraints.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// Iterates over live constraints.
    pub fn constraints(&self) -> impl Iterator<Item = (ConstraintId, &Constraint)> {
        self.constraints
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.as_ref().map(|c| (ConstraintId(i as u32), c)))
    }

    /// Removes a constraint.
    pub fn remove_constraint(&mut self, id: ConstraintId) -> Result<Constraint, SketchError> {
        let c = self
            .constraints
            .get_mut(id.0 as usize)
            .and_then(Option::take)
            .ok_or(SketchError::UnknownConstraint(id))?;
        self.driven.retain(|d| *d != id);
        self.oriented.retain(|(d, _)| *d != id);
        Ok(c)
    }

    /// `true` if `id` is a driven (reference) dimension.
    pub fn is_driven(&self, id: ConstraintId) -> bool {
        self.driven.contains(&id)
    }

    /// Driven (reference) dimensions, in increasing id order.
    pub fn driven(&self) -> &[ConstraintId] {
        &self.driven
    }

    /// Makes a dimension driven (reference: measured, never solved for) or driving.
    ///
    /// A driven dimension takes the current measured value at once; a driving one keeps
    /// its last value (solve to apply it).
    pub fn set_driven(&mut self, id: ConstraintId, driven: bool) -> Result<(), SketchError> {
        let c = self
            .constraint(id)
            .ok_or(SketchError::UnknownConstraint(id))?;
        c.value().ok_or(SketchError::NotADimension(id))?;
        if driven {
            if !self.driven.contains(&id) {
                self.driven.push(id);
                self.driven.sort_unstable();
            }
            self.refresh_driven();
        } else {
            self.driven.retain(|d| *d != id);
        }
        Ok(())
    }

    /// Measures the current value of a dimensional constraint on the geometry (whatever its
    /// stored value): mm for lengths, radians for angles. `None` for non-dimensions or
    /// invalid references.
    pub fn measure(&self, c: &Constraint) -> Option<f64> {
        use Constraint as C;
        let pt = |p: PointId| self.point(p).ok();
        let dir = |l: LineId| self.line(l).ok().map(|(a, b)| b - a);
        let wrap_pi = |a: f64| a.rem_euclid(std::f64::consts::PI);
        Some(match *c {
            C::Distance { a, b, .. } => pt(a)?.distance(pt(b)?),
            C::HorizontalDistance { a, b, .. } => pt(b)?.x - pt(a)?.x,
            C::VerticalDistance { a, b, .. } => pt(b)?.y - pt(a)?.y,
            C::PointLineDistance { point, line, .. } => {
                let p = pt(point)?;
                let (a, b) = self.line(line).ok()?;
                let d = b - a;
                let l = d.length();
                if l < 1e-12 {
                    p.distance(a)
                } else {
                    (d.x * (p.y - a.y) - d.y * (p.x - a.x)).abs() / l
                }
            }
            C::Angle { a, b, .. } => {
                let (u, w) = (dir(a)?, dir(b)?);
                wrap_pi((u.x * w.y - u.y * w.x).atan2(u.x * w.x + u.y * w.y))
            }
            C::Inclination { line, .. } => {
                // Inclinaison orientée : direction de la droite (origine → extrémité).
                let u = dir(line)?;
                u.y.atan2(u.x).rem_euclid(std::f64::consts::TAU)
            }
            C::ArcAngle { arc, .. } => self.arc(arc).ok()?.sweep,
            C::ArcLength { arc, .. } => {
                let a = self.arc(arc).ok()?;
                a.radius * a.sweep
            }
            C::Radius { circle, .. } => self.radius(circle).ok()?,
            C::Diameter { circle, .. } => 2.0 * self.radius(circle).ok()?,
            // Bords qui se chevauchent (plus proches) : écart négatif.
            C::EdgeDistance { .. } => self.edge_signed_gap(c)?,
            _ => return None,
        })
    }

    /// Centre and radius of a circle or arc.
    pub fn circular_geometry(&self, c: CircularId) -> Option<(Point2, f64)> {
        match c {
            CircularId::Circle(id) => self.circle(id).ok(),
            CircularId::Arc(id) => self.arc(id).ok().map(|a| (a.center, a.radius)),
        }
    }

    /// Gap of an [`Constraint::EdgeDistance`] (same formula as its equation).
    fn edge_signed_gap(&self, c: &Constraint) -> Option<f64> {
        let Constraint::EdgeDistance {
            circle, to, max, ..
        } = *c
        else {
            return None;
        };
        let (c1, r1) = self.circular_geometry(circle)?;
        let k = if max { 1.0 } else { -1.0 };
        Some(match to {
            EdgeTarget::Point(p) => self.point(p).ok()?.distance(c1) + k * r1,
            EdgeTarget::Circle(o) => {
                let (c2, r2) = self.circular_geometry(o)?;
                c2.distance(c1) + k * (r1 + r2)
            }
            EdgeTarget::Line(l) => {
                let (a, b) = self.line(l).ok()?;
                let d = b - a;
                let len = d.length();
                let dist = if len < 1e-12 {
                    c1.distance(a)
                } else {
                    (d.x * (c1.y - a.y) - d.y * (c1.x - a.x)).abs() / len
                };
                dist + k * r1
            }
        })
    }

    /// The two points an [`Constraint::EdgeDistance`] measures between: on the edge of
    /// the circle and on the other item (point, foot on the line, edge of the other
    /// circle), along the line through the centre.
    pub fn edge_points(&self, c: &Constraint) -> Option<(Point2, Point2)> {
        let Constraint::EdgeDistance {
            circle, to, max, ..
        } = *c
        else {
            return None;
        };
        let (c1, r1) = self.circular_geometry(circle)?;
        let unit = |d: Vec2, fallback: Vec2| d.normalized().unwrap_or(fallback);
        let (target, r2) = match to {
            EdgeTarget::Point(p) => (self.point(p).ok()?, 0.0),
            EdgeTarget::Circle(o) => self.circular_geometry(o)?,
            EdgeTarget::Line(l) => {
                let (a, b) = self.line(l).ok()?;
                let d = b - a;
                let l2 = d.length_squared();
                let foot = if l2 < 1e-24 {
                    a
                } else {
                    a + d * ((c1 - a).dot(d) / l2)
                };
                let normal = unit(Vec2::new(-d.y, d.x), Vec2::new(0.0, 1.0));
                let u = unit(foot - c1, normal);
                let e1 = if max { c1 - u * r1 } else { c1 + u * r1 };
                return Some((e1, foot));
            }
        };
        let u = unit(target - c1, Vec2::new(1.0, 0.0));
        Some(if max {
            (c1 - u * r1, target + u * r2)
        } else {
            (c1 + u * r1, target - u * r2)
        })
    }

    /// Anchor of a dimension annotation: the point its placement offset is measured
    /// from (midpoint of the measured points, foot of a point-line distance, vertex of an
    /// angle, start of an inclined line, centre of a circle or arc).
    pub fn dimension_anchor(&self, c: &Constraint) -> Option<Point2> {
        use Constraint as C;
        let pt = |p: PointId| self.point(p).ok();
        Some(match *c {
            C::Distance { a, b, .. }
            | C::HorizontalDistance { a, b, .. }
            | C::VerticalDistance { a, b, .. } => pt(a)?.midpoint(pt(b)?),
            C::PointLineDistance { point, line, .. } => {
                let p = pt(point)?;
                let (a, b) = self.line(line).ok()?;
                let d = b - a;
                let l2 = d.length_squared();
                let foot = if l2 < 1e-24 {
                    a
                } else {
                    a + d * ((p - a).dot(d) / l2)
                };
                p.midpoint(foot)
            }
            C::Angle { a, b, .. } => {
                let (p1, q1) = self.line(a).ok()?;
                let (p2, q2) = self.line(b).ok()?;
                let (u, w) = (q1 - p1, q2 - p2);
                let den = u.x * w.y - u.y * w.x;
                if den.abs() < 1e-12 * (u.length() * w.length()).max(1e-300) {
                    p1.midpoint(q1).midpoint(p2.midpoint(q2))
                } else {
                    let t = ((p2.x - p1.x) * w.y - (p2.y - p1.y) * w.x) / den;
                    p1 + u * t
                }
            }
            C::Inclination { line, .. } => self.line(line).ok()?.0,
            C::ArcAngle { arc, .. } | C::ArcLength { arc, .. } => self.arc(arc).ok()?.center,
            C::Radius { circle, .. } | C::Diameter { circle, .. } => match circle {
                CircularId::Circle(id) => self.circle(id).ok()?.0,
                CircularId::Arc(id) => self.arc(id).ok()?.center,
            },
            C::EdgeDistance { .. } => {
                let (a, b) = self.edge_points(c)?;
                a.midpoint(b)
            }
            _ => return None,
        })
    }

    /// Sets the value of every driven dimension to its measurement.
    pub(crate) fn refresh_driven(&mut self) {
        for i in 0..self.driven.len() {
            let id = self.driven[i];
            let Some(mut c) = self.constraint(id).cloned() else {
                continue;
            };
            let Some(m) = self.measure(&c) else { continue };
            if let Some(v) = c.value_mut() {
                *v = m;
            }
            self.constraints[id.0 as usize] = Some(c);
        }
    }

    /// Changes the value of a dimensional constraint (no solving).
    pub fn set_dimension(&mut self, id: ConstraintId, value: f64) -> Result<(), SketchError> {
        let mut c = self
            .constraint(id)
            .ok_or(SketchError::UnknownConstraint(id))?
            .clone();
        *c.value_mut().ok_or(SketchError::NotADimension(id))? = value;
        self.validate(&c)?;
        self.constraints[id.0 as usize] = Some(c);
        Ok(())
    }

    fn check_circular(&self, c: CircularId) -> Result<(), SketchError> {
        match c {
            CircularId::Circle(c) => self.circle_parts(c).map(|_| ()),
            CircularId::Arc(a) => self.arc_points(a).map(|_| ()),
        }
    }

    fn validate(&self, c: &Constraint) -> Result<(), SketchError> {
        use Constraint as C;
        match *c {
            C::Coincident { a, b } => {
                self.point_params(a)?;
                self.point_params(b)?;
            }
            C::Distance { a, b, value } => {
                self.point_params(a)?;
                self.point_params(b)?;
                non_negative(value)?;
            }
            C::HorizontalDistance { a, b, value } | C::VerticalDistance { a, b, value } => {
                self.point_params(a)?;
                self.point_params(b)?;
                check_finite(value)?;
            }
            C::PointOnLine { point, line } | C::Midpoint { point, line } => {
                self.point_params(point)?;
                self.line_points(line)?;
            }
            C::PointLineDistance { point, line, value } => {
                self.point_params(point)?;
                self.line_points(line)?;
                non_negative(value)?;
            }
            C::PointOnCircle { point, circle } => {
                self.point_params(point)?;
                self.check_circular(circle)?;
            }
            C::Horizontal { line } | C::Vertical { line } => {
                self.line_points(line)?;
            }
            C::Parallel { a, b } | C::Perpendicular { a, b } | C::EqualLength { a, b } => {
                self.line_points(a)?;
                self.line_points(b)?;
            }
            C::Angle { a, b, value } => {
                self.line_points(a)?;
                self.line_points(b)?;
                check_finite(value)?;
            }
            C::TangentLineCircle { line, circle } => {
                self.line_points(line)?;
                self.check_circular(circle)?;
            }
            C::TangentCircles { a, b, .. } | C::EqualRadius { a, b } => {
                self.check_circular(a)?;
                self.check_circular(b)?;
            }
            C::Symmetric { a, b, axis } => {
                self.point_params(a)?;
                self.point_params(b)?;
                self.line_points(axis)?;
            }
            C::Radius { circle, value } | C::Diameter { circle, value } => {
                self.check_circular(circle)?;
                if !(value.is_finite() && value > 0.0) {
                    return Err(SketchError::InvalidValue(value));
                }
            }
            C::Fixed { point, at } => {
                self.point_params(point)?;
                check_finite(at.x)?;
                check_finite(at.y)?;
            }
            C::Inclination { line, value } => {
                self.line_points(line)?;
                check_finite(value)?;
            }
            C::ArcAngle { arc, value } => {
                self.arc_points(arc)?;
                if !(value.is_finite() && value > 0.0 && value < std::f64::consts::TAU) {
                    return Err(SketchError::InvalidValue(value));
                }
            }
            C::ArcLength { arc, value } => {
                self.arc_points(arc)?;
                if !(value.is_finite() && value > 0.0) {
                    return Err(SketchError::InvalidValue(value));
                }
            }
            C::EdgeDistance {
                circle, to, value, ..
            } => {
                self.check_circular(circle)?;
                match to {
                    EdgeTarget::Point(p) => {
                        self.point_params(p)?;
                    }
                    EdgeTarget::Line(l) => {
                        self.line_points(l)?;
                    }
                    EdgeTarget::Circle(o) => self.check_circular(o)?,
                }
                check_finite(value)?;
            }
        }
        Ok(())
    }

    // ----------------------------------------------------------------- equations

    /// Parameters of a point; only called after validation.
    fn pp(&self, p: PointId) -> (ParamId, ParamId) {
        self.point_params(p)
            .unwrap_or((ParamId(u32::MAX), ParamId(u32::MAX)))
    }

    fn line_pp(&self, l: LineId) -> ((ParamId, ParamId), (ParamId, ParamId)) {
        match self.line_points(l) {
            Ok((a, b)) => (self.pp(a), self.pp(b)),
            Err(_) => {
                let bad = (ParamId(u32::MAX), ParamId(u32::MAX));
                (bad, bad)
            }
        }
    }

    fn arc_pp(&self, a: ArcId) -> ((ParamId, ParamId), (ParamId, ParamId), (ParamId, ParamId)) {
        let bad = PointId(EntityId(u32::MAX));
        let (c, s, e) = self.arc_points(a).unwrap_or((bad, bad, bad));
        (self.pp(c), self.pp(s), self.pp(e))
    }

    /// Center slot and radius expression for a circular entity.
    fn circ(&self, sb: &mut SlotBuilder, c: CircularId) -> ((u8, u8), Rad) {
        match c {
            CircularId::Circle(c) => {
                let (center, r) = self
                    .circle_parts(c)
                    .unwrap_or((PointId(EntityId(u32::MAX)), ParamId(u32::MAX)));
                let cs = sb.point(self.pp(center));
                (cs, Rad::Param(sb.slot(r)))
            }
            CircularId::Arc(a) => {
                let bad = PointId(EntityId(u32::MAX));
                let (center, start, _) = self.arc_points(a).unwrap_or((bad, bad, bad));
                let cs = sb.point(self.pp(center));
                let ss = sb.point(self.pp(start));
                (
                    cs,
                    Rad::Arc {
                        center: cs,
                        start: ss,
                    },
                )
            }
        }
    }

    /// Lowers all live constraints (plus implicit arc conditions) into scalar equations.
    ///
    /// Implicit arc equations come first so that, among dependent equations, user
    /// constraints are the ones reported.
    pub(crate) fn equations(&self) -> Vec<Equation> {
        let mut out = Vec::new();
        for (id, e) in self.entities() {
            if let EntityKind::Arc { center, start, end } = e.kind {
                let mut sb = SlotBuilder::default();
                let c = sb.point(self.pp(center));
                let s = sb.point(self.pp(start));
                let p = sb.point(self.pp(end));
                out.push(Equation {
                    source: EqSource::Arc(ArcId(id)),
                    kind: EqKind::PtCircle {
                        p,
                        center: c,
                        r: Rad::Arc {
                            center: c,
                            start: s,
                        },
                    },
                    params: sb.params,
                });
            }
        }
        let joined: HashSet<(EntityId, EntityId)> = self
            .constraints()
            .filter(|(id, _)| !self.driven.contains(id))
            .filter_map(|(_, c)| match *c {
                Constraint::Coincident { a, b } => Some((a.0.min(b.0), a.0.max(b.0))),
                _ => None,
            })
            .collect();
        for (id, c) in self.constraints() {
            if !self.driven.contains(&id) {
                self.lower(id, c, &joined, &mut out);
            }
        }
        out.retain(|e| e.params.iter().all(|p| (p.0 as usize) < self.params.len()));
        out
    }

    /// Finds an endpoint of arc `arc` that is shared (same point or coincident) with one of
    /// the `others` points.
    fn shared_arc_end(
        &self,
        arc: CircularId,
        others: &[PointId],
        joined: &HashSet<(EntityId, EntityId)>,
    ) -> Option<PointId> {
        let CircularId::Arc(arc) = arc else {
            return None;
        };
        let (_, s, e) = self.arc_points(arc).ok()?;
        [s, e].into_iter().find(|p| {
            others
                .iter()
                .any(|q| p == q || joined.contains(&(p.0.min(q.0), p.0.max(q.0))))
        })
    }

    /// End points of an arc, or nothing for a circle.
    fn arc_ends(&self, c: CircularId) -> Vec<PointId> {
        match c {
            CircularId::Arc(a) => self
                .arc_points(a)
                .map(|(_, s, e)| vec![s, e])
                .unwrap_or_default(),
            CircularId::Circle(_) => Vec::new(),
        }
    }

    fn lower(
        &self,
        id: ConstraintId,
        c: &Constraint,
        joined: &HashSet<(EntityId, EntityId)>,
        out: &mut Vec<Equation>,
    ) {
        use Constraint as C;
        let source = EqSource::Constraint(id);
        let mut push = |sb: SlotBuilder, kind: EqKind| {
            out.push(Equation {
                source,
                params: sb.params,
                kind,
            });
        };
        let diff = |a: ParamId, b: ParamId, c: f64| {
            let mut sb = SlotBuilder::default();
            let (a, b) = (sb.slot(a), sb.slot(b));
            (sb, EqKind::Diff { a, b, c })
        };
        match *c {
            C::Coincident { a, b } => {
                let (pa, pb) = (self.pp(a), self.pp(b));
                let (sb, k) = diff(pa.0, pb.0, 0.0);
                push(sb, k);
                let (sb, k) = diff(pa.1, pb.1, 0.0);
                push(sb, k);
            }
            C::HorizontalDistance { a, b, value } => {
                let (sb, k) = diff(self.pp(b).0, self.pp(a).0, value);
                push(sb, k);
            }
            C::VerticalDistance { a, b, value } => {
                let (sb, k) = diff(self.pp(b).1, self.pp(a).1, value);
                push(sb, k);
            }
            C::Horizontal { line } => {
                let (a, b) = self.line_pp(line);
                let (sb, k) = diff(b.1, a.1, 0.0);
                push(sb, k);
            }
            C::Vertical { line } => {
                let (a, b) = self.line_pp(line);
                let (sb, k) = diff(b.0, a.0, 0.0);
                push(sb, k);
            }
            C::Fixed { point, at } => {
                let p = self.pp(point);
                for (param, v) in [(p.0, at.x), (p.1, at.y)] {
                    let mut sb = SlotBuilder::default();
                    let a = sb.slot(param);
                    push(sb, EqKind::Value { a, k: 1.0, c: v });
                }
            }
            C::Midpoint { point, line } => {
                let p = self.pp(point);
                let (a, b) = self.line_pp(line);
                for (pm, pa, pb) in [(p.0, a.0, b.0), (p.1, a.1, b.1)] {
                    let mut sb = SlotBuilder::default();
                    let (m, a, b) = (sb.slot(pm), sb.slot(pa), sb.slot(pb));
                    push(sb, EqKind::Mid { m, a, b });
                }
            }
            C::PointOnLine { point, line } | C::PointLineDistance { point, line, .. } => {
                let mut sb = SlotBuilder::default();
                let p = sb.point(self.pp(point));
                let (a, b) = self.line_pp(line);
                let (a, b) = (sb.point(a), sb.point(b));
                let (abs, c) = match *c {
                    C::PointLineDistance { value, .. } => (true, value),
                    _ => (false, 0.0),
                };
                push(sb, EqKind::PtLine { p, a, b, abs, c });
            }
            C::Distance { a, b, value } => {
                let mut sb = SlotBuilder::default();
                let p = sb.point(self.pp(a));
                let q = sb.point(self.pp(b));
                push(sb, EqKind::PtPt { p, q, c: value });
            }
            C::PointOnCircle { point, circle } => {
                let mut sb = SlotBuilder::default();
                let p = sb.point(self.pp(point));
                let (center, r) = self.circ(&mut sb, circle);
                push(sb, EqKind::PtCircle { p, center, r });
            }
            C::Radius { circle, value } | C::Diameter { circle, value } => {
                let mut sb = SlotBuilder::default();
                let (_, r) = self.circ(&mut sb, circle);
                let k = if matches!(c, C::Diameter { .. }) {
                    2.0
                } else {
                    1.0
                };
                push(sb, EqKind::RadValue { r, k, c: value });
            }
            C::EqualRadius { a, b } => {
                let mut sb = SlotBuilder::default();
                let (_, r1) = self.circ(&mut sb, a);
                let (_, r2) = self.circ(&mut sb, b);
                push(sb, EqKind::EqualRad { r1, r2 });
            }
            C::TangentLineCircle { line, circle } => {
                let mut sb = SlotBuilder::default();
                let ends = self
                    .line_points(line)
                    .map(|(a, b)| vec![a, b])
                    .unwrap_or_default();
                if let Some(p) = self.shared_arc_end(circle, &ends, joined) {
                    // Tangency at a shared end point: the radius to that point is
                    // perpendicular to the line (well conditioned, unlike the distance form
                    // which has a double root there).
                    let (a, b) = self.line_pp(line);
                    let (a2, b2) = (sb.point(a), sb.point(b));
                    let (center, _) = self.circ(&mut sb, circle);
                    let b1 = sb.point(self.pp(p));
                    let kind = EqKind::LineAngle {
                        a1: center,
                        b1,
                        a2,
                        b2,
                        cos: 0.0,
                        sin: 1.0,
                        oriented: false,
                    };
                    push(sb, kind);
                    return;
                }
                let (a, b) = self.line_pp(line);
                let (a, b) = (sb.point(a), sb.point(b));
                let (center, r) = self.circ(&mut sb, circle);
                push(sb, EqKind::LineTangent { a, b, center, r });
            }
            C::TangentCircles { a, b, internal } => {
                let mut sb = SlotBuilder::default();
                if let Some(p) = self.shared_arc_end(a, &self.arc_ends(b), joined) {
                    // Tangency at a shared end point: both centers are collinear with it.
                    let (c1, _) = self.circ(&mut sb, a);
                    let (c2, _) = self.circ(&mut sb, b);
                    let pj = sb.point(self.pp(p));
                    let kind = EqKind::LineAngle {
                        a1: pj,
                        b1: c1,
                        a2: pj,
                        b2: c2,
                        cos: 1.0,
                        sin: 0.0,
                        oriented: false,
                    };
                    push(sb, kind);
                    return;
                }
                let (c1, r1) = self.circ(&mut sb, a);
                let (c2, r2) = self.circ(&mut sb, b);
                push(
                    sb,
                    EqKind::CircleTangent {
                        c1,
                        r1,
                        c2,
                        r2,
                        internal,
                    },
                );
            }
            C::EqualLength { a, b } | C::Parallel { a, b } | C::Perpendicular { a, b } => {
                let mut sb = SlotBuilder::default();
                let (p1, q1) = self.line_pp(a);
                let (p2, q2) = self.line_pp(b);
                let (a1, b1, a2, b2) = (sb.point(p1), sb.point(q1), sb.point(p2), sb.point(q2));
                let kind = match *c {
                    C::EqualLength { .. } => EqKind::EqualLen { a1, b1, a2, b2 },
                    C::Parallel { .. } => EqKind::LineAngle {
                        a1,
                        b1,
                        a2,
                        b2,
                        cos: 1.0,
                        sin: 0.0,
                        oriented: false,
                    },
                    _ => EqKind::LineAngle {
                        a1,
                        b1,
                        a2,
                        b2,
                        cos: 0.0,
                        sin: 1.0,
                        oriented: false,
                    },
                };
                push(sb, kind);
            }
            C::Angle { a, b, value } => {
                let mut sb = SlotBuilder::default();
                let (p1, q1) = self.line_pp(a);
                let (p2, q2) = self.line_pp(b);
                let (a1, b1, a2, b2) = (sb.point(p1), sb.point(q1), sb.point(p2), sb.point(q2));
                let orientation = self.angle_orientation(id);
                let target = match orientation {
                    Some(true) => value + std::f64::consts::PI,
                    _ => value,
                };
                let (sin, cos) = target.sin_cos();
                push(
                    sb,
                    EqKind::LineAngle {
                        a1,
                        b1,
                        a2,
                        b2,
                        cos,
                        sin,
                        oriented: orientation.is_some(),
                    },
                );
            }
            C::Inclination { line, value } => {
                let mut sb = SlotBuilder::default();
                let (p, q) = self.line_pp(line);
                let (a, b) = (sb.point(p), sb.point(q));
                let (sin, cos) = value.sin_cos();
                let oriented = self.angle_orientation(id).is_some();
                push(
                    sb,
                    EqKind::Incline {
                        a,
                        b,
                        cos,
                        sin,
                        oriented,
                    },
                );
            }
            C::ArcAngle { arc, value } => {
                let mut sb = SlotBuilder::default();
                let (center, start, end) = self.arc_pp(arc);
                let (c, s, e) = (sb.point(center), sb.point(start), sb.point(end));
                let (sin, cos) = value.sin_cos();
                push(
                    sb,
                    EqKind::LineAngle {
                        a1: c,
                        b1: s,
                        a2: c,
                        b2: e,
                        cos,
                        sin,
                        oriented: false,
                    },
                );
            }
            C::ArcLength { arc, value } => {
                let mut sb = SlotBuilder::default();
                let (center, start, end) = self.arc_pp(arc);
                let (center, start, end) = (sb.point(center), sb.point(start), sb.point(end));
                push(
                    sb,
                    EqKind::ArcLen {
                        center,
                        start,
                        end,
                        c: value,
                    },
                );
            }
            C::EdgeDistance {
                circle,
                to,
                max,
                value,
            } => {
                let mut sb = SlotBuilder::default();
                let (c1, r1) = self.circ(&mut sb, circle);
                let k = if max { 1.0 } else { -1.0 };
                let kind = match to {
                    EdgeTarget::Point(p) => EqKind::EdgeGap {
                        c1,
                        r1,
                        q: sb.point(self.pp(p)),
                        r2: None,
                        k,
                        c: value,
                    },
                    EdgeTarget::Circle(o) => {
                        let (q, r2) = self.circ(&mut sb, o);
                        EqKind::EdgeGap {
                            c1,
                            r1,
                            q,
                            r2: Some(r2),
                            k,
                            c: value,
                        }
                    }
                    EdgeTarget::Line(l) => {
                        let (a, b) = self.line_pp(l);
                        let (a, b) = (sb.point(a), sb.point(b));
                        EqKind::LineGap {
                            a,
                            b,
                            center: c1,
                            r: r1,
                            k,
                            c: value,
                        }
                    }
                };
                push(sb, kind);
            }
            C::Symmetric { a, b, axis } => {
                let (pa, pb) = (self.pp(a), self.pp(b));
                let (la, lb) = self.line_pp(axis);
                for mid in [false, true] {
                    let mut sb = SlotBuilder::default();
                    let (p, q) = (sb.point(pa), sb.point(pb));
                    let (a, b) = (sb.point(la), sb.point(lb));
                    let kind = if mid {
                        EqKind::SymMid { p, q, a, b }
                    } else {
                        EqKind::SymPerp { p, q, a, b }
                    };
                    push(sb, kind);
                }
            }
        }
    }

    /// Unit direction of a line, if not degenerate (helper for callers).
    pub fn line_direction(&self, l: LineId) -> Result<Option<Vec2>, SketchError> {
        let (a, b) = self.line(l)?;
        Ok((b - a).normalized())
    }
}

fn non_negative(v: f64) -> Result<(), SketchError> {
    if v.is_finite() && v >= 0.0 {
        Ok(())
    } else {
        Err(SketchError::InvalidValue(v))
    }
}
