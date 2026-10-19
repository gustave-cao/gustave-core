//! Rollback bar, insertion in the middle of the tree and reordering through the registry.

use gustave_api::{ExecOptions, OpError, Registry, Session, default_registry, document_summary};
use gustave_document::{Document, ObjectId, Value};
use serde_json::json;

fn run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> serde_json::Value {
    r.execute(s, op, p, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{op}: {e}"))
        .result
}

fn names(s: &Session) -> Vec<String> {
    s.doc.objects().map(|o| o.name.clone()).collect()
}

/// width, Base (= width), Round (= Base.w + 1 mm), Last (= Round.w + 1 mm).
fn tree() -> (Registry, Session) {
    let r = default_registry();
    let mut s = Session::new(Document::new("t"), "cli");
    run(
        &r,
        &mut s,
        "core.batch",
        json!({"steps": [
            {"op": "core.parameter.set", "params": {"name": "width", "value": "10 mm"}},
            {"op": "core.object.create", "params": {"kind": "test.thing", "name": "Base", "props": {"w": "= width"}}},
            {"op": "core.object.create", "params": {"kind": "test.thing", "name": "Round", "props": {"w": "= Base.w + 1 mm"}}},
            {"op": "core.object.create", "params": {"kind": "test.thing", "name": "Last", "props": {"w": "= Round.w + 1 mm"}}}
        ]}),
    );
    (r, s)
}

#[test]
fn rollback_set_inserts_creations_and_rolls_forward() {
    let (r, mut s) = tree();
    let res = run(
        &r,
        &mut s,
        "core.rollback.set",
        json!({"position": "Round"}),
    );
    assert_eq!(res["position"], "Round");
    assert_eq!(res["index"], 2);
    assert_eq!(res["rolled_back"], json!(["Round", "Last"]));
    assert_eq!(run(&r, &mut s, "core.rollback.get", json!({})), res);

    // Every creation path honours the insertion point.
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "test.thing", "name": "Hole", "props": {"w": "= Base.w * 2"}}),
    );
    run(
        &r,
        &mut s,
        "core.batch",
        json!({"steps": [
            {"op": "core.parameter.set", "params": {"name": "depth", "value": "3 mm"}},
            {"op": "core.object.create", "params": {"kind": "test.thing", "name": "Pocket", "props": {"w": "= Hole.w - depth"}}}
        ]}),
    );
    assert_eq!(
        names(&s),
        ["width", "Base", "Hole", "depth", "Pocket", "Round", "Last"]
    );

    // The summary and object details expose the bar.
    s.doc.recompute(&s.features);
    let sum = document_summary(&s.doc);
    assert_eq!(sum.rollback.position, "Round");
    assert_eq!(sum.rollback.index, 5);
    let states: Vec<(&str, &str)> = sum
        .objects
        .iter()
        .map(|o| (o.name.as_str(), o.state.as_str()))
        .collect();
    assert!(states.contains(&("Last", "rolled_back")), "{states:?}");
    assert!(states.contains(&("Pocket", "ok")), "{states:?}");
    let md = run(
        &r,
        &mut s,
        "core.document.summary",
        json!({"format": "markdown"}),
    );
    assert!(
        md["markdown"]
            .as_str()
            .is_some_and(|m| m.contains("Rollback bar before **Round**: 2 object(s)")),
        "{md}"
    );
    let get = run(&r, &mut s, "core.object.get", json!({"object": "Last"}));
    assert_eq!(
        (get["state"].clone(), get["rolled_back"].clone()),
        (json!("rolled_back"), json!(true))
    );
    assert_eq!(get["outputs"], json!({}));
    let list = run(&r, &mut s, "core.object.list", json!({}));
    assert_eq!(list[6]["rolled_back"], true);
    assert!(list[0].get("rolled_back").is_none());

    // Rolling forward re-evaluates the later objects.
    let res = r
        .execute(
            &mut s,
            "core.rollback.set",
            json!({"position": "end"}),
            ExecOptions::default(),
        )
        .expect("end");
    assert_eq!(res.changes, ["~ document.rollback: Round → end"]);
    let ev = run(
        &r,
        &mut s,
        "core.expr.evaluate",
        json!({"expression": "Last.w"}),
    );
    assert_eq!(ev["value"], "12 mm");

    // One undo step per action, bar moves included.
    assert_eq!(
        s.doc.undo_labels()[1..],
        [
            "Roll back before Round",
            "Create Hole",
            "Batch: core.parameter.set, core.object.create",
            "Roll forward to the end"
        ]
    );
    run(&r, &mut s, "core.history.undo", json!({}));
    assert_eq!(
        s.doc
            .rollback()
            .map(|id| s.doc.get(id).map(|o| o.name.clone())),
        Some(Some("Round".into()))
    );
    run(&r, &mut s, "core.history.undo", json!({}));
    run(&r, &mut s, "core.history.undo", json!({}));
    assert_eq!(names(&s), ["width", "Base", "Round", "Last"]);
    run(&r, &mut s, "core.history.redo", json!({}));
    assert_eq!(names(&s), ["width", "Base", "Hole", "Round", "Last"]);
}

#[test]
fn rollback_set_after_preview_and_errors() {
    let (r, mut s) = tree();
    let (res, preview) = r
        .preview(&mut s, "core.rollback.set", json!({"after": "Base"}))
        .expect("preview");
    assert!(res.dry_run);
    assert_eq!(res.result["position"], "Round");
    assert!(preview.rollback().is_some());
    assert_eq!(s.doc.rollback(), None, "a preview changes nothing");
    assert_eq!(s.audit.last().map(|a| a.dry_run), Some(true));

    let res = run(&r, &mut s, "core.rollback.set", json!({"after": "Last"}));
    assert_eq!(res["position"], "end", "after the last object = end");
    let err = r
        .execute(
            &mut s,
            "core.rollback.set",
            json!({"position": "Base", "after": "Base"}),
            ExecOptions::default(),
        )
        .expect_err("both");
    assert!(matches!(err, OpError::InvalidParams { .. }), "{err}");
    let err = r
        .execute(
            &mut s,
            "core.rollback.set",
            json!({"position": "Nope"}),
            ExecOptions::default(),
        )
        .expect_err("unknown");
    assert!(err.to_string().contains("Nope"), "{err}");

    // Above the bar, referencing a rolled-back object is refused with a typed message.
    run(
        &r,
        &mut s,
        "core.rollback.set",
        json!({"position": "Round"}),
    );
    let err = r
        .execute(
            &mut s,
            "core.object.create",
            json!({"kind": "test.thing", "name": "Bad", "props": {"w": "= Last.w"}}),
            ExecOptions::default(),
        )
        .expect_err("refused");
    assert!(err.to_string().contains("`Bad` depends on `Last`"), "{err}");
    assert!(s.doc.by_name("Bad").is_none());
}

#[test]
fn object_move_checks_dependencies() {
    let (r, mut s) = tree();
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "test.thing", "name": "Side", "props": {"w": "= Base.w"}}),
    );
    let res = run(
        &r,
        &mut s,
        "core.object.move",
        json!({"object": "Side", "before": "Round"}),
    );
    assert_eq!(
        res,
        json!({"object": "Side", "index": 2, "rolled_back": false})
    );
    assert_eq!(names(&s), ["width", "Base", "Side", "Round", "Last"]);
    let err = r
        .execute(
            &mut s,
            "core.object.move",
            json!({"object": "Last", "before": "Round"}),
            ExecOptions::default(),
        )
        .expect_err("Last uses Round");
    assert!(
        err.to_string().contains("`Last` depends on `Round`"),
        "{err}"
    );
    let err = r
        .execute(
            &mut s,
            "core.object.move",
            json!({"object": "Last"}),
            ExecOptions::default(),
        )
        .expect_err("needs before or after");
    assert!(matches!(err, OpError::InvalidParams { .. }));
    let res = r
        .execute(
            &mut s,
            "core.object.move",
            json!({"object": "Side", "after": "Last"}),
            ExecOptions::default(),
        )
        .expect("move");
    assert_eq!(res.changes, ["~ Side moved"]);
    run(&r, &mut s, "core.history.undo", json!({}));
    assert_eq!(names(&s), ["width", "Base", "Side", "Round", "Last"]);
    // Every new operation is audited and documented.
    for op in ["core.rollback.set", "core.rollback.get", "core.object.move"] {
        let spec = r.spec(op).expect(op);
        assert!(!spec.examples.is_empty(), "{op}");
    }
    assert!(
        s.audit
            .iter()
            .any(|a| a.op == "core.object.move" && a.outcome != "ok")
    );
}

#[test]
fn insert_hooks_splice_in_the_same_undo_step() {
    let (r, mut s) = tree();
    // A chain rule: a new `test.thing` with `after = <ref>` takes over from the later
    // object that pointed at the same reference.
    s.features.add_insert_hook("chain", |doc, o| {
        let Some(Value::Ref(prev)) = o.props.get("after") else {
            return Vec::new();
        };
        doc.objects()
            .skip(doc.position(o.id).unwrap_or(0) + 1)
            .find(|later| later.props.get("after") == Some(&Value::Ref(*prev)))
            .map(|later| vec![(later.id, "after".to_string(), Some(Value::Ref(o.id)))])
            .unwrap_or_default()
    });
    let base = s.doc.by_name("Base").expect("Base").id;
    let round = s.doc.by_name("Round").expect("Round").id;
    s.doc
        .transact("ref", "test", |t| {
            t.set(round, "after", Some(Value::Ref(base)))
        })
        .expect("ref");
    run(
        &r,
        &mut s,
        "core.rollback.set",
        json!({"position": "Round"}),
    );
    let depth = s.doc.undo_labels().len();
    let res = run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "test.thing", "name": "Cut", "props": {"after": {"ref": "Base"}}}),
    );
    let cut: ObjectId = res["id"].as_str().and_then(|i| i.parse().ok()).expect("id");
    assert_eq!(
        s.doc.get(round).and_then(|o| o.props.get("after")),
        Some(&Value::Ref(cut)),
        "Round now builds on Cut"
    );
    assert_eq!(s.doc.undo_labels().len(), depth + 1, "one undo step");
    assert_eq!(s.doc.undo_labels().last(), Some(&"Create Cut"));
    run(&r, &mut s, "core.history.undo", json!({}));
    assert_eq!(
        s.doc.get(round).and_then(|o| o.props.get("after")),
        Some(&Value::Ref(base))
    );
    // Appending at the end (bar at the end) never runs the hooks.
    run(&r, &mut s, "core.rollback.set", json!({"position": "end"}));
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "test.thing", "name": "Tail", "props": {"after": {"ref": "Base"}}}),
    );
    assert_eq!(
        s.doc.get(round).and_then(|o| o.props.get("after")),
        Some(&Value::Ref(base))
    );
}
