//! Structured undo steps (review doc 19, R-403): every undo step made through the
//! registry records its operation call, so that an interface words its own label.

use gustave_api::{ExecOptions, Registry, Session, default_registry};
use gustave_document::Document;
use serde_json::json;

fn run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> serde_json::Value {
    r.execute(s, op, p, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{op}: {e}"))
        .result
}

#[test]
fn undo_steps_record_their_operation_call() {
    let r = default_registry();
    let mut s = Session::new(Document::new("t"), "gui");
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "width", "value": "10 mm"}),
    );
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "test.thing", "name": "Base", "props": {"w": "= width"}}),
    );
    let calls: Vec<_> = s
        .doc
        .undo_records()
        .map(|t| t.call.clone().expect("call recorded"))
        .collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].op, "core.parameter.set");
    assert_eq!(calls[0].params["name"], "width");
    assert_eq!(calls[1].op, "core.object.create");
    assert_eq!(calls[1].created, ["Base"]);
    // The English label stays for logs and the command line.
    assert!(!s.doc.undo_labels()[0].is_empty());

    // Undo / redo give the call back with the label.
    let undone = run(&r, &mut s, "core.history.undo", json!({}));
    assert_eq!(undone["call"]["op"], "core.object.create");
    assert!(undone["label"].is_string());
    let redone = run(&r, &mut s, "core.history.redo", json!({}));
    assert_eq!(redone["call"]["op"], "core.object.create");
    // Undo and redo do not describe themselves as steps.
    assert_eq!(s.doc.undo_records().count(), 2);
    assert_eq!(
        s.doc
            .undo_records()
            .last()
            .and_then(|t| t.call.as_ref())
            .map(|c| c.op.as_str()),
        Some("core.object.create")
    );
}

#[test]
fn a_batch_is_one_step_with_its_call() {
    let r = default_registry();
    let mut s = Session::new(Document::new("t"), "gui");
    run(
        &r,
        &mut s,
        "core.batch",
        json!({"label": "Deux paramètres", "steps": [
            {"op": "core.parameter.set", "params": {"name": "a", "value": "1 mm"}},
            {"op": "core.parameter.set", "params": {"name": "b", "value": "2 mm"}}
        ]}),
    );
    let steps: Vec<_> = s.doc.undo_records().collect();
    assert_eq!(steps.len(), 1);
    let call = steps[0].call.as_ref().expect("call");
    assert_eq!(call.op, "core.batch");
    assert_eq!(call.params["label"], "Deux paramètres");
}
