//! Semantic differences between two documents.

use gustave_document::{Document, ObjectId, Value};
use serde::Serialize;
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
    /// Metadata changed.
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
    for (field, old, new) in [
        ("title", &a.meta.title, &b.meta.title),
        ("length_unit", &a.meta.length_unit, &b.meta.length_unit),
        ("angle_unit", &a.meta.angle_unit, &b.meta.angle_unit),
    ] {
        if old != new {
            out.push(DiffEntry::Metadata {
                field: field.into(),
                old: old.clone(),
                new: new.clone(),
            });
        }
    }
    for oa in a.objects() {
        let Some(ob) = b.get(oa.id) else {
            out.push(DiffEntry::Removed {
                id: oa.id,
                name: oa.name.clone(),
                kind: oa.kind.clone(),
            });
            continue;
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
    for ob in b.objects() {
        if a.get(ob.id).is_none() {
            out.push(DiffEntry::Added {
                id: ob.id,
                name: ob.name.clone(),
                kind: ob.kind.clone(),
            });
        }
    }
    out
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
}
