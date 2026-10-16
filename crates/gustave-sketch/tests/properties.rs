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

/// Proptest configuration: 256 cases by default (`PROPTEST_CASES` overrides), with a
/// reject budget that scales with the number of cases (`well_separated` filters ~10%).
fn cases_config() -> ProptestConfig {
    let cases: u32 = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(256);
    ProptestConfig {
        cases,
        max_global_rejects: cases.max(1024),
        ..ProptestConfig::default()
    }
}

proptest! {
    // 256 cases by default; override with the `PROPTEST_CASES` environment variable.
    #![proptest_config(cases_config())]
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

/// Same inputs as `solved_sketches_satisfy_constraints` (keep both in sync).
#[allow(clippy::type_complexity)]
fn sketch_case() -> impl Strategy<Value = (Vec<(f64, f64)>, Vec<(f64, f64)>, Vec<Pick>, f64)> {
    (
        prop::collection::vec((-50.0f64..50.0, -50.0f64..50.0), 4..8),
        prop::collection::vec((-0.2f64..0.2, -0.2f64..0.2), 8),
        prop::collection::vec(pick(), 1..14),
        3.0f64..30.0,
    )
}

/// Large random campaign over the inputs of `solved_sketches_satisfy_constraints` that does
/// not stop at the first failure (proptest does) and prints every failing case verbatim.
/// Run with
/// `CAMPAIGN_CASES=1000000 CAMPAIGN_SEED=7 cargo test -p gustave-sketch --release --test
/// properties -- --ignored --nocapture campaign`.
#[test]
#[ignore]
fn campaign_random_sketches() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
    let env = |k: &str, d: u64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let cases = env("CAMPAIGN_CASES", 100_000);
    let seed = env("CAMPAIGN_SEED", 0);
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &bytes);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let strategy = sketch_case();
    let (mut done, mut failures) = (0u64, 0u64);
    let t = Instant::now();
    while done < cases {
        let (truth, noise, picks, radius) = strategy.new_tree(&mut runner).unwrap().current();
        if !well_separated(&truth) {
            continue; // the proptest's `prop_assume!`
        }
        done += 1;
        if let Err(e) = check_random_sketch(&truth, &noise, &picks, radius) {
            failures += 1;
            println!(
                "FAILURE seed {seed} case {done}: truth = {truth:?}; noise = {noise:?}; \
                 picks = {picks:?}; radius = {radius:?}; error = {e}"
            );
        }
    }
    println!(
        "campaign seed {seed}: {done} cases, {failures} failures, {:.1} s",
        t.elapsed().as_secs_f64()
    );
    assert_eq!(failures, 0);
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

    // Failure path: the same sketch with one conflicting dimension (rolled back).
    let mut conflicting = base.clone();
    let first = conflicting.entities().find_map(|(id, e)| match e.kind {
        gustave_sketch::EntityKind::Line { start, end } => Some((LineId(id), start, end)),
        _ => None,
    });
    let (_, a, b) = first.unwrap();
    conflicting
        .add_constraint(C::Distance { a, b, value: 25.0 })
        .unwrap();
    let t = Instant::now();
    let r = conflicting.solve();
    let ms = t.elapsed().as_secs_f64() * 1e3;
    println!("conflicting variant: {ms:.2} ms, status {:?}", r.status);
    assert!(!r.converged);
    assert!(ms < 250.0, "conflicting solve took {ms} ms");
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

/// Regression (proptest seed `da0f5004…`): the noise moves point 3 across line 1 by more
/// than the requested point-line distance (0.063 mm), so the unsigned distance equation
/// starts on its mirror branch, where the rest of the (redundant but consistent) system has
/// no solution. Requires the solver's branch recovery.
#[test]
fn regression_point_line_distance_wrong_branch() {
    let truth = [
        (0.0, 0.0),
        (21.347737937007988, 31.104423414045222),
        (-43.6145569770924, -28.514569381695416),
        (16.922023394553253, 27.120461802874868),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[3] = (0.06345710664205298, -0.09934593786026252);
    let picks = [
        Pick::PointLine(3, 1),
        Pick::Distance(0, 3),
        Pick::VDist(5, 2),
        Pick::Distance(2, 0),
        Pick::VDist(3, 0),
        Pick::Distance(2, 1),
        Pick::Angle(2, 3),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `56b857f5…`): point 3 sits 0.18 mm above the fold of the
/// distance constraint `|p3 - p0| = d` (horizontal offset fixed), with noise of the same
/// order, and two angle constraints chained through it.
#[test]
fn regression_distance_near_fold() {
    let truth = [
        (0.0, 48.84005530150455),
        (1.7202820925916569, 0.0),
        (1.1240065964624362, 39.93455406979623),
        (34.778884295225524, 49.01960608219518),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (0.0, 0.14724028802122285);
    noise[3] = (0.0, -0.1343913679545921);
    let picks = [
        Pick::HDist(3, 4),
        Pick::PointLine(5, 2),
        Pick::VDist(5, 6),
        Pick::Angle(5, 2),
        Pick::Angle(3, 5),
        Pick::Distance(0, 3),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `9948f9c0…`): the noise on point 3 rotates line 2 enough to
/// move point 1 (far along the lever arm) across it. The unsigned point-line distance is then
/// satisfied on its mirror branch while the signed angle constraint is not.
#[test]
fn regression_satisfied_wrong_branch_neighbour() {
    let truth = [
        (0.0, 0.0),
        (38.59156206587123, -16.31037423777141),
        (-34.73721073360702, -14.642395382433602),
        (-18.759243819091456, -14.984072726459999),
        (0.0, 20.950614494410964),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[3] = (0.0, -0.15302211060078702);
    let picks = [Pick::Angle(6, 2), Pick::PointLine(6, 7)];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `eec5d302…`): points 0, 1 and 3 are nearly collinear and the
/// noise flips the triangle's orientation, putting two coupled point-line distances on their
/// mirror branches at once.
#[test]
fn regression_coupled_wrong_branches() {
    let truth = [
        (49.34981272557967, -18.217616210562326),
        (17.307548614589084, -31.632097207485742),
        (-10.59098282001351, 23.107647471369354),
        (-4.623070480783149, -40.88028379873457),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[3] = (0.1521905681431244, 0.0);
    let picks = [
        Pick::PointLine(3, 0),
        Pick::VDist(5, 3),
        Pick::Distance(2, 5),
        Pick::PointLine(5, 3),
        Pick::VDist(0, 1),
        Pick::HDist(1, 5),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (unshrunk proptest seed `eec5d302…`): nearly collinear points 0, 1, 3 make the
/// solution ill-conditioned (κ(J) ≈ 1e7); the solver used to crawl and hit the iteration cap.
#[test]
fn regression_ill_conditioned_solution() {
    let truth = [
        (49.34981272557967, -18.217616210562326),
        (17.307548614589084, -31.632097207485742),
        (-10.59098282001351, 23.107647471369354),
        (-4.623070480783149, -40.88028379873457),
    ];
    let noise = [
        (0.15736750012618594, -0.1715446440710361),
        (-0.035214562321537614, 0.012196600338669364),
        (-0.028447138181283475, -0.007904847236439017),
        (0.1521905681431244, -0.009471877518887641),
        (0.1616607394666128, 0.17664360158850917),
        (0.00045830560007908646, 0.16396423177927943),
        (-0.15824879606780162, -0.19468522682658052),
        (-0.13387132928843204, -0.029619254973809492),
    ];
    let picks = [
        Pick::PointLine(7, 0),
        Pick::VDist(5, 3),
        Pick::Angle(6, 1),
        Pick::Distance(5, 1),
        Pick::VDist(2, 6),
        Pick::Distance(2, 5),
        Pick::PointLine(5, 3),
        Pick::PointLine(5, 1),
        Pick::VDist(0, 7),
        Pick::Angle(6, 5),
        Pick::OnCircle,
    ];
    check_random_sketch(&truth, &noise, &picks, 9.052000093768367).unwrap();
}

/// Regression (unshrunk proptest seed `9948f9c0…`): like
/// `regression_satisfied_wrong_branch_neighbour`, embedded in a larger sketch.
#[test]
fn regression_wrong_branch_in_larger_sketch() {
    let truth = [
        (39.14977469022554, 44.01476181063346),
        (38.59156206587123, -16.31037423777141),
        (-34.73721073360702, -14.642395382433602),
        (-18.759243819091456, -14.984072726459999),
        (-25.379342277378683, 20.950614494410964),
    ];
    let noise = [
        (0.12485868325582397, -0.18751281802614797),
        (-0.1725997552295677, -0.016831865906523302),
        (-0.0900481988930788, -0.002590170421234507),
        (0.17860346593752022, -0.15302211060078702),
        (0.07026247540962001, 0.06928482705180673),
        (-0.11298321963064877, 0.15462106504717546),
        (-0.0979848819411802, 0.08474414647828706),
        (-0.05340229040452301, -0.01911722124693196),
    ];
    let picks = [
        Pick::OnCircle,
        Pick::Angle(6, 2),
        Pick::PointLine(6, 7),
        Pick::Distance(2, 2),
        Pick::OnCircle,
        Pick::HDist(7, 3),
        Pick::PointLine(3, 1),
        Pick::VDist(4, 0),
        Pick::HDist(7, 2),
    ];
    check_random_sketch(&truth, &noise, &picks, 16.80393527162447).unwrap();
}

/// Regression (proptest seed `e2db8b66…`): the noise on points 2 and 3 swings line 2 past
/// the fixed point 0 (lever arm ≈ 6), so the unsigned point-line distance starts on its
/// mirror branch, coupled with two signed angle constraints.
#[test]
fn regression_lever_arm_wrong_branch() {
    let truth = [
        (26.006263335181004, -47.91414436448448),
        (-20.637689437795117, 0.0),
        (-8.218010076640462, 7.4650487280302436),
        (-3.009324286889268, -1.2325077446947204),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (-0.013079223324079226, 0.0);
    noise[1] = (0.16411702489644872, 0.07912576085501044);
    noise[2] = (0.0, -0.14885137854932715);
    noise[3] = (0.19038504662908298, -0.1000229197685332);
    let picks = [
        Pick::Distance(0, 0),
        Pick::Angle(3, 0),
        Pick::Distance(0, 2),
        Pick::Angle(6, 0),
        Pick::PointLine(0, 6),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `86dc0e24…`): point 2 lies almost exactly on line 0
/// (point-line distance ≈ 0) and the angle between lines 0 and 1 is ≈ π; the noise flips the
/// side.
#[test]
fn regression_almost_collinear_point_on_line() {
    let truth = [
        (-32.77565628370154, -11.64816138120888),
        (34.3820161186862, 27.81314300221365),
        (-45.63116000771059, -19.20178668901176),
        (0.0, 0.0),
        (0.0, -46.022307176006656),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (0.0, -0.1563743782738965);
    noise[2] = (0.0, 0.06676080644208639);
    let picks = [
        Pick::Angle(0, 1),
        Pick::Distance(1, 3),
        Pick::PointLine(7, 5),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `34b8a3e7…`): point 4 starts across line 2 (distance
/// 0.094 mm), with three chained angle constraints.
#[test]
fn regression_wrong_branch_with_angle_chain() {
    let truth = [
        (24.918714682604815, -30.733005959955598),
        (44.5863843554391, 0.0),
        (16.1269253162444, -29.376864661718937),
        (-48.6047552417057, -45.758263719791806),
        (35.579811397619245, -24.352661038625488),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[1] = (0.0, -0.03369162926386791);
    noise[2] = (-0.18839925529848855, -0.04802971946882521);
    noise[3] = (-0.019986352378690283, 0.10280730090474978);
    noise[4] = (-0.14546374584512553, -0.18494354110494524);
    let picks = [
        Pick::Angle(0, 2),
        Pick::VDist(4, 6),
        Pick::OnCircle,
        Pick::VDist(4, 7),
        Pick::Angle(5, 1),
        Pick::PointLine(4, 7),
        Pick::Angle(3, 5),
        Pick::Distance(2, 0),
        Pick::HDist(0, 1),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `c493ee50…`): after the first step the residual is tiny but the
/// solution lies ~1.3 mm away along a curved, nearly singular valley; the trust region has to
/// creep along it and used to hit the 100-iteration cap.
#[test]
fn regression_curved_valley() {
    let truth = [
        (7.651591012005658, 33.140045059030086),
        (-49.64321730640692, 17.476040805130943),
        (-12.409289577273622, 20.02802714033834),
        (-4.774782403638075, 22.381466041255823),
        (0.0, 0.0),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (0.06985413084643408, 0.0);
    noise[2] = (-0.17869768882800466, -0.11203105147058973);
    noise[3] = (-0.1813004406968496, 0.0);
    let picks = [
        Pick::VDist(3, 0),
        Pick::PointLine(0, 7),
        Pick::HDist(0, 6),
        Pick::PointLine(0, 1),
        Pick::Angle(5, 4),
        Pick::Angle(2, 4),
        Pick::PointLine(2, 5),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (proptest seed `cb4bb73a…`): point 2 starts 0.12 mm across line 0 while the
/// requested distance is 0.028 mm, in a 6-point sketch with an angle and several offsets.
/// The restart with the correct sign has to follow a long curved valley (needs geodesic
/// acceleration).
#[test]
fn regression_wrong_branch_six_points() {
    let truth = [
        (-11.013906511369411, 40.40922386175951),
        (22.35140618555074, 46.91521177138499),
        (-41.002631124805816, 34.589808439637125),
        (40.13487841919487, 26.644700185951475),
        (0.6941296321925347, -18.662138081440233),
        (-47.8220280311077, -44.80685076115527),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (0.012328679447795188, 0.11078270609313304);
    noise[1] = (-0.016871849209945278, -0.18802281950197217);
    noise[2] = (-0.03079926426621083, 0.012738642958580028);
    noise[3] = (-0.06545607260402171, 0.14013502356875732);
    noise[4] = (0.10042038179374091, 0.060099534247648384);
    noise[5] = (0.03303325645273554, -0.19819274889311914);
    let picks = [
        Pick::PointLine(2, 3),
        Pick::Angle(1, 4),
        Pick::VDist(4, 6),
        Pick::HDist(2, 4),
        Pick::PointLine(5, 1),
        Pick::OnCircle,
        Pick::HDist(2, 6),
        Pick::PointLine(2, 6),
        Pick::HDist(6, 5),
        Pick::VDist(5, 0),
    ];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression: point 1 starts 0.19 mm across line 2 (requested distance 0.18 mm) with a
/// signed angle between lines 1 and 2.
#[test]
fn regression_point_line_flip_with_angle() {
    let truth = [
        (0.0, -19.24407801682725),
        (27.05499906173346, 1.3445825571513026),
        (7.142964992117567, 33.49647480999645),
        (1.9118470727991044, 42.034092025602924),
        (-14.489844221464814, 0.0),
        (-42.154166805838564, -30.962403999126128),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[1] = (-0.15354127570062723, 0.0);
    noise[2] = (0.15668685037760965, -0.15659216036632018);
    let picks = [Pick::HDist(7, 2), Pick::PointLine(7, 2), Pick::Angle(7, 2)];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression: point 5 starts 0.008 mm on the wrong side of line 0 (requested distance
/// 0.20 mm), with a vertical offset and a signed angle between lines 0 and 5.
#[test]
fn regression_point_line_flip_small_sketch() {
    let truth = [
        (6.872075346802824, 16.373324540930614),
        (27.322818384984995, 31.34365000340154),
        (0.0, 0.0),
        (0.0, -36.39185481421304),
        (0.0, -10.537959102612842),
        (38.29913794591242, 39.1251273813949),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[0] = (-0.1297352635124445, -0.07332226951255726);
    noise[1] = (-0.12340203362155547, -0.19148664392131173);
    noise[5] = (-0.03256960481647401, 0.08374472511155229);
    let picks = [Pick::PointLine(5, 0), Pick::VDist(0, 5), Pick::Angle(0, 5)];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (formerly a known limitation): point 2 starts 0.05 mm on the wrong side of
/// line 3 (requested 0.038 mm) with a signed angle between the nearly collinear lines 2 and 3.
/// Every descent collapses line 3 (point 3 slides onto point 0), where the point-line
/// distance ends up on its *correct* side while the angle stays wrong; branch recovery then
/// forced the sign opposite to that stall point, i.e. the wrong one. Forcing the sign
/// opposite to the start's solves it at once, 0.17 mm away from the start.
#[test]
fn regression_point_line_flip_two_constraints() {
    let truth = [
        (42.442894861470656, -39.931963546096455),
        (0.0, 0.0),
        (-19.623017070453432, -14.483111063522625),
        (-13.076226123120366, -17.204288961189125),
    ];
    let mut noise = [(0.0, 0.0); 8];
    noise[2] = (-0.14448766761600235, -0.1283309585940637);
    noise[3] = (0.19166416959737145, -0.15865468536629515);
    let picks = [Pick::Angle(6, 3), Pick::HDist(4, 4), Pick::PointLine(6, 3)];
    check_random_sketch(&truth, &noise, &picks, 3.0).unwrap();
}

/// Regression (`campaign_random_sketches`, seed 34, case 119996): three point-line distances
/// and an angle on four points; every descent from the start (and every branch-recovery
/// restart) stalls at a near-tangency where the angle residual stays at 2.3e-5. Solved by
/// the global multi-start fallback.
#[test]
fn regression_campaign_a() {
    let truth = [
        (41.190603149454645, 8.49626294896281),
        (40.015130427518955, -1.5044891735490136),
        (-22.75568049642023, 15.435894432952155),
        (44.40637345622027, -7.063165579788668),
    ];
    let noise = [
        (-0.05869402499251651, -0.05169836098749203),
        (0.14007119343459098, -0.10970747607283862),
        (-0.04678832209985982, 0.08838386864625927),
        (-0.10182594615319379, 0.11786829831247131),
        (-0.171532945661702, -0.022389416746333417),
        (-0.19183717949795875, 0.06277913120229714),
        (-0.17996908581622048, -0.18474445410081378),
        (0.1805405337715411, -0.10883060649627602),
    ];
    let picks = [
        Pick::HDist(7, 6),
        Pick::HDist(2, 0),
        Pick::Angle(6, 0),
        Pick::PointLine(1, 0),
        Pick::OnCircle,
        Pick::VDist(1, 2),
        Pick::OnCircle,
        Pick::PointLine(4, 1),
        Pick::PointLine(5, 3),
        Pick::PointLine(6, 4),
        Pick::OnCircle,
    ];
    check_random_sketch(&truth, &noise, &picks, 8.032550530169425).unwrap();
}

/// Regression (`campaign_random_sketches`, seed 7, case 2208): point 1 is at distance 80.964
/// from point 2 and at distance 80.959 from line 2 (which starts at point 2), i.e. almost at
/// the foot of the perpendicular: a fold where the two positions of the point merge. Descents from the start
/// end on the fold (residual 3.4e-3, angle unsatisfied). Solved by the global multi-start
/// fallback.
#[test]
fn regression_campaign_b() {
    let truth = [
        (35.58726469678528, -2.7613164551147125),
        (30.019536698988123, -36.677395514749946),
        (10.503582856484902, 41.899369552051105),
        (19.15332852361538, 43.94302817987316),
    ];
    let noise = [
        (-0.0015776325579748708, 0.023198800551915703),
        (-0.09897697423510719, -0.0046313375069758946),
        (0.14148978870390852, -0.13883713513687715),
        (-0.07348200936222286, 0.14022383814785355),
        (-0.1016759658731575, -0.16176231143867992),
        (0.15972385576071688, 0.1307706048327125),
        (0.1048310731304096, -0.049202419306742365),
        (-0.08196091546678944, -0.10084117520986742),
    ];
    let picks = [
        Pick::PointLine(2, 1),
        Pick::HDist(0, 7),
        Pick::VDist(2, 3),
        Pick::Distance(0, 6),
        Pick::PointLine(5, 6),
        Pick::Angle(5, 4),
        Pick::Distance(1, 6),
        Pick::HDist(0, 3),
        Pick::OnCircle,
        Pick::Angle(3, 4),
    ];
    check_random_sketch(&truth, &noise, &picks, 8.555659212024668).unwrap();
}
