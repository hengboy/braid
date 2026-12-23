//! Shared parsing and encoding of MCP form elicitation properties.

use serde_json::{Value, json};

/// Reads the offered choices of one elicitation property.
///
/// A single-select enum uses `enum` or `oneOf[{const,title}]`; a multi-select enum keeps the same
/// shape under `items`, and the optional titled `anyOf` spelling is read as well.
pub(crate) fn elicitation_options(property: &Value) -> Vec<Value> {
    let schema = if property.get("type").and_then(Value::as_str) == Some("array") {
        property.get("items").unwrap_or(property)
    } else {
        property
    };
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .filter_map(Value::as_str)
            .map(|value| json!({ "value": value, "label": value }))
            .collect();
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(items) = schema.get(key).and_then(Value::as_array) {
            return items
                .iter()
                .filter_map(|item| {
                    let value = item.get("const").and_then(Value::as_str)?;
                    let label = item.get("title").and_then(Value::as_str).unwrap_or(value);
                    Some(json!({ "value": value, "label": label }))
                })
                .collect();
        }
    }
    Vec::new()
}

/// Coerces the selected strings of one elicitation field to the type its schema declares.
pub(crate) fn elicitation_value(property: &Value, selected: &[&String]) -> Value {
    match property.get("type").and_then(Value::as_str) {
        Some("array") => Value::Array(
            selected
                .iter()
                .map(|value| Value::String((*value).clone()))
                .collect(),
        ),
        Some("boolean") => Value::Bool(selected[0].trim().eq_ignore_ascii_case("true")),
        Some("integer") => selected[0]
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| json!(selected[0])),
        Some("number") => selected[0]
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| json!(selected[0])),
        _ => json!(selected[0]),
    }
}
