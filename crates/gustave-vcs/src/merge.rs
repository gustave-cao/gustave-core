//! Three-way semantic merge.
//!
//! Changes made on both sides are merged at the granularity of objects, names, properties,
//! inputs and suppression flags. Real conflicts (same property changed differently, object
//! deleted on one side and modified on the other, name collisions) are reported as
//! [`Conflict`]s; the merged document then keeps **our** version for that item so that it
//! remains valid and can be resolved interactively.

use gustave_document::{Document, Object, ObjectId, Value};
use indexmap::IndexMap;
use serde::Serialize;
use std::collections::HashSet;
use std::fmt;

/// A merge conflict.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "conflict", rename_all = "snake_case")]
pub enum Conflict {
    /// The same property was changed differently on both sides.
    Property {
        /// Object id.
        id: ObjectId,
        /// Object name (ours).
        object: String,
        /// Property key.
        key: String,
        /// Our value (kept).
        ours: Option<String>,
        /// Their value.
        theirs: Option<String>,
    },
    /// Both sides renamed the object differently.
    Rename {
        /// Object id.
        id: ObjectId,
        /// Our name (kept).
        ours: String,
        /// Their name.
        theirs: String,
    },
    /// Deleted on one side, modified on the other (the modified object is kept).
    DeleteModify {
        /// Object id.
        id: ObjectId,
        /// Object name.
        object: String,
        /// Which side deleted it: `ours` or `theirs`.
        deleted_by: String,
    },
    /// Two different objects ended up with the same name; theirs was renamed.
    NameCollision {
        /// Original name.
        name: String,
        /// New name given to their object.
        renamed_to: String,
    },
    /// Explicit inputs changed differently on both sides (ours kept).
    Inputs {
        /// Object id.
        id: ObjectId,
        /// Object name.
        object: String,
    },
    /// Metadata field changed differently on both sides (ours kept).
    Metadata {
        /// Field name.
        field: String,
    },
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "(removed)".into());
        match self {
            Conflict::Property {
                object,
                key,
                ours,
                theirs,
                ..
            } => write!(
                f,
                "{object}.{key}: ours = {}, theirs = {} (kept ours)",
                opt(ours),
                opt(theirs)
            ),
            Conflict::Rename { ours, theirs, .. } => {
                write!(
                    f,
                    "renamed to `{ours}` (ours) and `{theirs}` (theirs); kept ours"
                )
            }
            Conflict::DeleteModify {
                object, deleted_by, ..
            } => {
                write!(
                    f,
                    "{object}: deleted by {deleted_by} but modified on the other side; kept"
                )
            }
            Conflict::NameCollision { name, renamed_to } => {
                write!(
                    f,
                    "two objects named `{name}`; theirs renamed to `{renamed_to}`"
                )
            }
            Conflict::Inputs { object, .. } => write!(f, "{object}: inputs changed on both sides"),
            Conflict::Metadata { field } => write!(f, "document.{field} changed on both sides"),
        }
    }
}

/// Result of a merge.
#[derive(Debug, Clone)]
pub struct MergeOutcome {
    /// Merged document (always valid).
    pub document: Document,
    /// Conflicts to review (empty = clean merge).
    pub conflicts: Vec<Conflict>,
}

fn pick<T: PartialEq + Clone>(base: &T, ours: &T, theirs: &T) -> Result<T, ()> {
    if ours == theirs || theirs == base {
        Ok(ours.clone())
    } else if ours == base {
        Ok(theirs.clone())
    } else {
        Err(())
    }
}

/// Three-way merge of a single object (same id on all sides).
pub fn merge_object(
    base: &Object,
    ours: &Object,
    theirs: &Object,
    conflicts: &mut Vec<Conflict>,
) -> Object {
    let mut out = ours.clone();
    match pick(&base.name, &ours.name, &theirs.name) {
        Ok(n) => out.name = n,
        Err(()) => conflicts.push(Conflict::Rename {
            id: ours.id,
            ours: ours.name.clone(),
            theirs: theirs.name.clone(),
        }),
    }
    match pick(&base.inputs, &ours.inputs, &theirs.inputs) {
        Ok(i) => out.inputs = i,
        Err(()) => conflicts.push(Conflict::Inputs {
            id: ours.id,
            object: ours.name.clone(),
        }),
    }
    // Suppression: if both changed differently that is impossible for a bool; take the
    // changed side.
    out.suppressed =
        pick(&base.suppressed, &ours.suppressed, &theirs.suppressed).unwrap_or(ours.suppressed);

    // Properties: keys in our order, then keys added by them.
    let mut keys: Vec<&String> = ours.props.keys().collect();
    for k in theirs.props.keys().chain(base.props.keys()) {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    let mut props: IndexMap<String, Value> = IndexMap::new();
    for k in keys {
        let (b, o, t) = (base.props.get(k), ours.props.get(k), theirs.props.get(k));
        let merged = match pick(&b, &o, &t) {
            Ok(v) => v,
            Err(()) => {
                conflicts.push(Conflict::Property {
                    id: ours.id,
                    object: ours.name.clone(),
                    key: k.clone(),
                    ours: o.map(ToString::to_string),
                    theirs: t.map(ToString::to_string),
                });
                o
            }
        };
        if let Some(v) = merged {
            props.insert(k.clone(), v.clone());
        }
    }
    out.props = props;
    out
}

/// Three-way merge of `ours` and `theirs` relative to their common ancestor `base`.
pub fn merge3(base: &Document, ours: &Document, theirs: &Document) -> MergeOutcome {
    let mut conflicts = Vec::new();

    let mut meta = ours.meta.clone();
    for (field, b, o, t, dst) in [
        (
            "title",
            &base.meta.title,
            &ours.meta.title,
            &theirs.meta.title,
            0,
        ),
        (
            "length_unit",
            &base.meta.length_unit,
            &ours.meta.length_unit,
            &theirs.meta.length_unit,
            1,
        ),
        (
            "angle_unit",
            &base.meta.angle_unit,
            &ours.meta.angle_unit,
            &theirs.meta.angle_unit,
            2,
        ),
    ] {
        let v = pick(b, o, t).unwrap_or_else(|()| {
            conflicts.push(Conflict::Metadata {
                field: field.into(),
            });
            o.clone()
        });
        match dst {
            0 => meta.title = v,
            1 => meta.length_unit = v,
            _ => meta.angle_unit = v,
        }
    }

    // Barre de reprise : fusion à trois voies comme une métadonnée (en cas de conflit, la
    // nôtre ; une barre accrochée à un objet supprimé revient en fin de document).
    meta.rollback = pick(
        &base.meta.rollback,
        &ours.meta.rollback,
        &theirs.meta.rollback,
    )
    .unwrap_or_else(|()| {
        conflicts.push(Conflict::Metadata {
            field: "rollback".into(),
        });
        ours.meta.rollback
    });

    // Order: ours, then objects only present in theirs (in their order).
    let mut order: Vec<ObjectId> = ours.objects().map(|o| o.id).collect();
    order.extend(
        theirs
            .objects()
            .map(|o| o.id)
            .filter(|id| ours.get(*id).is_none()),
    );

    let mut merged: Vec<Object> = Vec::new();
    for id in order {
        let (b, o, t) = (base.get(id), ours.get(id), theirs.get(id));
        let obj = match (b, o, t) {
            (Some(b), Some(o), Some(t)) => Some(merge_object(b, o, t, &mut conflicts)),
            // Added on one side only, or identically on both.
            (None, Some(o), None) | (None, None, Some(o)) => Some(o.clone()),
            (None, Some(o), Some(t)) => Some(merge_object(o, o, t, &mut conflicts)),
            // Deleted by theirs.
            (Some(b), Some(o), None) => {
                if o == b {
                    None
                } else {
                    conflicts.push(Conflict::DeleteModify {
                        id,
                        object: o.name.clone(),
                        deleted_by: "theirs".into(),
                    });
                    Some(o.clone())
                }
            }
            // Deleted by ours.
            (Some(b), None, Some(t)) => {
                if t == b {
                    None
                } else {
                    conflicts.push(Conflict::DeleteModify {
                        id,
                        object: t.name.clone(),
                        deleted_by: "ours".into(),
                    });
                    Some(t.clone())
                }
            }
            _ => None,
        };
        if let Some(o) = obj {
            merged.push(o);
        }
    }

    // Resolve name collisions between distinct objects (keep the first, rename later ones).
    let mut used: HashSet<String> = HashSet::new();
    for o in &mut merged {
        if !used.insert(o.name.clone()) {
            let new = (2..)
                .map(|i| format!("{}_{i}", o.name))
                .find(|n| !used.contains(n))
                .unwrap_or_default();
            conflicts.push(Conflict::NameCollision {
                name: o.name.clone(),
                renamed_to: new.clone(),
            });
            o.name = new.clone();
            used.insert(new);
        }
    }

    let document = Document::from_parts(meta, merged).unwrap_or_else(|_| ours.clone());
    MergeOutcome {
        document,
        conflicts,
    }
}

/// Merges three versions of an `objects/<id>.toml` file (Git merge driver for project
/// folders). Returns the merged text and conflicts.
pub fn merge_object_toml(
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<(String, Vec<Conflict>), crate::ProjectError> {
    use crate::project::{object_from_toml, object_to_toml};
    let (b, o, t) = (
        object_from_toml(base, "base")?,
        object_from_toml(ours, "ours")?,
        object_from_toml(theirs, "theirs")?,
    );
    let mut conflicts = Vec::new();
    let merged = merge_object(&b, &o, &t, &mut conflicts);
    Ok((object_to_toml(&merged), conflicts))
}

/// Merges three versions of `project.toml`: metadata three-way, object order = ours plus
/// objects added by them, minus objects removed by them.
pub fn merge_project_toml(
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<(String, Vec<Conflict>), crate::ProjectError> {
    use crate::project::project_from_toml;
    let (bm, bo) = project_from_toml(base)?;
    let (om, oo) = project_from_toml(ours)?;
    let (tm, to) = project_from_toml(theirs)?;
    let mut conflicts = Vec::new();
    let mut meta = om.clone();
    for (field, b, o, t) in [
        ("title", &bm.title, &om.title, &tm.title),
        (
            "length_unit",
            &bm.length_unit,
            &om.length_unit,
            &tm.length_unit,
        ),
        ("angle_unit", &bm.angle_unit, &om.angle_unit, &tm.angle_unit),
    ] {
        let v = pick(b, o, t).unwrap_or_else(|()| {
            conflicts.push(Conflict::Metadata {
                field: field.into(),
            });
            o.clone()
        });
        match field {
            "title" => meta.title = v,
            "length_unit" => meta.length_unit = v,
            _ => meta.angle_unit = v,
        }
    }
    meta.rollback = pick(&bm.rollback, &om.rollback, &tm.rollback).unwrap_or_else(|()| {
        conflicts.push(Conflict::Metadata {
            field: "rollback".into(),
        });
        om.rollback
    });
    let removed_by_them: HashSet<_> = bo.iter().filter(|id| !to.contains(id)).collect();
    let mut order: Vec<ObjectId> = oo
        .iter()
        .filter(|id| !removed_by_them.contains(id))
        .copied()
        .collect();
    order.extend(
        to.iter()
            .filter(|id| !oo.contains(id) && !bo.contains(id))
            .copied(),
    );
    // Render with placeholder objects: names are comments only, so use ids.
    let objects: Vec<Object> = order
        .iter()
        .map(|id| {
            let mut o = Object::new("core.placeholder", format!("o{}", id.0.simple()));
            o.id = *id;
            o
        })
        .collect();
    let doc = Document::from_parts(meta, objects).map_err(crate::ProjectError::Doc)?;
    let text = crate::project::project_to_toml(&doc)
        .lines()
        .map(|l| match l.split_once(", #") {
            Some((head, _)) if l.trim_start().starts_with('"') => format!("{head},"),
            _ if l.starts_with("rollback = ") => {
                l.split_once(" #").map_or(l, |(head, _)| head).to_string()
            }
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    Ok((text, conflicts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_document::DocError;

    #[test]
    fn object_and_project_file_merges() {
        let (base, a, _) = base();
        let mut ours = base.clone();
        ours.transact("o", "t", |tx| {
            tx.set(a, "value", Some(Value::Expr("10 mm".into())))
        })
        .expect("ours");
        let mut theirs = base.clone();
        theirs
            .transact("t", "t", |tx| {
                tx.set(a, "note", Some(Value::Text("z".into())))
            })
            .expect("theirs");
        let f = |d: &Document| crate::project::object_to_toml(d.get(a).expect("a"));
        let (text, c) = merge_object_toml(&f(&base), &f(&ours), &f(&theirs)).expect("merge");
        assert!(c.is_empty());
        assert!(text.contains("10 mm") && text.contains("\"z\""), "{text}");

        let mut theirs2 = base.clone();
        theirs2
            .transact("t", "t", |tx| tx.add(Object::new("core.parameter", "new")))
            .expect("add");
        let p = crate::project::project_to_toml;
        let (text, c) = merge_project_toml(&p(&base), &p(&ours), &p(&theirs2)).expect("merge");
        assert!(c.is_empty());
        let (_, order) = crate::project::project_from_toml(&text).expect("parse");
        assert_eq!(order.len(), 3);
    }

    #[test]
    fn rollback_bar_merges_three_way() {
        let (base, a, b) = base();
        let mut ours = base.clone();
        ours.transact("bar", "t", |tx| tx.set_rollback(Some(b)))
            .expect("bar");
        let mut theirs = base.clone();
        theirs
            .transact("t", "t", |tx| {
                tx.set(a, "note", Some(Value::Text("y".into())))
            })
            .expect("theirs");
        let m = merge3(&base, &ours, &theirs);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        assert_eq!(m.document.rollback(), Some(b));
        let m = merge3(&base, &theirs, &ours);
        assert_eq!(m.document.rollback(), Some(b), "taken from their side");

        let mut theirs2 = base.clone();
        theirs2
            .transact("bar", "t", |tx| tx.set_rollback(Some(a)))
            .expect("bar");
        let m = merge3(&base, &ours, &theirs2);
        assert_eq!(m.document.rollback(), Some(b), "ours wins a conflict");
        assert!(
            m.conflicts
                .iter()
                .any(|c| c.to_string().contains("rollback"))
        );

        let p = crate::project::project_to_toml;
        let (text, c) = merge_project_toml(&p(&base), &p(&theirs), &p(&ours)).expect("merge");
        assert!(c.is_empty(), "{c:?}");
        assert!(text.contains(&format!("rollback = \"{b}\"\n")), "{text}");
        let (meta, _) = crate::project::project_from_toml(&text).expect("parse");
        assert_eq!(meta.rollback, Some(b));
    }

    fn base() -> (Document, ObjectId, ObjectId) {
        let mut d = Document::new("doc");
        let (a, b) = d
            .transact("init", "t", |tx| {
                let a = tx.add(
                    Object::new("core.parameter", "a")
                        .with("value", Value::Expr("1 mm".into()))
                        .with("note", Value::Text("x".into())),
                )?;
                let b = tx.add(
                    Object::new("core.parameter", "b").with("value", Value::Expr("2 mm".into())),
                )?;
                Ok::<_, DocError>((a, b))
            })
            .expect("init");
        (d, a, b)
    }

    #[test]
    fn independent_changes_merge_cleanly() {
        let (base, a, b) = base();
        let mut ours = base.clone();
        ours.transact("o", "t", |tx| {
            tx.set(a, "value", Some(Value::Expr("10 mm".into())))?;
            tx.add(Object::new("core.parameter", "c"))
        })
        .expect("ours");
        let mut theirs = base.clone();
        theirs
            .transact("t", "t", |tx| {
                tx.set(a, "note", Some(Value::Text("y".into())))?;
                tx.rename(b, "beta")?;
                tx.add(Object::new("core.parameter", "d"))
            })
            .expect("theirs");
        let m = merge3(&base, &ours, &theirs);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        let doc = m.document;
        let oa = doc.get(a).expect("a");
        assert_eq!(oa.props["value"], Value::Expr("10 mm".into()));
        assert_eq!(oa.props["note"], Value::Text("y".into()));
        assert_eq!(doc.get(b).expect("b").name, "beta");
        assert!(doc.by_name("c").is_some() && doc.by_name("d").is_some());
    }

    #[test]
    fn same_property_conflicts_keep_ours() {
        let (base, a, _) = base();
        let mut ours = base.clone();
        ours.transact("o", "t", |tx| {
            tx.set(a, "value", Some(Value::Expr("10 mm".into())))
        })
        .expect("ours");
        let mut theirs = base.clone();
        theirs
            .transact("t", "t", |tx| {
                tx.set(a, "value", Some(Value::Expr("20 mm".into())))
            })
            .expect("theirs");
        let m = merge3(&base, &ours, &theirs);
        assert_eq!(m.conflicts.len(), 1);
        assert_eq!(
            m.document.get(a).expect("a").props["value"],
            Value::Expr("10 mm".into())
        );
        assert!(m.conflicts[0].to_string().contains("kept ours"));
    }

    #[test]
    fn delete_vs_modify() {
        let (base, a, b) = base();
        let mut ours = base.clone();
        ours.transact("o", "t", |tx| tx.remove(a).map(|_| ()))
            .expect("ours");
        let mut theirs = base.clone();
        theirs
            .transact("t", "t", |tx| {
                tx.set(a, "value", Some(Value::Expr("3 mm".into())))
            })
            .expect("theirs");
        let m = merge3(&base, &ours, &theirs);
        assert!(matches!(m.conflicts[..], [Conflict::DeleteModify { .. }]));
        assert!(m.document.get(a).is_some());
        // Clean delete when the other side did not touch it.
        let mut ours2 = base.clone();
        ours2
            .transact("o", "t", |tx| tx.remove(b).map(|_| ()))
            .expect("ours");
        let m2 = merge3(&base, &ours2, &base);
        assert!(m2.conflicts.is_empty());
        assert!(m2.document.get(b).is_none());
    }

    #[test]
    fn name_collision_is_resolved() {
        let (base, _, _) = base();
        let mut ours = base.clone();
        ours.transact("o", "t", |tx| tx.add(Object::new("core.parameter", "c")))
            .expect("ours");
        let mut theirs = base.clone();
        theirs
            .transact("t", "t", |tx| tx.add(Object::new("core.parameter", "c")))
            .expect("theirs");
        let m = merge3(&base, &ours, &theirs);
        assert!(matches!(m.conflicts[..], [Conflict::NameCollision { .. }]));
        assert!(m.document.by_name("c").is_some() && m.document.by_name("c_2").is_some());
    }

    #[test]
    fn merge_with_self_is_identity() {
        let (base, _, _) = base();
        let m = merge3(&base, &base, &base);
        assert!(m.conflicts.is_empty());
        assert_eq!(m.document, base);
    }
}
