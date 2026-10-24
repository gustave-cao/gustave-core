//! Parameter table (doc 17, E-21 / E-22): usages, rename, delete, create from a value,
//! problems in plain language.

use gustave_api::{ExecOptions, Policy, Registry, Session, default_registry};
use gustave_document::{Document, codes};
use serde_json::{Value as J, json};

fn session() -> Session {
    Session::new(Document::new("t"), "cli").with_policy(Policy::TRUSTED)
}

fn run(r: &Registry, s: &mut Session, op: &str, p: J) -> J {
    r.execute(s, op, p, ExecOptions::default())
        .unwrap_or_else(|e| panic!("{op}: {e}"))
        .result
}

fn fails(r: &Registry, s: &mut Session, op: &str, p: J) -> String {
    fails_with(r, s, op, p).to_string()
}

/// The error itself, to test its code (ADR-0021: never decide on the text).
fn fails_with(r: &Registry, s: &mut Session, op: &str, p: J) -> gustave_api::OpError {
    match r.execute(s, op, p, ExecOptions::default()) {
        Ok(res) => panic!("{op} should fail: {}", res.result),
        Err(e) => e,
    }
}

fn setup(r: &Registry, s: &mut Session) {
    run(
        r,
        s,
        "core.parameter.set",
        json!({"name": "L", "value": "80 mm", "unit": "mm"}),
    );
    run(
        r,
        s,
        "core.parameter.set",
        json!({"name": "half", "value": "L / 2 + 3 mm"}),
    );
    run(
        r,
        s,
        "core.object.create",
        json!({"kind": "design.box", "name": "Box1", "props": {"w": "= L * 2", "h": "10 mm"}}),
    );
}

fn row<'a>(table: &'a J, name: &str) -> &'a J {
    table["parameters"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["name"] == name))
        .unwrap_or_else(|| panic!("no row {name}: {table}"))
}

#[test]
fn table_lists_values_and_users_down_to_the_property() {
    let r = default_registry();
    let mut s = session();
    setup(&r, &mut s);
    let t = run(&r, &mut s, "core.parameter.list", json!({}));
    let l = row(&t, "L");
    assert_eq!(l["value"], "80 mm");
    assert_eq!(l["expression"], "80 mm");
    let labels: Vec<&str> = l["used_by"]
        .as_array()
        .expect("users")
        .iter()
        .map(|u| u["label"].as_str().expect("label"))
        .collect();
    assert_eq!(labels, ["half.value", "Box1.w"]);
    assert_eq!(l["used_by"][0]["role"], "parameter");
    assert_eq!(l["used_by"][1]["role"], "feature");
    assert_eq!(row(&t, "half")["uses"], json!(["L"]));
    assert_eq!(t["problems"], 0);
}

#[test]
fn problems_are_explained_in_plain_language() {
    let r = default_registry();
    let mut s = session();
    setup(&r, &mut s);
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "bad", "value": "Lenght * 2"}),
    );
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "mix", "value": "L + 30 deg"}),
    );
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "a", "value": "b + 1 mm"}),
    );
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "b", "value": "a + 1 mm"}),
    );
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "ang", "value": "5 mm", "unit": "deg"}),
    );
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "user", "value": "bad + 1"}),
    );
    let t = run(&r, &mut s, "core.parameter.list", json!({}));
    let p = |n: &str| row(&t, n)["problem"].clone();
    assert_eq!(p("bad")["kind"], "unknown_name");
    assert!(
        p("bad")["message"]
            .as_str()
            .expect("msg")
            .contains("did you mean `L`")
            || p("bad")["message"]
                .as_str()
                .expect("msg")
                .contains("unknown name `Lenght`"),
        "{}",
        p("bad")
    );
    assert_eq!(p("mix")["kind"], "units");
    assert!(
        p("mix")["message"]
            .as_str()
            .expect("msg")
            .contains("a length and an angle"),
        "{}",
        p("mix")
    );
    assert_eq!(p("a")["kind"], "cycle");
    assert_eq!(p("b")["kind"], "cycle");
    assert_eq!(p("ang")["kind"], "units");
    assert_eq!(p("user")["kind"], "input_error");
    assert_eq!(t["problems"], 6);
}

#[test]
fn rename_rewrites_every_expression_in_one_step() {
    let r = default_registry();
    let mut s = session();
    setup(&r, &mut s);
    let n = s.doc.undo_labels().len();
    let res = run(
        &r,
        &mut s,
        "core.parameter.rename",
        json!({"name": "L", "new_name": "length"}),
    );
    assert_eq!(res["rewritten"].as_array().map(Vec::len), Some(2), "{res}");
    assert_eq!(res["rewritten"][1]["expression"], "length * 2");
    assert_eq!(s.doc.undo_labels().len(), n + 1);
    let ev = run(
        &r,
        &mut s,
        "core.expr.evaluate",
        json!({"expression": "half"}),
    );
    assert_eq!(ev["value"], "43 mm");
    // A name already used is refused.
    let e = fails_with(
        &r,
        &mut s,
        "core.parameter.rename",
        json!({"name": "length", "new_name": "half"}),
    );
    assert!(e.is(codes::DOC_DUPLICATE_NAME), "{e}");
    assert_eq!(e.fault().param_str("name"), Some("half"), "{e}");
}

// R-012 : les mots du langage d'expression (unités, constantes, fonctions) sont refusés
// comme noms ; rien n'est modifié.
#[test]
fn reserved_names_are_refused_and_nothing_changes() {
    let r = default_registry();
    let mut s = session();
    setup(&r, &mut s);
    let n = s.doc.undo_labels().len();
    for bad in ["pi", "mm", "in", "deg", "sin", "true"] {
        let e = fails_with(
            &r,
            &mut s,
            "core.parameter.rename",
            json!({"name": "L", "new_name": bad}),
        );
        assert!(e.is(codes::DOC_INVALID_NAME), "{bad}: {e}");
        let e = fails_with(
            &r,
            &mut s,
            "core.parameter.set",
            json!({"name": bad, "value": "5 mm"}),
        );
        assert!(e.is(codes::DOC_INVALID_NAME), "{bad}: {e}");
        let e = fails_with(
            &r,
            &mut s,
            "core.object.rename",
            json!({"object": "Box1", "name": bad}),
        );
        assert!(e.is(codes::DOC_INVALID_NAME), "{bad}: {e}");
        assert_eq!(e.fault().param_str("name"), Some(bad), "{e}");
    }
    assert_eq!(s.doc.undo_labels().len(), n);
    let half = s.doc.by_name("half").expect("half");
    assert_eq!(
        half.props.get("value"),
        Some(&gustave_document::Value::Expr("L / 2 + 3 mm".into()))
    );
}

#[test]
fn deleting_a_used_parameter_lists_users_or_replaces_by_value() {
    let r = default_registry();
    let mut s = session();
    setup(&r, &mut s);
    let e = fails(&r, &mut s, "core.parameter.delete", json!({"name": "L"}));
    assert!(e.contains("`half.value`") && e.contains("`Box1.w`"), "{e}");
    let n = s.doc.undo_labels().len();
    let res = run(
        &r,
        &mut s,
        "core.parameter.delete",
        json!({"name": "L", "replace_with_value": true}),
    );
    assert_eq!(res["replaced"][0]["expression"], "80 mm / 2 + 3 mm");
    assert_eq!(res["replaced"][1]["expression"], "80 mm * 2");
    assert_eq!(s.doc.undo_labels().len(), n + 1);
    assert!(s.doc.by_name("L").is_none());
    let ev = run(
        &r,
        &mut s,
        "core.expr.evaluate",
        json!({"expression": "Box1.w"}),
    );
    assert_eq!(ev["value"], "160 mm");
    run(&r, &mut s, "core.history.undo", json!({}));
    assert!(s.doc.by_name("L").is_some());
    // Unused: deleted directly.
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "spare", "value": "1 mm"}),
    );
    let res = run(
        &r,
        &mut s,
        "core.parameter.delete",
        json!({"name": "spare"}),
    );
    assert_eq!(res["deleted"], "spare");
}

#[test]
fn create_from_a_value_links_the_property() {
    let r = default_registry();
    let mut s = session();
    setup(&r, &mut s);
    let res = run(
        &r,
        &mut s,
        "core.parameter.create_from",
        json!({"object": "Box1", "key": "h"}),
    );
    assert_eq!(res["parameter"], "Length1");
    assert_eq!(res["expression"], "10 mm");
    assert_eq!(res["created"][0]["kind"], "core.parameter");
    let o = s.doc.by_name("Box1").expect("box");
    assert_eq!(
        o.props["h"],
        gustave_document::Value::Expr("Length1".into())
    );
    let unit = &s.doc.by_name("Length1").expect("param").props["unit"];
    assert_eq!(unit, &gustave_document::Value::Text("mm".into()));
    // Expressions move into the parameter.
    let res = run(
        &r,
        &mut s,
        "core.parameter.create_from",
        json!({"object": "Box1", "key": "w", "name": "width"}),
    );
    assert_eq!(res["expression"], "L * 2");
    let ev = run(
        &r,
        &mut s,
        "core.expr.evaluate",
        json!({"expression": "Box1.w"}),
    );
    assert_eq!(ev["value"], "160 mm");
    // Already linked: refused.
    let e = fails(
        &r,
        &mut s,
        "core.parameter.create_from",
        json!({"object": "Box1", "key": "w"}),
    );
    assert!(e.contains("already linked to parameter `width`"), "{e}");
    // One undo step removes the parameter and restores the value.
    run(&r, &mut s, "core.history.undo", json!({}));
    assert!(s.doc.by_name("width").is_none());
    assert_eq!(
        s.doc.by_name("Box1").expect("box").props["w"],
        gustave_document::Value::Expr("L * 2".into())
    );
}
