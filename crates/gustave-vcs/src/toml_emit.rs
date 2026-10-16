//! Minimal canonical TOML emitter for property values (inline form, one key per line).

use serde_json::Value as J;

/// Formats a key, quoting it when it is not a bare key.
pub(crate) fn key(k: &str) -> String {
    let bare = !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare { k.to_string() } else { string(k) }
}

/// Formats a TOML basic string with escapes.
pub(crate) fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Formats a JSON value as an inline TOML value. Returns `None` for `null`.
pub(crate) fn inline(v: &J) -> Option<String> {
    Some(match v {
        J::Null => return None,
        J::Bool(b) => b.to_string(),
        J::Number(n) => {
            if let Some(i) = n.as_i64().filter(|_| !n.is_f64()) {
                i.to_string()
            } else {
                let f = n.as_f64()?;
                if f.is_finite() {
                    let s = format!("{f:?}");
                    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("nan")
                    {
                        s
                    } else {
                        format!("{s}.0")
                    }
                } else if f.is_nan() {
                    "nan".into()
                } else if f > 0.0 {
                    "inf".into()
                } else {
                    "-inf".into()
                }
            }
        }
        J::String(s) => string(s),
        J::Array(items) => {
            let parts: Vec<String> = items.iter().filter_map(inline).collect();
            format!("[{}]", parts.join(", "))
        }
        J::Object(map) => {
            // Sorted keys: TOML readers do not keep key order, so this is the canonical order.
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(k, _)| k.as_str());
            let parts: Vec<String> = entries
                .into_iter()
                .filter_map(|(k, v)| inline(v).map(|v| format!("{} = {v}", key(k))))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
    })
}

/// Above this length, a list holding tables or lists is written one element per line.
const LONG_LIST: usize = 100;

fn long_list(v: &J) -> bool {
    matches!(v, J::Array(items) if items.iter().any(|i| i.is_object() || i.is_array()))
        && inline(v).is_some_and(|t| t.len() > LONG_LIST)
}

/// Whether [`multiline`] spreads this structured value (itself or one of its entries).
pub(crate) fn spreads(v: &J) -> bool {
    match v {
        J::Object(map) => map.values().any(long_list),
        _ => long_list(v),
    }
}

/// Like [`inline`], but writes a long list holding tables or lists one element per line,
/// so that a diff shows which element changed.
pub(crate) fn multiline(v: &J) -> Option<String> {
    let J::Array(items) = v else {
        return inline(v);
    };
    if !long_list(v) {
        return inline(v);
    }
    let mut s = String::from("[\n");
    for i in items.iter().filter_map(inline) {
        s.push_str(&format!("  {i},\n"));
    }
    s.push(']');
    Some(s)
}

/// Converts a parsed TOML value back to JSON.
pub(crate) fn to_json(v: &toml::Value) -> J {
    match v {
        toml::Value::String(s) => J::String(s.clone()),
        toml::Value::Integer(i) => J::from(*i),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map_or(J::Null, J::Number),
        toml::Value::Boolean(b) => J::Bool(*b),
        toml::Value::Datetime(d) => J::String(d.to_string()),
        toml::Value::Array(a) => J::Array(a.iter().map(to_json).collect()),
        toml::Value::Table(t) => {
            J::Object(t.iter().map(|(k, v)| (k.clone(), to_json(v))).collect())
        }
    }
}
