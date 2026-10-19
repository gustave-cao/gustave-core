//! JSON Schema of the text export (`.gustaveproj/` files), generated from the code.
//!
//! TOML files map to the JSON data model (tables → objects, arrays → arrays), so the
//! schemas validate `project.toml` and `objects/<uuid>.toml` once parsed (editors such as
//! Taplo apply JSON Schemas to TOML). The committed copies live in
//! `gustave-vcs/schema/` and `gustave-spec/format/`; a test regenerates them and fails if
//! they are stale (`GUSTAVE_BLESS=1` rewrites them).

use gustave_document::{ObjectId, Value};
use indexmap::IndexMap;
use schemars::JsonSchema;
use schemars::schema::RootSchema;

/// `objects/<uuid>.toml`: one object of the document.
#[derive(JsonSchema)]
#[schemars(deny_unknown_fields)]
#[allow(dead_code)] // schema-only mirror of the file layout
struct ObjectFile {
    /// Stable identifier; also the file name (`objects/<id>.toml`).
    id: ObjectId,
    /// Kind, dotted namespace (`core.parameter`, `sketch.sketch`, `design.extrude`…).
    #[schemars(regex(pattern = r"^[A-Za-z0-9_]+(\.[A-Za-z0-9_]+)*$"))]
    kind: String,
    /// Unique name in the document, used in expressions.
    #[schemars(regex(pattern = r"^[A-Za-z][A-Za-z0-9_]*$"), length(max = 128))]
    name: String,
    /// Suppressed objects are kept but not evaluated (omitted when false).
    #[serde(default)]
    suppressed: bool,
    /// Explicit dependencies, in addition to references found in properties (omitted when
    /// empty).
    #[serde(default)]
    inputs: Vec<ObjectId>,
    /// Typed properties, one per line, in document order.
    #[serde(default)]
    #[schemars(with = "std::collections::BTreeMap<String, Value>")]
    props: IndexMap<String, Value>,
}

/// `project.toml`: document metadata and object order.
#[derive(JsonSchema)]
#[allow(dead_code)]
struct ProjectFile {
    /// The document.
    document: ProjectDocument,
}

/// `[document]` table of `project.toml`.
#[derive(JsonSchema)]
#[allow(dead_code)]
struct ProjectDocument {
    /// Document identifier.
    #[schemars(with = "ObjectId")]
    id: String,
    /// Title.
    title: String,
    /// Schema version (readers refuse newer versions and migrate older ones).
    #[schemars(range(min = 1))]
    schema_version: u32,
    /// Display unit for lengths (`mm`, `in`…).
    length_unit: String,
    /// Display unit for angles (`deg`, `rad`).
    angle_unit: String,
    /// Rollback bar: id of the first object below the bar (omitted when the bar is at the
    /// end; an unknown id puts the bar at the end).
    #[serde(default)]
    rollback: Option<ObjectId>,
    /// Object order (ids of `objects/*.toml`; files missing from the list come last).
    order: Vec<ObjectId>,
}

fn finish(mut root: RootSchema, title: &str, description: &str) -> RootSchema {
    let meta = root.schema.metadata();
    meta.title = Some(title.into());
    meta.description = Some(description.into());
    root
}

/// Schema of `objects/<uuid>.toml`.
pub fn object_file_schema() -> RootSchema {
    finish(
        schemars::schema_for!(ObjectFile),
        "Gustave object file (schema version 1)",
        "One object of a `.gustaveproj/` folder: `objects/<uuid>.toml`. \
         Specification: gustave-spec/format/gustave-v1.md §1, §2, §4.",
    )
}

/// Schema of `project.toml`.
pub fn project_file_schema() -> RootSchema {
    finish(
        schemars::schema_for!(ProjectFile),
        "Gustave project file (schema version 1)",
        "`project.toml` of a `.gustaveproj/` folder: metadata and object order. \
         Specification: gustave-spec/format/gustave-v1.md §1, §4.",
    )
}

/// The committed schema files: `(file name, pretty JSON + newline)`.
pub fn schema_files() -> Vec<(&'static str, String)> {
    let pretty = |s: &RootSchema| {
        let mut t = serde_json::to_string_pretty(s).unwrap_or_default();
        t.push('\n');
        t
    };
    vec![
        (
            "gustave-v1-object.schema.json",
            pretty(&object_file_schema()),
        ),
        (
            "gustave-v1-project.schema.json",
            pretty(&project_file_schema()),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{object_to_toml, project_to_toml};
    use crate::toml_emit;
    use gustave_testkit::schema::validate;
    use std::path::Path;

    fn toml_json(text: &str) -> serde_json::Value {
        let t: toml::Table = text.parse().expect("toml");
        toml_emit::to_json(&toml::Value::Table(t))
    }

    fn schema_json(root: &RootSchema) -> serde_json::Value {
        serde_json::to_value(root).expect("schema")
    }

    /// The committed schemas are exactly what the code generates.
    #[test]
    fn committed_schemas_are_up_to_date() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dirs = [
            Some(crate_dir.join("schema")),
            // Specification repository, when checked out next to gustave-core.
            Some(crate_dir.join("../../../gustave-spec/format"))
                .filter(|d| d.join("gustave-v1.md").exists()),
        ];
        let bless = std::env::var("GUSTAVE_BLESS").is_ok_and(|v| !v.is_empty() && v != "0");
        let mut stale = Vec::new();
        for dir in dirs.into_iter().flatten() {
            for (name, text) in schema_files() {
                let path = dir.join(name);
                if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                    if bless {
                        std::fs::create_dir_all(&dir).expect("dir");
                        std::fs::write(&path, &text).expect("write schema");
                    } else {
                        stale.push(path.display().to_string());
                    }
                }
            }
        }
        assert!(
            stale.is_empty(),
            "stale JSON Schemas (regenerate with GUSTAVE_BLESS=1 cargo test -p gustave-vcs): {stale:?}"
        );
    }

    #[test]
    fn written_files_conform_to_the_schemas() {
        let doc = gustave_testkit::sample_document();
        let object = schema_json(&object_file_schema());
        for o in doc.objects() {
            let text = object_to_toml(o);
            if let Err(e) = validate(&object, &toml_json(&text)) {
                panic!("{}: {e:?}\n{text}", o.name);
            }
        }
        let project = schema_json(&project_file_schema());
        validate(&project, &toml_json(&project_to_toml(&doc))).expect("project.toml");
    }

    #[test]
    fn invalid_files_are_rejected() {
        let object = schema_json(&object_file_schema());
        let bad = [
            "id = \"x\"\nkind = \"a\"\nname = \"n\"\n",
            "id = \"019b76da-a800-7000-8000-000000000000\"\nkind = \"a\"\nname = \"1n\"\n",
            "id = \"019b76da-a800-7000-8000-000000000000\"\nkind = \"a\"\nname = \"n\"\nextra = 1\n",
            "id = \"019b76da-a800-7000-8000-000000000000\"\nkind = \"a\"\nname = \"n\"\n[props]\nq = { quantity = 3 }\n",
            "id = \"019b76da-a800-7000-8000-000000000000\"\nkind = \"a\"\nname = \"n\"\n[props]\nq = { unknown = \"x\" }\n",
            "kind = \"a\"\nname = \"n\"\n",
        ];
        for text in bad {
            assert!(validate(&object, &toml_json(text)).is_err(), "{text}");
        }
    }
}
