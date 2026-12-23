//! Shared readers for loosely shaped JSON tool inputs.

use serde_json::Value;

/// First non-empty string field among `keys`.
pub(crate) fn string_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    })
}

/// An unsigned numeric field, accepting a JSON integer.
pub(crate) fn unsigned_field(value: &Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
}
