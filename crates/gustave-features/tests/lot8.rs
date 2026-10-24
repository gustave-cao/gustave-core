//! Revue doc 19, lot 8 (R-802) : un grand changement de cote est suivi par paliers au
//! lieu d'échouer sur un faux diagnostic de conflit.

use gustave_api::{ExecOptions, Session};
use gustave_document::{Document, ObjectState, Value};
use serde_json::{Value as J, json};

fn run(s: &mut Session, op: &str, p: J) -> J {
    gustave_features::full_registry()
        .execute(
            s,
            op,
            p.clone(),
            ExecOptions {
                dry_run: false,
                confirmed: true,
            },
        )
        .unwrap_or_else(|e| panic!("{op} {p}: {e}"))
        .result
}

fn width(s: &Session) -> f64 {
    let o = s.doc.by_name("S").expect("sketch");
    let solved: gustave_sketch::Sketch = match s.doc.outputs(o.id).and_then(|o| o.get("solved")) {
        Some(Value::Json(j)) => serde_json::from_value(j.clone()).expect("sketch"),
        other => panic!("{other:?}"),
    };
    let xs: Vec<f64> = solved
        .entities()
        .filter_map(|(id, _)| solved.point(gustave_sketch::PointId(id)).ok())
        .map(|p| p.x)
        .collect();
    xs.iter().cloned().fold(f64::MIN, f64::max) - xs.iter().cloned().fold(f64::MAX, f64::min)
}

#[test]
fn a_large_dimension_change_is_followed_step_by_step() {
    let mut s = gustave_features::session(Document::new("t"), "test");
    run(
        &mut s,
        "core.parameter.set",
        json!({"name": "w", "value": "60 mm", "unit": "mm"}),
    );
    run(&mut s, "sketch.create", json!({"name": "S"}));
    run(
        &mut s,
        "sketch.rectangle",
        json!({"sketch": "S", "corner": [0, 0], "width": "w", "height": "40 mm"}),
    );
    for w in ["15000 mm", "30000 mm", "2 mm", "60 mm"] {
        run(
            &mut s,
            "core.parameter.set",
            json!({"name": "w", "value": w, "unit": "mm"}),
        );
        let id = s.doc.by_name("S").expect("sketch").id;
        assert_eq!(s.doc.state(id), ObjectState::Ok, "w = {w}");
        let goal: f64 = w.trim_end_matches(" mm").parse().expect("number");
        assert!(
            (width(&s) - goal).abs() < 1e-6 * goal.max(1.0),
            "w = {w}: {}",
            width(&s)
        );
    }
}
