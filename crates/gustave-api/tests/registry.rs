//! Registry behaviour: batches, interactive previews, created ids, deletion hooks.

use gustave_api::{
    BATCH_OP, Created, ExecOptions, OpError, Policy, Registry, Risk, Session, default_registry,
};
use gustave_document::{Document, Value};
use serde_json::json;

fn session(origin: &str) -> Session {
    Session::new(Document::new("t"), origin)
}

fn run(r: &Registry, s: &mut Session, op: &str, p: serde_json::Value) -> serde_json::Value {
    r.execute(s, op, p, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{op}: {e}"))
        .result
}

#[test]
fn batch_is_one_undo_step_with_one_audit_entry() {
    let r = default_registry();
    let mut s = session("cli");
    let res = r
        .batch(
            &mut s,
            Some("Plate size"),
            &[
                (
                    "core.parameter.set",
                    json!({"name": "width", "value": "80 mm"}),
                ),
                (
                    "core.parameter.set",
                    json!({"name": "half", "value": "width / 2"}),
                ),
                (
                    "core.object.create",
                    json!({"kind": "design.box", "props": {"w": "= half"}}),
                ),
            ],
            ExecOptions::default(),
        )
        .expect("batch");
    assert!(res.errors.is_empty(), "{:?}", res.errors);
    assert_eq!(s.doc.undo_labels(), ["Plate size"]);
    assert_eq!(s.audit.len(), 1);
    assert_eq!(s.audit[0].op, BATCH_OP);
    assert_eq!(res.result["steps"].as_array().map(Vec::len), Some(3));
    // Uniform created list: two parameters and the box, in order.
    let kinds: Vec<&str> = res.created.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["core.parameter", "core.parameter", "design.box"]);
    assert_eq!(res.result["created"].as_array().map(Vec::len), Some(3));
    let ev = run(
        &r,
        &mut s,
        "core.expr.evaluate",
        json!({"expression": "Box1.w"}),
    );
    assert_eq!(ev["value"], "40 mm");
    run(&r, &mut s, "core.history.undo", json!({}));
    assert!(s.doc.is_empty());
}

#[test]
fn failing_batch_applies_nothing() {
    let r = default_registry();
    let mut s = session("cli");
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "a", "value": "1 mm"}),
    );
    let before = s.doc.clone();
    let err = r
        .batch(
            &mut s,
            None,
            &[
                ("core.parameter.set", json!({"name": "b", "value": "2 mm"})),
                ("core.object.rename", json!({"object": "nope", "name": "x"})),
            ],
            ExecOptions::default(),
        )
        .expect_err("step 1 fails");
    assert!(
        err.to_string().contains("step 1 (`core.object.rename`)"),
        "{err}"
    );
    assert_eq!(s.doc, before);
    assert_eq!(s.doc.undo_labels(), before.undo_labels());
    assert!(s.audit.last().is_some_and(|a| a.outcome != "ok"));

    // Invalid batches.
    for steps in [
        json!([]),
        json!([{"op": "core.batch", "params": {"steps": []}}]),
        json!([{"op": "core.history.undo"}]),
    ] {
        let e = r
            .execute(
                &mut s,
                BATCH_OP,
                json!({"steps": steps}),
                ExecOptions::default(),
            )
            .expect_err("invalid");
        assert!(matches!(e, OpError::InvalidParams { .. }), "{e}");
    }
    let e = r
        .execute(
            &mut s,
            BATCH_OP,
            json!({"steps": [{"op": "nope.op"}]}),
            ExecOptions::default(),
        )
        .expect_err("unknown");
    assert!(matches!(e, OpError::UnknownOperation(_)));
}

#[test]
fn batch_checks_every_step_against_the_policy() {
    let r = default_registry();
    let mut s = session("ai:test");
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "a", "value": "1 mm"}),
    );
    let steps = json!({"steps": [
        {"op": "core.parameter.set", "params": {"name": "b", "value": "2 mm"}},
        {"op": "core.object.delete", "params": {"object": "a"}}
    ]});
    let e = r
        .execute(&mut s, BATCH_OP, steps.clone(), ExecOptions::default())
        .expect_err("destructive step needs confirmation");
    assert!(
        matches!(&e, OpError::PermissionDenied { op, risk: Risk::Destructive } if op.contains("core.object.delete")),
        "{e}"
    );
    assert!(s.doc.by_name("b").is_none());
    let res = r
        .execute(
            &mut s,
            BATCH_OP,
            steps,
            ExecOptions {
                confirmed: true,
                ..ExecOptions::default()
            },
        )
        .expect("confirmed");
    assert_eq!(res.result["steps"][1]["deleted"], json!(["a"]));
    assert_eq!(s.audit.last().map(|a| a.risk), Some(Risk::Destructive));
    let mut ro = session("cli").with_policy(Policy::READ_ONLY);
    assert!(
        r.batch(
            &mut ro,
            None,
            &[("core.parameter.set", json!({"name": "x", "value": "1"}))],
            ExecOptions::default()
        )
        .is_err()
    );
}

#[test]
fn batch_steps_reuse_earlier_results_and_preview() {
    let r = default_registry();
    let mut s = session("cli");
    let p = json!({"steps": [
        {"op": "core.object.create", "params": {"kind": "test.thing", "name": "T"}},
        {"op": "core.property.set", "params": {"object": {"$from": "0/id"}, "key": "k", "value": 3}}
    ]});
    let (res, doc) = r.preview(&mut s, BATCH_OP, p.clone()).expect("preview");
    assert!(res.dry_run && !res.changes.is_empty());
    assert_eq!(res.created.len(), 1);
    assert!(s.doc.is_empty(), "preview applies nothing");
    assert_eq!(
        doc.by_name("T").and_then(|o| o.props.get("k")).cloned(),
        Some(Value::Int(3))
    );
    run(&r, &mut s, BATCH_OP, p);
    assert_eq!(s.doc.undo_labels().len(), 1);
    let bad = json!({"steps": [{"op": "core.property.set", "params": {"object": {"$from": "0/id"}, "key": "k", "value": 1}}]});
    assert!(
        r.execute(&mut s, BATCH_OP, bad, ExecOptions::default())
            .is_err()
    );
}

#[test]
fn interactive_previews_are_coalesced_for_the_gui_only() {
    let r = default_registry();
    for (origin, expected) in [("gui", 1), ("ai:test", 5), ("mcp", 5), ("cli", 5)] {
        let mut s = session(origin);
        for i in 0..5 {
            r.preview_interactive(
                &mut s,
                "core.parameter.set",
                json!({"name": "w", "value": format!("{i} mm")}),
            )
            .expect("preview");
        }
        assert_eq!(s.audit.len(), expected, "{origin}");
        assert!(s.audit.iter().all(|a| a.dry_run && a.interactive));
        if expected == 1 {
            assert_eq!(s.audit[0].repeat, 4);
            assert_eq!(s.audit[0].params["value"], "4 mm", "last params kept");
        }
        // A commit and plain previews are always separate entries.
        run(
            &r,
            &mut s,
            "core.parameter.set",
            json!({"name": "w", "value": "1 mm"}),
        );
        r.preview(
            &mut s,
            "core.parameter.set",
            json!({"name": "w", "value": "2 mm"}),
        )
        .expect("preview");
        r.preview(
            &mut s,
            "core.parameter.set",
            json!({"name": "w", "value": "3 mm"}),
        )
        .expect("preview");
        assert_eq!(s.audit.len(), expected + 3, "{origin}");
    }
    // Policy still applies to interactive previews.
    let mut s = session("gui").with_policy(Policy::READ_ONLY);
    assert!(
        r.preview_interactive(
            &mut s,
            "core.parameter.set",
            json!({"name": "w", "value": "1"})
        )
        .is_err()
    );
    assert_eq!(s.audit.len(), 1);
}

#[test]
fn created_objects_are_reported_uniformly() {
    let r = default_registry();
    let mut s = session("cli");
    let res = r
        .execute(
            &mut s,
            "core.object.create",
            json!({"kind": "design.box", "name": "B"}),
            ExecOptions::default(),
        )
        .expect("create");
    let id = s.doc.by_name("B").expect("B").id;
    assert_eq!(
        res.created,
        vec![Created::object_parts("design.box", id, "B")]
    );
    assert_eq!(res.result["id"], id.to_string(), "legacy field kept");
    let res = r
        .execute(
            &mut s,
            "core.parameter.set",
            json!({"name": "p", "value": "1 mm"}),
            ExecOptions::default(),
        )
        .expect("param");
    assert_eq!(res.created.len(), 1);
    let res = r
        .execute(
            &mut s,
            "core.parameter.set",
            json!({"name": "p", "value": "2 mm"}),
            ExecOptions::default(),
        )
        .expect("param");
    assert!(res.created.is_empty(), "updating creates nothing");
}

#[test]
fn delete_goes_through_the_hooks() {
    let r = default_registry();
    let mut s = session("cli").with_policy(Policy::TRUSTED);
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "t.a", "name": "A"}),
    );
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "t.note", "name": "N", "props": {"on": {"text": "A"}}}),
    );
    run(
        &r,
        &mut s,
        "core.object.create",
        json!({"kind": "t.a", "name": "Keep"}),
    );
    s.features.add_delete_hook("test", |doc, o, plan| {
        if o.name == "Keep" {
            plan.veto("Keep is kept");
        }
        for n in doc.objects() {
            if n.props.get("on") == Some(&Value::Text(o.name.clone())) {
                plan.also_remove(n.id);
            }
        }
    });
    let e = r
        .execute(
            &mut s,
            "core.object.delete",
            json!({"object": "Keep"}),
            ExecOptions::default(),
        )
        .expect_err("vetoed");
    assert_eq!(e.to_string(), "cannot delete `Keep`: Keep is kept");
    let res = r
        .execute(
            &mut s,
            "core.object.delete",
            json!({"object": "A"}),
            ExecOptions::default(),
        )
        .expect("deleted");
    assert_eq!(res.result["deleted"], json!(["A", "N"]));
    assert_eq!(s.doc.len(), 1);
}

#[test]
fn failed_and_successful_previews_are_not_mixed() {
    let r = default_registry();
    let mut s = session("gui");
    for v in ["1 mm", "2 mm"] {
        r.preview_interactive(
            &mut s,
            "core.object.rename",
            json!({"object": "nope", "name": v.replace(' ', "")}),
        )
        .expect_err("no object");
    }
    for v in ["1 mm", "2 mm", "3 mm"] {
        r.preview_interactive(
            &mut s,
            "core.parameter.set",
            json!({"name": "w", "value": v}),
        )
        .expect("preview");
    }
    let summary: Vec<(String, u32, bool)> = s
        .audit
        .iter()
        .map(|a| (a.op.clone(), a.repeat, a.outcome == "ok"))
        .collect();
    assert_eq!(summary[0], ("core.object.rename".into(), 1, false));
    assert_eq!(summary[1], ("core.parameter.set".into(), 2, true));
    assert_eq!(summary.len(), 2);
    // A failure after successes starts a new entry.
    r.preview_interactive(
        &mut s,
        "core.parameter.set",
        json!({"name": "w", "value": 3}),
    )
    .expect_err("value must be a string");
    assert_eq!(s.audit.len(), 3);
}

#[test]
fn cancelled_previews_apply_nothing_and_are_not_audited_for_the_gui() {
    let r = default_registry();
    for origin in ["gui", "ai:test"] {
        let mut s = session(origin);
        run(
            &r,
            &mut s,
            "core.parameter.set",
            json!({"name": "a", "value": "1 mm"}),
        );
        let audit = s.audit.len();
        let cancel = gustave_api::CancelToken::new();
        cancel.cancel();
        let out = r.preview_cancellable(
            &mut s,
            "core.parameter.set",
            json!({"name": "b", "value": "2 mm"}),
            true,
            &cancel,
        );
        assert!(matches!(out, Err(OpError::Cancelled(_))), "{out:?}");
        assert!(s.doc.by_name("b").is_none());
        // Human interface: dropped silently; any other origin keeps its audit entry.
        let expected = if origin == "gui" { audit } else { audit + 1 };
        assert_eq!(s.audit.len(), expected, "{origin}");
        // Not cancelled: same result as a plain interactive preview.
        let (res, doc) = r
            .preview_cancellable(
                &mut s,
                "core.parameter.set",
                json!({"name": "b", "value": "2 mm"}),
                true,
                &gustave_api::CancelToken::new(),
            )
            .expect("preview");
        assert!(res.dry_run && doc.by_name("b").is_some());
        assert_eq!(res.changes, ["+ b (core.parameter) added"]);
        assert_eq!(res.created.len(), 1);
    }
}

#[test]
fn try_register_refuses_a_taken_id() {
    let mut r = default_registry();
    let impostor = gustave_api::TypedOp::new(
        "core.object.create",
        "Impostor",
        "Would replace a core operation.",
        Risk::Read,
        vec![],
        |_s, _p: serde_json::Value| Ok(json!({})),
    );
    let e = r.try_register(impostor).expect_err("taken");
    assert!(e.is(gustave_document::codes::PLUGIN_ID_CONFLICT), "{e}");
    assert_eq!(
        r.spec("core.object.create").map(|s| s.title.as_str()),
        Some("Create an object")
    );
    let fresh = gustave_api::TypedOp::new(
        "ext.acme.demo.hello",
        "Hello",
        "A new id.",
        Risk::Read,
        vec![],
        |_s, _p: serde_json::Value| Ok(json!({})),
    );
    r.try_register(fresh).expect("free id");
    assert!(r.spec("ext.acme.demo.hello").is_some());
}

#[test]
fn read_callbacks_run_read_operations_only() {
    let r = default_registry();
    let mut s = session("cli");
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "a", "value": "1 mm"}),
    );
    let list = r
        .run_read(&mut s, "core.object.list", json!({}))
        .expect("read");
    assert_eq!(list.as_array().map(Vec::len), Some(1));
    let e = r
        .run_read(
            &mut s,
            "core.parameter.set",
            json!({"name": "b", "value": "1 mm"}),
        )
        .expect_err("write refused");
    assert!(matches!(e, OpError::PermissionDenied { .. }), "{e}");
    assert_eq!(s.doc.len(), 1);
    assert!(s.audit.len() == 1, "reads are not audited separately");
}
