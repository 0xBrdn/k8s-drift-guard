use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStrategy {
    ByKey(&'static [&'static str]),
    UnorderedSet,
    Ordered,
}

pub fn list_strategy(pointer_path: &str, key_name: Option<&str>) -> ListStrategy {
    if is_rbac_set_path(pointer_path, key_name) {
        return ListStrategy::UnorderedSet;
    }

    let segment = key_name.unwrap_or("");
    match segment {
        "containers"
        | "initContainers"
        | "ephemeralContainers"
        | "env"
        | "volumes"
        | "imagePullSecrets" => ListStrategy::ByKey(&["name"]),
        "volumeMounts" => ListStrategy::ByKey(&["mountPath"]),
        "ports" if pointer_path.ends_with("/ports") && pointer_path.contains("/containers/") => {
            ListStrategy::ByKey(&["containerPort", "protocol"])
        }
        "ports" if pointer_path == "/spec/ports" => ListStrategy::ByKey(&["port", "protocol"]),
        _ => ListStrategy::Ordered,
    }
}

fn is_rbac_set_path(pointer_path: &str, key_name: Option<&str>) -> bool {
    matches!(key_name, Some("rules" | "subjects"))
        || pointer_path == "/rules"
        || pointer_path == "/subjects"
}

pub fn associative_item_key(
    item: &Value,
    key_fields: &[&str],
    default_protocol: &str,
) -> Option<String> {
    let obj = item.as_object()?;
    let mut parts = Vec::with_capacity(key_fields.len());

    for &field in key_fields {
        let val = match obj.get(field) {
            Some(v) if !v.is_null() => v.clone(),
            _ if field == "protocol" => Value::String(default_protocol.to_string()),
            _ => return None,
        };
        parts.push(match val {
            Value::String(s) => s,
            other => other.to_string(),
        });
    }

    Some(parts.join("|"))
}
