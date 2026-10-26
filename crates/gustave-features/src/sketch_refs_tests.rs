//! Revue doc 19, lot I1 (R-1702) : cote prise en référence dans la même esquisse.

use super::*;
use crate::sketch_draw::{DrawResult, Handle};
use gustave_api::{ExecOptions, OpError};
use gustave_document::Document;
use gustave_sketch::{EntityId, PointId};

fn setup() -> (Registry, Session) {
    let r = crate::full_registry();
    let mut s = crate::session(Document::new("t"), "test");
    run(&r, &mut s, "sketch.create", json!({"name": "S"}));
    (r, s)
}

fn run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> serde_json::Value {
    let res = r
        .execute(s, op, p, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{op}: {e}"));
    assert!(res.errors.is_empty(), "{op}: {:?}", res.errors);
    res.result
}

fn try_run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> Result<(), OpError> {
    r.execute(s, op, p, ExecOptions::default()).map(|_| ())
}

/// A 80 × 30 rectangle (width dimension returned) and a circle whose centre is
/// dimensioned horizontally from the left corner with `d1/2`, `d1` being the width.
struct Plate {
    width: u32,
    center_dim: u32,
    center: u32,
    corner: u32,
}

fn plate(r: &Registry, s: &mut Session) -> Plate {
    let rect: DrawResult = serde_json::from_value(run(
        r,
        s,
        "sketch.draw",
        json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [70, 30]}},
               "dimensions": [{"kind": "width", "value": "80"}]}),
    ))
    .expect("rect");
    let circle: DrawResult = serde_json::from_value(run(
        r,
        s,
        "sketch.draw",
        json!({"sketch": "S", "shape": {"circle": {"center": [30, 15], "radius": 5}}}),
    ))
    .expect("circle");
    let width = rect.dimensions[0];
    let named = run(
        r,
        s,
        "sketch.name_dimension",
        json!({"sketch": "S", "constraint": width}),
    );
    assert_eq!(named["name"], "d1");
    let corner = rect.handle(Handle::Corner0).expect("corner");
    let center = circle.handle(Handle::Center).expect("center");
    let d = run(
        r,
        s,
        "sketch.dimension",
        json!({"sketch": "S", "entities": [corner, center], "kind": "horizontal", "value": "d1/2"}),
    );
    Plate {
        width,
        center_dim: d["constraint"].as_u64().expect("dim") as u32,
        center,
        corner,
    }
}

fn x_of(s: &Session, p: u32) -> f64 {
    crate::sketch_of(&s.doc, "S")
        .expect("sketch")
        .point(PointId(EntityId(p)))
        .expect("point")
        .x
}

#[test]
fn a_dimension_follows_the_named_dimension_it_uses() {
    let (r, mut s) = setup();
    let p = plate(&r, &mut s);
    assert!((x_of(&s, p.center) - x_of(&s, p.corner) - 40.0).abs() < 1e-6);
    let o = s.doc.by_name("S").expect("S").clone();
    assert_eq!(
        o.props.get(&format!("dim_{}", p.center_dim)),
        Some(&Value::Expr("d1/2".into()))
    );
    // La largeur change : le cercle reste au milieu.
    run(
        &r,
        &mut s,
        "sketch.set_dimension",
        json!({"sketch": "S", "constraint": p.width, "value": "120 mm"}),
    );
    s.doc.recompute(&s.features);
    assert!((x_of(&s, p.center) - x_of(&s, p.corner) - 60.0).abs() < 1e-6);
    // Valeur évaluée publiée comme les autres cotes.
    let out = s.doc.outputs(o.id).expect("outputs");
    assert_eq!(
        out.get(&format!("dim_{}", p.center_dim))
            .and_then(Value::as_quantity)
            .map(|q| q.base_value()),
        Some(60.0)
    );
}

#[test]
fn cycles_and_driven_sources_are_refused_with_their_codes() {
    let (r, mut s) = setup();
    let p = plate(&r, &mut s);
    run(
        &r,
        &mut s,
        "sketch.name_dimension",
        json!({"sketch": "S", "constraint": p.center_dim, "name": "milieu"}),
    );
    let e = try_run(
        &r,
        &mut s,
        "sketch.set_dimension",
        json!({"sketch": "S", "constraint": p.width, "value": "milieu * 2"}),
    )
    .expect_err("cycle");
    assert!(e.is(codes::SKETCH_DIMENSION_CYCLE), "{e:?}");
    let names = e.fault().params["names"].clone();
    assert_eq!(names, json!(["d1", "milieu"]));
    // La source ne devient pas une cote mesurée tant qu'elle est utilisée.
    let e = try_run(
        &r,
        &mut s,
        "sketch.set_driven",
        json!({"sketch": "S", "constraint": p.width, "driven": true}),
    )
    .expect_err("driven source");
    assert!(e.is(codes::SKETCH_DIMENSION_DRIVEN_SOURCE), "{e:?}");
    // Noms refusés : déjà pris, nom d'un objet, invalide.
    for (name, reason) in [("milieu", "taken"), ("S", "object"), ("2x", "invalid")] {
        let e = try_run(
            &r,
            &mut s,
            "sketch.name_dimension",
            json!({"sketch": "S", "constraint": p.width, "name": name}),
        )
        .expect_err(name);
        assert!(e.is(codes::SKETCH_DIMENSION_NAME_TAKEN), "{e:?}");
        assert_eq!(e.fault().params["reason"], reason);
    }
}

#[test]
fn renaming_updates_users_and_deleting_the_source_keeps_their_value() {
    let (r, mut s) = setup();
    let p = plate(&r, &mut s);
    run(
        &r,
        &mut s,
        "sketch.name_dimension",
        json!({"sketch": "S", "constraint": p.width, "name": "largeur"}),
    );
    let key = format!("dim_{}", p.center_dim);
    let expr = |s: &Session| s.doc.by_name("S").expect("S").props.get(&key).cloned();
    assert_eq!(expr(&s), Some(Value::Expr("largeur / 2".into())));
    // Supprimer la cote de largeur : la cote du cercle garde 40 mm, une étape.
    let undo = s.doc.undo_labels().len();
    let res = run(
        &r,
        &mut s,
        "sketch.delete",
        json!({"sketch": "S", "constraints": [p.width]}),
    );
    assert_eq!(res["unlinked"], json!(["largeur"]));
    assert_eq!(s.doc.undo_labels().len(), undo + 1);
    assert_eq!(expr(&s), Some(Value::Expr("80 mm / 2".into())));
    let o = s.doc.by_name("S").expect("S").clone();
    assert!(!o.props.contains_key(&name_key(p.width)));
    s.doc.recompute(&s.features);
    assert!(matches!(
        s.doc.state(o.id),
        gustave_document::ObjectState::Ok
    ));
    assert!((x_of(&s, p.center) - x_of(&s, p.corner) - 40.0).abs() < 1e-6);
}

#[test]
fn undeclared_names_still_read_document_parameters() {
    // Compatibilité : un fichier existant où une cote vaut le paramètre `d1`.
    let (r, mut s) = setup();
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "d1", "value": "50 mm"}),
    );
    let rect: DrawResult = serde_json::from_value(run(
        &r,
        &mut s,
        "sketch.draw",
        json!({"sketch": "S", "shape": {"rectangle": {"corner": [0, 0], "opposite": [70, 30]}},
               "dimensions": [{"kind": "width", "value": "d1"}, {"kind": "height", "value": "20"}]}),
    ))
    .expect("rect");
    let (c0, c1) = (
        rect.handle(Handle::Corner0).expect("c0"),
        rect.handle(Handle::Corner1).expect("c1"),
    );
    assert!((x_of(&s, c1) - x_of(&s, c0) - 50.0).abs() < 1e-6);
    // Le nom automatique évite le paramètre : la hauteur devient `d2`.
    let named = run(
        &r,
        &mut s,
        "sketch.name_dimension",
        json!({"sketch": "S", "constraint": rect.dimensions[1]}),
    );
    assert_eq!(named["name"], "d2");
    // Nom déclaré dans la même étape que le tracé (`names` de `sketch.draw`).
    let undo = s.doc.undo_labels().len();
    let c: DrawResult = serde_json::from_value(run(
        &r,
        &mut s,
        "sketch.draw",
        json!({"sketch": "S", "shape": {"circle": {"center": [10, 10], "radius": 3}},
               "dimensions": [{"kind": "diameter", "value": "w / 4"}],
               "names": [{"constraint": rect.dimensions[0], "name": "w"}]}),
    ))
    .expect("circle");
    assert_eq!(s.doc.undo_labels().len(), undo + 1);
    s.doc.recompute(&s.features);
    let o = s.doc.by_name("S").expect("S").clone();
    let out = s.doc.outputs(o.id).expect("outputs");
    assert_eq!(
        out.get(&format!("dim_{}", c.dimensions[0]))
            .and_then(Value::as_quantity)
            .map(|q| q.base_value()),
        Some(12.5)
    );
}
