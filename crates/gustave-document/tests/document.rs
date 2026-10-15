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
    assert!(r.errors[0].1.contains("cycle"));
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
    assert!(r.errors[0].1.contains("expected"));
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
