use serde_json::{Map, Number, Value};

const STRIPPED_METADATA_FIELDS: &[&str] = &[
    "managedFields",
    "uid",
    "resourceVersion",
    "generation",
    "creationTimestamp",
    "selfLink",
    "ownerReferences",
];

const STRIPPED_ANNOTATIONS: &[&str] = &[
    "kubectl.kubernetes.io/last-applied-configuration",
    "deployment.kubernetes.io/revision",
];

const STRIPPED_JOB_LABELS: &[&str] = &[
    "controller-uid",
    "job-name",
    "batch.kubernetes.io/controller-uid",
    "batch.kubernetes.io/job-name",
];

pub fn normalize(value: &mut Value) {
    let Some(root) = value.as_object_mut() else {
        return;
    };

    // Clone kind and metadata name so immutable borrows end before mutable edits.
    let kind = root
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let obj_name = root
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let manual_selector = root
        .get("spec")
        .and_then(Value::as_object)
        .and_then(|s| s.get("manualSelector"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    root.remove("status");

    if let Some(metadata) = root.get_mut("metadata").and_then(Value::as_object_mut) {
        for field in STRIPPED_METADATA_FIELDS {
            metadata.remove(*field);
        }

        if let Some(annotations) = metadata
            .get_mut("annotations")
            .and_then(Value::as_object_mut)
        {
            for annotation in STRIPPED_ANNOTATIONS {
                annotations.remove(*annotation);
            }
            if annotations.is_empty() {
                metadata.remove("annotations");
            }
        }

        if kind == "Job" {
            strip_job_labels_from_object(metadata);
        }

        if kind == "Namespace"
            && let Some(labels) = metadata.get_mut("labels").and_then(Value::as_object_mut)
        {
            if labels
                .get("kubernetes.io/metadata.name")
                .and_then(Value::as_str)
                == Some(obj_name.as_str())
            {
                labels.remove("kubernetes.io/metadata.name");
            }
            if labels.is_empty() {
                metadata.remove("labels");
            }
        }
    }

    let mut remove_empty_namespace_spec = false;

    if let Some(spec) = root.get_mut("spec").and_then(Value::as_object_mut) {
        if kind == "Job" {
            if let Some(template_meta) = spec
                .get_mut("template")
                .and_then(Value::as_object_mut)
                .and_then(|t| t.get_mut("metadata"))
                .and_then(Value::as_object_mut)
            {
                strip_job_labels_from_object(template_meta);
            }

            if !manual_selector
                && let Some(selector) = spec.get_mut("selector").and_then(Value::as_object_mut)
            {
                if let Some(match_labels) = selector
                    .get_mut("matchLabels")
                    .and_then(Value::as_object_mut)
                {
                    for key in STRIPPED_JOB_LABELS {
                        match_labels.remove(*key);
                    }
                    if match_labels.is_empty() {
                        selector.remove("matchLabels");
                    }
                }
                if selector.is_empty() {
                    spec.remove("selector");
                }
            }
        }

        if kind == "Namespace"
            && let Some(finalizers) = spec.get("finalizers").and_then(Value::as_array)
            && finalizers.len() == 1
            && finalizers.first().and_then(Value::as_str) == Some("kubernetes")
        {
            spec.remove("finalizers");
            if spec.is_empty() {
                remove_empty_namespace_spec = true;
            }
        }

        if kind == "Service" {
            // Strip cluster-allocated IPs on live objects so manifests without a fixed IP do not drift.
            spec.remove("clusterIP");
            spec.remove("clusterIPs");
        }
    }

    if remove_empty_namespace_spec {
        root.remove("spec");
    }

    canonicalize_value(value, None, &kind, None);
}

fn strip_job_labels_from_object(container: &mut Map<String, Value>) {
    if let Some(labels) = container.get_mut("labels").and_then(Value::as_object_mut) {
        for key in STRIPPED_JOB_LABELS {
            labels.remove(*key);
        }
        if labels.is_empty() {
            container.remove("labels");
        }
    }
}

fn canonicalize_value(
    value: &mut Value,
    parent_key: Option<&str>,
    kind: &str,
    grandparent_key: Option<&str>,
) {
    match value {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let is_quantity_field = is_quantity_key(&key)
                    || matches!(parent_key, Some("limits" | "requests" | "hard" | "used"));

                if let Some(child) = map.get_mut(&key) {
                    if is_quantity_field {
                        canonicalize_quantity_node(child);
                    }
                    canonicalize_value(child, Some(&key), kind, parent_key);
                }

                // NetworkPolicy requires an explicit empty podSelector map to select all pods.
                let is_protected_netpol_selector =
                    kind == "NetworkPolicy" && key == "podSelector" && parent_key == Some("spec");
                let is_protected_match_labels =
                    key == "matchLabels" && grandparent_key == Some("spec");

                if !is_protected_netpol_selector
                    && !is_protected_match_labels
                    && is_effectively_empty(map.get(&key))
                {
                    map.remove(&key);
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                canonicalize_value(item, parent_key, kind, grandparent_key);
            }
        }
        _ => {}
    }
}

fn is_quantity_key(key: &str) -> bool {
    matches!(
        key,
        "cpu" | "memory" | "storage" | "ephemeral-storage" | "sizeLimit"
    )
}

fn is_effectively_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Object(map)) => map.is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

fn canonicalize_quantity_node(value: &mut Value) {
    let raw = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return,
    };

    if let Some(canonical) = parse_k8s_quantity(&raw) {
        *value = canonical;
    }
}

/// Converts Kubernetes CPU and byte quantities into canonical numeric representations
/// so equivalent notations like "500m" and "0.5" or "1Gi" and "1024Mi" compare equal.
pub fn parse_k8s_quantity(input: &str) -> Option<Value> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }

    if let Some(milli_str) = s.strip_suffix('m') {
        let milli: f64 = milli_str.parse().ok()?;
        if !milli.is_finite() {
            return None;
        }
        return number_value(milli / 1000.0);
    }

    let (num_part, multiplier): (&str, f64) = if let Some(n) = s.strip_suffix("Ki") {
        (n, 1024.0)
    } else if let Some(n) = s.strip_suffix("Mi") {
        (n, 1024.0 * 1024.0)
    } else if let Some(n) = s.strip_suffix("Gi") {
        (n, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(n) = s.strip_suffix("Ti") {
        (n, 1024.0_f64.powi(4))
    } else if let Some(n) = s.strip_suffix("Pi") {
        (n, 1024.0_f64.powi(5))
    } else if let Some(n) = s.strip_suffix("Ei") {
        (n, 1024.0_f64.powi(6))
    } else if let Some(n) = s.strip_suffix('k') {
        (n, 1_000.0)
    } else if let Some(n) = s.strip_suffix('M') {
        (n, 1_000_000.0)
    } else if let Some(n) = s.strip_suffix('G') {
        (n, 1_000_000_000.0)
    } else if let Some(n) = s.strip_suffix('T') {
        (n, 1_000_000_000_000.0)
    } else if let Some(n) = s.strip_suffix('P') {
        (n, 1_000_000_000_000_000.0)
    } else if let Some(n) = s.strip_suffix('E') {
        (n, 1_000_000_000_000_000_000.0)
    } else {
        (s, 1.0)
    };

    let base: f64 = num_part.parse().ok()?;
    if !base.is_finite() {
        return None;
    }

    number_value(base * multiplier)
}

fn number_value(val: f64) -> Option<Value> {
    if val.fract() == 0.0 && val >= (i64::MIN as f64) && val <= (i64::MAX as f64) {
        #[allow(clippy::cast_possible_truncation)]
        return Some(Value::Number(Number::from(val as i64)));
    }
    Number::from_f64(val).map(Value::Number)
}

#[allow(dead_code)]
fn _clean_empty_object(map: &mut Map<String, Value>) {
    map.retain(|_, v| !is_effectively_empty(Some(v)));
}
