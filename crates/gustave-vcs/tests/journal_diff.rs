//! `diff_journal` (changements déduits du journal d'une opération) doit donner exactement
//! le même résultat que `diff` sur des copies avant/après, quelle que soit la suite de
//! modifications.

use gustave_document::{DocError, Document, Object, ObjectId, Value};
use gustave_vcs::{diff, diff_journal};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum Edit {
    Add(u8),
    Remove(u8),
    SetExpr(u8, u8),
    SetText(u8, u8),
    Unset(u8, u8),
    Rename(u8, u8),
    Suppress(u8, bool),
    Inputs(u8, u8),
    Move(u8, u8),
    Rollback(u8),
    Title(u8),
    Undo,
    Redo,
    Fail(u8),
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        any::<u8>().prop_map(Edit::Add),
        any::<u8>().prop_map(Edit::Remove),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::SetExpr(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::SetText(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Unset(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Rename(a, b)),
        (any::<u8>(), any::<bool>()).prop_map(|(a, b)| Edit::Suppress(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Inputs(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Edit::Move(a, b)),
        any::<u8>().prop_map(Edit::Rollback),
        any::<u8>().prop_map(Edit::Title),
        Just(Edit::Undo),
        Just(Edit::Redo),
        any::<u8>().prop_map(Edit::Fail),
    ]
}

fn nth(doc: &Document, i: u8) -> Option<ObjectId> {
    let n = doc.len();
    (n > 0).then(|| doc.objects().nth(i as usize % n).map(|o| o.id))?
}

/// Applies one edit; errors (refused edits) are fine, they must just leave a consistent
/// journal.
fn apply(doc: &mut Document, e: &Edit, counter: &mut u32) {
    *counter += 1;
    let c = *counter;
    let _ = match e.clone() {
        Edit::Add(k) => doc.transact("add", "t", |t| {
            t.add(
                Object::new("design.thing", format!("o{c}"))
                    .with("a", Value::Expr(format!("{} mm", k))),
            )
            .map(|_| ())
        }),
        Edit::Remove(i) => match nth(doc, i) {
            Some(id) => doc.transact("rm", "t", |t| t.remove(id).map(|_| ())),
            None => Ok(()),
        },
        Edit::SetExpr(i, k) => match nth(doc, i) {
            Some(id) => {
                let other = nth(doc, k).and_then(|o| doc.get(o)).map(|o| o.name.clone());
                let src = other.map_or_else(|| "2 mm".into(), |n| format!("{n} + 1 mm"));
                doc.transact("set", "t", |t| {
                    t.set(id, &format!("k{}", k % 3), Some(Value::Expr(src)))
                })
            }
            None => Ok(()),
        },
        Edit::SetText(i, k) => match nth(doc, i) {
            Some(id) => doc.transact("text", "t", |t| {
                t.set(
                    id,
                    &format!("k{}", k % 3),
                    Some(Value::Text(format!("v{k}"))),
                )
            }),
            None => Ok(()),
        },
        Edit::Unset(i, k) => match nth(doc, i) {
            Some(id) => doc.transact("unset", "t", |t| t.set(id, &format!("k{}", k % 3), None)),
            None => Ok(()),
        },
        Edit::Rename(i, k) => match nth(doc, i) {
            Some(id) => doc.transact("rename", "t", |t| t.rename(id, &format!("r{c}_{k}"))),
            None => Ok(()),
        },
        Edit::Suppress(i, v) => match nth(doc, i) {
            Some(id) => doc.transact("sup", "t", |t| t.set_suppressed(id, v)),
            None => Ok(()),
        },
        Edit::Inputs(i, k) => match (nth(doc, i), nth(doc, k)) {
            (Some(id), Some(other)) => doc.transact("in", "t", |t| t.set_inputs(id, vec![other])),
            _ => Ok(()),
        },
        Edit::Move(i, k) => match (nth(doc, i), nth(doc, k)) {
            (Some(id), Some(other)) if id != other => {
                doc.transact("mv", "t", |t| t.move_before(id, other))
            }
            _ => Ok(()),
        },
        Edit::Rollback(i) => {
            let target = if i % 4 == 0 { None } else { nth(doc, i) };
            doc.transact("bar", "t", |t| t.set_rollback(target))
        }
        Edit::Title(k) => {
            doc.meta.title = format!("title{}", k % 2);
            Ok(())
        }
        Edit::Undo => doc.undo().map(|_| ()),
        Edit::Redo => doc.redo().map(|_| ()),
        Edit::Fail(i) => doc.transact("fail", "t", |t| {
            if let Some(id) = nth(t.doc(), i) {
                t.set(id, "k9", Some(Value::Text("x".into())))?;
                t.set_suppressed(id, true)?;
            }
            Err::<(), _>(DocError::Group("refused".into()))
        }),
    };
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]
    #[test]
    fn journal_diff_matches_full_diff(
        setup in proptest::collection::vec(edit(), 0..12),
        op in proptest::collection::vec(edit(), 1..8),
    ) {
        let mut doc = Document::new("t");
        let mut counter = 0;
        for e in &setup {
            apply(&mut doc, e, &mut counter);
        }
        let before = doc.clone();
        let meta = doc.meta.clone();
        let mark = doc.begin_journal();
        for e in &op {
            apply(&mut doc, e, &mut counter);
        }
        let journal = doc.end_journal(mark).expect("journal");
        prop_assert_eq!(diff_journal(&meta, &journal, &doc), diff(&before, &doc));
    }
}

#[test]
fn nested_journals_and_foreign_marks() {
    let mut doc = Document::new("t");
    let outer = doc.begin_journal();
    doc.transact("a", "t", |t| t.add(Object::new("x", "a")).map(|_| ()))
        .expect("a");
    let inner = doc.begin_journal();
    doc.transact("b", "t", |t| t.add(Object::new("x", "b")).map(|_| ()))
        .expect("b");
    assert_eq!(doc.end_journal(inner).expect("inner").len(), 1);
    assert_eq!(doc.end_journal(outer).expect("outer").len(), 2);
    // A mark of another document (or a replaced one) is refused.
    let mut other = Document::new("o");
    let mark = other.begin_journal();
    assert!(doc.end_journal(mark).is_none());
    // Copies do not carry the journal.
    let m = doc.begin_journal();
    let mut copy = doc.clone();
    copy.transact("c", "t", |t| t.add(Object::new("x", "c")).map(|_| ()))
        .expect("c");
    assert!(copy.end_journal(m).is_none());
    assert!(doc.end_journal(m).expect("own").is_empty());
}
