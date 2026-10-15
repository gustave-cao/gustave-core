//! Property-based and performance tests for the solver.
#![allow(clippy::unwrap_used)]

use gustave_math::Point2;
use gustave_sketch::{CircularId, Constraint as C, LineId, PointId, Sketch, SketchStatus};
use proptest::prelude::*;
use std::time::Instant;

/// Description of a constraint to build from the ground-truth configuration.
#[derive(Debug, Clone)]
enum Pick {
    Distance(usize, usize),
    HDist(usize, usize),
    VDist(usize, usize),
    Angle(usize, usize),
    PointLine(usize, usize),
    OnCircle,
}

fn pick() -> impl Strategy<Value = Pick> {
    prop_oneof![
        (0..8usize, 0..8usize).prop_map(|(a, b)| Pick::Distance(a, b)),
        (0..8usize, 0..8usize).prop_map(|(a, b)| Pick::HDist(a, b)),
        (0..8usize, 0..8usize).prop_map(|(a, b)| Pick::VDist(a, b)),
        (0..8usize, 0..8usize).prop_map(|(a, b)| Pick::Angle(a, b)),
        (0..8usize, 0..8usize).prop_map(|(a, b)| Pick::PointLine(a, b)),
        Just(Pick::OnCircle),
    ]
}

fn well_separated(pts: &[(f64, f64)]) -> bool {
    for i in 0..pts.len() {
        for j in i + 1..pts.len() {
            if (pts[i].0 - pts[j].0).hypot(pts[i].1 - pts[j].1) < 5.0 {
                return false;
            }
        }
    }
    true
}

/// Builds a sketch whose constraints are measured on the ground truth `truth`, starts the
/// points from `truth + noise`, solves it and checks that every constraint is satisfied.
fn check_random_sketch(
    truth: &[(f64, f64)],
    noise: &[(f64, f64)],
    picks: &[Pick],
    radius: f64,
) -> Result<(), TestCaseError> {
    let n = truth.len();
    let tp: Vec<Point2> = truth.iter().map(|&(x, y)| Point2::new(x, y)).collect();
    let mut s = Sketch::new();
    let pts: Vec<PointId> = (0..n)
        .map(|i| s.add_point(Point2::new(tp[i].x + noise[i].0, tp[i].y + noise[i].1)))
        .collect();
    let lines: Vec<LineId> = (0..n)
        .map(|i| s.add_line(pts[i], pts[(i + 1) % n]).unwrap())
        .collect();
    let tline = |i: usize| (tp[i], tp[(i + 1) % n]);
    let center = s.add_point(Point2::new(tp[0].x + 0.1, tp[0].y - 0.1));
    let circ: CircularId = s.add_circle(center, radius + 0.15).unwrap().into();
    // Ground truth: circle centred on point 0 with the given radius.
    s.add_constraint(C::Coincident {
        a: center,
        b: pts[0],
    })
    .unwrap();
    s.add_constraint(C::Radius {
        circle: circ,
        value: radius,
    })
    .unwrap();
    s.add_constraint(C::Fixed {
        point: pts[0],
        at: tp[0],
    })
    .unwrap();
    let mut on_circle_used = false;
    for pk in picks.iter().cloned() {
        let c = match pk {
            Pick::Distance(a, b) if a % n != b % n => {
                let (a, b) = (a % n, b % n);
                C::Distance {
                    a: pts[a],
                    b: pts[b],
                    value: tp[a].distance(tp[b]),
                }
            }
            Pick::HDist(a, b) => {
                let (a, b) = (a % n, b % n);
                C::HorizontalDistance {
                    a: pts[a],
                    b: pts[b],
                    value: tp[b].x - tp[a].x,
                }
            }
            Pick::VDist(a, b) => {
                let (a, b) = (a % n, b % n);
                C::VerticalDistance {
                    a: pts[a],
                    b: pts[b],
                    value: tp[b].y - tp[a].y,
                }
            }
            Pick::Angle(a, b) if a % n != b % n => {
                let (a, b) = (a % n, b % n);
                let (p1, q1) = tline(a);
                let (p2, q2) = tline(b);
                let value = (q1 - p1).angle_to(q2 - p2);
                C::Angle {
                    a: lines[a],
                    b: lines[b],
                    value,
                }
            }
            Pick::PointLine(p, l) if p % n != l % n && p % n != (l + 1) % n => {
                let (p, l) = (p % n, l % n);
                let (a, b) = tline(l);
                let d = (b - a).cross(tp[p] - a).abs() / a.distance(b);
                C::PointLineDistance {
                    point: pts[p],
                    line: lines[l],
                    value: d,
                }
            }
            Pick::OnCircle if !on_circle_used => {
                // Put a fresh point on the circle in the ground truth.
                on_circle_used = true;
                let t = radius.sin();
                let q = Point2::new(tp[0].x + radius * t.cos(), tp[0].y + radius * t.sin());
                let qp = s.add_point(Point2::new(q.x + 0.1, q.y - 0.1));
                s.add_constraint(C::Distance {
                    a: pts[0],
                    b: qp,
                    value: radius,
                })
                .unwrap();
                C::PointOnCircle {
                    point: qp,
                    circle: circ,
                }
            }
            _ => continue,
        };
        s.add_constraint(c).unwrap();
    }
    let report = s.solve();
    prop_assert!(report.converged, "not converged: {:?}", report);
    for (id, r) in s.constraint_residuals() {
        prop_assert!(r <= 1e-9, "constraint {} residual {}", id, r);
    }
    // Over-constrained reports must only list consistent (redundant) constraints.
    if let SketchStatus::OverConstrained { conflicting, .. } = &report.status {
        prop_assert!(conflicting.is_empty(), "{:?}", report);
    }
    Ok(())
}

proptest! {
    // 256 cases by default; override with the `PROPTEST_CASES` environment variable.
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(256)
    ))]

    /// Constraints measured on a random ground truth are solvable; starting from a perturbed
    /// configuration, the solver must satisfy all of them within 1e-9.
    #[test]
    fn solved_sketches_satisfy_constraints(
        truth in prop::collection::vec((-50.0f64..50.0, -50.0f64..50.0), 4..8),
        noise in prop::collection::vec((-0.2f64..0.2, -0.2f64..0.2), 8),
        picks in prop::collection::vec(pick(), 1..14),
        radius in 3.0f64..30.0,
    ) {
        prop_assume!(well_separated(&truth));
        check_random_sketch(&truth, &noise, &picks, radius)?;
    }

    /// The solver never panics on arbitrary (possibly inconsistent) dimension values.
    #[test]
    fn arbitrary_dimensions_never_panic(
        d in prop::collection::vec(0.0f64..100.0, 3),
        a in -10.0f64..10.0,
    ) {
        let mut s = Sketch::new();
        let pa = s.add_point(Point2::new(0.0, 0.0));
        let pb = s.add_point(Point2::new(10.0, 0.0));
        let pc = s.add_point(Point2::new(5.0, 5.0));
        let ab = s.add_line(pa, pb).unwrap();
        let bc = s.add_line(pb, pc).unwrap();
        s.add_constraint(C::Distance { a: pa, b: pb, value: d[0] }).unwrap();
        s.add_constraint(C::Distance { a: pb, b: pc, value: d[1] }).unwrap();
        s.add_constraint(C::Distance { a: pc, b: pa, value: d[2] }).unwrap();
        s.add_constraint(C::Angle { a: ab, b: bc, value: a }).unwrap();
        let r = s.solve();
        prop_assert!(r.max_residual.is_finite() || !r.converged);
    }
}

/// Builds a chain of `n` dimensioned rectangles, each with a circle and a point at a
/// circle/line intersection. About 11 entities and 13 constraints per rectangle; a single
/// connected component.
fn chain_sketch(n: usize) -> Sketch {
    let mut s = Sketch::new();
    let mut prev_top: Option<(PointId, LineId)> = None;
    for i in 0..n {
        let x0 = i as f64 * 30.0;
        let w = 20.0;
        let h = 10.0 + (i % 3) as f64;
        let jitter = |k: usize| 0.4 * ((i * 7 + k * 3) % 5) as f64 / 5.0;
        let c = [
            Point2::new(x0 + jitter(0), jitter(1)),
            Point2::new(x0 + w + jitter(2), jitter(3)),
            Point2::new(x0 + w - jitter(4), h + jitter(5)),
            Point2::new(x0 - jitter(6), h + jitter(7)),
        ];
        let p = c.map(|q| s.add_point(q));
        let l = [0, 1, 2, 3].map(|k| s.add_line(p[k], p[(k + 1) % 4]).unwrap());
        s.add_constraint(C::Horizontal { line: l[0] }).unwrap();
        s.add_constraint(C::Horizontal { line: l[2] }).unwrap();
        s.add_constraint(C::Vertical { line: l[1] }).unwrap();
        s.add_constraint(C::Vertical { line: l[3] }).unwrap();
        s.add_constraint(C::Distance {
            a: p[1],
            b: p[2],
            value: h,
        })
        .unwrap();
        match prev_top {
            None => {
                s.add_constraint(C::Fixed {
                    point: p[0],
                    at: Point2::new(0.0, 0.0),
                })
                .unwrap();
                s.add_constraint(C::Distance {
                    a: p[0],
                    b: p[1],
                    value: w,
                })
                .unwrap();
            }
            Some((prev_corner, prev_line)) => {
                s.add_constraint(C::HorizontalDistance {
                    a: prev_corner,
                    b: p[0],
                    value: 10.0,
                })
                .unwrap();
                s.add_constraint(C::VerticalDistance {
                    a: prev_corner,
                    b: p[0],
                    value: 0.0,
                })
                .unwrap();
                s.add_constraint(C::EqualLength {
                    a: prev_line,
                    b: l[0],
                })
                .unwrap();
            }
        }
        // Circle centred in the rectangle, crossing the top edge.
        let center = s.add_point(Point2::new(x0 + w / 2.0 + 0.3, h / 2.0 - 0.2));
        let circ: CircularId = s.add_circle(center, h / 2.0 + 1.5).unwrap().into();
        s.add_constraint(C::HorizontalDistance {
            a: p[0],
            b: center,
            value: w / 2.0,
        })
        .unwrap();
        s.add_constraint(C::VerticalDistance {
            a: p[0],
            b: center,
            value: h / 2.0,
        })
        .unwrap();
        s.add_constraint(C::Radius {
            circle: circ,
            value: h / 2.0 + 2.0,
        })
        .unwrap();
        let q = s.add_point(Point2::new(x0 + w / 2.0 + 4.0, h + 0.5));
        s.add_constraint(C::PointOnCircle {
            point: q,
            circle: circ,
        })
        .unwrap();
        s.add_constraint(C::PointOnLine {
            point: q,
            line: l[2],
        })
        .unwrap();
        prev_top = Some((p[1], l[0]));
    }
    s
}

#[test]
fn large_chain_sketch_solves_fully_constrained() {
    let mut s = chain_sketch(18);
    assert!(s.entities().count() >= 195);
    let r = s.solve();
    assert!(r.converged, "{r:?}");
    assert_eq!(r.status, SketchStatus::FullyConstrained, "dof {}", r.dof);
    assert_eq!(r.components, 1);
    for (id, res) in s.constraint_residuals() {
        assert!(res <= 1e-9, "{id}: {res}");
    }
}

/// Timing benchmark; run with
/// `cargo test -p gustave-sketch --release -- --ignored --nocapture timing`.
#[test]
#[ignore]
fn timing_large_chain_sketch() {
    let base = chain_sketch(18);
    let entities = base.entities().count();
    let constraints = base.constraints().count();
    let mut best = f64::INFINITY;
    let mut best_nofree = f64::INFINITY;
    for _ in 0..10 {
        let mut s = base.clone();
        let t = Instant::now();
        let r = s.solve();
        best = best.min(t.elapsed().as_secs_f64() * 1e3);
        assert!(r.converged);
        let mut s = base.clone();
        let opts = gustave_sketch::SolverOptions {
            compute_freedom: false,
            ..Default::default()
        };
        let t = Instant::now();
        s.solve_with(&opts);
        best_nofree = best_nofree.min(t.elapsed().as_secs_f64() * 1e3);
    }
    println!(
        "{entities} entities, {constraints} constraints: solve {best:.2} ms \
         (without freedom analysis {best_nofree:.2} ms)"
    );
    assert!(best < 50.0, "solve took {best} ms");
}

/// Regression (proptest seed `8c1172bc…`): the angle between a nearly vertical line and
/// another line determines the far end point only weakly; the solver used to stall and
/// report a satisfiable system as conflicting.
#[test]
fn regression_weakly_determined_angle() {
    let truth = [
        (40.84061331194981, -46.330605474970895),
        (40.825666386524944, 0.0),
        (0.0, 0.0),
        (45.806523175629515, -47.68280030836313),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (0.13553312642682264, 0.0);
    noise[1] = (0.1353261723588548, 0.0);
    noise[3] = (-0.14154227562585545, 0.0);
    let picks = [
        Pick::HDist(1, 4),
        Pick::HDist(0, 3),
        Pick::Distance(4, 3),
        Pick::Angle(3, 4),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}
