//! Semantic differences between two documents.

use gustave_document::{Change, Document, JournalEntry, Metadata, Object, ObjectId, Value};
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;

/// One semantic difference.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum DiffEntry {
    /// Object added.
    Added {
        /// Object id.
        id: ObjectId,
        /// Name.
        name: String,
        /// Kind.
        kind: String,
    },
    /// Object removed.
    Removed {
        /// Object id.
        id: ObjectId,
        /// Name.
        name: String,
        /// Kind.
        kind: String,
    },
    /// Object renamed.
    Renamed {
        /// Object id.
        id: ObjectId,
        /// Old name.
        old: String,
        /// New name.
        new: String,
    },
    /// Property added, removed or modified.
    Property {
        /// Object id.
        id: ObjectId,
        /// Object name (in the new document when it exists).
        object: String,
        /// Property key.
        key: String,
        /// Old value (`None` = added).
        old: Option<String>,
        /// New value (`None` = removed).
        new: Option<String>,
    },
    /// Explicit inputs changed.
    Inputs {
        /// Object id.
        id: ObjectId,
        /// Object name.
        object: String,
    },
    /// Suppression changed.
    Suppressed {
        /// Object id.
        id: ObjectId,
        /// Object name.
        object: String,
        /// New flag.
        value: bool,
    },
    /// Object moved in the document order (construction tree). Only the objects whose
    /// relative order changed are listed (the fewest: complement of the longest common
    /// order).
    Moved {
        /// Object id.
        id: ObjectId,
        /// Object name (in the new document).
        object: String,
    },
    /// Metadata changed (`rollback`: name of the first object below the rollback bar, or
    /// `end`).
    Metadata {
        /// Field.
        field: String,
        /// Old value.
        old: String,
        /// New value.
        new: String,
    },
}

impl fmt::Display for DiffEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiffEntry::Added { name, kind, .. } => write!(f, "+ {name} ({kind}) added"),
            DiffEntry::Removed { name, kind, .. } => write!(f, "- {name} ({kind}) removed"),
            DiffEntry::Renamed { old, new, .. } => write!(f, "~ {old} renamed to {new}"),
            DiffEntry::Property {
                object,
                key,
                old,
                new,
                ..
            } => match (old, new) {
                (None, Some(n)) => write!(f, "~ {object}.{key} set to {n}"),
                (Some(o), None) => write!(f, "~ {object}.{key} removed (was {o})"),
                (Some(o), Some(n)) => write!(f, "~ {object}.{key}: {o} → {n}"),
                (None, None) => write!(f, "~ {object}.{key}"),
            },
            DiffEntry::Inputs { object, .. } => write!(f, "~ {object}: inputs changed"),
            DiffEntry::Suppressed { object, value, .. } => {
                write!(
                    f,
                    "~ {object} {}",
                    if *value { "suppressed" } else { "unsuppressed" }
                )
            }
            DiffEntry::Moved { object, .. } => write!(f, "~ {object} moved"),
            DiffEntry::Metadata { field, old, new } => {
                write!(f, "~ document.{field}: {old} → {new}")
            }
        }
    }
}

fn show(v: &Value) -> String {
    v.to_string()
}

/// Computes the semantic differences from `a` to `b`.
pub fn diff(a: &Document, b: &Document) -> Vec<DiffEntry> {
    let mut out = Vec::new();
    metadata_entries(&a.meta, &b.meta, &mut out);
    let bar = |d: &Document| {
        d.rollback()
            .and_then(|r| d.get(r))
            .map_or_else(|| "end".to_string(), |o| o.name.clone())
    };
    let (bar_a, bar_b) = (bar(a), bar(b));
    if a.rollback() != b.rollback() {
        out.push(DiffEntry::Metadata {
            field: "rollback".into(),
            old: bar_a,
            new: bar_b,
        });
    }
    let order_a: Vec<ObjectId> = a.objects().map(|o| o.id).collect();
    for id in moved(&order_a, b) {
        if let Some(o) = b.get(id) {
            out.push(DiffEntry::Moved {
                id,
                object: o.name.clone(),
            });
        }
    }
    for oa in a.objects() {
        object_entries(oa, b.get(oa.id), &mut out);
    }
    for ob in b.objects() {
        if a.get(ob.id).is_none() {
            out.push(added(ob));
        }
    }
    out
}

/// Same result as [`diff`]`(before, after)`, computed from the journal of the changes that
/// turned `before` into `after` ([`Document::begin_journal`]) and the metadata of `before`,
/// without a copy of `before`: only the touched objects are compared. Used by the
/// operation registry after every operation.
pub fn diff_journal(
    meta_before: &Metadata,
    journal: &[JournalEntry],
    after: &Document,
) -> Vec<DiffEntry> {
    let before = JournalBefore::new(journal);
    let mut out = Vec::new();
    metadata_entries(meta_before, &after.meta, &mut out);
    // Barre de reprise : même règle que `Document::rollback` (ancre existante).
    let rollback_a = meta_before.rollback.filter(|id| before.exists(after, *id));
    if rollback_a != after.rollback() {
        let name_a = rollback_a
            .and_then(|id| before.object(after, id))
            .map_or_else(|| "end".to_string(), |o| o.name.clone());
        let name_b = after
            .rollback()
            .and_then(|r| after.get(r))
            .map_or_else(|| "end".to_string(), |o| o.name.clone());
        out.push(DiffEntry::Metadata {
            field: "rollback".into(),
            old: name_a,
            new: name_b,
        });
    }
    // Ordre d'avant : reconstruit seulement si l'opération a inséré, retiré ou déplacé.
    let order_a = before.order(journal, after);
    if let Some(order_a) = &order_a {
        for id in moved(order_a, after) {
            if let Some(o) = after.get(id) {
                out.push(DiffEntry::Moved {
                    id,
                    object: o.name.clone(),
                });
            }
        }
    }
    // Objets touchés qui existaient avant, dans l'ordre d'avant.
    let mut existed: Vec<(usize, &Object)> = before
        .touched
        .iter()
        .filter_map(|(id, o)| o.as_ref().map(|o| (*id, &**o)))
        .map(|(id, o)| {
            let pos = match &order_a {
                Some(order) => order.iter().position(|x| *x == id),
                None => after.position(id),
            };
            (pos.unwrap_or(usize::MAX), o)
        })
        .collect();
    existed.sort_by_key(|(p, _)| *p);
    for (_, oa) in existed {
        object_entries(oa, after.get(oa.id), &mut out);
    }
    let mut appeared: Vec<(usize, &Object)> = before
        .touched
        .iter()
        .filter(|(_, o)| o.is_none())
        .filter_map(|(id, _)| Some((after.position(*id)?, after.get(*id)?)))
        .collect();
    appeared.sort_by_key(|(p, _)| *p);
    out.extend(appeared.into_iter().map(|(_, o)| added(o)));
    out
}

/// Objects as they were before a journal: the touched ones (`None`: absent before).
struct JournalBefore {
    touched: HashMap<ObjectId, Option<std::sync::Arc<Object>>>,
}

impl JournalBefore {
    fn new(journal: &[JournalEntry]) -> Self {
        let mut touched = HashMap::new();
        for e in journal {
            if let Some(id) = e.change.touched() {
                // Le premier enregistrement donne l'état d'avant l'opération.
                touched.entry(id).or_insert_with(|| e.before.clone());
            }
        }
        Self { touched }
    }

    /// The object as it was before (untouched objects are unchanged in `after`).
    fn object<'a>(&'a self, after: &'a Document, id: ObjectId) -> Option<&'a Object> {
        match self.touched.get(&id) {
            Some(o) => o.as_deref(),
            None => after.get(id),
        }
    }

    fn exists(&self, after: &Document, id: ObjectId) -> bool {
        self.object(after, id).is_some()
    }

    /// Object order before the journal, when the journal changed it (`None`: same order as
    /// `after` for the common objects and no object appeared or disappeared in between).
    fn order(&self, journal: &[JournalEntry], after: &Document) -> Option<Vec<ObjectId>> {
        let structural = journal.iter().any(|e| {
            matches!(
                e.change,
                Change::InsertObject { .. }
                    | Change::RemoveObject { .. }
                    | Change::MoveObject { .. }
            )
        });
        if !structural {
            return None;
        }
        // On défait les changements de structure à l'envers sur la liste des identifiants.
        let mut order: Vec<ObjectId> = after.objects().map(|o| o.id).collect();
        for e in journal.iter().rev() {
            match &e.change {
                Change::InsertObject { object, .. } => {
                    if let Some(p) = order.iter().position(|x| *x == object.id) {
                        order.remove(p);
                    }
                }
                Change::RemoveObject { object, index } => {
                    order.insert((*index).min(order.len()), object.id);
                }
                Change::MoveObject { id, from, .. } => {
                    if let Some(p) = order.iter().position(|x| x == id) {
                        let x = order.remove(p);
                        order.insert((*from).min(order.len()), x);
                    }
                }
                _ => {}
            }
        }
        Some(order)
    }
}

fn metadata_entries(a: &Metadata, b: &Metadata, out: &mut Vec<DiffEntry>) {
    for (field, old, new) in [
        ("title", &a.title, &b.title),
        ("length_unit", &a.length_unit, &b.length_unit),
        ("angle_unit", &a.angle_unit, &b.angle_unit),
    ] {
        if old != new {
            out.push(DiffEntry::Metadata {
                field: field.into(),
                old: old.clone(),
                new: new.clone(),
            });
        }
    }
}

fn added(ob: &Object) -> DiffEntry {
    DiffEntry::Added {
        id: ob.id,
        name: ob.name.clone(),
        kind: ob.kind.clone(),
    }
}

/// Differences of one object present before (`oa`) and maybe after (`ob`).
fn object_entries(oa: &Object, ob: Option<&Object>, out: &mut Vec<DiffEntry>) {
    let Some(ob) = ob else {
        out.push(DiffEntry::Removed {
            id: oa.id,
            name: oa.name.clone(),
            kind: oa.kind.clone(),
        });
        return;
    };
    if oa.name != ob.name {
        out.push(DiffEntry::Renamed {
            id: oa.id,
            old: oa.name.clone(),
            new: ob.name.clone(),
        });
    }
    for (k, va) in &oa.props {
        match ob.props.get(k) {
            Some(vb) if vb == va => {}
            vb => out.push(DiffEntry::Property {
                id: oa.id,
                object: ob.name.clone(),
                key: k.clone(),
                old: Some(show(va)),
                new: vb.map(show),
            }),
        }
    }
    for (k, vb) in &ob.props {
        if !oa.props.contains_key(k) {
            out.push(DiffEntry::Property {
                id: oa.id,
                object: ob.name.clone(),
                key: k.clone(),
                old: None,
                new: Some(show(vb)),
            });
        }
    }
    if oa.inputs != ob.inputs {
        out.push(DiffEntry::Inputs {
            id: oa.id,
            object: ob.name.clone(),
        });
    }
    if oa.suppressed != ob.suppressed {
        out.push(DiffEntry::Suppressed {
            id: oa.id,
            object: ob.name.clone(),
            value: ob.suppressed,
        });
    }
}

/// Objects present in both orders whose relative order changed: those outside a longest
/// common subsequence of the two orders (O(n log n)). `a` is the order of the first
/// document.
fn moved(a: &[ObjectId], b: &Document) -> Vec<ObjectId> {
    // Positions in `b` of the common objects, in the order of `a`.
    let seq: Vec<(ObjectId, usize)> = a
        .iter()
        .filter_map(|id| b.position(*id).map(|p| (*id, p)))
        .collect();
    if seq.windows(2).all(|w| w[0].1 < w[1].1) {
        return Vec::new();
    }
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; seq.len()];
    for (i, (_, p)) in seq.iter().enumerate() {
        let k = tails.partition_point(|&t| seq[t].1 < *p);
        prev[i] = k.checked_sub(1).map(|k| tails[k]);
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    let mut keep = vec![false; seq.len()];
    let mut cur = tails.last().copied();
    while let Some(i) = cur {
        keep[i] = true;
        cur = prev[i];
    }
    let mut out: Vec<(usize, ObjectId)> = seq
        .iter()
        .zip(keep)
        .filter(|(_, k)| !k)
        .map(|((id, p), _)| (*p, *id))
        .collect();
    out.sort();
    out.into_iter().map(|(_, id)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_document::{DocError, Object};

    #[test]
    fn detects_all_kinds_of_changes() {
        let mut a = Document::new("doc");
        let (p, q) = a
            .transact("init", "t", |tx| {
                let p = tx.add(
                    Object::new("core.parameter", "p").with("value", Value::Expr("1 mm".into())),
                )?;
                let q = tx.add(
                    Object::new("core.parameter", "q").with("value", Value::Expr("2 mm".into())),
                )?;
                Ok::<_, DocError>((p, q))
            })
            .expect("init");
        let mut b = a.clone();
        b.transact("edit", "t", |tx| {
            tx.set(p, "value", Some(Value::Expr("5 mm".into())))?;
            tx.set(p, "note", Some(Value::Text("hi".into())))?;
            tx.rename(p, "length")?;
            tx.remove(q)?;
            tx.add(Object::new("core.parameter", "r"))?;
            tx.set_suppressed(p, true)
        })
        .expect("edit");
        let d = diff(&a, &b);
        let text: Vec<String> = d.iter().map(ToString::to_string).collect();
        assert!(
            text.contains(&"~ p renamed to length".to_string()),
            "{text:?}"
        );
        assert!(
            text.contains(&"~ length.value: = 1 mm → = 5 mm".to_string()),
            "{text:?}"
        );
        assert!(text.iter().any(|t| t.starts_with("~ length.note set to")));
        assert!(text.contains(&"- q (core.parameter) removed".to_string()));
        assert!(text.contains(&"+ r (core.parameter) added".to_string()));
        assert!(text.contains(&"~ length suppressed".to_string()));
        assert!(diff(&a, &a).is_empty());
    }

    #[test]
    fn reports_moves_and_rollback_bar() {
        let mut a = Document::new("doc");
        let ids = a
            .transact("init", "t", |tx| {
                ["s", "e", "f", "c"]
                    .iter()
                    .map(|n| tx.add(Object::new("design.thing", *n)))
                    .collect::<Result<Vec<_>, _>>()
            })
            .expect("init");
        let mut b = a.clone();
        b.transact("edit", "t", |tx| {
            tx.move_before(ids[3], ids[2])?;
            tx.set_rollback(Some(ids[2]))
        })
        .expect("edit");
        let text: Vec<String> = diff(&a, &b).iter().map(ToString::to_string).collect();
        assert_eq!(
            text,
            vec!["~ document.rollback: end → f", "~ f moved"],
            "the fewest moves are reported"
        );
    }
}
