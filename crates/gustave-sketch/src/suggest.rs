//! Suggestions of missing constraints for under-constrained sketches.
//!
//! Conception (français) : les suggestions sont des contraintes candidates, construites
//! à partir de la géométrie actuelle (les cotes prennent la valeur mesurée : les
//! appliquer ne déplace rien ; horizontale, verticale et coïncidence rattrapent un écart
//! inférieur à la tolérance) et retenues de façon gloutonne, dans un ordre fixe, seulement si elles retirent
//! au moins un degré de liberté sans rendre l'esquisse redondante ni conflictuelle. Ordre
//! des candidates : points presque confondus (coïncidence), lignes presque horizontales
//! ou verticales, ancrage d'un point si rien n'est fixé, longueurs des lignes, diamètres
//! des cercles et rayons des arcs, puis positions horizontale / verticale des points
//! restés libres par rapport au point d'ancrage. Le résultat est déterministe (ordre des
//! identifiants) et les suggestions retenues sont compatibles entre elles : les appliquer
//! toutes dans l'ordre est valide.

use crate::constraint::Constraint;
use crate::entity::EntityKind;
use crate::ids::{ArcId, CircleId, CircularId, EntityId, LineId, PointId};
use crate::sketch::Sketch;
use crate::solver::{SketchStatus, SolveReport, SolverOptions};
use gustave_math::Point2;
use serde::{Deserialize, Serialize};

/// Why a constraint is suggested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionReason {
    /// Two points are at the same place but not constrained together.
    NearlyCoincident,
    /// A line is almost horizontal.
    NearlyHorizontal,
    /// A line is almost vertical.
    NearlyVertical,
    /// Nothing anchors the sketch in its plane: lock one point where it is.
    Anchor,
    /// Dimension the length of a line.
    Length,
    /// Dimension the size (diameter or radius) of a circle or an arc.
    Size,
    /// Dimension the horizontal position of a point from the anchor.
    HorizontalPosition,
    /// Dimension the vertical position of a point from the anchor.
    VerticalPosition,
}

/// A constraint that would remove degrees of freedom. Dimensions take the measured value
/// (applying them moves nothing); horizontal, vertical and coincident suggestions close a
/// deviation smaller than the tolerances of [`SuggestOptions`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    /// The constraint to add.
    pub constraint: Constraint,
    /// Why it is suggested.
    pub reason: SuggestionReason,
    /// Degrees of freedom it removes (given the suggestions listed before it).
    pub removes: usize,
}

/// Options of [`Sketch::suggest_constraints`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SuggestOptions {
    /// Maximum number of suggestions returned.
    pub max: usize,
    /// Maximum number of candidates evaluated (each costs one rank analysis).
    pub max_evaluations: usize,
    /// Distance under which two points are considered at the same place, in mm.
    pub coincidence_tolerance: f64,
    /// Angle under which a line is considered horizontal or vertical, in radians.
    pub angle_tolerance: f64,
}

impl Default for SuggestOptions {
    fn default() -> Self {
        Self {
            max: 8,
            max_evaluations: 256,
            coincidence_tolerance: 1e-3,
            angle_tolerance: 1f64.to_radians(),
        }
    }
}

/// Points beyond which the quadratic search for coincident pairs is skipped.
const MAX_COINCIDENCE_POINTS: usize = 400;

impl Sketch {
    /// Suggests constraints that would remove the remaining degrees of freedom, with
    /// default options. Empty when the sketch is fully constrained or over-constrained.
    pub fn suggest_constraints(&self) -> Vec<Suggestion> {
        self.suggest_constraints_with(&SuggestOptions::default())
    }

    /// [`Sketch::suggest_constraints`] with explicit options.
    pub fn suggest_constraints_with(&self, opts: &SuggestOptions) -> Vec<Suggestion> {
        let base = self.analyze_dof();
        if !matches!(base.status, SketchStatus::UnderConstrained { .. })
            || !base.unsatisfied.is_empty()
            || opts.max == 0
        {
            return Vec::new();
        }
        let mut g = Greedy {
            work: self.clone(),
            dof: base.dof,
            evaluations: 0,
            opts: *opts,
            out: Vec::new(),
        };
        let points = self.live_points();
        let lines = self.live_lines();

        // 1. Points presque confondus.
        if points.len() <= MAX_COINCIDENCE_POINTS {
            for (i, &(a, pa)) in points.iter().enumerate() {
                for &(b, pb) in &points[i + 1..] {
                    if pa.distance(pb) <= opts.coincidence_tolerance && !self.same_entity(a, b) {
                        g.try_add(
                            Constraint::Coincident { a, b },
                            SuggestionReason::NearlyCoincident,
                        );
                    }
                }
            }
        }
        // 2. Lignes presque horizontales ou verticales.
        for &(l, p, q) in &lines {
            let (dx, dy) = ((q.x - p.x).abs(), (q.y - p.y).abs());
            if dx.hypot(dy) <= f64::EPSILON {
                continue;
            }
            let angle = dy.atan2(dx);
            if angle <= opts.angle_tolerance {
                g.try_add(
                    Constraint::Horizontal { line: l },
                    SuggestionReason::NearlyHorizontal,
                );
            } else if std::f64::consts::FRAC_PI_2 - angle <= opts.angle_tolerance {
                g.try_add(
                    Constraint::Vertical { line: l },
                    SuggestionReason::NearlyVertical,
                );
            }
        }
        // 3. Ancrage : le point le plus proche de l'origine, s'il n'y a rien de fixé.
        // (pas de `if … && let` : MSRV 1.85)
        let mut anchor = self.anchor_point();
        let nearest = if anchor.is_none() {
            points.iter().min_by(|a, b| {
                let (da, db) = (a.1.distance(Point2::ORIGIN), b.1.distance(Point2::ORIGIN));
                da.total_cmp(&db).then(a.0.cmp(&b.0))
            })
        } else {
            None
        };
        if let Some(&(p, at)) = nearest {
            let at = if at.distance(Point2::ORIGIN) <= opts.coincidence_tolerance {
                Point2::ORIGIN
            } else {
                at
            };
            if g.try_add(Constraint::Fixed { point: p, at }, SuggestionReason::Anchor) {
                anchor = Some(p);
            }
        }
        // 4. Longueurs (géométrie de profil d'abord, construction ensuite).
        let mut by_role = lines.clone();
        by_role.sort_by_key(|&(l, _, _)| (self.is_construction(l.0), l));
        for &(l, p, q) in &by_role {
            if let Ok((a, b)) = self.line_points(l) {
                g.try_add(
                    Constraint::Distance {
                        a,
                        b,
                        value: p.distance(q),
                    },
                    SuggestionReason::Length,
                );
            }
        }
        // 5. Diamètres des cercles, rayons des arcs.
        for (id, e) in self.entities() {
            let c = match e.kind {
                EntityKind::Circle { .. } => {
                    self.radius(CircularId::Circle(CircleId(id)))
                        .map(|r| Constraint::Diameter {
                            circle: CircularId::Circle(CircleId(id)),
                            value: 2.0 * r,
                        })
                }
                EntityKind::Arc { .. } => {
                    self.radius(CircularId::Arc(ArcId(id)))
                        .map(|r| Constraint::Radius {
                            circle: CircularId::Arc(ArcId(id)),
                            value: r,
                        })
                }
                _ => continue,
            };
            if let Ok(c) = c {
                g.try_add(c, SuggestionReason::Size);
            }
        }
        // 6. Positions des points restés libres, depuis l'ancrage.
        if let Some((a, pa)) = anchor.and_then(|a| self.point(a).ok().map(|pa| (a, pa))) {
            for &(p, at) in &points {
                if p == a {
                    continue;
                }
                g.try_add(
                    Constraint::HorizontalDistance {
                        a,
                        b: p,
                        value: at.x - pa.x,
                    },
                    SuggestionReason::HorizontalPosition,
                );
                g.try_add(
                    Constraint::VerticalDistance {
                        a,
                        b: p,
                        value: at.y - pa.y,
                    },
                    SuggestionReason::VerticalPosition,
                );
            }
        }
        g.out
    }

    /// Live point entities with their position, by identifier.
    fn live_points(&self) -> Vec<(PointId, Point2)> {
        self.entities()
            .filter(|(_, e)| matches!(e.kind, EntityKind::Point { .. }))
            .filter_map(|(id, _)| Some((PointId(id), self.point(PointId(id)).ok()?)))
            .collect()
    }

    /// Live lines with their end positions, by identifier.
    fn live_lines(&self) -> Vec<(LineId, Point2, Point2)> {
        self.entities()
            .filter(|(_, e)| matches!(e.kind, EntityKind::Line { .. }))
            .filter_map(|(id, _)| {
                let (p, q) = self.line(LineId(id)).ok()?;
                Some((LineId(id), p, q))
            })
            .collect()
    }

    fn is_construction(&self, id: EntityId) -> bool {
        self.entity(id).is_some_and(|e| e.construction)
    }

    /// `true` when `a` and `b` are the two ends of the same line or arc (a zero-length
    /// entity is not fixed by making its ends coincide).
    fn same_entity(&self, a: PointId, b: PointId) -> bool {
        self.entities().any(|(_, e)| {
            let pts = e.referenced_points();
            !matches!(e.kind, EntityKind::Point { .. }) && pts.contains(&a) && pts.contains(&b)
        })
    }

    /// First point locked by a `Fixed` constraint or by fixed parameters.
    fn anchor_point(&self) -> Option<PointId> {
        let fixed = self.constraints().find_map(|(_, c)| match c {
            Constraint::Fixed { point, .. } => Some(*point),
            _ => None,
        });
        fixed.or_else(|| {
            self.live_points().into_iter().map(|(p, _)| p).find(|&p| {
                self.point_params(p).is_ok_and(|(x, y)| {
                    self.is_param_fixed(x).unwrap_or(false)
                        && self.is_param_fixed(y).unwrap_or(false)
                })
            })
        })
    }
}

/// Greedy selection of candidates on a working copy.
struct Greedy {
    work: Sketch,
    dof: usize,
    evaluations: usize,
    opts: SuggestOptions,
    out: Vec<Suggestion>,
}

impl Greedy {
    /// Keeps `c` if it removes freedom without redundancy; returns `true` if kept.
    fn try_add(&mut self, c: Constraint, reason: SuggestionReason) -> bool {
        if self.dof == 0
            || self.out.len() >= self.opts.max
            || self.evaluations >= self.opts.max_evaluations
        {
            return false;
        }
        self.evaluations += 1;
        let mut next = self.work.clone();
        if next.add_constraint(c.clone()).is_err() {
            return false;
        }
        // Résolution sur la copie de travail : une horizontale « presque » vraie déplace
        // légèrement un point, ce que la seule analyse au point courant verrait comme une
        // contrainte non satisfaite.
        let r: SolveReport = next.solve_with(&SolverOptions {
            compute_freedom: false,
            ..SolverOptions::default()
        });
        let clean = r.dependencies.is_empty() && r.unsatisfied.is_empty();
        if !clean || r.dof >= self.dof {
            return false;
        }
        self.out.push(Suggestion {
            constraint: c,
            reason,
            removes: self.dof - r.dof,
        });
        self.dof = r.dof;
        self.work = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_all(s: &mut Sketch, list: &[Suggestion]) {
        for x in list {
            s.add_constraint(x.constraint.clone()).expect("valid");
        }
    }

    #[test]
    fn free_rectangle_gets_fully_constrained() {
        // Rectangle tracé « à la main » : coins coïncidents, côtés presque droits.
        let mut s = Sketch::new();
        let pts = [
            Point2::new(0.2, 0.1),
            Point2::new(40.0, 0.3),
            Point2::new(40.1, 20.0),
            Point2::new(0.1, 20.2),
        ];
        let lines: Vec<LineId> = (0..4)
            .map(|i| s.add_line_xy(pts[i], pts[(i + 1) % 4]))
            .collect();
        for i in 0..4 {
            let (_, end) = s.line_points(lines[i]).expect("line");
            let (start, _) = s.line_points(lines[(i + 1) % 4]).expect("line");
            s.add_constraint(Constraint::Coincident { a: end, b: start })
                .expect("coincident");
        }
        let before = s.analyze().dof;
        assert_eq!(before, 8);
        let list = s.suggest_constraints_with(&SuggestOptions {
            max: 32,
            ..SuggestOptions::default()
        });
        let reasons: Vec<_> = list.iter().map(|x| x.reason).collect();
        assert!(
            reasons.contains(&SuggestionReason::NearlyHorizontal),
            "{reasons:?}"
        );
        assert!(
            reasons.contains(&SuggestionReason::NearlyVertical),
            "{reasons:?}"
        );
        assert!(reasons.contains(&SuggestionReason::Anchor), "{reasons:?}");
        assert_eq!(list.iter().map(|x| x.removes).sum::<usize>(), before);
        // Presque rien ne bouge, et l'esquisse devient entièrement contrainte.
        let snapshot = s.params().to_vec();
        apply_all(&mut s, &list);
        let r = s.solve();
        assert_eq!(r.status, SketchStatus::FullyConstrained, "{list:?}");
        for (a, b) in snapshot.iter().zip(s.params()) {
            assert!((a - b).abs() < 0.5, "{a} → {b}");
        }
        // Déterminisme.
        let again = {
            let mut s2 = Sketch::new();
            for i in 0..4 {
                s2.add_line_xy(pts[i], pts[(i + 1) % 4]);
            }
            s2.suggest_constraints()
        };
        assert_eq!(again, {
            let mut s2 = Sketch::new();
            for i in 0..4 {
                s2.add_line_xy(pts[i], pts[(i + 1) % 4]);
            }
            s2.suggest_constraints()
        });
    }

    #[test]
    fn coincident_ends_and_circles() {
        let mut s = Sketch::new();
        let a = s.add_line_xy(Point2::new(0.0, 0.0), Point2::new(10.0, 5.0));
        let b = s.add_line_xy(Point2::new(10.0, 5.0), Point2::new(20.0, 0.0));
        let c = s.add_point(Point2::new(30.0, 30.0));
        s.add_circle(c, 4.0).expect("circle");
        let list = s.suggest_constraints_with(&SuggestOptions {
            max: 64,
            ..SuggestOptions::default()
        });
        let (_, ae) = s.line_points(a).expect("a");
        let (bs, _) = s.line_points(b).expect("b");
        assert_eq!(
            list[0].constraint,
            Constraint::Coincident { a: ae, b: bs },
            "{list:?}"
        );
        assert!(list.iter().any(|x| matches!(
            x.constraint,
            Constraint::Diameter { value, .. } if (value - 8.0).abs() < 1e-12
        )));
        apply_all(&mut s, &list);
        assert_eq!(s.solve().status, SketchStatus::FullyConstrained);
    }

    #[test]
    fn nothing_for_complete_or_over_constrained() {
        let mut s = Sketch::new();
        let l = s.add_line_xy(Point2::new(0.0, 0.0), Point2::new(10.0, 0.0));
        let (p, q) = s.line_points(l).expect("line");
        s.add_constraint(Constraint::Fixed {
            point: p,
            at: Point2::ORIGIN,
        })
        .expect("fixed");
        s.add_constraint(Constraint::Horizontal { line: l })
            .expect("h");
        s.add_constraint(Constraint::Distance {
            a: p,
            b: q,
            value: 10.0,
        })
        .expect("d");
        assert!(s.suggest_constraints().is_empty());
        s.add_constraint(Constraint::HorizontalDistance {
            a: p,
            b: q,
            value: 10.0,
        })
        .expect("redundant");
        assert!(s.suggest_constraints().is_empty());
    }

    #[test]
    fn max_limits_the_list() {
        let mut s = Sketch::new();
        for i in 0..10 {
            let x = f64::from(i) * 10.0;
            s.add_line_xy(Point2::new(x, 0.0), Point2::new(x + 3.0, 7.0));
        }
        let list = s.suggest_constraints_with(&SuggestOptions {
            max: 3,
            ..SuggestOptions::default()
        });
        assert_eq!(list.len(), 3);
    }
}
