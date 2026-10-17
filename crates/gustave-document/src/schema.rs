//! JSON Schema of the canonical serialized forms ([`Value`], [`ObjectId`]), used to
//! document the text formats (`gustave-spec/format/`). Generated with `schemars`.

use crate::{ObjectId, Value};
use schemars::JsonSchema;
use schemars::r#gen::SchemaGenerator;
use schemars::schema::Schema;
use serde_json::json;

fn from_json(v: serde_json::Value) -> Schema {
    // The literals below are valid schemas: deserialization cannot fail.
    serde_json::from_value(v).unwrap_or(Schema::Bool(true))
}

impl JsonSchema for ObjectId {
    fn schema_name() -> String {
        "ObjectId".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        from_json(json!({
            "description": "Object identifier (UUID, version 7 for new objects).",
            "type": "string",
            "format": "uuid",
            "pattern": "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$"
        }))
    }
}

impl JsonSchema for Value {
    fn schema_name() -> String {
        "Value".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let value = serde_json::to_value(generator.subschema_for::<Value>()).unwrap_or_default();
        let id = serde_json::to_value(generator.subschema_for::<ObjectId>()).unwrap_or_default();
        let tagged = |key: &str, description: &str, schema: serde_json::Value| {
            json!({
                "title": key,
                "description": description,
                "type": "object",
                "properties": { key: schema },
                "required": [key],
                "additionalProperties": false
            })
        };
        from_json(json!({
            "description": "Typed property value, canonical form (gustave-v1 §2). Native \
                            values for booleans, integers, reals, texts and lists; \
                            single-key tables for the other types.",
            "anyOf": [
                { "title": "bool", "type": "boolean" },
                { "title": "int", "type": "integer" },
                { "title": "real", "description": "Dimensionless real (written with a decimal point).", "type": "number" },
                { "title": "text", "type": "string" },
                { "title": "list", "type": "array", "items": value },
                tagged("quantity",
                    "Quantity: `<value> <unit expression>` (written in base units: mm, kg, s, A, K, mol, cd, rad; any known unit is read).",
                    json!({ "type": "string", "minLength": 1 })),
                tagged("expr", "Parametric expression (gustave-expr language).", json!({ "type": "string" })),
                tagged("text", "Explicit text (read only; written as a plain string).", json!({ "type": "string" })),
                tagged("ref", "Reference to an object.", id.clone()),
                tagged("refs", "References to objects.", json!({ "type": "array", "items": id })),
                tagged("json",
                    "Structured data: native table/array/scalar, or JSON text (string) for data the text format cannot hold (null, integers above 2^63-1).",
                    json!({ "not": { "type": "null" } }))
            ]
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_schema_lists_every_tag() {
        let root = schemars::schema_for!(Value);
        let text = serde_json::to_string(&root).expect("json");
        for tag in ["quantity", "expr", "text", "ref", "refs", "json"] {
            assert!(text.contains(&format!("\"required\":[\"{tag}\"]")), "{tag}");
        }
        assert!(text.contains("#/definitions/Value"), "recursive lists");
    }
}
