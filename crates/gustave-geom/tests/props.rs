//! Property tests: curve direction (`reversed`), sweep convention, polyline arc-length
//! parameterization.

use gustave_geom::{Arc2, Circle2, Curve2, Line2, Polyline2, bulge_to_arc};
use gustave_math::Point2;
use proptest::prelude::*;
use std::f64::consts::{PI, TAU};

fn pt() -> impl Strategy<Value = Point2> {
    (-100.0..100.0f64, -100.0..100.0f64).prop_map(|(x, y)| Point2::new(x, y))
}

fn arc() -> impl Strategy<Value = Arc2> {
    (pt(), 0.1..50.0f64, -10.0..10.0f64, 0.01..(TAU - 0.01)).prop_map(|(c, r, s, sw)| Arc2 {
        center: c,
        radius: r,
        start_angle: s,
        end_angle: s + sw,
    })
}

fn polyline() -> impl Strategy<Value = Polyline2> {
    (
        prop::collection::vec((pt(), prop_oneof![Just(0.0), -2.0..2.0f64]), 2..40),
        any::<bool>(),
    )
        .prop_map(|(v, closed)| {
            let (vertices, bulges) = v.into_iter().unzip();
            Polyline2 {
                vertices,
                bulges,
                closed,
            }
        })
}

fn curve() -> impl Strategy<Value = Curve2> {
    prop_oneof![
        (pt(), pt()).prop_map(|(start, end)| Curve2::Line(Line2 { start, end })),
        (pt(), 0.1..50.0f64)
            .prop_map(|(center, radius)| Curve2::Circle(Circle2 { center, radius })),
        arc().prop_map(Curve2::Arc),
        arc().prop_map(Curve2::ArcCw),
        polyline().prop_map(Curve2::Polyline),
    ]
}

/// Reference implementation of the polyline parameterization: linear scan.
fn polyline_point_linear(p: &Polyline2, t: f64) -> Point2 {
    let n = p.segment_count();
    if n == 0 {
        return p.vertices.first().copied().unwrap_or(Point2::ORIGIN);
    }
    let lengths: Vec<f64> = (0..n).map(|i| p.segment_length(i)).collect();
    let total: f64 = lengths.iter().sum();
    let target = t.clamp(0.0, 1.0) * total;
    let mut acc = 0.0;
    for (i, l) in lengths.iter().enumerate() {
        if target <= acc + l || i == n - 1 {
            let local = if *l > 0.0 {
                ((target - acc) / l).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return p.segment_point(i, local);
        }
        acc += l;
    }
    p.vertices[0]
}

proptest! {
    #[test]
    fn reversed_runs_backwards(c in curve(), t in 0.0..=1.0f64) {
        let r = c.reversed();
        let scale = 1.0 + c.length();
        prop_assert!(r.point_at(t).distance(c.point_at(1.0 - t)) < 1e-9 * scale,
            "{c:?} at {t}");
        prop_assert!((r.length() - c.length()).abs() < 1e-9 * scale);
        prop_assert!(r.start().distance(c.end()) < 1e-9 * scale);
    }

    #[test]
    fn reversing_arcs_twice_is_identity(a in arc()) {
        let c = Curve2::Arc(a);
        prop_assert_eq!(c.reversed().reversed(), c.clone());
        prop_assert!(c.reversed().is_clockwise_arc());
        // Clockwise arcs keep the same geometry.
        prop_assert_eq!(c.reversed().bbox(), c.bbox());
    }

    #[test]
    fn sweep_is_bounded(c in pt(), r in 0.1..10.0f64, s in -50.0..50.0f64, e in -50.0..50.0f64) {
        let a = Arc2 { center: c, radius: r, start_angle: s, end_angle: e };
        let sw = a.sweep();
        prop_assert!((0.0..=TAU).contains(&sw));
    }

    #[test]
    fn null_and_full_arcs(c in pt(), r in 0.1..10.0f64, s in -50.0..50.0f64, k in 1i32..4) {
        let null = Arc2 { center: c, radius: r, start_angle: s, end_angle: s };
        prop_assert_eq!(null.sweep(), 0.0);
        prop_assert!(null.is_null());
        prop_assert_eq!(Curve2::Arc(null).length(), 0.0);
        let full = Arc2 { center: c, radius: r, start_angle: s, end_angle: s + f64::from(k) * TAU };
        prop_assert_eq!(full.sweep(), TAU);
        prop_assert!(Arc2::full_circle(c, r, s).is_full_circle());
    }

    #[test]
    fn polyline_param_matches_linear_scan(p in polyline(), t in 0.0..=1.0f64) {
        let c = Curve2::Polyline(p.clone());
        let fast = c.point_at(t);
        let slow = polyline_point_linear(&p, t);
        let scale = 1.0 + c.length();
        prop_assert!(fast.distance(slow) < 1e-9 * scale, "{fast:?} vs {slow:?}");
        prop_assert_eq!(c.sampler().point_at(t), fast);
    }

    #[test]
    fn polyline_param_is_arc_length(p in polyline(), t in 0.0..=1.0f64) {
        let param = p.param();
        let total = param.total_length();
        if let Some((i, local)) = param.locate(t) {
            let along = param.cumulative_lengths()[i] + local * p.segment_length(i);
            prop_assert!((along - t * total).abs() < 1e-9 * (1.0 + total));
        }
    }

    #[test]
    fn directed_segments_follow_traversal(p in polyline()) {
        for s in p.directed_segments() {
            // Each directed segment starts at a vertex and ends at the next one.
            let starts = p.vertices.iter().any(|v| v.distance(s.start()) < 1e-6);
            let ends = p.vertices.iter().any(|v| v.distance(s.end()) < 1e-6);
            prop_assert!(starts && ends, "{s:?}");
        }
    }
}

#[test]
fn negative_bulge_polyline_matches_clockwise_arc() {
    // Same geometry and direction: clockwise half-turn from (0,0) to (2,0).
    let mut p = Polyline2::from_points(vec![Point2::ORIGIN, Point2::new(2.0, 0.0)], false);
    p.bulges[0] = -1.0;
    let cw = Curve2::arc_cw(Point2::new(1.0, 0.0), 1.0, PI, 0.0);
    gustave_testkit::assert_curves_close(&Curve2::Polyline(p), &cw, 1e-6);
    assert!(gustave_testkit::compare_curves(&cw, &cw.reversed(), 1e-6).is_err());
}

#[test]
fn circle_reverses_to_clockwise_full_arc() {
    let c = Curve2::Circle(Circle2 {
        center: Point2::new(1.0, 2.0),
        radius: 3.0,
    });
    let r = c.reversed();
    assert!(r.is_clockwise_arc());
    assert!((r.length() - c.length()).abs() < 1e-12);
    assert!(r.point_at(0.25).distance(c.point_at(0.75)) < 1e-12);
}

#[test]
fn negative_bulge_is_clockwise_segment() {
    let mut p = Polyline2::from_points(vec![Point2::ORIGIN, Point2::new(2.0, 0.0)], false);
    p.bulges[0] = -1.0;
    let segs = p.directed_segments();
    assert_eq!(segs.len(), 1);
    assert!(segs[0].is_clockwise_arc());
    assert!(segs[0].start().distance(Point2::ORIGIN) < 1e-12);
    // Clockwise half-turn from (0,0) to (2,0) passes above the chord.
    assert!((segs[0].point_at(0.5).y - 1.0).abs() < 1e-12);
    let arc = bulge_to_arc(Point2::ORIGIN, Point2::new(2.0, 0.0), -1.0).expect("arc");
    assert!((arc.sweep() - PI).abs() < 1e-12);
}

#[test]
fn clockwise_arc_constructor() {
    let c = Curve2::arc_cw(Point2::ORIGIN, 1.0, PI / 2.0, 0.0);
    assert!(c.start().distance(Point2::new(0.0, 1.0)) < 1e-12);
    assert!(c.end().distance(Point2::new(1.0, 0.0)) < 1e-12);
    let mid = c.point_at(0.5);
    assert!(mid.x > 0.0 && mid.y > 0.0);
    // Serialized with its own tag.
    let json = serde_json::to_string(&c).expect("json");
    assert!(json.contains("\"type\":\"arc_cw\""), "{json}");
    let back: Curve2 = serde_json::from_str(&json).expect("parse");
    assert_eq!(back, c);
}

#[test]
fn large_polyline_sampling_is_fast() {
    // 200 000 segments, 20 000 queries: linear per query would be ~4·10⁹ operations.
    let n = 200_000;
    let pts: Vec<Point2> = (0..n)
        .map(|i| Point2::new(i as f64, (i % 2) as f64))
        .collect();
    let c = Curve2::Polyline(Polyline2::from_points(pts, false));
    let s = c.sampler();
    let start = std::time::Instant::now();
    let mut acc = 0.0;
    for k in 0..20_000 {
        acc += s.point_at(k as f64 / 20_000.0).x;
    }
    assert!(acc > 0.0);
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}
