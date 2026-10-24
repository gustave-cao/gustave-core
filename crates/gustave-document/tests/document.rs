//! Integration tests of the document model.

use gustave_document::*;
use gustave_units::Quantity;

fn param(name: &str, expr: &str) -> Object {
    Object::new("core.parameter", name).with("value", Value::Expr(expr.into()))
}

fn value_of(doc: &Document, name: &str) -> Option<Value> {
    let o = doc.by_name(name)?;
    doc.outputs(o.id)?.get("value").cloned()
}

#[test]
fn parameters_evaluate_in_dependency_order() {
    let mut doc = Document::new("test");
    doc.transact("params", "test", |tx| {
        // Declared out of order on purpose.
        tx.add(param("total", "width + 2 * margin"))?;
        tx.add(param("width", "100 mm"))?;
        tx.add(param("margin", "5 mm"))?;
        Ok::<_, DocError>(())
    })
    .expect("transaction");
    let report = doc.recompute(&FeatureRegistry::default());
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        value_of(&doc, "total"),
        Some(Value::Quantity(Quantity::mm(110.0)))
    );
}

#[test]
fn incremental_recompute_only_touches_dirty_objects() {
    let mut doc = Document::new("test");
    let reg = FeatureRegistry::default();
    let (a, _) = doc
        .transact("p", "test", |tx| {
            let a = tx.add(param("a", "1 mm"))?;
            let b = tx.add(param("b", "a * 2"))?;
            tx.add(param("unrelated", "3 mm"))?;
            Ok::<_, DocError>((a, b))
        })
        .expect("ok");
    assert_eq!(doc.recompute(&reg).evaluated, 3);
    doc.transact("edit", "test", |tx| {
        tx.set(a, "value", Some(Value::Expr("4 mm".into())))
    })
    .expect("ok");
    let r = doc.recompute(&reg);
    assert_eq!(r.evaluated, 2, "only a and b are recomputed");
    assert_eq!(
        value_of(&doc, "b"),
        Some(Value::Quantity(Quantity::mm(8.0)))
    );
}

#[test]
fn errors_are_explicit_and_block_dependants() {
    let mut doc = Document::new("test");
    doc.transact("p", "test", |tx| {
        tx.add(param("bad", "10 mm + 5 deg"))?;
        tx.add(param("user", "bad * 2"))?;
        Ok::<_, DocError>(())
    })
    .expect("ok");
    let r = doc.recompute(&FeatureRegistry::default());
    assert_eq!(r.errors.len(), 2);
    let bad = doc.by_name("bad").expect("exists").id;
    let user = doc.by_name("user").expect("exists").id;
    assert!(matches!(doc.state(bad), ObjectState::Error(_)));
    assert!(matches!(doc.state(user), ObjectState::Blocked(_)));
}

#[test]
fn cycles_are_reported() {
    let mut doc = Document::new("test");
    doc.transact("p", "test", |tx| {
        tx.add(param("x", "y + 1 mm"))?;
        tx.add(param("y", "x + 1 mm"))?;
        Ok::<_, DocError>(())
    })
    .expect("ok");
    let r = doc.recompute(&FeatureRegistry::default());
    assert_eq!(r.errors.len(), 2);
    assert!(r.errors[0].1.is(codes::OBJECT_CYCLE), "{:?}", r.errors);
}

#[test]
fn expected_unit_is_checked() {
    let mut doc = Document::new("test");
    doc.transact("p", "test", |tx| {
        tx.add(param("angle", "30 mm").with("unit", Value::Text("deg".into())))
    })
    .expect("ok");
    let r = doc.recompute(&FeatureRegistry::default());
    assert_eq!(r.errors.len(), 1);
    assert!(
        r.errors[0].1.is(codes::PARAM_UNIT_MISMATCH),
        "{:?}",
        r.errors
    );
}

#[test]
fn undo_redo_roundtrip() {
    let mut doc = Document::new("test");
    let empty = doc.clone();
    let id = doc
        .transact("add", "test", |tx| tx.add(param("a", "1 mm")))
        .expect("ok");
    let after_add = doc.clone();
    doc.transact("edit", "test", |tx| {
        tx.set(id, "value", Some(Value::Expr("2 mm".into())))?;
        tx.rename(id, "alpha")
    })
    .expect("ok");
    let after_edit = doc.clone();
    assert_eq!(doc.undo_labels(), vec!["add", "edit"]);

    assert_eq!(doc.undo().expect("undo"), "edit");
    assert_eq!(doc, after_add);
    assert_eq!(doc.undo().expect("undo"), "add");
    assert_eq!(doc, empty);
    assert!(doc.undo().is_err());
    doc.redo().expect("redo");
    doc.redo().expect("redo");
    assert_eq!(doc, after_edit);
}

#[test]
fn failed_transaction_rolls_back() {
    let mut doc = Document::new("test");
    doc.transact("a", "test", |tx| tx.add(param("a", "1 mm")))
        .expect("ok");
    let before = doc.clone();
    let r = doc.transact("bad", "test", |tx| {
        tx.add(param("b", "2 mm"))?;
        tx.add(param("a", "3 mm")) // duplicate name → whole transaction rolled back
    });
    assert!(matches!(r, Err(DocError::DuplicateName(_))));
    assert_eq!(doc, before);
    assert_eq!(doc.undo_labels(), vec!["a"]);
}

#[test]
fn rename_rewrites_expressions() {
    let mut doc = Document::new("test");
    let a = doc
        .transact("p", "test", |tx| {
            let a = tx.add(param("a", "1 mm"))?;
            tx.add(param("b", "a * 2 + a"))?;
            Ok::<_, DocError>(a)
        })
        .expect("ok");
    doc.transact("rename", "test", |tx| tx.rename(a, "length"))
        .expect("ok");
    let b = doc.by_name("b").expect("b");
    let Some(Value::Expr(src)) = b.props.get("value") else {
        panic!("expr expected")
    };
    assert!(src.contains("length") && !src.contains(" a "), "got {src}");
    let r = doc.recompute(&FeatureRegistry::default());
    assert!(r.errors.is_empty());
    assert_eq!(
        value_of(&doc, "b"),
        Some(Value::Quantity(Quantity::mm(3.0)))
    );
}

#[test]
fn cannot_remove_used_object() {
    let mut doc = Document::new("test");
    let a = doc
        .transact("p", "test", |tx| {
            let a = tx.add(param("a", "1 mm"))?;
            tx.add(param("b", "a"))?;
            Ok::<_, DocError>(a)
        })
        .expect("ok");
    let r = doc.transact("rm", "test", |tx| tx.remove(a));
    assert!(matches!(r, Err(DocError::InUse { .. })));
}

#[test]
fn invalid_names_rejected() {
    let mut doc = Document::new("test");
    for bad in ["", "1abc", "a b", "a.b", "a-b"] {
        let r = doc.transact("p", "test", |tx| tx.add(param(bad, "1")));
        assert!(matches!(r, Err(DocError::InvalidName(_))), "{bad}");
    }
}

#[test]
fn reserved_names_rejected() {
    // R-012 : unités de longueur et d'angle, constantes, mots-clés et fonctions.
    let mut doc = Document::new("test");
    let h = doc
        .transact("p", "test", |tx| tx.add(param("h", "20 mm")))
        .expect("ok");
    for bad in [
        "pi", "mm", "in", "deg", "rad", "sin", "sqrt", "and", "true", "m",
    ] {
        let r = doc.transact("p", "test", |tx| tx.add(param(bad, "1")));
        assert!(matches!(r, Err(DocError::InvalidName(_))), "{bad}");
        let r = doc.transact("rename", "test", |tx| tx.rename(h, bad));
        assert!(matches!(r, Err(DocError::InvalidName(_))), "{bad}");
        assert!(doc.by_name("h").is_some());
    }
    // Courants dans les tables de paramètres : restent permis.
    for ok in ["h2", "L", "t", "N", "épaisseur", "pitch"] {
        doc.transact("p", "test", |tx| tx.add(param(ok, "1")))
            .unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
}

#[test]
fn rename_rewrites_sub_element_paths_in_one_undo_step() {
    // R-005 : les sélections persistantes (`Extrude1/end`) suivent le renommage.
    let mut doc = Document::new("test");
    let ex = doc
        .transact("p", "test", |tx| {
            let ex = tx.add(Object::new("t.feature", "Extrude1"))?;
            tx.add(Object::new("t.feature", "Extrude10"))?;
            tx.add(
                Object::new("t.fillet", "Fillet1")
                    .with(
                        "edges",
                        Value::Json(serde_json::json!([
                            {"select": "edge", "id": "Extrude1/end & Extrude1/side[2:5]"},
                            {"select": "edge", "id": "Extrude10/end & Extrude10/side[0:1]"}
                        ])),
                    )
                    .with("face", Value::Text("Extrude1/start".into()))
                    .with(
                        "faces",
                        Value::List(vec![
                            Value::Text("Extrude1/side[2:5]".into()),
                            Value::Text("Extrude1".into()),
                            Value::Text("MyExtrude1/end".into()),
                        ]),
                    )
                    .with("axis", Value::Text("Extrude1.frame".into())),
            )?;
            Ok::<_, DocError>(ex)
        })
        .expect("ok");
    doc.transact("rename", "test", |tx| tx.rename(ex, "Plaque"))
        .expect("ok");
    let f = doc.by_name("Fillet1").expect("fillet");
    assert_eq!(
        f.props.get("edges"),
        Some(&Value::Json(serde_json::json!([
            {"select": "edge", "id": "Plaque/end & Plaque/side[2:5]"},
            {"select": "edge", "id": "Extrude10/end & Extrude10/side[0:1]"}
        ])))
    );
    assert_eq!(
        f.props.get("face"),
        Some(&Value::Text("Plaque/start".into()))
    );
    assert_eq!(
        f.props.get("faces"),
        Some(&Value::List(vec![
            Value::Text("Plaque/side[2:5]".into()),
            Value::Text("Extrude1".into()),
            Value::Text("MyExtrude1/end".into()),
        ]))
    );
    assert_eq!(
        f.props.get("axis"),
        Some(&Value::Text("Plaque.frame".into()))
    );
    doc.undo().expect("undo");
    let f = doc.by_name("Fillet1").expect("fillet");
    assert_eq!(
        f.props.get("face"),
        Some(&Value::Text("Extrude1/start".into()))
    );
    assert!(doc.by_name("Extrude1").is_some());
}

#[test]
fn generic_objects_evaluate_their_expressions() {
    let mut doc = Document::new("test");
    doc.transact("p", "test", |tx| {
        tx.add(param("w", "40 mm"))?;
        tx.add(
            Object::new("design.box", "Box1")
                .with("width", Value::Expr("w".into()))
                .with("height", Value::Quantity(Quantity::mm(10.0)))
                .with("label", Value::Text("box".into())),
        )?;
        tx.add(param("area", "Box1.width * Box1.height"))?;
        Ok::<_, DocError>(())
    })
    .expect("ok");
    let r = doc.recompute(&FeatureRegistry::default());
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    let area = value_of(&doc, "area")
        .and_then(|v| v.as_quantity())
        .expect("quantity");
    assert_eq!(area.dimension(), gustave_units::Dimension::AREA);
    assert!((area.base_value() - 400.0).abs() < 1e-9);
}

#[test]
fn large_documents_recompute_correctly_in_parallel() {
    let mut doc = Document::new("big");
    doc.transact("p", "test", |tx| {
        tx.add(param("base", "1 mm"))?;
        for i in 0..2000 {
            // Wide level (independent) + a few chained ones.
            tx.add(param(&format!("w{i}"), &format!("base * {i}")))?;
        }
        tx.add(param("sum", "w10 + w20 + w1999"))?;
        Ok::<_, DocError>(())
    })
    .expect("ok");
    let r = doc.recompute(&FeatureRegistry::default());
    assert!(r.errors.is_empty());
    assert_eq!(r.evaluated, 2002);
    assert_eq!(
        value_of(&doc, "sum"),
        Some(Value::Quantity(Quantity::mm(2029.0)))
    );
}

#[test]
fn grouped_transactions_are_one_undo_step() {
    let mut doc = Document::new("t");
    doc.transact("first", "test", |t| t.add(param("a", "1 mm")).map(|_| ()))
        .expect("first");
    doc.undo().expect("undo");
    assert_eq!(doc.redo_labels(), ["first"]);
    let mark = doc.begin_group();
    doc.transact("x", "test", |t| t.add(param("x", "1 mm")).map(|_| ()))
        .expect("x");
    // Nested group, merged into the outer one.
    let inner = doc.begin_group();
    doc.transact("y", "test", |t| t.add(param("y", "x * 2")).map(|_| ()))
        .expect("y");
    assert!(matches!(doc.undo(), Err(DocError::Group(_))));
    assert_eq!(doc.commit_group(inner, "inner", "test").expect("inner"), 1);
    assert_eq!(
        doc.redo_labels(),
        ["first"],
        "redo kept while the group is open"
    );
    assert_eq!(doc.commit_group(mark, "both", "test").expect("commit"), 2);
    assert_eq!(doc.undo_labels(), ["both"]);
    assert!(doc.redo_labels().is_empty());
    assert_eq!(doc.undo().expect("undo"), "both");
    assert!(doc.is_empty());
    doc.redo().expect("redo");
    assert_eq!(doc.len(), 2);
}

#[test]
fn aborted_group_rolls_everything_back() {
    let mut doc = Document::new("t");
    doc.transact("a", "test", |t| t.add(param("a", "1 mm")).map(|_| ()))
        .expect("a");
    let before = doc.clone();
    let r: Result<(), DocError> = doc.group("g", "test", |d| {
        d.transact("b", "test", |t| t.add(param("b", "2 mm")).map(|_| ()))?;
        let a = d.by_name("a").expect("a").id;
        d.transact("rename", "test", |t| t.rename(a, "c"))?;
        Err(DocError::NameNotFound("boom".into()))
    });
    assert!(r.is_err());
    assert_eq!(doc, before);
    assert_eq!(doc.undo_labels(), ["a"]);
    // Out-of-order close is refused.
    let outer = doc.begin_group();
    let inner = doc.begin_group();
    assert!(matches!(doc.abort_group(outer), Err(DocError::Group(_))));
    doc.abort_group(inner).expect("inner");
    doc.abort_group(outer).expect("outer");
    assert!(!doc.in_group());
}

/// Feature that tolerates a failed `base` input (revue R-801) : it reads the value of
/// `base` when present, else falls back on zero.
struct Tolerant;

impl Feature for Tolerant {
    fn kind(&self) -> &'static str {
        "test.tolerant"
    }
    fn evaluate(&self, ctx: &EvalContext<'_>, o: &Object) -> Result<Outputs, Fault> {
        let v = match o.props.get("base") {
            Some(Value::Ref(id)) => ctx.output(*id, "value").cloned(),
            _ => None,
        };
        let mut out = Outputs::new();
        out.insert(
            "value".into(),
            v.unwrap_or(Value::Quantity(Quantity::mm(0.0))),
        );
        Ok(out)
    }
    fn passes_failed_input(&self, _: &Document, o: &Object, input: ObjectId) -> bool {
        matches!(o.props.get("base"), Some(Value::Ref(id)) if *id == input)
    }
}

#[test]
fn a_feature_may_pass_a_failed_input_instead_of_being_blocked() {
    let mut doc = Document::new("test");
    let mut reg = FeatureRegistry::default();
    reg.register(Tolerant);
    let bad = param("bad", "10 mm + 5 deg");
    let other = param("other", "bad * 2");
    let (bad_id, other_id) = (bad.id, other.id);
    let tolerant = Object::new("test.tolerant", "tolerant")
        .with("base", Value::Ref(bad_id))
        .with("unused", Value::Ref(other_id));
    let tid = tolerant.id;
    doc.transact("p", "test", |tx| {
        tx.add(bad)?;
        tx.add(other)?;
        tx.add(tolerant)?;
        Ok::<_, DocError>(())
    })
    .expect("ok");
    let r = doc.recompute(&reg);
    // `other` really needs `bad`: blocked. `tolerant` passes `bad` but also uses the
    // blocked `other`, which it does not tolerate: blocked by `other`.
    assert!(matches!(doc.state(other_id), ObjectState::Blocked(_)));
    assert!(
        matches!(doc.state(tid), ObjectState::Blocked(ref f) if f.param_str("input") == Some("other")),
        "{:?}",
        doc.state(tid)
    );
    assert_eq!(r.errors.len(), 3);
    doc.transact("t", "test", |tx| tx.set(tid, "unused", None))
        .expect("ok");
    let r = doc.recompute(&reg);
    assert_eq!(r.errors.len(), 2, "{:?}", r.errors);
    assert_eq!(doc.state(tid), ObjectState::Ok);
    assert_eq!(
        value_of(&doc, "tolerant"),
        Some(Value::Quantity(Quantity::mm(0.0)))
    );
}

#[test]
fn deferred_dependants_keep_their_outputs_until_released() {
    // Revue R-115 : l'aval d'un objet en cours d'édition n'est pas recalculé.
    let mut doc = Document::new("test");
    let reg = FeatureRegistry::default();
    let a = param("a", "2 mm");
    let aid = a.id;
    doc.transact("p", "test", |tx| {
        tx.add(a)?;
        tx.add(param("b", "a * 2"))?;
        tx.add(param("c", "b + 1 mm"))?;
        tx.add(param("free", "1 mm"))?;
        Ok::<_, DocError>(())
    })
    .expect("ok");
    doc.recompute(&reg);
    doc.defer_dependants(Some(aid));
    assert_eq!(doc.deferred_objects().len(), 2);
    doc.transact("e", "test", |tx| {
        tx.set(aid, "value", Some(Value::Expr("1 mm + 1 deg".into())))
    })
    .expect("ok");
    let r = doc.recompute(&reg);
    assert_eq!(r.errors.len(), 1, "only `a` itself: {:?}", r.errors);
    let b = doc.by_name("b").expect("b").id;
    assert_eq!(doc.state(b), ObjectState::Dirty);
    assert_eq!(
        value_of(&doc, "b"),
        Some(Value::Quantity(Quantity::mm(4.0)))
    );
    doc.transact("e", "test", |tx| {
        tx.set(aid, "value", Some(Value::Expr("3 mm".into())))
    })
    .expect("ok");
    doc.recompute(&reg);
    assert_eq!(
        value_of(&doc, "c"),
        Some(Value::Quantity(Quantity::mm(5.0)))
    );
    doc.defer_dependants(None);
    let r = doc.recompute(&reg);
    assert_eq!(r.evaluated, 2);
    assert_eq!(
        value_of(&doc, "c"),
        Some(Value::Quantity(Quantity::mm(7.0)))
    );
}

struct Guarded;

impl Feature for Guarded {
    fn kind(&self) -> &'static str {
        "test.guarded"
    }
    fn evaluate(&self, _: &EvalContext<'_>, _: &Object) -> Result<Outputs, Fault> {
        Ok(Outputs::new())
    }
    fn before_delete(&self, _: &Document, o: &Object, plan: &mut DeletePlan) {
        if o.props.contains_key("locked") {
            plan.veto(format!("{} is locked", o.name));
        }
    }
}

#[test]
fn deletion_hooks_veto_and_cascade() {
    let mut doc = Document::new("t");
    let (locked, free, note, other) = (
        Object::new("test.guarded", "L").with("locked", Value::Bool(true)),
        Object::new("test.guarded", "F"),
        Object::new("test.note", "N").with("about", Value::Text("F".into())),
        Object::new("test.other", "O").with("tag", Value::Text("F".into())),
    );
    let (lid, fid, nid, oid) = (locked.id, free.id, note.id, other.id);
    doc.transact("add", "test", |t| {
        for o in [locked, free, note, other] {
            t.add(o)?;
        }
        Ok::<_, DocError>(())
    })
    .expect("add");
    let mut f = FeatureRegistry::default();
    f.register(Guarded);
    // Notes follow the object they are about; tags are cleared.
    f.add_delete_hook("notes", |d, o, plan| {
        for n in d.objects() {
            if n.props.get("about") == Some(&Value::Text(o.name.clone())) {
                plan.also_remove(n.id);
            }
            if n.props.get("tag") == Some(&Value::Text(o.name.clone())) {
                plan.also_set(n.id, "tag", None);
            }
        }
    });
    f.add_delete_hook("never", |_, o, plan| {
        if o.name == "L" {
            plan.veto("L is referenced by a drawing");
        }
    });
    assert_eq!(f.delete_hooks(), ["notes", "never"]);

    let plan = f.plan_delete(&doc, lid).expect("plan");
    let err = doc
        .transact("del", "test", |t| t.remove_planned(&plan))
        .expect_err("vetoed");
    assert_eq!(
        err.to_string(),
        "cannot delete `L`: L is locked; L is referenced by a drawing"
    );

    let plan = f.plan_delete(&doc, fid).expect("plan");
    assert_eq!(plan.removed(), [fid, nid]);
    let removed = doc
        .transact("del", "test", |t| t.remove_planned(&plan))
        .expect("deleted");
    assert_eq!(removed.len(), 2);
    assert!(doc.get(fid).is_none() && doc.get(nid).is_none());
    assert!(!doc.get(oid).expect("O").props.contains_key("tag"));
    doc.undo().expect("one undo step");
    assert!(doc.get(nid).is_some());
}
