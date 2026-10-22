//! Index des noms et des dépendances inverses (maintenus par `Document::apply`) et
//! annulation coopérative du recalcul.

use gustave_document::*;
use proptest::prelude::*;
use std::collections::HashMap;

fn param(name: &str, expr: &str) -> Object {
    Object::new("core.parameter", name).with("value", Value::Expr(expr.into()))
}

/// Dependency map computed from scratch, as the document did before the indexes.
fn brute_force_deps(doc: &Document) -> Vec<(ObjectId, Vec<ObjectId>)> {
    let names: HashMap<&str, ObjectId> = doc.objects().map(|o| (o.name.as_str(), o.id)).collect();
    doc.objects()
        .map(|o| {
            let mut deps = o.inputs.clone();
            for v in o.props.values() {
                deps.extend(v.referenced_ids());
                if let Value::Expr(src) = v {
                    if let Ok(e) = gustave_expr::parse(src) {
                        for p in e.references() {
                            let head = p.split('.').next().unwrap_or(&p).to_string();
                            if let Some(id) = names.get(head.as_str()) {
                                deps.push(*id);
                            }
                        }
                    }
                }
            }
            deps.retain(|d| *d != o.id && doc.get(*d).is_some());
            deps.sort();
            deps.dedup();
            (o.id, deps)
        })
        .collect()
}

#[derive(Debug, Clone)]
enum Edit {
    Add(u8, u8),
    Remove(u8),
    Expr(u8, u8),
    Rename(u8, u8),
    Inputs(u8, u8),
    Undo,
    Redo,
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Add(a, b)),
        any::<u8>().prop_map(Edit::Remove),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Expr(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Rename(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Inputs(a, b)),
        Just(Edit::Undo),
        Just(Edit::Redo),
    ]
}

fn nth(doc: &Document, i: u8) -> Option<ObjectId> {
    let n = doc.len();
    (n > 0).then(|| doc.objects().nth(i as usize % n).map(|o| o.id))?
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]
    #[test]
    fn indexes_stay_exact(edits in proptest::collection::vec(edit(), 1..30)) {
        let mut doc = Document::new("t");
        let reg = FeatureRegistry::default();
        for (c, e) in edits.iter().enumerate() {
            let _ = match e.clone() {
                // Les noms cités peuvent ne pas encore exister (`n3` avant sa création).
                Edit::Add(k, r) => doc.transact("add", "t", |t| {
                    t.add(param(&format!("n{}", k % 8), &format!("n{} + 1 mm", r % 8))).map(|_| ())
                }),
                Edit::Remove(i) => match nth(&doc, i) {
                    Some(id) => doc.transact("rm", "t", |t| t.remove(id).map(|_| ())),
                    None => Ok(()),
                },
                Edit::Expr(i, r) => match nth(&doc, i) {
                    Some(id) => doc.transact("set", "t", |t| {
                        t.set(id, "value", Some(Value::Expr(format!("n{} * 2", r % 8))))
                    }),
                    None => Ok(()),
                },
                Edit::Rename(i, k) => match nth(&doc, i) {
                    Some(id) => doc.transact("ren", "t", |t| t.rename(id, &format!("n{}", (k as usize + c) % 8))),
                    None => Ok(()),
                },
                Edit::Inputs(i, k) => match (nth(&doc, i), nth(&doc, k)) {
                    (Some(a), Some(b)) => doc.transact("in", "t", |t| t.set_inputs(a, vec![b])),
                    _ => Ok(()),
                },
                Edit::Undo => doc.undo().map(|_| ()),
                Edit::Redo => doc.redo().map(|_| ()),
            };
            if c % 3 == 0 {
                doc.recompute(&reg);
            }
            let expected = brute_force_deps(&doc);
            let got: Vec<(ObjectId, Vec<ObjectId>)> = doc.dependency_map().into_iter().collect();
            prop_assert_eq!(&got, &expected);
            for (id, _) in &expected {
                let users: Vec<ObjectId> = expected
                    .iter()
                    .filter(|(_, d)| d.contains(id))
                    .map(|(u, _)| *u)
                    .collect();
                prop_assert_eq!(doc.dependants(*id), users);
                let name = &doc.get(*id).expect("object").name;
                prop_assert_eq!(doc.by_name(name).map(|o| o.id), Some(*id));
            }
        }
        // Le recalcul incrémental donne le même résultat qu'un recalcul complet.
        doc.recompute(&reg);
        let mut fresh = doc.clone();
        fresh.mark_all_dirty();
        fresh.recompute(&reg);
        for o in doc.objects() {
            prop_assert_eq!(doc.state(o.id), fresh.state(o.id));
            prop_assert_eq!(doc.outputs(o.id), fresh.outputs(o.id));
        }
    }
}

#[test]
fn cancelled_recompute_leaves_dirty_objects_and_resumes() {
    let mut doc = Document::new("t");
    doc.transact("p", "t", |tx| {
        tx.add(param("a", "1 mm"))?;
        for i in 0..50 {
            let prev = if i == 0 {
                "a".to_string()
            } else {
                format!("p{}", i - 1)
            };
            tx.add(param(&format!("p{i}"), &format!("{prev} + 1 mm")))?;
        }
        Ok::<_, DocError>(())
    })
    .expect("doc");
    let reg = FeatureRegistry::default();
    let cancel = CancelToken::new();
    cancel.cancel();
    let r = doc.recompute_cancellable(&reg, &cancel);
    assert!(r.cancelled);
    assert_eq!(r.evaluated, 0);
    assert!(doc.objects().all(|o| doc.state(o.id) == ObjectState::Dirty));
    // A later pass finishes the work, identical to an uncancelled one.
    let r = doc.recompute_cancellable(&reg, &CancelToken::new());
    assert!(!r.cancelled);
    assert_eq!(r.evaluated, 51);
    let last = doc.by_name("p49").expect("p49").id;
    assert_eq!(
        doc.outputs(last).and_then(|o| o.get("value")).cloned(),
        Some(Value::Quantity(gustave_units::Quantity::mm(51.0)))
    );
    // The report keeps its serialized form when not cancelled.
    let json = serde_json::to_value(&r).expect("json");
    assert!(json.get("cancelled").is_none());
}

#[test]
fn clones_share_objects_until_written() {
    let mut doc = Document::new("t");
    doc.transact("p", "t", |tx| tx.add(param("a", "1 mm")).map(|_| ()))
        .expect("a");
    let snapshot = doc.clone();
    let id = doc.by_name("a").expect("a").id;
    doc.transact("s", "t", |tx| {
        tx.set(id, "value", Some(Value::Expr("2 mm".into())))
    })
    .expect("set");
    assert_eq!(
        snapshot.get(id).and_then(|o| o.props.get("value")),
        Some(&Value::Expr("1 mm".into()))
    );
    assert_eq!(
        doc.get(id).and_then(|o| o.props.get("value")),
        Some(&Value::Expr("2 mm".into()))
    );
}
