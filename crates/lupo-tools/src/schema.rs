//! Validation of tool arguments against a JSON-Schema definition.
//!
//! A deliberately small, dependency-free subset of JSON Schema, sized for the
//! first-party tools: `type`, `enum`, `required`, `properties`,
//! `additionalProperties`, `items`, the string/number/array bounds, and `$ref`
//! to `$defs`. Unknown keywords are ignored, so richer schemas still work.

use serde_json::Value;

/// A validation failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {message}")]
pub struct ValidationError {
    /// The location of the failure, e.g. `limit` or `items[2].path`.
    pub path: String,
    /// What was wrong.
    pub message: String,
}

impl ValidationError {
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Validate `value` against `schema`.
pub fn validate(schema: &Value, value: &Value) -> Result<(), ValidationError> {
    let root = schema;
    validate_at(root, schema, value, "$")
}

fn validate_at(
    root: &Value,
    schema: &Value,
    value: &Value,
    path: &str,
) -> Result<(), ValidationError> {
    let Some(schema) = schema.as_object() else {
        return Ok(());
    };

    if let Some(reference) = schema.get("$ref").and_then(Value::as_str)
        && let Some(resolved) = resolve_ref(root, reference)
    {
        validate_at(root, resolved, value, path)?;
    }

    if let Some(expected) = schema.get("type")
        && !type_matches(expected, value)
    {
        return Err(ValidationError::new(
            path,
            format!(
                "expected {}, got {}",
                type_names(expected),
                json_type(value)
            ),
        ));
    }

    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.iter().any(|item| item == value)
    {
        return Err(ValidationError::new(path, "not an allowed value"));
    }

    match value {
        Value::Object(map) => {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        return Err(ValidationError::new(join(path, key), "missing"));
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            if let Some(properties) = properties {
                for (key, subschema) in properties {
                    if let Some(child) = map.get(key) {
                        validate_at(root, subschema, child, &join(path, key))?;
                    }
                }
            }
            if schema.get("additionalProperties") == Some(&Value::Bool(false))
                && let Some(properties) = properties
            {
                for key in map.keys() {
                    if !properties.contains_key(key) {
                        return Err(ValidationError::new(join(path, key), "unknown property"));
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(subschema) = schema.get("items") {
                for (index, item) in items.iter().enumerate() {
                    validate_at(root, subschema, item, &format!("{path}[{index}]"))?;
                }
            }
            check_bounds(schema, "minItems", "maxItems", items.len(), path)?;
        }
        Value::String(text) => {
            check_bounds(schema, "minLength", "maxLength", text.chars().count(), path)?;
        }
        Value::Number(number) => {
            if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
                && number.as_f64().is_some_and(|n| n < minimum)
            {
                return Err(ValidationError::new(
                    path,
                    format!("below minimum {minimum}"),
                ));
            }
            if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
                && number.as_f64().is_some_and(|n| n > maximum)
            {
                return Err(ValidationError::new(
                    path,
                    format!("above maximum {maximum}"),
                ));
            }
        }
        _ => {}
    }

    Ok(())
}

fn check_bounds(
    schema: &serde_json::Map<String, Value>,
    min_key: &str,
    max_key: &str,
    length: usize,
    path: &str,
) -> Result<(), ValidationError> {
    if let Some(minimum) = schema.get(min_key).and_then(Value::as_u64)
        && (length as u64) < minimum
    {
        return Err(ValidationError::new(
            path,
            format!("needs at least {minimum}"),
        ));
    }
    if let Some(maximum) = schema.get(max_key).and_then(Value::as_u64)
        && (length as u64) > maximum
    {
        return Err(ValidationError::new(
            path,
            format!("allows at most {maximum}"),
        ));
    }
    Ok(())
}

fn resolve_ref<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let name = reference.strip_prefix("#/$defs/")?;
    root.get("$defs")?.get(name)
}

fn type_matches(expected: &Value, value: &Value) -> bool {
    match expected {
        Value::String(name) => json_type(value) == name,
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .any(|name| json_type(value) == name),
        _ => true,
    }
}

fn type_names(expected: &Value) -> String {
    match expected {
        Value::String(name) => name.clone(),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "value".to_string(),
    }
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => {
            if number.is_f64() {
                "number"
            } else {
                "integer"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn join(path: &str, key: &str) -> String {
    if path == "$" {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_valid_arguments() {
        let schema = json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1 }
            }
        });
        assert!(validate(&schema, &json!({ "path": "a.txt", "limit": 5 })).is_ok());
    }

    #[test]
    fn reports_the_failing_path() {
        let schema = json!({
            "type": "object",
            "required": ["limit"],
            "properties": { "limit": { "type": "integer" } }
        });
        let err = validate(&schema, &json!({ "limit": "five" })).unwrap_err();
        assert_eq!(err.path, "limit");
        assert!(err.message.contains("integer"));

        let err = validate(&schema, &json!({})).unwrap_err();
        assert_eq!(err.path, "limit");
        assert_eq!(err.message, "missing");
    }

    #[test]
    fn validates_nested_items() {
        let schema = json!({
            "type": "object",
            "properties": {
                "paths": { "type": "array", "items": { "type": "string" } }
            }
        });
        let err = validate(&schema, &json!({ "paths": ["ok", 2] })).unwrap_err();
        assert_eq!(err.path, "paths[1]");
    }

    #[test]
    fn enforces_enum_and_additional_properties() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "mode": { "enum": ["read", "write"] } }
        });
        assert!(validate(&schema, &json!({ "mode": "read" })).is_ok());
        assert!(validate(&schema, &json!({ "mode": "nope" })).is_err());
        assert!(validate(&schema, &json!({ "other": 1 })).is_err());
    }

    #[test]
    fn resolves_refs() {
        let schema = json!({
            "$defs": { "path": { "type": "string" } },
            "type": "object",
            "properties": { "path": { "$ref": "#/$defs/path" } }
        });
        assert!(validate(&schema, &json!({ "path": "a" })).is_ok());
        assert!(validate(&schema, &json!({ "path": 1 })).is_err());
    }
}
