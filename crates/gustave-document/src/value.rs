use crate::ObjectId;
use gustave_units::Quantity;
use serde::de::{self, Deserializer};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use std::fmt;

/// A typed property value.
///
/// Serialized form (shared by JSON and TOML, designed to be diff-friendly):
/// booleans, integers, floats and strings map to native values; other variants are
/// single-key tables: `{ quantity = "12.5 mm" }`, `{ expr = "d1 * 2" }`,
/// `{ ref = "<uuid>" }`, `{ refs = [...] }`, `{ json = "<json text>" }`.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Boolean.
    Bool(bool),
    /// Integer.
    Int(i64),
    /// Dimensionless real.
    Real(f64),
    /// Dimensioned quantity.
    Quantity(Quantity),
    /// Text.
    Text(String),
    /// Parametric expression (source text), evaluated at recompute.
    Expr(String),
    /// Reference to another object.
    Ref(ObjectId),
    /// References to other objects.
    Refs(Vec<ObjectId>),
    /// Homogeneous or heterogeneous list.
    List(Vec<Value>),
    /// Structured data (e.g. sketch geometry) stored as JSON.
    Json(serde_json::Value),
}

impl Value {
    /// Object ids referenced by this value (recursively).
    pub fn referenced_ids(&self) -> Vec<ObjectId> {
        match self {
            Value::Ref(id) => vec![*id],
            Value::Refs(ids) => ids.clone(),
            Value::List(items) => items.iter().flat_map(Value::referenced_ids).collect(),
            _ => Vec::new(),
        }
    }

    /// The quantity, if this value is one (reals are returned as dimensionless).
    pub fn as_quantity(&self) -> Option<Quantity> {
        match self {
            Value::Quantity(q) => Some(*q),
            Value::Real(r) => Some(Quantity::scalar(*r)),
            Value::Int(i) => Some(Quantity::scalar(*i as f64)),
            _ => None,
        }
    }

    /// Short type name, used in error messages and summaries.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Real(_) => "real",
            Value::Quantity(_) => "quantity",
            Value::Text(_) => "text",
            Value::Expr(_) => "expr",
            Value::Ref(_) => "ref",
            Value::Refs(_) => "refs",
            Value::List(_) => "list",
            Value::Json(_) => "json",
        }
    }

    /// Converts from the canonical JSON representation.
    pub fn from_json(v: &serde_json::Value) -> Result<Value, String> {
        use serde_json::Value as J;
        Ok(match v {
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => match n.as_i64() {
                Some(i) if !n.is_f64() => Value::Int(i),
                _ => Value::Real(n.as_f64().ok_or("invalid number")?),
            },
            J::String(s) => Value::Text(s.clone()),
            J::Array(items) => Value::List(
                items
                    .iter()
                    .map(Value::from_json)
                    .collect::<Result<_, _>>()?,
            ),
            J::Object(map) => {
                if map.len() != 1 {
                    return Err("tagged value must have exactly one key".into());
                }
                let (k, v) = map.iter().next().ok_or("empty table")?;
                let text = || v.as_str().ok_or_else(|| format!("`{k}` expects a string"));
                match k.as_str() {
                    "quantity" => {
                        Value::Quantity(text()?.parse::<Quantity>().map_err(|e| e.to_string())?)
                    }
                    "expr" => Value::Expr(text()?.to_string()),
                    // Explicit text (useful when a string would otherwise be interpreted,
                    // e.g. a designation starting with `=`). Serialized back as a plain string.
                    "text" => Value::Text(text()?.to_string()),
                    "ref" => Value::Ref(text()?.parse().map_err(|_| "invalid object id")?),
                    "refs" => Value::Refs(
                        v.as_array()
                            .ok_or("`refs` expects an array")?
                            .iter()
                            .map(|s| {
                                s.as_str()
                                    .and_then(|s| s.parse().ok())
                                    .ok_or_else(|| "invalid object id".to_string())
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                    // Native form (`{ json = { … } }`), or JSON text: the legacy form, still
                    // written for data TOML cannot hold (see `json_is_native`).
                    "json" => match v {
                        J::String(t) => {
                            Value::Json(serde_json::from_str(t).map_err(|e| e.to_string())?)
                        }
                        other => Value::Json(other.clone()),
                    },
                    other => return Err(format!("unknown value tag `{other}`")),
                }
            }
            J::Null => return Err("null is not a valid value".into()),
        })
    }

    /// Converts to the canonical JSON representation.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Lossless text form of a quantity: shortest round-trip float + base unit expression.
pub(crate) fn quantity_to_text(q: &Quantity) -> String {
    let dim = q.dimension();
    if dim.is_none() {
        format!("{:?}", q.base_value())
    } else {
        format!("{:?} {}", q.base_value(), dim)
    }
}

/// Whether structured data is written natively rather than as JSON text: TOML has no
/// `null` nor integers above `i64::MAX`, and a top-level string would read back as JSON text.
pub fn json_is_native(j: &serde_json::Value) -> bool {
    fn ok(j: &serde_json::Value) -> bool {
        use serde_json::Value as J;
        match j {
            J::Null => false,
            J::Number(n) => n.is_f64() || n.as_i64().is_some(),
            J::Array(a) => a.iter().all(ok),
            J::Object(m) => m.values().all(ok),
            J::Bool(_) | J::String(_) => true,
        }
    }
    !j.is_string() && ok(j)
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let tagged = |s: S, k: &str, v: &dyn erased::Ser| -> Result<S::Ok, S::Error> {
            let mut m = s.serialize_map(Some(1))?;
            m.serialize_entry(k, &erased::Wrap(v))?;
            m.end()
        };
        match self {
            Value::Bool(b) => s.serialize_bool(*b),
            Value::Int(i) => s.serialize_i64(*i),
            Value::Real(r) => s.serialize_f64(*r),
            Value::Text(t) => s.serialize_str(t),
            Value::List(items) => items.serialize(s),
            Value::Quantity(q) => tagged(s, "quantity", &quantity_to_text(q)),
            Value::Expr(e) => tagged(s, "expr", e),
            Value::Ref(id) => tagged(s, "ref", &id.to_string()),
            Value::Refs(ids) => {
                let v: Vec<String> = ids.iter().map(ToString::to_string).collect();
                tagged(s, "refs", &v)
            }
            Value::Json(j) if json_is_native(j) => tagged(s, "json", j),
            Value::Json(j) => tagged(s, "json", &j.to_string()),
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let j = serde_json::Value::deserialize(d)?;
        Value::from_json(&j).map_err(de::Error::custom)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Real(r) => write!(f, "{r}"),
            Value::Quantity(q) => write!(f, "{q}"),
            Value::Text(t) => write!(f, "{t:?}"),
            Value::Expr(e) => write!(f, "= {e}"),
            Value::Ref(id) => write!(f, "@{id}"),
            Value::Refs(ids) => write!(f, "@[{} objects]", ids.len()),
            Value::List(items) => write!(f, "[{} items]", items.len()),
            Value::Json(_) => f.write_str("{…}"),
        }
    }
}

/// Minimal type erasure so the tagged-map helper can take heterogeneous payloads.
mod erased {
    use serde::{Serialize, Serializer};

    pub trait Ser {
        fn ser_json(&self) -> serde_json::Value;
    }
    impl<T: Serialize + ?Sized> Ser for T {
        fn ser_json(&self) -> serde_json::Value {
            serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
        }
    }
    pub struct Wrap<'a>(pub &'a dyn Ser);
    impl Serialize for Wrap<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            self.0.ser_json().serialize(s)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_units::Dimension;

    fn roundtrip(v: Value) {
        let j = serde_json::to_string(&v).expect("serialize");
        let back: Value = serde_json::from_str(&j).expect("deserialize");
        assert_eq!(v, back, "json: {j}");
    }

    #[test]
    fn structured_data_native_and_legacy_forms() {
        let native = Value::Json(serde_json::json!({"points": [[0, 0], [1.5, 2]]}));
        assert_eq!(
            serde_json::to_string(&native).expect("serialize"),
            r#"{"json":{"points":[[0,0],[1.5,2]]}}"#
        );
        // Data TOML cannot hold stays JSON text.
        for j in [
            serde_json::json!({"a": null}),
            serde_json::json!("text"),
            serde_json::json!([u64::MAX]),
        ] {
            let v = Value::Json(j);
            assert!(serde_json::to_value(&v).expect("serialize")["json"].is_string());
            roundtrip(v);
        }
        // Files written before the native form still read.
        let legacy: Value =
            serde_json::from_str(r#"{"json":"{\"k\":[1,2]}"}"#).expect("legacy form");
        assert_eq!(legacy, Value::Json(serde_json::json!({"k": [1, 2]})));
    }

    #[test]
    fn json_roundtrip_all_variants() {
        roundtrip(Value::Bool(true));
        roundtrip(Value::Int(-3));
        roundtrip(Value::Real(0.1));
        roundtrip(Value::Text("hello".into()));
        roundtrip(Value::Quantity(Quantity::mm(12.5)));
        roundtrip(Value::Quantity(Quantity::deg(30.0)));
        roundtrip(Value::Quantity(Quantity::from_base(
            1234.5,
            Dimension::FORCE,
        )));
        roundtrip(Value::Expr("d1 * 2 + 5 mm".into()));
        roundtrip(Value::Ref(ObjectId::new()));
        roundtrip(Value::Refs(vec![ObjectId::new(), ObjectId::new()]));
        roundtrip(Value::List(vec![Value::Int(1), Value::Text("a".into())]));
        roundtrip(Value::Json(serde_json::json!({"points": [[0, 0], [1, 2]]})));
    }

    #[test]
    fn explicit_text_tag() {
        let v = Value::from_json(&serde_json::json!({"text": "=A1-K1"})).expect("valid");
        assert_eq!(v, Value::Text("=A1-K1".into()));
    }

    #[test]
    fn readable_form() {
        let j = serde_json::to_string(&Value::Quantity(Quantity::mm(12.5))).expect("ok");
        assert_eq!(j, r#"{"quantity":"12.5 mm"}"#);
    }
}
