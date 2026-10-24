//! External (reference) geometry: sketch origin and axes, edges projected from the part.
//!
//! Conception (français) : une référence externe est une entité **ordinaire** de
//! l'esquisse (point, ligne, cercle, arc), de construction, dont tous les paramètres sont
//! **fixes** et qui porte une clé (`Entity::external`) nommant sa source. Les outils
//! (accrochage, contraintes, cotes) la traitent comme n'importe quelle entité, sans code
//! particulier ; le solveur ne la déplace jamais. L'application qui possède l'esquisse
//! (Poncelet pour les arêtes d'un corps) la crée et met sa position à jour à partir de la
//! source à chaque recalcul ([`Sketch::set_external_geometry`]).

use crate::entity::{EXTERNAL_ORIGIN, EXTERNAL_X_AXIS, EXTERNAL_Y_AXIS, EntityKind};
use crate::error::SketchError;
use crate::ids::{EntityId, PointId};
use crate::sketch::Sketch;
use gustave_math::Point2;

/// Geometry of an external entity, in sketch coordinates (mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExternalGeometry {
    /// A point.
    Point(Point2),
    /// A segment (or, for the axes, two points giving the direction of an unbounded
    /// line).
    Line(Point2, Point2),
    /// A full circle: centre and radius.
    Circle(Point2, f64),
    /// A counter-clockwise arc.
    Arc {
        /// Centre.
        center: Point2,
        /// Start point.
        start: Point2,
        /// End point.
        end: Point2,
    },
}

impl ExternalGeometry {
    fn kind_matches(&self, k: &EntityKind) -> bool {
        matches!(
            (self, k),
            (ExternalGeometry::Point(_), EntityKind::Point { .. })
                | (ExternalGeometry::Line(..), EntityKind::Line { .. })
                | (ExternalGeometry::Circle(..), EntityKind::Circle { .. })
                | (ExternalGeometry::Arc { .. }, EntityKind::Arc { .. })
        )
    }
}

/// Length of the segment stored for an unbounded axis (only its direction matters).
const AXIS_LENGTH: f64 = 10.0;

impl Sketch {
    /// Marks an entity as external with `key` (construction, fixed parameters).
    fn mark_external(&mut self, id: EntityId, key: String) {
        let params = self.entity_params(id).unwrap_or_default();
        for p in params {
            if let Some(f) = self.fixed.get_mut(p.0 as usize) {
                *f = true;
            }
        }
        if let Some(Some(e)) = self.entities.get_mut(id.0 as usize) {
            e.construction = true;
            e.external = Some(key);
        }
    }

    fn external_point(&mut self, at: Point2, key: String) -> PointId {
        let p = self.add_point(at);
        self.mark_external(p.0, key);
        p
    }

    /// Adds an external entity (construction, fixed) whose source is `key`; its points
    /// get the keys `<key>|start`, `<key>|end`, `<key>|center`. Returns the entity.
    pub fn add_external(
        &mut self,
        key: &str,
        geometry: ExternalGeometry,
    ) -> Result<EntityId, SketchError> {
        let sub = |s: &str| format!("{key}|{s}");
        let id = match geometry {
            ExternalGeometry::Point(p) => self.add_point(p).0,
            ExternalGeometry::Line(a, b) => {
                let a = self.external_point(a, sub("start"));
                let b = self.external_point(b, sub("end"));
                self.add_line(a, b)?.0
            }
            ExternalGeometry::Circle(c, r) => {
                let c = self.external_point(c, sub("center"));
                self.add_circle(c, r)?.0
            }
            ExternalGeometry::Arc { center, start, end } => {
                let c = self.external_point(center, sub("center"));
                let a = self.external_point(start, sub("start"));
                let b = self.external_point(end, sub("end"));
                self.add_arc(c, a, b)?.0
            }
        };
        self.mark_external(id, key.to_string());
        Ok(id)
    }

    /// Entity whose external key is exactly `key` (a curve or an isolated point, not the
    /// points of a curve).
    pub fn external(&self, key: &str) -> Option<EntityId> {
        self.entities()
            .find(|(_, e)| e.external.as_deref() == Some(key))
            .map(|(id, _)| id)
    }

    /// Every external entity that names a source (curves and isolated points; the
    /// points of external curves are left out), with its key.
    pub fn externals(&self) -> Vec<(EntityId, String)> {
        let sub_points: std::collections::BTreeSet<EntityId> = self
            .entities()
            .filter(|(_, e)| e.is_external())
            .flat_map(|(_, e)| e.referenced_points().into_iter().map(|p| p.0))
            .collect();
        self.entities()
            .filter(|(id, _)| !sub_points.contains(id))
            .filter_map(|(id, e)| Some((id, e.external.clone()?)))
            .collect()
    }

    /// `true` if the entity exists and is external reference geometry.
    pub fn is_external(&self, id: EntityId) -> bool {
        self.entity(id).is_some_and(|e| e.is_external())
    }

    /// Moves an external entity to `geometry` (same kind). Returns `Ok(false)` when the
    /// kind differs (the source changed nature: the entity is left as it was).
    pub fn set_external_geometry(
        &mut self,
        id: EntityId,
        geometry: &ExternalGeometry,
    ) -> Result<bool, SketchError> {
        let kind = self
            .entity(id)
            .ok_or(SketchError::UnknownEntity(id))?
            .kind
            .clone();
        if !geometry.kind_matches(&kind) {
            return Ok(false);
        }
        match (kind, *geometry) {
            (EntityKind::Point { .. }, ExternalGeometry::Point(p)) => {
                self.set_point(PointId(id), p)?;
            }
            (EntityKind::Line { start, end }, ExternalGeometry::Line(a, b)) => {
                self.set_point(start, a)?;
                self.set_point(end, b)?;
            }
            (EntityKind::Circle { center, radius }, ExternalGeometry::Circle(c, r)) => {
                self.set_point(center, c)?;
                self.set_param(radius, r)?;
            }
            (
                EntityKind::Arc { center, start, end },
                ExternalGeometry::Arc {
                    center: c,
                    start: a,
                    end: b,
                },
            ) => {
                self.set_point(center, c)?;
                self.set_point(start, a)?;
                self.set_point(end, b)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Adds the sketch origin ([`EXTERNAL_ORIGIN`]) and the X and Y axes
    /// ([`EXTERNAL_X_AXIS`], [`EXTERNAL_Y_AXIS`]) as external entities if they are
    /// missing. Returns `true` when something was added.
    pub fn ensure_origin_and_axes(&mut self) -> bool {
        let mut changed = false;
        let o = Point2::new(0.0, 0.0);
        let refs = [
            (EXTERNAL_ORIGIN, ExternalGeometry::Point(o)),
            (
                EXTERNAL_X_AXIS,
                ExternalGeometry::Line(o, Point2::new(AXIS_LENGTH, 0.0)),
            ),
            (
                EXTERNAL_Y_AXIS,
                ExternalGeometry::Line(o, Point2::new(0.0, AXIS_LENGTH)),
            ),
        ];
        for (key, g) in refs {
            if self.external(key).is_none() && self.add_external(key, g).is_ok() {
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Constraint, LineId, SketchStatus};

    #[test]
    fn external_geometry_is_fixed_and_constrainable() {
        let mut s = Sketch::new();
        assert!(s.ensure_origin_and_axes());
        assert!(!s.ensure_origin_and_axes(), "idempotent");
        let origin = PointId(s.external(EXTERNAL_ORIGIN).expect("origin"));
        let edge = s
            .add_external(
                "edge:A",
                ExternalGeometry::Line(Point2::new(0.0, 10.0), Point2::new(50.0, 10.0)),
            )
            .expect("edge");
        assert!(s.is_external(edge));
        assert_eq!(s.externals().len(), 4);
        // Nothing free yet: the references do not count as degrees of freedom.
        assert_eq!(s.solve().status, SketchStatus::FullyConstrained);
        // A free point tied to the origin and at 5 mm from the edge line.
        let p = s.add_point(Point2::new(1.0, 3.0));
        s.add_constraint(Constraint::HorizontalDistance {
            a: origin,
            b: p,
            value: 2.0,
        })
        .expect("h");
        s.add_constraint(Constraint::PointLineDistance {
            point: p,
            line: LineId(edge),
            value: 5.0,
        })
        .expect("d");
        let r = s.solve();
        assert_eq!(r.status, SketchStatus::FullyConstrained, "{r:?}");
        assert!((s.point(p).expect("p").y - 5.0).abs() < 1e-9);
        assert!((s.point(p).expect("p").x - 2.0).abs() < 1e-9);
        // The reference did not move; moving its source moves it.
        assert_eq!(s.point(origin).expect("o"), Point2::new(0.0, 0.0));
        let moved = ExternalGeometry::Line(Point2::new(0.0, 12.0), Point2::new(50.0, 12.0));
        assert!(s.set_external_geometry(edge, &moved).expect("set"));
        assert!(
            !s.set_external_geometry(edge, &ExternalGeometry::Point(Point2::new(0.0, 0.0)))
                .expect("kind")
        );
        let r = s.solve();
        assert!(r.converged, "{r:?}");
        assert!((s.point(p).expect("p").y - 7.0).abs() < 1e-9);
        let json = serde_json::to_string(&s).expect("json");
        let back: Sketch = serde_json::from_str(&json).expect("back");
        assert_eq!(back, s);
        assert!(back.entity(origin.0).expect("e").is_external());
        assert!(back.entity(edge).expect("e").construction);
    }

    #[test]
    fn plain_sketches_serialize_without_the_external_key() {
        let mut s = Sketch::new();
        s.add_point(Point2::new(1.0, 2.0));
        let json = serde_json::to_string(&s).expect("json");
        assert!(!json.contains("external"), "{json}");
    }
}
