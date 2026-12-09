use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};

pub const REDACTED_VALUE: &str = "<redacted>";

/// Prepares a Secret object so stringData entries match base64-encoded Secret data
/// during comparison while keeping non-secret metadata comparable.
pub fn prepare_secret_for_comparison(value: &mut Value) {
    let Some(root) = value.as_object_mut() else {
        return;
    };

    let Some(string_data) = root.remove("stringData").and_then(|v| match v {
        Value::Object(map) => Some(map),
        _ => None,
    }) else {
        return;
    };

    let data_entry = root
        .entry("data".to_string())
        .or_insert_with(|| Value::Object(Map::new()));

    if let Some(data_map) = data_entry.as_object_mut() {
        for (k, v) in string_data {
            if let Some(raw_str) = v.as_str() {
                let encoded = STANDARD.encode(raw_str.as_bytes());
                data_map.insert(k, Value::String(encoded));
            } else {
                data_map.insert(k, v);
            }
        }
    }
}

pub fn redact_secret_values(
    kind: &str,
    expected: Option<String>,
    actual: Option<String>,
) -> (Option<String>, Option<String>) {
    if kind != "Secret" {
        return (expected, actual);
    }

    (
        expected.map(|_| REDACTED_VALUE.to_string()),
        actual.map(|_| REDACTED_VALUE.to_string()),
    )
}
