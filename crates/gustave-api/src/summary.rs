use gustave_document::{Document, ObjectState, Value};
use serde::Serialize;
use std::collections::BTreeMap;

/// Structured summary of a document, designed to be read by humans and language models.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct DocumentSummary {
    /// Title.
    pub title: String,
    /// Preferred length unit.
    pub length_unit: String,
    /// Number of objects.
    pub object_count: usize,
    /// Object count per kind.
    pub kinds: BTreeMap<String, usize>,
    /// Parameters with source and evaluated value.
    pub parameters: Vec<ParameterSummary>,
    /// Every object with its state.
    pub objects: Vec<ObjectSummary>,
    /// Objects in error: `(name, fault)` (code, parameters, English message).
    pub errors: Vec<(String, gustave_document::Fault)>,
    /// Rollback bar of the construction tree.
    pub rollback: RollbackSummary,
}

/// The rollback bar in the summary.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct RollbackSummary {
    /// `"end"`, or the name of the first object below the bar.
    pub position: String,
    /// Number of objects above the bar: new objects are inserted there.
    pub index: usize,
    /// Rolled-back objects (below the bar, not evaluated), in tree order.
    pub rolled_back: Vec<String>,
}

/// A parameter in the summary.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ParameterSummary {
    /// Name.
    pub name: String,
    /// Source (expression or literal).
    pub source: String,
    /// Evaluated value, if available.
    pub value: Option<String>,
}

/// An object in the summary.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ObjectSummary {
    /// Name.
    pub name: String,
    /// Kind.
    pub kind: String,
    /// `ok`, `dirty`, `error`, `blocked`, `suppressed` or `rolled_back` (below the
    /// rollback bar).
    pub state: String,
}

fn state_label(doc: &Document, o: &gustave_document::Object) -> String {
    if o.suppressed {
        return "suppressed".into();
    }
    if doc.is_rolled_back(o.id) {
        return "rolled_back".into();
    }
    match doc.state(o.id) {
        ObjectState::Ok => "ok",
        ObjectState::Dirty => "dirty",
        ObjectState::Error(_) => "error",
        ObjectState::Blocked(_) => "blocked",
    }
    .into()
}

/// Builds the summary (call after recompute for evaluated values).
pub fn document_summary(doc: &Document) -> DocumentSummary {
    let mut kinds = BTreeMap::new();
    let mut parameters = Vec::new();
    let mut objects = Vec::new();
    let mut errors = Vec::new();
    for o in doc.objects() {
        *kinds.entry(o.kind.clone()).or_insert(0) += 1;
        if o.kind == "core.parameter" {
            parameters.push(ParameterSummary {
                name: o.name.clone(),
                source: match o.props.get("value") {
                    Some(Value::Expr(e)) => e.clone(),
                    Some(v) => v.to_string(),
                    None => String::new(),
                },
                value: doc
                    .outputs(o.id)
                    .and_then(|out| out.get("value"))
                    .map(ToString::to_string),
            });
        }
        if let ObjectState::Error(m) | ObjectState::Blocked(m) = doc.state(o.id) {
            errors.push((o.name.clone(), m));
        }
        objects.push(ObjectSummary {
            name: o.name.clone(),
            kind: o.kind.clone(),
            state: state_label(doc, o),
        });
    }
    DocumentSummary {
        title: doc.meta.title.clone(),
        length_unit: doc.meta.length_unit.clone(),
        object_count: doc.len(),
        kinds,
        parameters,
        objects,
        errors,
        rollback: {
            let r = crate::core_ops::rollback_state(doc);
            RollbackSummary {
                position: r.position,
                index: r.index,
                rolled_back: r.rolled_back,
            }
        },
    }
}

/// Compact Markdown rendering of the summary.
pub fn summary_markdown(doc: &Document) -> String {
    let s = document_summary(doc);
    let mut md = format!(
        "# {}\n\n{} objects · unit {}\n",
        s.title, s.object_count, s.length_unit
    );
    if !s.parameters.is_empty() {
        md.push_str("\n## Parameters\n\n| name | source | value |\n|---|---|---|\n");
        for p in &s.parameters {
            md.push_str(&format!(
                "| {} | `{}` | {} |\n",
                p.name,
                p.source,
                p.value.as_deref().unwrap_or("—")
            ));
        }
    }
    if !s.rollback.rolled_back.is_empty() || s.rollback.position != "end" {
        md.push_str(&format!(
            "\nRollback bar before **{}**: {} object(s) rolled back.\n",
            s.rollback.position,
            s.rollback.rolled_back.len()
        ));
    }
    md.push_str("\n## Objects\n\n");
    for o in &s.objects {
        md.push_str(&format!("- {} ({}) — {}\n", o.name, o.kind, o.state));
    }
    if !s.errors.is_empty() {
        md.push_str("\n## Errors\n\n");
        for (n, m) in &s.errors {
            md.push_str(&format!("- **{n}**: {m}\n"));
        }
    }
    md
}
