//! Rollback bar, insertion in the middle of the tree and reordering.

use gustave_document::*;
use gustave_units::Quantity;
use proptest::prelude::*;

/// A generic object whose `v` property is an expression (evaluated by the generic feature).
fn thing(name: &str, expr: &str) -> Object {
    Object::new("test.thing", name).with("v", Value::Expr(expr.into()))
}

fn param(name: &str, expr: &str) -> Object {
    Object::new("core.parameter", name).with("value", Value::Expr(expr.into()))
}

fn names(doc: &Document) -> Vec<String> {
    doc.objects().map(|o| o.name.clone()).collect()
}

fn id(doc: &Document, name: &str) -> ObjectId {
    doc.by_name(name).expect(name).id
}

fn v(doc: &Document, name: &str) -> Option<Value> {
    doc.outputs(id(doc, name))?.get("v").cloned()
}

/// width (parameter), A = width, B = A + 1, C = B + 1.
fn chain() -> Document {
    let mut doc = Document::new("tree");
    doc.transact("init", "test", |t| {
        t.add(param("width", "10 mm"))?;
        t.add(thing("A", "width"))?;
        t.add(thing("B", "A.v + 1 mm"))?;
        t.add(thing("C", "B.v + 1 mm"))?;
        Ok::<_, DocError>(())
    })
    .expect("init");
    doc
}

fn reg() -> FeatureRegistry {
    FeatureRegistry::default()
}

#[test]
fn rolled_back_objects_are_not_evaluated_and_come_back_in_order() {
    let mut doc = chain();
    doc.recompute(&reg());
    assert_eq!(v(&doc, "C"), Some(Value::Quantity(Quantity::mm(12.0))));
    let b = id(&doc, "B");
    doc.transact("bar", "test", |t| t.set_rollback(Some(b)))
        .expect("bar");
    assert_eq!(doc.rollback(), Some(b));
    assert_eq!(doc.rollback_index(), 2);
    let r = doc.recompute(&reg());
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    for n in ["B", "C"] {
        assert!(doc.is_rolled_back(id(&doc, n)), "{n}");
        assert_eq!(doc.outputs(id(&doc, n)), None, "{n} has no outputs");
        assert_eq!(doc.state(id(&doc, n)), ObjectState::Dirty, "{n}");
    }
    assert!(!doc.is_rolled_back(id(&doc, "A")));
    assert_eq!(doc.rolled_back(), vec![b, id(&doc, "C")]);

    // A change above the bar while rolled back, then roll forward: B and C follow.
    let w = id(&doc, "width");
    doc.transact("w", "test", |t| {
        t.set(w, "value", Some(Value::Expr("20 mm".into())))
    })
    .expect("w");
    assert_eq!(doc.recompute(&reg()).evaluated, 2, "width and A only");
    doc.transact("end", "test", |t| t.set_rollback(None))
        .expect("end");
    let r = doc.recompute(&reg());
    assert_eq!(r.evaluated, 2, "B and C");
    assert_eq!(v(&doc, "C"), Some(Value::Quantity(Quantity::mm(22.0))));
}

#[test]
fn objects_created_while_rolled_back_are_inserted_above_the_bar() {
    let mut doc = chain();
    let b = id(&doc, "B");
    doc.transact("bar", "test", |t| t.set_rollback(Some(b)))
        .expect("bar");
    doc.transact("insert", "test", |t| {
        t.add(thing("X", "A.v * 2"))?;
        t.add(thing("Y", "X.v + 1 mm"))?;
        // Parameters go there too, and are evaluated anyway.
        t.add(param("depth", "3 mm"))
    })
    .expect("insert");
    assert_eq!(names(&doc), ["width", "A", "X", "Y", "depth", "B", "C"]);
    assert_eq!(doc.rollback(), Some(b), "the bar stays right above B");
    doc.recompute(&reg());
    assert_eq!(v(&doc, "Y"), Some(Value::Quantity(Quantity::mm(21.0))));
    assert!(doc.is_rolled_back(b));

    // Rolling forward re-evaluates the later objects on top of the inserted ones.
    doc.transact("use X", "test", |t| {
        t.set(b, "v", Some(Value::Expr("Y.v + 1 mm".into())))
    })
    .expect("later objects may use inserted ones");
    doc.transact("end", "test", |t| t.set_rollback(None))
        .expect("end");
    doc.recompute(&reg());
    assert_eq!(v(&doc, "C"), Some(Value::Quantity(Quantity::mm(23.0))));

    // Undo the last three steps: B's edit, the insertions, the bar — in that order.
    assert_eq!(doc.undo().expect("undo"), "end");
    assert_eq!(doc.rollback(), Some(b));
    assert_eq!(doc.undo().expect("undo"), "use X");
    assert_eq!(doc.undo().expect("undo"), "insert");
    assert_eq!(names(&doc), ["width", "A", "B", "C"]);
    assert_eq!(doc.undo().expect("undo"), "bar");
    assert_eq!(doc.rollback(), None);
    doc.redo().expect("redo bar");
    doc.redo().expect("redo insert");
    assert_eq!(names(&doc), ["width", "A", "X", "Y", "depth", "B", "C"]);
}

#[test]
fn objects_above_the_bar_cannot_use_rolled_back_ones() {
    let mut doc = chain();
    let (a, b) = (id(&doc, "A"), id(&doc, "B"));
    doc.transact("bar", "test", |t| t.set_rollback(Some(b)))
        .expect("bar");
    let err = doc
        .transact("bad", "test", |t| t.add(thing("X", "C.v * 2")))
        .expect_err("refused");
    assert_eq!(
        err,
        DocError::DependencyOrder {
            dependant: "X".into(),
            dependency: "C".into()
        }
    );
    assert!(doc.by_name("X").is_none(), "rolled back");
    let err = doc
        .transact("bad", "test", |t| {
            t.set(a, "v", Some(Value::Expr("B.v".into())))
        })
        .expect_err("refused");
    assert!(err.to_string().contains("`A` depends on `B`"), "{err}");
    // Rolled-back objects may still be edited freely.
    doc.transact("ok", "test", |t| {
        t.set(b, "v", Some(Value::Expr("C.v".into())))
    })
    .expect("edits below the bar are free");
}

#[test]
fn evaluated_object_using_a_rolled_back_one_is_blocked() {
    // Forward reference created while the bar is at the end, then the bar moves up.
    let mut doc = Document::new("fwd");
    doc.transact("init", "test", |t| {
        t.add(thing("A", "B.v"))?;
        t.add(thing("B", "1 mm"))?;
        t.add(param("p", "B.v * 2"))
    })
    .expect("init");
    let b = id(&doc, "B");
    doc.recompute(&reg());
    doc.transact("bar", "test", |t| t.set_rollback(Some(b)))
        .expect("bar");
    doc.recompute(&reg());
    for n in ["A", "p"] {
        assert!(
            matches!(doc.state(id(&doc, n)), ObjectState::Blocked(f) if f.is(codes::OBJECT_BLOCKED_ROLLBACK)),
            "{n}: {:?}",
            doc.state(id(&doc, n))
        );
    }
    doc.transact("end", "test", |t| t.set_rollback(None))
        .expect("end");
    assert!(doc.recompute(&reg()).errors.is_empty());
    assert_eq!(v(&doc, "A"), Some(Value::Quantity(Quantity::mm(1.0))));
}

#[test]
fn deleting_the_first_rolled_back_object_keeps_the_bar_in_place() {
    let mut doc = chain();
    let (b, c) = (id(&doc, "B"), id(&doc, "C"));
    doc.transact("bar", "test", |t| t.set_rollback(Some(b)))
        .expect("bar");
    doc.transact("rm", "test", |t| {
        t.set(c, "v", Some(Value::Expr("1 mm".into())))?;
        t.remove(b)
    })
    .expect("rm");
    assert_eq!(doc.rollback(), Some(c));
    doc.transact("rm", "test", |t| t.remove(c)).expect("rm");
    assert_eq!(doc.rollback(), None, "nothing left below the bar");
    doc.undo().expect("undo");
    doc.undo().expect("undo");
    assert_eq!(doc.rollback(), Some(b));
    assert_eq!(names(&doc), ["width", "A", "B", "C"]);
}

#[test]
fn reordering_respects_dependencies() {
    let mut doc = Document::new("order");
    doc.transact("init", "test", |t| {
        t.add(thing("S", "1 mm"))?;
        t.add(thing("E", "S.v"))?;
        t.add(thing("F", "E.v"))?;
        t.add(thing("H", "E.v + 1 mm"))?;
        t.add(param("p", "H.v"))
    })
    .expect("init");
    let (e, f, h, s, p) = (
        id(&doc, "E"),
        id(&doc, "F"),
        id(&doc, "H"),
        id(&doc, "S"),
        id(&doc, "p"),
    );
    doc.transact("move H before F", "test", |t| t.move_before(h, f))
        .expect("independent features can be swapped");
    assert_eq!(names(&doc), ["S", "E", "H", "F", "p"]);
    let err = doc
        .transact("bad", "test", |t| t.move_before(h, e))
        .expect_err("H uses E");
    assert_eq!(
        err,
        DocError::DependencyOrder {
            dependant: "H".into(),
            dependency: "E".into()
        }
    );
    let err = doc
        .transact("bad", "test", |t| t.move_after(s, f))
        .expect_err("E uses S");
    assert!(err.to_string().contains("`E` depends on `S`"), "{err}");
    // Parameters are global: they may go anywhere.
    doc.transact("p first", "test", |t| t.move_before(p, s))
        .expect("parameters are exempt");
    assert_eq!(names(&doc), ["p", "S", "E", "H", "F"]);
    assert!(doc.recompute(&reg()).errors.is_empty());
    doc.undo().expect("undo");
    doc.undo().expect("undo");
    assert_eq!(names(&doc), ["S", "E", "F", "H", "p"]);
    assert!(matches!(
        doc.transact("self", "test", |t| t.move_after(f, f)),
        Err(DocError::Reorder(_))
    ));
}

#[test]
fn moving_objects_across_the_bar() {
    let mut doc = Document::new("bar");
    doc.transact("init", "test", |t| {
        for n in ["A", "B", "C", "D"] {
            t.add(thing(n, "1 mm"))?;
        }
        Ok::<_, DocError>(())
    })
    .expect("init");
    let [a, b, c, d] = ["A", "B", "C", "D"].map(|n| id(&doc, n));
    doc.transact("bar", "test", |t| t.set_rollback(Some(c)))
        .expect("bar");
    // Right before the first rolled-back object = above the bar.
    doc.transact("D up", "test", |t| t.move_before(d, c))
        .expect("move");
    assert_eq!(names(&doc), ["A", "B", "D", "C"]);
    assert!(!doc.is_rolled_back(d));
    // Moving the first rolled-back object: the bar keeps its place.
    doc.transact("C up", "test", |t| t.move_before(c, a))
        .expect("move");
    assert_eq!(names(&doc), ["C", "A", "B", "D"]);
    assert_eq!(doc.rollback(), None, "nothing was left below the bar");
    doc.undo().expect("undo");
    assert_eq!(doc.rollback(), Some(c));
    // Moving an object below the bar rolls it back.
    doc.transact("A down", "test", |t| t.move_after(a, c))
        .expect("move");
    assert_eq!(names(&doc), ["B", "D", "C", "A"]);
    assert!(doc.is_rolled_back(a) && doc.is_rolled_back(c));
    assert!(!doc.is_rolled_back(b));
}

#[test]
fn dangling_bar_is_dropped_on_load_and_kept_in_equality() {
    let doc = chain();
    let mut meta = doc.meta.clone();
    meta.rollback = Some(ObjectId::new());
    let objects: Vec<Object> = doc.objects().cloned().collect();
    let back = Document::from_parts(meta.clone(), objects.clone()).expect("load");
    assert_eq!(back.meta.rollback, None);
    meta.rollback = Some(id(&doc, "C"));
    let back = Document::from_parts(meta, objects).expect("load");
    assert_eq!(back.rollback(), Some(id(&doc, "C")));
    assert_ne!(back, doc, "the bar is part of the document");
}

proptest! {
    /// Any sequence of accepted moves and bar changes is undone exactly, and the order
    /// rule holds after each accepted move.
    #[test]
    fn moves_and_bar_changes_undo_exactly(ops in prop::collection::vec((0usize..6, 0usize..6, any::<bool>()), 1..20)) {
        let mut doc = Document::new("p");
        doc.transact("init", "test", |t| {
            t.add(thing("A", "1 mm"))?;
            t.add(thing("B", "A.v"))?;
            t.add(thing("C", "1 mm"))?;
            t.add(thing("D", "C.v + B.v"))?;
            t.add(thing("E", "2 mm"))?;
            t.add(param("p", "D.v"))
        })
        .expect("init");
        let start = doc.clone();
        let ids: Vec<ObjectId> = doc.objects().map(|o| o.id).collect();
        let depth = doc.undo_labels().len();
        for (x, y, bar) in ops {
            // Refused moves are rolled back; accepted ones are one undo step each.
            let _ = if bar {
                doc.transact("bar", "test", |t| t.set_rollback(Some(ids[x])))
            } else if x != y {
                doc.transact("mv", "test", |t| t.move_before(ids[x], ids[y]))
            } else {
                continue;
            };
            let deps = doc.dependency_map();
            for (o, ins) in &deps {
                let po = doc.position(*o).expect("pos");
                for d in ins {
                    let global = doc.get(*o).is_some_and(|x| is_global_kind(&x.kind));
                    prop_assert!(global || doc.position(*d).expect("pos") < po);
                }
            }
        }
        while doc.undo_labels().len() > depth {
            doc.undo().expect("undo");
        }
        prop_assert_eq!(names(&doc), names(&start));
        prop_assert_eq!(doc.rollback(), None);
        prop_assert!(doc == start);
    }
}
