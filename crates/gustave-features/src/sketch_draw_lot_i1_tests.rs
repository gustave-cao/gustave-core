//! Revue doc 19, lot I1 (R-1701) : formes des modes de construction — degrés de liberté
//! exacts (aucune contrainte redondante ni manquante), une étape d'annulation par forme.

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

fn draw(r: &Registry, s: &mut Session, p: serde_json::Value) -> DrawResult {
    let res = r
        .execute(s, "sketch.draw", p, ExecOptions::default())
        .expect("draw");
    assert!(res.errors.is_empty(), "{:?}", res.errors);
    serde_json::from_value(res.result).expect("result")
}

/// `(dof, redundant constraints)` of sketch `S`.
fn state(s: &mut Session) -> (i64, serde_json::Value) {
    s.doc.recompute(&s.features);
    let id = s.doc.by_name("S").expect("S").id;
    let out = s.doc.outputs(id).expect("outputs");
    let dof = match out.get("dof") {
        Some(Value::Int(d)) => *d,
        other => panic!("dof {other:?}"),
    };
    let red = match out.get("redundant") {
        Some(Value::Json(j)) => j.clone(),
        other => panic!("redundant {other:?}"),
    };
    (dof, red)
}

/// Draws `shape` and returns the degrees of freedom it added (none redundant), checking
/// that it is one undo step.
fn added_dof(shape: serde_json::Value) -> i64 {
    let (r, mut s) = setup();
    let (d0, _) = state(&mut s);
    let undo = s.doc.undo_labels().len();
    draw(&r, &mut s, json!({"sketch": "S", "shape": shape.clone()}));
    assert_eq!(s.doc.undo_labels().len(), undo + 1, "one undo step");
    let (d1, red) = state(&mut s);
    assert_eq!(red, json!([]), "no redundant constraint: {shape}");
    d1 - d0
}

#[test]
fn every_mode_shape_has_the_expected_freedom() {
    // Ligne depuis le milieu : 4 (comme une ligne).
    assert_eq!(
        added_dof(json!({"mid_line": {"middle": [0, 0], "end": [10, 5]}})),
        4
    );
    // Rectangle centré : 4 (centre, largeur, hauteur), comme le rectangle par 2 coins.
    assert_eq!(
        added_dof(
            json!({"rectangle": {"corner": [-10, -5], "opposite": [10, 5], "centered": true}})
        ),
        4
    );
    // Rectangle incliné (3 points) : 5 (coin, longueur, hauteur, angle) ; centré : 5.
    assert_eq!(
        added_dof(json!({"inclined_rectangle": {"corner": [0, 0], "next": [10, 5], "height": 4}})),
        5
    );
    assert_eq!(
        added_dof(
            json!({"inclined_rectangle": {"corner": [0, 0], "next": [10, 5], "height": -4, "centered": true}})
        ),
        5
    );
    // Polygone circonscrit : 4, comme l'inscrit (centre, taille, rotation).
    assert_eq!(
        added_dof(
            json!({"polygon": {"center": [0, 0], "vertex": [10, 0], "sides": 6, "circumscribed": true}})
        ),
        4
    );
    assert_eq!(
        added_dof(
            json!({"polygon": {"center": [0, 0], "vertex": [10, 0], "sides": 4, "circumscribed": true}})
        ),
        4
    );
    // Rainure en arc : 6 (centre, rayon, deux angles, largeur).
    assert_eq!(
        added_dof(
            json!({"arc_slot": {"center": [0, 0], "start": [20, 0], "end": [0, 20], "radius": 3}})
        ),
        6
    );
}

#[test]
fn centered_rectangle_snaps_its_centre_and_keeps_typed_sizes() {
    let (r, mut s) = setup();
    let d = draw(
        &r,
        &mut s,
        json!({"sketch": "S", "shape": {"rectangle": {"corner": [-9, -4], "opposite": [11, 6], "centered": true}},
               "dimensions": [{"kind": "width", "value": "40"}, {"kind": "height", "value": "20"}]}),
    );
    let sk = sketch_of(&s.doc, "S").expect("sketch");
    let p = |h: Handle| {
        sk.point(PointId(EntityId(d.handle(h).expect("handle"))))
            .expect("point")
    };
    let (c0, c2, c) = (p(Handle::Corner0), p(Handle::Corner2), p(Handle::Center));
    assert!(((c2.x - c0.x).abs() - 40.0).abs() < 1e-6, "{c0:?} {c2:?}");
    assert!(((c2.y - c0.y).abs() - 20.0).abs() < 1e-6, "{c0:?} {c2:?}");
    assert!(c.distance(c0.midpoint(c2)) < 1e-6, "centre at the middle");
}

#[test]
fn inclined_rectangle_stays_a_rectangle_with_its_typed_sides() {
    let (r, mut s) = setup();
    let d = draw(
        &r,
        &mut s,
        json!({"sketch": "S", "shape": {"inclined_rectangle": {"corner": [0, 0], "next": [8, 6], "height": 3}},
               "dimensions": [{"kind": "length", "value": "20"}, {"kind": "height", "value": "7"},
                              {"kind": "angle", "value": "30"}]}),
    );
    let sk = sketch_of(&s.doc, "S").expect("sketch");
    let p = |h: Handle| {
        sk.point(PointId(EntityId(d.handle(h).expect("handle"))))
            .expect("point")
    };
    let (a, b, c, e) = (
        p(Handle::Corner0),
        p(Handle::Corner1),
        p(Handle::Corner2),
        p(Handle::Corner3),
    );
    assert!((a.distance(b) - 20.0).abs() < 1e-6);
    assert!((b.distance(c) - 7.0).abs() < 1e-6);
    assert!(((b - a).dot(c - b)).abs() < 1e-6, "right angle");
    assert!(
        (a.distance(c) - b.distance(e)).abs() < 1e-6,
        "equal diagonals"
    );
    let ang = (b.y - a.y).atan2(b.x - a.x).to_degrees();
    assert!((ang - 30.0).abs() < 1e-6, "{ang}");
}

#[test]
fn circle_through_existing_points_and_tangent_arc() {
    let (r, mut s) = setup();
    let l = draw(
        &r,
        &mut s,
        json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [10, 0]}}, "horizontal": true}),
    );
    let (p0, p1) = (
        l.handle(Handle::Start).expect("start"),
        l.handle(Handle::End).expect("end"),
    );
    // Cercle 2 points (diamètre) passant par les deux extrémités de la ligne.
    draw(
        &r,
        &mut s,
        json!({"sketch": "S", "shape": {"circle": {"center": [5, 0], "radius": 5}}, "through": [p0, p1]}),
    );
    let (_, red) = state(&mut s);
    assert_eq!(red, json!([]));
    // Arc tangent à l'extrémité de la ligne : départ coïncident, tangence.
    let undo = s.doc.undo_labels().len();
    let a = draw(
        &r,
        &mut s,
        json!({"sketch": "S", "shape": {"arc": {"center": [10, 5], "start": [10, 0], "end": [15, 5]}},
               "coincident": [{"handle": "start", "point": p1}],
               "tangent": {"handle": "start", "curve": l.entities[0]}}),
    );
    assert_eq!(s.doc.undo_labels().len(), undo + 1);
    let sk = sketch_of(&s.doc, "S").expect("sketch");
    let c = sk
        .point(PointId(EntityId(a.handle(Handle::Center).expect("c"))))
        .expect("p");
    // Rayon perpendiculaire à la ligne horizontale au point de jonction.
    assert!((c.x - 10.0).abs() < 1e-6, "{c:?}");
    let (_, red) = state(&mut s);
    assert_eq!(red, json!([]));
}

#[test]
fn polygon_diameter_is_across_corners_or_across_flats() {
    for (circumscribed, flats) in [(false, false), (true, true)] {
        let (r, mut s) = setup();
        draw(
            &r,
            &mut s,
            json!({"sketch": "S", "shape": {"polygon": {"center": [0, 0], "vertex": [7, 1], "sides": 6,
                    "circumscribed": circumscribed}},
                   "dimensions": [{"kind": "diameter", "value": "13"}]}),
        );
        let sk = sketch_of(&s.doc, "S").expect("sketch");
        // Distance entre deux côtés opposés d'un hexagone : 13 sur plats ; 13 cos 30° sinon.
        let lines: Vec<_> = sk
            .entities()
            .filter_map(|(_, e)| match e.kind {
                gustave_sketch::EntityKind::Line { start, end } => {
                    Some((sk.point(start).expect("p"), sk.point(end).expect("p")))
                }
                _ => None,
            })
            .collect();
        let mid = |(a, b): (Point2, Point2)| a.midpoint(b);
        let across = mid(lines[0]).distance(mid(lines[3]));
        let expected = if flats {
            13.0
        } else {
            13.0 * (std::f64::consts::PI / 6.0).cos()
        };
        assert!((across - expected).abs() < 1e-6, "{across} vs {expected}");
    }
}

#[test]
fn mode_fields_are_validated() {
    let p = |v: serde_json::Value| serde_json::from_value::<DrawParams>(v).expect("params");
    assert!(
        p(json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [1, 1]}}, "through": [3]}))
            .validate()
            .is_err()
    );
    assert!(
        p(
            json!({"sketch": "S", "shape": {"line": {"start": [0, 0], "end": [1, 1]}},
                 "tangent": {"handle": "start", "curve": 2}})
        )
        .validate()
        .is_err()
    );
    // Un rectangle non centré n'a pas de poignée « center ».
    assert!(
        p(
            json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [1, 1]}},
                 "coincident": [{"handle": "center", "point": 0}]})
        )
        .validate()
        .is_err()
    );
    assert!(
        p(json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [1, 1], "centered": true}},
                 "coincident": [{"handle": "center", "point": 0}]}))
        .validate()
        .is_ok()
    );
    // Les requêtes d'avant le lot se relisent (champs par défaut).
    let old = p(
        json!({"sketch": "S", "shape": {"polygon": {"center": [0, 0], "vertex": [1, 0], "sides": 5}}}),
    );
    assert!(matches!(
        old.shape,
        Shape::Polygon {
            circumscribed: false,
            ..
        }
    ));
    assert_eq!(
        old.to_json(),
        json!({"sketch": "S", "shape": {"polygon": {"center": [0.0, 0.0], "vertex": [1.0, 0.0], "sides": 5}}})
    );
}
