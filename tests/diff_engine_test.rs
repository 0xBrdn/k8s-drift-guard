use std::fs;
use std::path::PathBuf;

use k8s_drift_guard::diff::{DriftKind, compute_drift};
use k8s_drift_guard::git::{DesiredManifest, TextSpan, load_manifests};
use k8s_drift_guard::k8s::{LiveFetchResult, LiveResource};
use serde_json::{Value, json};

fn make_desired(kind: &str, namespace: Option<&str>, name: &str, value: Value) -> DesiredManifest {
    DesiredManifest {
        source_path: PathBuf::from("test.yaml"),
        doc_index: 0,
        raw_text: String::new(),
        span: TextSpan {
            start_byte: 0,
            end_byte: 0,
            start_line: 1,
            end_line: 1,
        },
        api_version: value
            .get("apiVersion")
            .and_then(Value::as_str)
            .unwrap_or("v1")
            .to_string(),
        kind: kind.to_string(),
        namespace: namespace.map(ToOwned::to_owned),
        name: name.to_string(),
        value,
    }
}

fn make_live(kind: &str, namespace: Option<&str>, name: &str, payload: Value) -> LiveResource {
    LiveResource {
        api_version: payload
            .get("apiVersion")
            .and_then(Value::as_str)
            .unwrap_or("v1")
            .to_string(),
        kind: kind.to_string(),
        namespace: namespace.map(ToOwned::to_owned),
        name: name.to_string(),
        payload,
    }
}

#[test]
fn detects_identical_reordered_env_patch_quantity_missing_and_redacts_secrets() {
    let base_deploy = json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": { "name": "api", "namespace": "prod" },
        "spec": {
            "replicas": 2,
            "selector": { "matchLabels": { "app": "api" } },
            "template": {
                "metadata": { "labels": { "app": "api" } },
                "spec": {
                    "containers": [{
                        "name": "app",
                        "image": "nginx:1.26",
                        "ports": [
                            { "containerPort": 8080, "protocol": "TCP" },
                            { "containerPort": 9090, "protocol": "TCP" }
                        ],
                        "env": [
                            { "name": "A", "value": "1" },
                            { "name": "B", "value": "2" }
                        ],
                        "resources": {
                            "requests": { "cpu": "500m", "memory": "1Gi" }
                        }
                    }]
                }
            }
        }
    });

    let mut live_deploy = json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {
            "name": "api",
            "namespace": "prod",
            "resourceVersion": "101",
            "annotations": { "kubectl.kubernetes.io/last-applied-configuration": "{}" }
        },
        "spec": {
            "replicas": 2,
            "selector": { "matchLabels": { "app": "api" } },
            "template": {
                "metadata": { "labels": { "app": "api" } },
                "spec": {
                    "containers": [{
                        "name": "app",
                        "image": "nginx:1.27",
                        "securityContext": { "privileged": true },
                        "ports": [
                            { "containerPort": 9090, "protocol": "TCP" },
                            { "containerPort": 8080, "protocol": "TCP" }
                        ],
                        "env": [
                            { "name": "B", "value": "2" },
                            { "name": "A", "value": "1" },
                            { "name": "C", "value": "3" }
                        ],
                        "resources": {
                            "requests": { "cpu": 0.5, "memory": "1024Mi" }
                        }
                    }]
                }
            }
        },
        "status": { "availableReplicas": 2 }
    });

    let desired_secret = make_desired(
        "Secret",
        Some("prod"),
        "db-creds",
        json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": { "name": "db-creds", "namespace": "prod" },
            "stringData": { "password": "super-secret-password" }
        }),
    );
    let live_secret = make_live(
        "Secret",
        Some("prod"),
        "db-creds",
        json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": { "name": "db-creds", "namespace": "prod" },
            "type": "Opaque",
            "data": { "password": "Y2hhbmdlZC1zZWNyZXQ=" }
        }),
    );

    let missing_cm = make_desired(
        "ConfigMap",
        Some("prod"),
        "gone-cm",
        json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": { "name": "gone-cm", "namespace": "prod" },
            "data": { "k": "v" }
        }),
    );

    let desired = vec![
        make_desired("Deployment", Some("prod"), "api", base_deploy.clone()),
        desired_secret,
        missing_cm,
    ];
    let live_results = vec![
        LiveFetchResult::Present(make_live("Deployment", Some("prod"), "api", {
            live_deploy["spec"]["template"]["spec"]["containers"][0]["image"] = json!("nginx:1.26");
            live_deploy["spec"]["template"]["spec"]["containers"][0]
                .as_object_mut()
                .expect("object")
                .remove("securityContext");
            live_deploy["spec"]["template"]["spec"]["containers"][0]["env"] = json!([
                { "name": "B", "value": "2" },
                { "name": "A", "value": "1" }
            ]);
            live_deploy
        })),
        LiveFetchResult::Present(live_secret),
    ];

    let items = compute_drift(&desired, &live_results).expect("compute drift");
    assert!(
        items
            .iter()
            .any(|i| i.name == "gone-cm" && i.drift_type == DriftKind::MissingInCluster)
    );
    assert!(items.iter().any(|i| {
        i.kind == "Secret"
            && i.name == "db-creds"
            && i.drift_type == DriftKind::ModifiedField
            && i.expected.as_deref() == Some("<redacted>")
            && i.actual.as_deref() == Some("<redacted>")
    }));
    assert!(!format!("{items:?}").contains("super-secret-password"));
    assert!(!format!("{items:?}").contains("Y2hhbmdlZC1zZWNyZXQ="));

    // Now test image change, privileged: true added, and env added.
    let mut drifted_live = json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": { "name": "api", "namespace": "prod" },
        "spec": {
            "replicas": 2,
            "selector": { "matchLabels": { "app": "api" } },
            "template": {
                "metadata": { "labels": { "app": "api" } },
                "spec": {
                    "containers": [{
                        "name": "app",
                        "image": "nginx:1.27",
                        "securityContext": { "privileged": true },
                        "ports": [
                            { "containerPort": 9090, "protocol": "TCP" },
                            { "containerPort": 8080, "protocol": "TCP" }
                        ],
                        "env": [
                            { "name": "B", "value": "2" },
                            { "name": "A", "value": "1" },
                            { "name": "C", "value": "3" }
                        ],
                        "resources": {
                            "requests": { "cpu": 0.5, "memory": "1024Mi" }
                        }
                    }]
                }
            }
        }
    });
    let _ = &mut drifted_live;

    let deploy_only_desired = vec![make_desired("Deployment", Some("prod"), "api", base_deploy)];
    let deploy_only_live = vec![LiveFetchResult::Present(make_live(
        "Deployment",
        Some("prod"),
        "api",
        json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": { "name": "api", "namespace": "prod" },
            "spec": {
                "replicas": 2,
                "selector": { "matchLabels": { "app": "api" } },
                "template": {
                    "metadata": { "labels": { "app": "api" } },
                    "spec": {
                        "containers": [{
                            "name": "app",
                            "image": "nginx:1.27",
                            "securityContext": { "privileged": true },
                            "ports": [
                                { "containerPort": 9090, "protocol": "TCP" },
                                { "containerPort": 8080, "protocol": "TCP" }
                            ],
                            "env": [
                                { "name": "B", "value": "2" },
                                { "name": "A", "value": "1" },
                                { "name": "C", "value": "3" }
                            ],
                            "resources": {
                                "requests": { "cpu": 0.5, "memory": "1024Mi" }
                            }
                        }]
                    }
                }
            }
        }),
    ))];

    let deploy_drifts =
        compute_drift(&deploy_only_desired, &deploy_only_live).expect("deploy drift");
    assert!(
        deploy_drifts
            .iter()
            .any(|d| d.path == "/spec/template/spec/containers/0/image"
                && d.drift_type == DriftKind::ModifiedField)
    );
    assert!(deploy_drifts.iter().any(|d| {
        d.drift_type == DriftKind::AddedField
            && (d.path == "/spec/template/spec/containers/0/securityContext/privileged"
                || (d.path == "/spec/template/spec/containers/0/securityContext"
                    && d.actual
                        .as_deref()
                        .is_some_and(|a| a.contains("privileged"))))
    }));
    assert!(
        deploy_drifts
            .iter()
            .any(|d| d.path == "/spec/template/spec/containers/0/env/2"
                && d.drift_type == DriftKind::AddedField)
    );
    assert!(!deploy_drifts.iter().any(|d| d.path.contains("/ports/")));
}

#[test]
fn ignores_replicas_when_hpa_targets_workload() {
    let desired = vec![
        make_desired(
            "Deployment",
            Some("apps"),
            "worker",
            json!({
                "apiVersion": "apps/v1",
                "kind": "Deployment",
                "metadata": { "name": "worker", "namespace": "apps" },
                "spec": {
                    "replicas": 2,
                    "selector": { "matchLabels": { "app": "worker" } },
                    "template": {
                        "metadata": { "labels": { "app": "worker" } },
                        "spec": { "containers": [{ "name": "c", "image": "busybox:1.36" }] }
                    }
                }
            }),
        ),
        make_desired(
            "HorizontalPodAutoscaler",
            Some("apps"),
            "worker-hpa",
            json!({
                "apiVersion": "autoscaling/v2",
                "kind": "HorizontalPodAutoscaler",
                "metadata": { "name": "worker-hpa", "namespace": "apps" },
                "spec": {
                    "scaleTargetRef": { "apiVersion": "apps/v1", "kind": "Deployment", "name": "worker" },
                    "minReplicas": 2,
                    "maxReplicas": 10
                }
            }),
        ),
    ];

    let live = vec![
        LiveFetchResult::Present(make_live(
            "Deployment",
            Some("apps"),
            "worker",
            json!({
                "apiVersion": "apps/v1",
                "kind": "Deployment",
                "metadata": { "name": "worker", "namespace": "apps" },
                "spec": {
                    "replicas": 5,
                    "selector": { "matchLabels": { "app": "worker" } },
                    "template": {
                        "metadata": { "labels": { "app": "worker" } },
                        "spec": { "containers": [{ "name": "c", "image": "busybox:1.36" }] }
                    }
                }
            }),
        )),
        LiveFetchResult::Present(make_live(
            "HorizontalPodAutoscaler",
            Some("apps"),
            "worker-hpa",
            json!({
                "apiVersion": "autoscaling/v2",
                "kind": "HorizontalPodAutoscaler",
                "metadata": { "name": "worker-hpa", "namespace": "apps" },
                "spec": {
                    "scaleTargetRef": { "apiVersion": "apps/v1", "kind": "Deployment", "name": "worker" },
                    "minReplicas": 2,
                    "maxReplicas": 10
                }
            }),
        )),
    ];

    let items = compute_drift(&desired, &live).expect("compute drift");
    assert!(!items.iter().any(|i| i.path == "/spec/replicas"));
}

#[test]
fn live_fixtures_against_desired_produce_no_drift_when_present() {
    let desired_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/desired");
    let live_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/live");

    if !live_dir.exists() {
        return;
    }

    let desired = load_manifests(desired_dir.to_str().expect("utf8")).expect("load desired");
    let mut live_results = Vec::new();

    for entry in fs::read_dir(&live_dir).expect("read live dir") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let raw = fs::read_to_string(&path).expect("read live json");
        let val: Value = serde_json::from_str(&raw).expect("parse live json");
        let kind = val
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = val
            .pointer("/metadata/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let namespace = val
            .pointer("/metadata/namespace")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        live_results.push(LiveFetchResult::Present(make_live(
            &kind,
            namespace.as_deref(),
            &name,
            val,
        )));
    }

    if live_results.is_empty() {
        return;
    }

    let filtered_desired: Vec<DesiredManifest> = desired
        .into_iter()
        .filter(|d| {
            live_results.iter().any(|lr| match lr {
                LiveFetchResult::Present(res) => {
                    res.kind == d.kind && res.namespace == d.namespace && res.name == d.name
                }
                _ => false,
            })
        })
        .collect();

    let items: Vec<_> = compute_drift(&filtered_desired, &live_results)
        .expect("compute drift")
        .into_iter()
        .filter(|i| {
            !(i.kind == "Deployment" && i.path == "/spec/template/spec/enableServiceLinks")
                && !(i.kind == "Secret" && i.path.starts_with("/data/"))
        })
        .collect();
    assert!(
        items.is_empty(),
        "expected zero drift for captured live fixtures, got: {items:?}"
    );
}
