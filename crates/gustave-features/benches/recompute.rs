//! Bancs d'essai du recalcul du cœur (divan) : `cargo bench -p gustave-features`.
//!
//! Trois scénarios, construits par les opérations du registre comme le ferait l'interface :
//! - recalcul complet d'un document de paramètres chaînés (graphe de dépendances,
//!   évaluation des expressions) ;
//! - modification d'un paramètre en tête de chaîne (opération + recalcul incrémental +
//!   rapport de changements) ;
//! - aperçu à blanc d'un glisser de point d'esquisse (`sketch.drag_point`), ce que fait
//!   l'interface à chaque mouvement de souris.

use gustave_api::{ExecOptions, Registry, Session};
use gustave_document::Document;
use serde_json::{Value, json};

fn main() {
    divan::main();
}

fn run(reg: &Registry, s: &mut Session, op: &str, params: Value) -> Value {
    reg.execute(s, op, params, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{op}: {e}"))
        .result
}

/// `n` parameters `p0 = 1 mm`, `p{i} = p{i-1} + 1 mm`, plus a few sketches driven by them.
fn chain(n: usize) -> (Registry, Session) {
    let reg = gustave_features::full_registry();
    let mut s = gustave_features::session(Document::new("bench"), "bench");
    let steps: Vec<Value> = (0..n)
        .map(|i| {
            let value = if i == 0 {
                "1 mm".to_string()
            } else {
                format!("p{} + 1 mm", i - 1)
            };
            json!({"op": "core.parameter.set", "params": {"name": format!("p{i}"), "value": value}})
        })
        .collect();
    run(&reg, &mut s, "core.batch", json!({"steps": steps}));
    (reg, s)
}

/// A sketch with a constrained rectangle and a few free circles; returns a free centre.
fn sketch_session() -> (Registry, Session, u64) {
    let (reg, mut s) = chain(20);
    run(&reg, &mut s, "sketch.create", json!({"name": "S"}));
    let rect = run(
        &reg,
        &mut s,
        "sketch.rectangle",
        json!({"sketch": "S", "width": "p10", "height": "p5"}),
    );
    let mut free = 0;
    for i in 0..8 {
        let c = run(
            &reg,
            &mut s,
            "sketch.add_circle",
            json!({"sketch": "S", "center": [100.0 + 10.0 * i as f64, 50.0], "radius": "2 mm"}),
        );
        free = c["points"][0].as_u64().expect("centre id");
    }
    let _ = rect;
    (reg, s, free)
}

#[divan::bench(args = [50, 500, 2000])]
fn full_recompute_parameters(bencher: divan::Bencher, n: usize) {
    let (_reg, s) = chain(n);
    bencher
        .with_inputs(|| {
            let mut d = s.doc.clone();
            d.mark_all_dirty();
            d
        })
        .bench_local_refs(|d| d.recompute(&s.features));
}

#[divan::bench(args = [50, 2000])]
fn parameter_change(bencher: divan::Bencher, n: usize) {
    let (reg, mut s) = chain(n);
    let mut i = 0u64;
    bencher.bench_local(|| {
        i += 1;
        let v = format!("{} mm", 1 + i % 7);
        run(
            &reg,
            &mut s,
            "core.parameter.set",
            json!({"name": "p0", "value": v}),
        )
    });
}

#[divan::bench]
fn sketch_drag_dry_run(bencher: divan::Bencher) {
    let (reg, mut s, point) = sketch_session();
    let mut i = 0u64;
    bencher.bench_local(|| {
        i += 1;
        let to = [171.0 + (i % 13) as f64 + 1e-4 * i as f64, 50.0];
        let r = reg
            .preview_interactive(
                &mut s,
                "sketch.drag_point",
                json!({"sketch": "S", "point": point, "to": to}),
            )
            .expect("preview");
        assert!(!r.0.changes.is_empty(), "the drag must move the point");
        r
    });
}
