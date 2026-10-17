//! Minimal JSON Schema (draft-07) validator for tests.
//!
//! Supports the keywords produced by `schemars` for Gustave types: `$ref` (local
//! `#/definitions/…`), `type` (string or list), `properties`, `required`,
//! `additionalProperties` (boolean or schema), `items` (single schema), `oneOf`, `anyOf`,
//! `allOf`, `not`, `enum`, `const`, `pattern`, `minLength`, `maxLength`, `minimum`,
//! `maximum`, `minItems`, `maxItems`, boolean schemas. Other keywords (`format`, `title`,
//! `description`, `default`…) are ignored. Enough to check that written files conform to
//! a committed schema, without a full validator dependency.

use serde_json::Value as J;

/// Validates `instance` against `schema` (a root schema holding its `definitions`).
/// Returns every violation found, as `"<json pointer>: <message>"`.
pub fn validate(schema: &J, instance: &J) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    check(schema, schema, instance, "", &mut errors, 0);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn type_matches(t: &str, v: &J) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "number" => v.is_number(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        _ => false,
    }
}

fn resolve<'a>(root: &'a J, reference: &str) -> Option<&'a J> {
    let path = reference.strip_prefix('#')?;
    if path.is_empty() {
        return Some(root);
    }
    root.pointer(path)
}

fn check(root: &J, schema: &J, v: &J, at: &str, errors: &mut Vec<String>, depth: usize) {
    if depth > 64 {
        errors.push(format!("{at}: schema recursion too deep"));
        return;
    }
    let s = match schema {
        J::Bool(true) => return,
        J::Bool(false) => {
            errors.push(format!("{at}: no value allowed"));
            return;
        }
        J::Object(s) => s,
        _ => {
            errors.push(format!("{at}: invalid schema"));
            return;
        }
    };
    let mut err = |m: String| errors.push(format!("{at}: {m}"));
    if let Some(r) = s.get("$ref").and_then(J::as_str) {
        match resolve(root, r) {
            Some(target) => {
                let mut sub = Vec::new();
                check(root, target, v, at, &mut sub, depth + 1);
                errors.extend(sub);
            }
            None => err(format!("unresolved $ref {r}")),
        }
        return;
    }
    let mut errors_here: Vec<String> = Vec::new();
    let mut push = |m: String| errors_here.push(format!("{at}: {m}"));
    match s.get("type") {
        Some(J::String(t)) if !type_matches(t, v) => push(format!("expected {t}, got {v}")),
        Some(J::Array(ts)) if !ts.iter().filter_map(J::as_str).any(|t| type_matches(t, v)) => {
            push(format!("expected one of {ts:?}, got {v}"))
        }
        _ => {}
    }
    if let Some(J::Array(options)) = s.get("enum") {
        if !options.contains(v) {
            push(format!("{v} is not one of {options:?}"));
        }
    }
    if let Some(c) = s.get("const") {
        if c != v {
            push(format!("expected {c}, got {v}"));
        }
    }
    if let J::String(text) = v {
        let len = text.chars().count() as u64;
        if let Some(min) = s.get("minLength").and_then(J::as_u64) {
            if len < min {
                push(format!("string shorter than {min}"));
            }
        }
        if let Some(max) = s.get("maxLength").and_then(J::as_u64) {
            if len > max {
                push(format!("string longer than {max}"));
            }
        }
        if let Some(p) = s.get("pattern").and_then(J::as_str) {
            match regex_lite::Regex::new(p) {
                Ok(re) if !re.is_match(text) => push(format!("{text:?} does not match {p}")),
                Ok(_) => {}
                Err(e) => push(format!("invalid pattern {p}: {e}")),
            }
        }
    }
    if let Some(n) = v.as_f64() {
        if let Some(min) = s.get("minimum").and_then(J::as_f64) {
            if n < min {
                push(format!("{n} < minimum {min}"));
            }
        }
        if let Some(max) = s.get("maximum").and_then(J::as_f64) {
            if n > max {
                push(format!("{n} > maximum {max}"));
            }
        }
    }
    errors.append(&mut errors_here);
    if let (J::Object(map), Some(J::Object(props))) = (v, s.get("properties")) {
        for (k, sub) in props {
            if let Some(child) = map.get(k) {
                check(root, sub, child, &format!("{at}/{k}"), errors, depth + 1);
            }
        }
    }
    if let J::Object(map) = v {
        if let Some(J::Array(req)) = s.get("required") {
            for k in req.iter().filter_map(J::as_str) {
                if !map.contains_key(k) {
                    errors.push(format!("{at}: missing required property `{k}`"));
                }
            }
        }
        let known = |k: &str| {
            s.get("properties")
                .and_then(J::as_object)
                .is_some_and(|p| p.contains_key(k))
        };
        match s.get("additionalProperties") {
            Some(J::Bool(false)) => {
                for k in map.keys().filter(|k| !known(k)) {
                    errors.push(format!("{at}: unexpected property `{k}`"));
                }
            }
            Some(sub @ J::Object(_)) => {
                for (k, child) in map.iter().filter(|(k, _)| !known(k)) {
                    check(root, sub, child, &format!("{at}/{k}"), errors, depth + 1);
                }
            }
            _ => {}
        }
    }
    if let J::Array(items) = v {
        if let Some(sub) = s.get("items") {
            for (i, child) in items.iter().enumerate() {
                check(root, sub, child, &format!("{at}/{i}"), errors, depth + 1);
            }
        }
        if let Some(min) = s.get("minItems").and_then(J::as_u64) {
            if (items.len() as u64) < min {
                errors.push(format!("{at}: fewer than {min} items"));
            }
        }
        if let Some(max) = s.get("maxItems").and_then(J::as_u64) {
            if items.len() as u64 > max {
                errors.push(format!("{at}: more than {max} items"));
            }
        }
    }
    let passes = |sub: &J| {
        let mut e = Vec::new();
        check(root, sub, v, at, &mut e, depth + 1);
        e.is_empty()
    };
    if let Some(J::Array(all)) = s.get("allOf") {
        for sub in all {
            check(root, sub, v, at, errors, depth + 1);
        }
    }
    if let Some(J::Array(any)) = s.get("anyOf") {
        if !any.iter().any(passes) {
            errors.push(format!("{at}: matches none of anyOf"));
        }
    }
    if let Some(J::Array(one)) = s.get("oneOf") {
        let n = one.iter().filter(|sub| passes(sub)).count();
        if n != 1 {
            errors.push(format!(
                "{at}: matches {n} branches of oneOf (expected 1): {v}"
            ));
        }
    }
    if let Some(not) = s.get("not") {
        if passes(not) {
            errors.push(format!("{at}: matches a `not` schema"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn core_keywords() {
        let schema = json!({
            "type": "object",
            "properties": {
                "n": { "type": "integer", "minimum": 1 },
                "s": { "type": "string", "pattern": "^[a-z]+$" },
                "l": { "type": "array", "items": { "$ref": "#/definitions/V" } }
            },
            "required": ["n"],
            "additionalProperties": false,
            "definitions": { "V": { "oneOf": [{ "type": "string" }, { "type": "number" }] } }
        });
        assert!(validate(&schema, &json!({"n": 2, "s": "ab", "l": ["x", 1.5]})).is_ok());
        let errs = validate(&schema, &json!({"s": "A", "l": [true], "z": 0})).expect_err("bad");
        assert_eq!(errs.len(), 4, "{errs:?}");
        assert!(validate(&schema, &json!({"n": 0})).is_err());
    }
}
