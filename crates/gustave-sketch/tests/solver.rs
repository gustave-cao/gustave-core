//! Integration tests for the sketch constraint solver.
#![allow(clippy::unwrap_used)]

use gustave_math::Point2;
use gustave_sketch::{
    CircularId, Constraint as C, ConstraintId, LineId, PointId, Sketch, SketchStatus,
};
use std::f64::consts::FRAC_PI_2;

fn p(x: f64, y: f64) -> Point2 {
    Point2::new(x, y)
}

fn close(a: Point2, b: Point2, eps: f64) -> bool {
    a.distance(b) <= eps
}

/// Builds a closed 4-line loop from four rough corners; returns (points, lines).
fn quad(s: &mut Sketch, c: [Point2; 4]) -> ([PointId; 4], [LineId; 4]) {
    let pts = c.map(|q| s.add_point(q));
    let lines = [0, 1, 2, 3].map(|i| s.add_line(pts[i], pts[(i + 1) % 4]).unwrap());
    (pts, lines)
}

fn assert_satisfied(s: &Sketch, eps: f64) {
    for (id, r) in s.constraint_residuals() {
        assert!(r <= eps, "constraint {id} residual {r}");
    }
}

/// Rectangle anchored at the origin with width/height: fully constrained.
fn rectangle(s: &mut Sketch, w: f64, h: f64) -> ([PointId; 4], [LineId; 4]) {
    let (pts, l) = quad(s, [p(0.3, -0.2), p(9.0, 0.5), p(10.4, 4.1), p(-0.5, 5.3)]);
    s.add_constraint(C::Fixed {
        point: pts[0],
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Horizontal { line: l[0] }).unwrap();
    s.add_constraint(C::Horizontal { line: l[2] }).unwrap();
    s.add_constraint(C::Vertical { line: l[1] }).unwrap();
    s.add_constraint(C::Vertical { line: l[3] }).unwrap();
    s.add_constraint(C::Distance {
        a: pts[0],
        b: pts[1],
        value: w,
    })
    .unwrap();
    s.add_constraint(C::Distance {
        a: pts[1],
        b: pts[2],
        value: h,
    })
    .unwrap();
    (pts, l)
}

#[test]
fn rectangle_fully_constrained() {
    let mut s = Sketch::new();
    let (pts, _) = rectangle(&mut s, 10.0, 5.0);
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    assert_eq!(r.dof, 0);
    assert_eq!(r.status, SketchStatus::FullyConstrained);
    assert!(close(s.point(pts[2]).unwrap(), p(10.0, 5.0), 1e-9));
    assert!(close(s.point(pts[3]).unwrap(), p(0.0, 5.0), 1e-9));
    assert!(pts.iter().all(|&q| r.is_point_fixed(q)));
    assert_satisfied(&s, 1e-9);
}

#[test]
fn dof_counts_of_free_entities() {
    let mut s = Sketch::new();
    s.add_point(p(1.0, 2.0));
    let r = s.solve();
    assert_eq!(r.status, SketchStatus::UnderConstrained { dof: 2 });

    let mut s = Sketch::new();
    let l = s.add_line_xy(p(0.0, 0.0), p(1.0, 1.0));
    let r = s.solve();
    assert_eq!(r.dof, 4);
    assert_eq!(r.freedom(l.0), Some(4));

    let mut s = Sketch::new();
    let c = s.add_point(p(0.0, 0.0));
    let circ = s.add_circle(c, 2.0).unwrap();
    let r = s.solve();
    assert_eq!(r.dof, 3);
    assert_eq!(r.freedom(circ.0), Some(3));

    // Arc: 6 coordinates minus the implicit equal-radius condition.
    let mut s = Sketch::new();
    let c = s.add_point(p(0.0, 0.0));
    let a = s.add_point(p(1.0, 0.0));
    let b = s.add_point(p(0.0, 1.0));
    s.add_arc(c, a, b).unwrap();
    assert_eq!(s.solve().dof, 5);
}

#[test]
fn partially_constrained_point_freedom() {
    let mut s = Sketch::new();
    let o = s.add_fixed_point(p(0.0, 0.0));
    let l = s.add_line_xy(p(0.0, 0.0), p(5.0, 0.1));
    let (a, b) = s.line_points(l).unwrap();
    s.add_constraint(C::Coincident { a, b: o }).unwrap();
    s.add_constraint(C::Horizontal { line: l }).unwrap();
    let r = s.solve();
    assert!(r.converged);
    assert_eq!(r.dof, 1);
    assert_eq!(r.freedom(a.0), Some(0));
    assert_eq!(r.freedom(b.0), Some(1));
    assert_eq!(r.freedom(o.0), Some(0));
    assert_eq!(r.freedom(l.0), Some(1));
    // Minimal movement: b only moves vertically.
    let bp = s.point(b).unwrap();
    assert!((bp.x - 5.0).abs() < 1e-12 && bp.y.abs() < 1e-12);
}

#[test]
fn triangle_with_distances() {
    let mut s = Sketch::new();
    let (a, b, c) = (
        s.add_point(p(0.0, 0.0)),
        s.add_point(p(2.0, 0.3)),
        s.add_point(p(1.0, 2.0)),
    );
    let ab = s.add_line(a, b).unwrap();
    s.add_line(b, c).unwrap();
    s.add_line(c, a).unwrap();
    s.add_constraint(C::Fixed {
        point: a,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Horizontal { line: ab }).unwrap();
    s.add_constraint(C::Distance { a, b, value: 3.0 }).unwrap();
    s.add_constraint(C::Distance {
        a: b,
        b: c,
        value: 4.0,
    })
    .unwrap();
    s.add_constraint(C::Distance {
        a: c,
        b: a,
        value: 5.0,
    })
    .unwrap();
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    assert_eq!(r.status, SketchStatus::FullyConstrained);
    // 3-4-5 right triangle: right angle at b.
    let (pa, pb, pc) = (
        s.point(a).unwrap(),
        s.point(b).unwrap(),
        s.point(c).unwrap(),
    );
    assert!(close(pb, p(3.0, 0.0), 1e-9));
    assert!(close(pc, p(3.0, 4.0), 1e-9), "{pc:?}");
    assert!((pa.distance(pc) - 5.0).abs() < 1e-9);
}

#[test]
fn tangent_arc_line() {
    // A horizontal line followed by a tangent arc (G1 joint), like a slot end.
    let mut s = Sketch::new();
    let l = s.add_line_xy(p(0.0, 0.0), p(10.0, 0.2));
    let (a, b) = s.line_points(l).unwrap();
    let c = s.add_point(p(10.5, 3.0));
    let st = s.add_point(p(10.2, -0.1));
    let en = s.add_point(p(12.0, 5.0));
    let arc = s.add_arc(c, st, en).unwrap();
    let arc_c: CircularId = arc.into();
    s.add_constraint(C::Fixed {
        point: a,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Horizontal { line: l }).unwrap();
    s.add_constraint(C::Distance { a, b, value: 10.0 }).unwrap();
    s.add_constraint(C::Coincident { a: b, b: st }).unwrap();
    s.add_constraint(C::TangentLineCircle {
        line: l,
        circle: arc_c,
    })
    .unwrap();
    s.add_constraint(C::Radius {
        circle: arc_c,
        value: 3.0,
    })
    .unwrap();
    s.add_constraint(C::VerticalDistance {
        a: st,
        b: en,
        value: 4.5,
    })
    .unwrap();
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    let g = s.arc(arc).unwrap();
    assert!((g.radius - 3.0).abs() < 1e-9);
    assert!(close(g.center, p(10.0, 3.0), 1e-9), "{:?}", g.center);
    let ex = 10.0 + (9.0f64 - 2.25).sqrt();
    assert!(close(g.end, p(ex, 4.5), 1e-9), "{:?}", g.end);
    assert!((g.sweep - 2.0 * std::f64::consts::FRAC_PI_3).abs() < 1e-9);
    assert_eq!(r.status, SketchStatus::FullyConstrained, "{r:?}");
}

#[test]
fn circle_circle_tangency() {
    let mut s = Sketch::new();
    let c1 = s.add_fixed_point(p(0.0, 0.0));
    let k1 = s.add_circle(c1, 2.0).unwrap();
    let c2 = s.add_point(p(5.0, 1.0));
    let k2 = s.add_circle(c2, 1.0).unwrap();
    s.add_constraint(C::Radius {
        circle: k1.into(),
        value: 2.0,
    })
    .unwrap();
    s.add_constraint(C::Diameter {
        circle: k2.into(),
        value: 2.0,
    })
    .unwrap();
    s.add_constraint(C::TangentCircles {
        a: k1.into(),
        b: k2.into(),
        internal: false,
    })
    .unwrap();
    let r = s.solve();
    assert!(r.converged);
    assert_eq!(r.dof, 1); // c2 can still roll around k1.
    assert!((s.point(c2).unwrap().distance(p(0.0, 0.0)) - 3.0).abs() < 1e-9);
    s.add_constraint(C::TangentCircles {
        a: k1.into(),
        b: k2.into(),
        internal: true,
    })
    .unwrap();
    let r = s.solve();
    assert!(!r.converged);
    assert!(matches!(r.status, SketchStatus::OverConstrained { .. }));
}

#[test]
fn conflicting_constraints_detected() {
    let mut s = Sketch::new();
    let (pts, _) = rectangle(&mut s, 10.0, 5.0);
    assert!(s.solve().converged);
    let before: Vec<Point2> = pts.iter().map(|&q| s.point(q).unwrap()).collect();
    // Diagonal-opposite side forced to another length: conflicts with width.
    let bad = s
        .add_constraint(C::Distance {
            a: pts[2],
            b: pts[3],
            value: 12.0,
        })
        .unwrap();
    let r = s.solve();
    assert!(!r.converged);
    match &r.status {
        SketchStatus::OverConstrained { conflicting, .. } => {
            assert!(conflicting.contains(&bad), "{r:?}");
            assert!(
                conflicting.contains(&ConstraintId(5)),
                "width should be involved: {r:?}"
            );
        }
        other => panic!("unexpected status {other:?}"),
    }
    // Rollback keeps the previous valid geometry.
    let after: Vec<Point2> = pts.iter().map(|&q| s.point(q).unwrap()).collect();
    assert_eq!(before, after);
}

#[test]
fn redundant_constraints_detected() {
    let mut s = Sketch::new();
    let (_, l) = rectangle(&mut s, 10.0, 5.0);
    let extra = s.add_constraint(C::Parallel { a: l[0], b: l[2] }).unwrap();
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    match &r.status {
        SketchStatus::OverConstrained {
            redundant,
            conflicting,
        } => {
            assert_eq!(redundant, &vec![extra]);
            assert!(conflicting.is_empty());
        }
        other => panic!("unexpected status {other:?}"),
    }
    let dep = r
        .dependencies
        .iter()
        .find(|d| d.constraint == extra)
        .unwrap();
    assert!(dep.consistent);
    assert!(!dep.depends_on.is_empty());
    // Removing it restores the fully constrained state.
    s.remove_constraint(extra).unwrap();
    assert_eq!(s.solve().status, SketchStatus::FullyConstrained);
}

#[test]
fn constraint_on_fixed_geometry_only() {
    let mut s = Sketch::new();
    let a = s.add_fixed_point(p(0.0, 0.0));
    let b = s.add_fixed_point(p(3.0, 0.0));
    let l = s.add_line(a, b).unwrap();
    let h = s.add_constraint(C::Horizontal { line: l }).unwrap();
    let d = s.add_constraint(C::Distance { a, b, value: 4.0 }).unwrap();
    let r = s.solve();
    match r.status {
        SketchStatus::OverConstrained {
            redundant,
            conflicting,
        } => {
            assert_eq!(redundant, vec![h]);
            assert_eq!(conflicting, vec![d]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn drag_point_on_circle() {
    let mut s = Sketch::new();
    let c = s.add_fixed_point(p(0.0, 0.0));
    let k = s.add_circle(c, 5.0).unwrap();
    s.add_constraint(C::Radius {
        circle: k.into(),
        value: 5.0,
    })
    .unwrap();
    let q = s.add_point(p(5.0, 0.0));
    s.add_constraint(C::PointOnCircle {
        point: q,
        circle: k.into(),
    })
    .unwrap();
    let r = s.solve_with_drag(q, p(0.0, 20.0)).unwrap();
    assert!(r.converged);
    // Closest point of the circle to the target.
    assert!(
        close(s.point(q).unwrap(), p(0.0, 5.0), 1e-6),
        "{:?}",
        s.point(q)
    );
    assert_satisfied(&s, 1e-9);
}

#[test]
fn drag_rectangle_corner_moves_free_size() {
    // Rectangle without dimensions: dragging the opposite corner resizes it.
    let mut s = Sketch::new();
    let (pts, l) = quad(&mut s, [p(0.0, 0.0), p(4.0, 0.0), p(4.0, 3.0), p(0.0, 3.0)]);
    s.add_constraint(C::Fixed {
        point: pts[0],
        at: p(0.0, 0.0),
    })
    .unwrap();
    for i in [0, 2] {
        s.add_constraint(C::Horizontal { line: l[i] }).unwrap();
    }
    for i in [1, 3] {
        s.add_constraint(C::Vertical { line: l[i] }).unwrap();
    }
    assert_eq!(s.solve().dof, 2);
    let r = s.solve_with_drag(pts[2], p(7.0, 5.0)).unwrap();
    assert!(r.converged);
    assert!(close(s.point(pts[2]).unwrap(), p(7.0, 5.0), 1e-9));
    assert!(close(s.point(pts[1]).unwrap(), p(7.0, 0.0), 1e-9));
    assert!(close(s.point(pts[3]).unwrap(), p(0.0, 5.0), 1e-9));
    // A fully fixed point does not move.
    let r = s.solve_with_drag(pts[0], p(3.0, 3.0)).unwrap();
    assert!(r.converged);
    assert!(close(s.point(pts[0]).unwrap(), p(0.0, 0.0), 1e-9));
}

#[test]
fn all_constraint_kinds_solve() {
    let mut s = Sketch::new();
    let o = s.add_fixed_point(p(0.0, 0.0));
    let l1 = s.add_line_xy(p(0.1, 0.1), p(8.0, 1.0));
    let l2 = s.add_line_xy(p(8.2, 0.5), p(8.5, 6.0));
    let l3 = s.add_line_xy(p(1.0, 3.0), p(6.0, 3.5));
    let (a1, b1) = s.line_points(l1).unwrap();
    let (a2, b2) = s.line_points(l2).unwrap();
    let (a3, b3) = s.line_points(l3).unwrap();
    let m = s.add_point(p(4.0, 1.0));
    let q = s.add_point(p(3.0, -2.0));
    let q2 = s.add_point(p(3.5, 2.5));
    let cc = s.add_point(p(4.0, 5.0));
    let circ = s.add_circle(cc, 1.0).unwrap();
    let on = s.add_point(p(5.0, 5.0));
    for c in [
        C::Coincident { a: a1, b: o },
        C::Coincident { a: b1, b: a2 },
        C::Horizontal { line: l1 },
        C::Perpendicular { a: l1, b: l2 },
        C::EqualLength { a: l1, b: l2 },
        C::Distance {
            a: a1,
            b: b1,
            value: 8.0,
        },
        C::Midpoint { point: m, line: l1 },
        C::Symmetric {
            a: q,
            b: q2,
            axis: l1,
        },
        C::HorizontalDistance {
            a: o,
            b: q,
            value: 3.0,
        },
        C::VerticalDistance {
            a: o,
            b: q,
            value: -2.0,
        },
        C::Angle {
            a: l1,
            b: l3,
            value: 0.3,
        },
        C::PointOnLine {
            point: a3,
            line: l2,
        },
        C::PointLineDistance {
            point: b3,
            line: l1,
            value: 6.0,
        },
        C::TangentLineCircle {
            line: l3,
            circle: circ.into(),
        },
        C::Radius {
            circle: circ.into(),
            value: 1.5,
        },
        C::PointOnCircle {
            point: on,
            circle: circ.into(),
        },
        C::VerticalDistance {
            a: cc,
            b: on,
            value: 0.0,
        },
    ] {
        s.add_constraint(c).unwrap();
    }
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    assert_satisfied(&s, 1e-9);
    assert!(close(s.point(q2).unwrap(), p(3.0, 2.0), 1e-9));
    assert!(close(s.point(m).unwrap(), p(4.0, 0.0), 1e-9));
    assert!(close(s.point(b2).unwrap(), p(8.0, 8.0), 1e-9));
    let _ = FRAC_PI_2;
}

#[test]
fn components_are_independent() {
    let mut s = Sketch::new();
    let (_, la) = quad(&mut s, [p(0.0, 0.0), p(1.0, 0.0), p(1.0, 1.0), p(0.0, 1.0)]);
    let (_, lb) = quad(&mut s, [p(5.0, 0.0), p(6.0, 0.0), p(6.0, 1.0), p(5.0, 1.0)]);
    s.add_constraint(C::Horizontal { line: la[0] }).unwrap();
    s.add_constraint(C::Horizontal { line: lb[0] }).unwrap();
    let r = s.solve();
    assert_eq!(r.components, 2);
    assert_eq!(r.dof, 16 - 2);
}

#[test]
fn editing_errors_do_not_panic() {
    let mut s = Sketch::new();
    let a = s.add_point(p(0.0, 0.0));
    let l = s.add_line_xy(p(0.0, 0.0), p(1.0, 0.0));
    let (b, _) = s.line_points(l).unwrap();
    // Wrong kinds and bad values are rejected.
    assert!(s.add_line(PointId(l.0), a).is_err());
    assert!(s.add_constraint(C::Distance { a, b, value: -1.0 }).is_err());
    assert!(
        s.add_constraint(C::Distance {
            a,
            b,
            value: f64::NAN
        })
        .is_err()
    );
    assert!(
        s.add_constraint(C::Horizontal { line: LineId(a.0) })
            .is_err()
    );
    // A point used by a line cannot be removed; removing the line first works.
    let d = s.add_constraint(C::Distance { a, b, value: 1.0 }).unwrap();
    assert!(s.remove_entity(b.0).is_err());
    s.remove_entity(l.0).unwrap();
    let removed = s.remove_entity(b.0).unwrap();
    assert_eq!(removed, vec![d]);
    assert!(s.constraint(d).is_none());
    assert!(s.set_dimension(d, 2.0).is_err());
    assert_eq!(s.solve().dof, 4); // a + the remaining end point.
}

#[test]
fn set_dimension_and_resolve() {
    let mut s = Sketch::new();
    let (pts, _) = rectangle(&mut s, 10.0, 5.0);
    s.solve();
    s.set_dimension(ConstraintId(5), 20.0).unwrap();
    assert!(s.solve().converged);
    assert!(close(s.point(pts[2]).unwrap(), p(20.0, 5.0), 1e-9));
}

#[test]
fn serde_roundtrip() {
    let mut s = Sketch::new();
    let (pts, l) = rectangle(&mut s, 10.0, 5.0);
    s.set_construction(l[0].0, true).unwrap();
    let c = s.add_circle(pts[2], 1.0).unwrap();
    s.add_constraint(C::Radius {
        circle: c.into(),
        value: 2.0,
    })
    .unwrap();
    let json = serde_json::to_string(&s).unwrap();
    let mut back: Sketch = serde_json::from_str(&json).unwrap();
    assert_eq!(back, s);
    assert!(back.entity(l[0].0).unwrap().construction);
    assert!(back.solve().converged);
    let r = s.solve();
    let rj = serde_json::to_string(&r).unwrap();
    assert!(rj.contains("FullyConstrained"));
}

#[test]
fn tangent_arcs_at_shared_end_point() {
    // Two arcs joined smoothly (S-curve).
    let mut s = Sketch::new();
    let c1 = s.add_point(p(0.0, 0.0));
    let s1 = s.add_point(p(-5.0, 0.0));
    let e1 = s.add_point(p(5.1, 0.2));
    let a1 = s.add_arc(c1, e1, s1).unwrap();
    let c2 = s.add_point(p(9.0, 0.5));
    let e2 = s.add_point(p(13.0, 0.0));
    let a2 = s.add_arc(c2, e1, e2).unwrap();
    s.add_constraint(C::Fixed {
        point: c1,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Fixed {
        point: s1,
        at: p(-5.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::TangentCircles {
        a: a1.into(),
        b: a2.into(),
        internal: false,
    })
    .unwrap();
    s.add_constraint(C::Radius {
        circle: a2.into(),
        value: 4.0,
    })
    .unwrap();
    s.add_constraint(C::VerticalDistance {
        a: c1,
        b: e1,
        value: 0.0,
    })
    .unwrap();
    s.add_constraint(C::VerticalDistance {
        a: c1,
        b: e2,
        value: 0.0,
    })
    .unwrap();
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    assert!(close(s.point(e1).unwrap(), p(5.0, 0.0), 1e-9));
    assert!(
        close(s.point(c2).unwrap(), p(9.0, 0.0), 1e-9),
        "{:?}",
        s.point(c2)
    );
    assert!(close(s.point(e2).unwrap(), p(13.0, 0.0), 1e-9));
    assert_eq!(r.status, SketchStatus::FullyConstrained, "{r:?}");
}

#[test]
fn analyze_does_not_move_geometry() {
    let mut s = Sketch::new();
    let (pts, _) = rectangle(&mut s, 10.0, 5.0);
    let before = s.clone();
    let r = s.analyze();
    assert_eq!(s, before);
    assert_eq!(r.dof, 0);
    assert!(!r.converged); // initial corners do not satisfy the constraints yet
    assert!(s.point(pts[2]).unwrap().x != 10.0);
}

#[test]
fn drag_moves_other_geometry_minimally() {
    // Two independent lines; dragging one end of the first leaves the second untouched,
    // and a length constraint makes the other end follow as little as possible.
    let mut s = Sketch::new();
    let l1 = s.add_line_xy(p(0.0, 0.0), p(10.0, 0.0));
    let l2 = s.add_line_xy(p(0.0, 5.0), p(10.0, 5.0));
    let (a, b) = s.line_points(l1).unwrap();
    s.add_constraint(C::Distance { a, b, value: 10.0 }).unwrap();
    let r = s.solve_with_drag(b, p(10.0, 3.0)).unwrap();
    assert!(r.converged);
    assert!(close(s.point(b).unwrap(), p(10.0, 3.0), 1e-9));
    assert!((s.point(a).unwrap().distance(s.point(b).unwrap()) - 10.0).abs() < 1e-9);
    let (c, d) = s.line(l2).unwrap();
    assert_eq!((c, d), (p(0.0, 5.0), p(10.0, 5.0)));
    // `a` moved only a little (not teleported).
    assert!(s.point(a).unwrap().distance(p(0.0, 0.0)) < 1.0);
}

#[test]
fn malformed_deserialized_sketch_does_not_panic() {
    let mut s = Sketch::new();
    let l = s.add_line_xy(p(0.0, 0.0), p(1.0, 0.0));
    s.add_constraint(C::Horizontal { line: l }).unwrap();
    let mut json: serde_json::Value = serde_json::to_value(&s).unwrap();
    // Point the line at a non-existent entity and truncate the `fixed` vector.
    json["entities"][2]["kind"]["Line"]["end"] = serde_json::json!(42);
    json["fixed"] = serde_json::json!([]);
    let mut bad: Sketch = serde_json::from_value(json).unwrap();
    let r = bad.solve();
    assert!(r.converged);
    let _ = bad.analyze();
    let _ = bad.constraint_residuals();
}

#[test]
fn inclination_and_arc_angle_drive_the_geometry() {
    let mut s = Sketch::new();
    let line = s.add_line_xy(p(0.0, 0.0), p(10.0, 1.0));
    let (a, b) = s.line_points(line).unwrap();
    s.add_constraint(C::Fixed {
        point: a,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Distance { a, b, value: 10.0 }).unwrap();
    s.add_constraint(C::Inclination {
        line,
        value: 30f64.to_radians(),
    })
    .unwrap();
    let r = s.solve();
    assert_eq!(r.status, SketchStatus::FullyConstrained, "{r:?}");
    let q = s.point(b).unwrap();
    assert!(
        close(q, p(10.0 * 30f64.to_radians().cos(), 5.0), 1e-7),
        "{q:?}"
    );

    // Arc sweep: 90° → 120°, start fixed.
    let mut s = Sketch::new();
    let (c, st, en) = (
        s.add_point(p(0.0, 0.0)),
        s.add_point(p(10.0, 0.0)),
        s.add_point(p(0.0, 10.0)),
    );
    let arc = s.add_arc(c, st, en).unwrap();
    s.add_constraint(C::Fixed {
        point: c,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Fixed {
        point: st,
        at: p(10.0, 0.0),
    })
    .unwrap();
    let id = s
        .add_constraint(C::ArcAngle {
            arc,
            value: FRAC_PI_2,
        })
        .unwrap();
    assert_eq!(s.solve().status, SketchStatus::FullyConstrained);
    s.set_dimension(id, 120f64.to_radians()).unwrap();
    assert!(s.solve().converged);
    let g = s.arc(arc).unwrap();
    assert!((g.sweep - 120f64.to_radians()).abs() < 1e-8, "{g:?}");
    assert!(
        s.add_constraint(C::ArcAngle { arc, value: 0.0 }).is_err(),
        "zero sweep refused"
    );
}

/// Revue doc 19, vague de contrôle, R-1121 : longueur développée d'un arc.
#[test]
fn arc_length_drives_the_sweep_and_the_radius() {
    let mut s = Sketch::new();
    let (c, st, en) = (
        s.add_point(p(0.0, 0.0)),
        s.add_point(p(10.0, 0.0)),
        s.add_point(p(0.0, 10.0)),
    );
    let arc = s.add_arc(c, st, en).unwrap();
    for (point, at) in [(c, p(0.0, 0.0)), (st, p(10.0, 0.0))] {
        s.add_constraint(C::Fixed { point, at }).unwrap();
    }
    let quarter = 10.0 * FRAC_PI_2;
    let id = s
        .add_constraint(C::ArcLength {
            arc,
            value: quarter,
        })
        .unwrap();
    assert_eq!(s.solve().status, SketchStatus::FullyConstrained);
    assert!((s.measure(s.constraint(id).unwrap()).unwrap() - quarter).abs() < 1e-9);
    // 25 mm sur un rayon de 10 : balayage de 2,5 rad.
    s.set_dimension(id, 25.0).unwrap();
    assert!(s.solve().converged);
    let g = s.arc(arc).unwrap();
    assert!((g.radius * g.sweep - 25.0).abs() < 1e-8, "{g:?}");
    assert!((g.sweep - 2.5).abs() < 1e-8, "{g:?}");
    // Plus d'un demi-tour.
    s.set_dimension(id, 50.0).unwrap();
    assert!(s.solve().converged);
    let g = s.arc(arc).unwrap();
    assert!((g.sweep - 5.0).abs() < 1e-8, "{g:?}");
    assert!(
        s.add_constraint(C::ArcLength { arc, value: 0.0 }).is_err(),
        "zero length refused"
    );
    // Rayon libre, balayage fixé : la longueur fixe le rayon.
    let mut s = Sketch::new();
    let (c, st, en) = (
        s.add_point(p(0.0, 0.0)),
        s.add_point(p(10.0, 0.0)),
        s.add_point(p(0.0, 10.0)),
    );
    let arc = s.add_arc(c, st, en).unwrap();
    s.add_constraint(C::Fixed {
        point: c,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::ArcAngle {
        arc,
        value: FRAC_PI_2,
    })
    .unwrap();
    s.add_constraint(C::ArcLength { arc, value: 30.0 }).unwrap();
    assert!(s.solve().converged);
    let g = s.arc(arc).unwrap();
    assert!(
        (g.radius - 60.0 / std::f64::consts::PI).abs() < 1e-7,
        "{g:?}"
    );
}

#[test]
fn driven_dimensions_follow_the_geometry_and_never_over_constrain() {
    let mut s = Sketch::new();
    let (_, l) = rectangle(&mut s, 40.0, 20.0);
    assert_eq!(s.solve().status, SketchStatus::FullyConstrained);
    // A reference length on the top side: no extra equation, value measured.
    let (ta, tb) = s.line_points(l[2]).unwrap();
    let r = s
        .add_constraint(C::Distance {
            a: ta,
            b: tb,
            value: 1.0,
        })
        .unwrap();
    s.set_driven(r, true).unwrap();
    assert!(s.is_driven(r));
    let report = s.solve();
    assert_eq!(report.status, SketchStatus::FullyConstrained, "{report:?}");
    assert!((s.constraint(r).unwrap().value().unwrap() - 40.0).abs() < 1e-9);
    assert!((s.measure(s.constraint(r).unwrap()).unwrap() - 40.0).abs() < 1e-9);
    // Serialization keeps the driven list; a sketch without one serializes as before.
    let json = serde_json::to_value(&s).unwrap();
    assert!(json.get("driven").is_some());
    let back: Sketch = serde_json::from_value(json).unwrap();
    assert!(back.is_driven(r));
    let plain = serde_json::to_value(Sketch::new()).unwrap();
    assert!(plain.get("driven").is_none());
    // Driving again: now redundant (over-constrained); removing it clears the flag.
    s.set_driven(r, false).unwrap();
    assert!(matches!(
        s.solve().status,
        SketchStatus::OverConstrained { .. }
    ));
    s.remove_constraint(r).unwrap();
    assert!(s.driven().is_empty());
    assert!(
        s.set_driven(ConstraintId(0), true).is_err(),
        "not a dimension"
    );
}

/// Two lines sharing a point: `L1` fixed along +X, `L2` of length 30 at an angle to it
/// (the measured angle). Returns `L2`, the angle constraint and its initial value.
fn angle_pair(s: &mut Sketch, end: Point2) -> (LineId, ConstraintId, f64) {
    let o = s.add_point(p(0.0, 0.0));
    let a = s.add_point(p(50.0, 0.0));
    let b = s.add_point(end);
    let l1 = s.add_line(o, a).unwrap();
    let l2 = s.add_line(a, b).unwrap();
    s.add_constraint(C::Fixed {
        point: o,
        at: p(0.0, 0.0),
    })
    .unwrap();
    s.add_constraint(C::Horizontal { line: l1 }).unwrap();
    s.add_constraint(C::Distance {
        a: o,
        b: a,
        value: 50.0,
    })
    .unwrap();
    s.add_constraint(C::Distance { a, b, value: 30.0 }).unwrap();
    let measured = s
        .measure(&C::Angle {
            a: l1,
            b: l2,
            value: 0.0,
        })
        .unwrap();
    let c = s
        .add_constraint(C::Angle {
            a: l1,
            b: l2,
            value: measured,
        })
        .unwrap();
    (l2, c, measured)
}

fn direction_deg(s: &Sketch, l: LineId) -> f64 {
    let (a, b) = s.line(l).unwrap();
    (b.y - a.y).atan2(b.x - a.x).to_degrees()
}

// R-011 : même valeur ⇒ même forme, quelle que soit la suite des saisies.
#[test]
fn angle_dimension_does_not_depend_on_the_history_of_values() {
    // L2 drawn "forward" (60°) and "backward" (the measured angle is the same modulo π).
    for end in [p(65.0, 26.0), p(35.0, -26.0)] {
        let mut s = Sketch::new();
        let (l2, c, first) = angle_pair(&mut s, end);
        assert!(s.solve().converged);
        let initial = direction_deg(&s, l2);
        for v in [120.0, 170.0, 100.0, 175.0, 20.0, 179.0, 1.0, 90.0] {
            s.set_dimension(c, f64::to_radians(v)).unwrap();
            assert!(s.solve().converged, "{v}");
        }
        s.set_dimension(c, first).unwrap();
        assert!(s.solve().converged);
        let now = direction_deg(&s, l2);
        assert!((now - initial).abs() < 1e-6, "{initial} → {now}");
    }
}

// R-015 : une ligne ne peut pas être à la fois horizontale et verticale.
#[test]
fn constraints_shrinking_a_line_to_a_point_are_refused() {
    let mut s = Sketch::new();
    let a = s.add_point(p(0.0, 0.0));
    let b = s.add_point(p(10.0, 1.0));
    let l = s.add_line(a, b).unwrap();
    s.add_constraint(C::Horizontal { line: l }).unwrap();
    let e = s.add_constraint(C::Vertical { line: l }).unwrap_err();
    assert!(e.to_string().contains("point"), "{e}");
    let e = s.add_constraint(C::Coincident { a, b }).unwrap_err();
    assert!(e.to_string().contains("point"), "{e}");
    let e = s
        .add_constraint(C::Perpendicular { a: l, b: l })
        .unwrap_err();
    assert!(e.to_string().contains("point"), "{e}");
    // Another line may be vertical.
    let c = s.add_point(p(10.0, 10.0));
    let l2 = s.add_line(b, c).unwrap();
    s.add_constraint(C::Vertical { line: l2 }).unwrap();
}

// Revue doc 19, R-110 : distances bord à bord (point, ligne, cercle) pilotables.
#[test]
fn edge_distances_drive_circles() {
    use gustave_sketch::EdgeTarget;
    let mut s = Sketch::new();
    let c1 = s.add_fixed_point(p(0.0, 0.0));
    let k1 = s.add_circle(c1, 5.0).unwrap();
    let c2 = s.add_point(p(30.0, 1.0));
    let k2 = s.add_circle(c2, 3.0).unwrap();
    for (k, r) in [(k1, 5.0), (k2, 3.0)] {
        s.add_constraint(C::Radius {
            circle: k.into(),
            value: r,
        })
        .unwrap();
    }
    let a = s.add_fixed_point(p(-50.0, -20.0));
    let b = s.add_fixed_point(p(50.0, -20.0));
    let l = s.add_line(a, b).unwrap();
    // Nearest edges of the two circles 12 mm apart, centres on a horizontal.
    let gap = s
        .add_constraint(C::EdgeDistance {
            circle: k1.into(),
            to: EdgeTarget::Circle(k2.into()),
            max: false,
            value: 12.0,
        })
        .unwrap();
    s.add_constraint(C::VerticalDistance {
        a: c1,
        b: c2,
        value: 0.0,
    })
    .unwrap();
    assert!(s.solve().converged);
    let x2 = s.point(c2).unwrap();
    assert!(close(x2, p(20.0, 0.0), 1e-6), "{x2:?}");
    assert!((s.measure(s.constraint(gap).unwrap()).unwrap() - 12.0).abs() < 1e-6);
    // Farthest edges: 28 = 20 + 5 + 3.
    let far = C::EdgeDistance {
        circle: k1.into(),
        to: EdgeTarget::Circle(k2.into()),
        max: true,
        value: 0.0,
    };
    assert!((s.measure(&far).unwrap() - 28.0).abs() < 1e-6);
    // Edge of the first circle to the fixed line y = -20: 15 mm (nearest), 25 (farthest).
    let to_line = |max| C::EdgeDistance {
        circle: k1.into(),
        to: EdgeTarget::Line(l),
        max,
        value: 0.0,
    };
    assert!((s.measure(&to_line(false)).unwrap() - 15.0).abs() < 1e-6);
    assert!((s.measure(&to_line(true)).unwrap() - 25.0).abs() < 1e-6);
    let (e1, e2) = s.edge_points(&to_line(false)).unwrap();
    assert!((e1.y + 5.0).abs() < 1e-9 && (e2.y + 20.0).abs() < 1e-9);
    // Point to edge: a point on the vertical through the centre, 4 mm from the edge.
    let probe = s.add_point(p(0.5, 15.0));
    let up = s.add_line(c1, probe).unwrap();
    s.add_constraint(C::Vertical { line: up }).unwrap();
    s.add_constraint(C::EdgeDistance {
        circle: k1.into(),
        to: EdgeTarget::Point(probe),
        max: false,
        value: 4.0,
    })
    .unwrap();
    assert!(s.solve().converged);
    assert!(close(s.point(probe).unwrap(), p(0.0, 9.0), 1e-6));
}
