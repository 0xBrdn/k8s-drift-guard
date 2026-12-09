use serde_json::{Map, Value, json};

const SUPPORTED_KINDS: &[&str] = &[
    "Namespace",
    "ConfigMap",
    "Secret",
    "ServiceAccount",
    "Service",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "CronJob",
    "Ingress",
    "NetworkPolicy",
    "Role",
    "ClusterRole",
    "RoleBinding",
    "ClusterRoleBinding",
    "HorizontalPodAutoscaler",
    "PersistentVolumeClaim",
];

pub fn is_supported_kind(kind: &str) -> bool {
    SUPPORTED_KINDS.contains(&kind)
}

/// Applies built-in Kubernetes server defaults to a desired manifest for supported kinds.
/// Returns `true` when strict symmetric comparison applies, or `false` when falling back
/// to subset comparison for unsupported kinds (such as CRDs).
pub fn apply_server_defaults(kind: &str, desired: &mut Value) -> bool {
    if !is_supported_kind(kind) {
        tracing::warn!(
            kind = %kind,
            "kind not in built-in defaults table; comparing in subset mode"
        );
        return false;
    }

    let Some(root) = desired.as_object_mut() else {
        return true;
    };

    match kind {
        "Service" => apply_service_defaults(root),
        "Deployment" | "StatefulSet" | "DaemonSet" => apply_controller_defaults(kind, root),
        "Job" => apply_job_defaults(root),
        "CronJob" => apply_cronjob_defaults(root),
        "NetworkPolicy" => apply_network_policy_defaults(root),
        "Secret" => apply_secret_defaults(root),
        _ => {}
    }

    true
}

fn apply_service_defaults(root: &mut Map<String, Value>) {
    let Some(spec) = root.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    let svc_type = spec
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("ClusterIP")
        .to_string();
    spec.entry("type".to_string())
        .or_insert_with(|| json!(svc_type));
    spec.entry("sessionAffinity".to_string())
        .or_insert_with(|| json!("None"));

    if svc_type == "ClusterIP" {
        spec.entry("internalTrafficPolicy".to_string())
            .or_insert_with(|| json!("Cluster"));
        spec.entry("ipFamilyPolicy".to_string())
            .or_insert_with(|| json!("SingleStack"));
        spec.entry("ipFamilies".to_string())
            .or_insert_with(|| json!(["IPv4"]));

        // Align dynamically allocated clusterIP/clusterIPs when omitted in desired manifest.
        if !spec.contains_key("clusterIP") {
            spec.insert(
                "clusterIP".to_string(),
                json!("__DYNAMIC_CLUSTER_IP__"),
            );
            spec.entry("clusterIPs".to_string())
                .or_insert_with(|| json!(["__DYNAMIC_CLUSTER_IP__"]));
        }
    }

    if let Some(ports) = spec.get_mut("ports").and_then(Value::as_array_mut) {
        for port in ports {
            if let Some(port_obj) = port.as_object_mut() {
                port_obj
                    .entry("protocol".to_string())
                    .or_insert_with(|| json!("TCP"));
                if let Some(target_port) = port_obj.get("targetPort").cloned() {
                    port_obj
                        .entry("targetPort".to_string())
                        .or_insert(target_port);
                } else if let Some(p) = port_obj.get("port").cloned() {
                    port_obj.entry("targetPort".to_string()).or_insert(p);
                }
            }
        }
    }
}

fn apply_controller_defaults(kind: &str, root: &mut Map<String, Value>) {
    let Some(spec) = root.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };

    if kind == "Deployment" {
        spec.entry("replicas".to_string())
            .or_insert_with(|| json!(1));
        spec.entry("revisionHistoryLimit".to_string())
            .or_insert_with(|| json!(10));
        spec.entry("progressDeadlineSeconds".to_string())
            .or_insert_with(|| json!(600));
        if !spec.contains_key("strategy") {
            spec.insert(
                "strategy".to_string(),
                json!({
                    "type": "RollingUpdate",
                    "rollingUpdate": {
                        "maxUnavailable": "25%",
                        "maxSurge": "25%"
                    }
                }),
            );
        }
    }

    if kind == "StatefulSet" {
        spec.entry("replicas".to_string())
            .or_insert_with(|| json!(1));
        spec.entry("podManagementPolicy".to_string())
            .or_insert_with(|| json!("OrderedReady"));
        spec.entry("revisionHistoryLimit".to_string())
            .or_insert_with(|| json!(10));
        if !spec.contains_key("updateStrategy") {
            spec.insert(
                "updateStrategy".to_string(),
                json!({
                    "type": "RollingUpdate",
                    "rollingUpdate": {
                        "partition": 0
                    }
                }),
            );
        }
    }

    if kind == "DaemonSet" && !spec.contains_key("updateStrategy") {
        spec.insert(
            "updateStrategy".to_string(),
            json!({
                "type": "RollingUpdate",
                "rollingUpdate": {
                    "maxUnavailable": 1,
                    "maxSurge": 0
                }
            }),
        );
    }

    if let Some(pod_spec) = spec
        .get_mut("template")
        .and_then(Value::as_object_mut)
        .and_then(|t| t.get_mut("spec"))
        .and_then(Value::as_object_mut)
    {
        apply_pod_spec_defaults(pod_spec);
    }
}

fn apply_job_defaults(root: &mut Map<String, Value>) {
    let Some(spec) = root.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    spec.entry("completions".to_string())
        .or_insert_with(|| json!(1));
    spec.entry("parallelism".to_string())
        .or_insert_with(|| json!(1));
    spec.entry("backoffLimit".to_string())
        .or_insert_with(|| json!(6));
    spec.entry("completionMode".to_string())
        .or_insert_with(|| json!("NonIndexed"));
    spec.entry("manualSelector".to_string())
        .or_insert_with(|| json!(false));
    spec.entry("suspend".to_string())
        .or_insert_with(|| json!(false));
    spec.entry("podReplacementPolicy".to_string())
        .or_insert_with(|| json!("TerminatingOrFailed"));

    if let Some(pod_spec) = spec
        .get_mut("template")
        .and_then(Value::as_object_mut)
        .and_then(|t| t.get_mut("spec"))
        .and_then(Value::as_object_mut)
    {
        apply_pod_spec_defaults(pod_spec);
    }
}

fn apply_cronjob_defaults(root: &mut Map<String, Value>) {
    let Some(spec) = root.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    spec.entry("concurrencyPolicy".to_string())
        .or_insert_with(|| json!("Allow"));
    spec.entry("suspend".to_string())
        .or_insert_with(|| json!(false));
    spec.entry("successfulJobsHistoryLimit".to_string())
        .or_insert_with(|| json!(3));
    spec.entry("failedJobsHistoryLimit".to_string())
        .or_insert_with(|| json!(1));

    if let Some(pod_spec) = spec
        .get_mut("jobTemplate")
        .and_then(Value::as_object_mut)
        .and_then(|jt| jt.get_mut("spec"))
        .and_then(Value::as_object_mut)
        .and_then(|js| js.get_mut("template"))
        .and_then(Value::as_object_mut)
        .and_then(|t| t.get_mut("spec"))
        .and_then(Value::as_object_mut)
    {
        apply_pod_spec_defaults(pod_spec);
    }
}

fn apply_pod_spec_defaults(pod_spec: &mut Map<String, Value>) {
    pod_spec
        .entry("restartPolicy".to_string())
        .or_insert_with(|| json!("Always"));
    pod_spec
        .entry("dnsPolicy".to_string())
        .or_insert_with(|| json!("ClusterFirst"));
    pod_spec
        .entry("schedulerName".to_string())
        .or_insert_with(|| json!("default-scheduler"));
    pod_spec
        .entry("terminationGracePeriodSeconds".to_string())
        .or_insert_with(|| json!(30));

    for list_key in ["containers", "initContainers", "ephemeralContainers"] {
        if let Some(containers) = pod_spec.get_mut(list_key).and_then(Value::as_array_mut) {
            for container in containers {
                if let Some(c_obj) = container.as_object_mut() {
                    c_obj
                        .entry("imagePullPolicy".to_string())
                        .or_insert_with(|| json!("IfNotPresent"));
                    c_obj
                        .entry("terminationMessagePath".to_string())
                        .or_insert_with(|| json!("/dev/termination-log"));
                    c_obj
                        .entry("terminationMessagePolicy".to_string())
                        .or_insert_with(|| json!("File"));

                    if let Some(ports) = c_obj.get_mut("ports").and_then(Value::as_array_mut) {
                        for port in ports {
                            if let Some(p_obj) = port.as_object_mut() {
                                p_obj
                                    .entry("protocol".to_string())
                                    .or_insert_with(|| json!("TCP"));
                            }
                        }
                    }
                }
            }
        }
    }
}

fn apply_network_policy_defaults(root: &mut Map<String, Value>) {
    let Some(spec) = root.get_mut("spec").and_then(Value::as_object_mut) else {
        return;
    };
    spec.entry("podSelector".to_string())
        .or_insert_with(|| json!({}));
    if !spec.contains_key("policyTypes") {
        let has_egress = spec
            .get("egress")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        let types = if has_egress {
            json!(["Ingress", "Egress"])
        } else {
            json!(["Ingress"])
        };
        spec.insert("policyTypes".to_string(), types);
    }
}

fn apply_secret_defaults(root: &mut Map<String, Value>) {
    root.entry("type".to_string())
        .or_insert_with(|| json!("Opaque"));
}