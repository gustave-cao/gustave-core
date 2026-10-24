//! Re-wiring entities in place (trim, extend): a line or an arc gets other end points, a
//! circle becomes an arc, keeping its id and the constraints that reference it.

use crate::constraint::Constraint;
use crate::entity::EntityKind;
use crate::error::SketchError;
use crate::ids::{ArcId, CircleId, CircularId, EntityId, LineId, PointId};
use crate::sketch::Sketch;

impl Sketch {
    fn kind_mut(&mut self, id: EntityId) -> Result<&mut EntityKind, SketchError> {
        self.entities
            .get_mut(id.0 as usize)
            .and_then(Option::as_mut)
            .map(|e| &mut e.kind)
            .ok_or(SketchError::UnknownEntity(id))
    }

    /// Gives a line other end points (existing points). The constraints on the line
    /// (horizontal, parallel…) are kept.
    pub fn set_line_points(
        &mut self,
        line: LineId,
        start: PointId,
        end: PointId,
    ) -> Result<(), SketchError> {
        self.line_points(line)?;
        self.point_params(start)?;
        self.point_params(end)?;
        *self.kind_mut(line.0)? = EntityKind::Line { start, end };
        Ok(())
    }

    /// Gives an arc other start and end points (existing points, same centre).
    pub fn set_arc_points(
        &mut self,
        arc: ArcId,
        start: PointId,
        end: PointId,
    ) -> Result<(), SketchError> {
        let (center, _, _) = self.arc_points(arc)?;
        self.point_params(start)?;
        self.point_params(end)?;
        *self.kind_mut(arc.0)? = EntityKind::Arc { center, start, end };
        Ok(())
    }

    /// Turns a circle into a counter-clockwise arc from `start` to `end` (existing
    /// points) around the same centre. The entity keeps its id; the constraints that
    /// reference the circle (radius, tangency, point on circle…) now reference the arc,
    /// with their ids unchanged.
    pub fn circle_to_arc(
        &mut self,
        circle: CircleId,
        start: PointId,
        end: PointId,
    ) -> Result<ArcId, SketchError> {
        let (center, _) = self.circle_parts(circle)?;
        self.point_params(start)?;
        self.point_params(end)?;
        *self.kind_mut(circle.0)? = EntityKind::Arc { center, start, end };
        let map = |c: CircularId| match c {
            CircularId::Circle(id) if id == circle => CircularId::Arc(ArcId(circle.0)),
            other => other,
        };
        for slot in self.constraints.iter_mut() {
            let Some(c) = slot.as_mut() else { continue };
            match c {
                Constraint::PointOnCircle { circle: x, .. }
                | Constraint::TangentLineCircle { circle: x, .. }
                | Constraint::Radius { circle: x, .. }
                | Constraint::Diameter { circle: x, .. } => *x = map(*x),
                Constraint::TangentCircles { a, b, .. } | Constraint::EqualRadius { a, b } => {
                    *a = map(*a);
                    *b = map(*b);
                }
                _ => {}
            }
        }
        Ok(ArcId(circle.0))
    }

    /// `true` if any live entity is built on the point `p` (other than `except`).
    pub fn point_used(&self, p: PointId, except: Option<EntityId>) -> bool {
        self.entities()
            .any(|(id, e)| Some(id) != except && e.references(p.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_math::Point2;

    #[test]
    fn circle_becomes_arc_and_keeps_its_constraints() {
        let mut s = Sketch::new();
        let c = s.add_point(Point2::new(0.0, 0.0));
        let circle = s.add_circle(c, 5.0).expect("circle");
        let dim = s
            .add_constraint(Constraint::Radius {
                circle: CircularId::Circle(circle),
                value: 5.0,
            })
            .expect("radius");
        let a = s.add_point(Point2::new(5.0, 0.0));
        let b = s.add_point(Point2::new(0.0, 5.0));
        let arc = s.circle_to_arc(circle, a, b).expect("arc");
        assert_eq!(arc.0, circle.0);
        assert_eq!(
            s.constraint(dim),
            Some(&Constraint::Radius {
                circle: CircularId::Arc(arc),
                value: 5.0
            })
        );
        s.set_dimension(dim, 8.0).expect("dim");
        let r = s.solve();
        assert!(r.converged);
        assert!((s.arc(arc).expect("arc").radius - 8.0).abs() < 1e-9);
        // Lines: other end points.
        let l = s.add_line_xy(Point2::new(0.0, 0.0), Point2::new(10.0, 0.0));
        let (p, q) = s.line_points(l).expect("pts");
        let m = s.add_point(Point2::new(4.0, 0.0));
        s.set_line_points(l, p, m).expect("rewire");
        assert_eq!(s.line(l).expect("line").1, Point2::new(4.0, 0.0));
        assert!(!s.point_used(q, None));
        assert!(s.point_used(m, None));
        assert!(!s.point_used(m, Some(l.0)));
    }
}
