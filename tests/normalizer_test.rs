use std::fs;

use k8s_drift_guard::DriftError;
use k8s_drift_guard::git::load_manifests;
use k8s_drift_guard::k8s::normalizer::normalize;
use serde_json::json;
use tempfile::TempDir;

#[test]
fn strips_server_noise_while_preserving_business_fields() {
    let mut live = json!({
        "apiVersion": "apps/v1",
        "kind": "Deployment",
        "metadata": {
            "name": "web",
            "namespace": "prod",
            "uid": "123e4567-e89b-12d3-a456-426614174000",
            "resourceVersion": "94812",
            "generation": 3,
            "creationTimestamp": "2026-01-10T12:00:00Z",
            "selfLink": "/apis/apps/v1/namespaces/prod/deployments/web",
            "managedFields": [{"manager": "kubectl", "operation": "Apply"}],
            "ownerReferences": [{"kind": "Application", "name": "root"}],
            "labels": {
                "app": "web",
                "tier": "frontend"
            },
            "annotations": {
                "kubectl.kubernetes.io/last-applied-configuration": "{\"secret\":\"leaked\"}",
                "deployment.kubernetes.io/revision": "4",
                "team.example.com/owner": "platform"
            }
        },
        "spec": {
            "replicas": 3,
            "selector": {"matchLabels": {"app": "web"}},
            "template": {
                "spec": {
                    "containers": [{
                        "name": "nginx",
                        "image": "nginx:1.27",
                        "resources": {
                            "requests": {"cpu": "500m", "memory": "1024Mi"},
                            "limits": {"cpu": 0.5, "memory": "1Gi"}
                        }
                    }]
                }
            }
        },
        "status": {
            "availableReplicas": 3,
            "readyReplicas": 3
        }
    });

    normalize(&mut live);

    assert!(live.get("status").is_none());
    let metadata = &live["metadata"];
    assert!(metadata.get("managedFields").is_none());
    assert!(metadata.get("uid").is_none());
    assert!(metadata.get("resourceVersion").is_none());
    assert!(metadata.get("generation").is_none());
    assert!(metadata.get("creationTimestamp").is_none());
    assert!(metadata.get("selfLink").is_none());
    assert!(metadata.get("ownerReferences").is_none());

    assert_eq!(metadata["labels"]["app"], "web");
    assert_eq!(
        metadata["annotations"]["team.example.com/owner"],
        "platform"
    );
    assert!(
        metadata["annotations"]
            .get("kubectl.kubernetes.io/last-applied-configuration")
            .is_none()
    );
    assert!(
        metadata["annotations"]
            .get("deployment.kubernetes.io/revision")
            .is_none()
    );

    assert_eq!(live["spec"]["replicas"], 3);
    let container = &live["spec"]["template"]["spec"]["containers"][0];
    assert_eq!(
        container["resources"]["requests"]["cpu"],
        container["resources"]["limits"]["cpu"]
    );
    assert_eq!(
        container["resources"]["requests"]["memory"],
        container["resources"]["limits"]["memory"]
    );
}

#[test]
fn canonicalizes_null_and_empty_containers() {
    let mut resource = json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {
            "name": "app-cfg",
            "namespace": "default",
            "annotations": {},
            "finalizers": []
        },
        "data": {
            "APP_ENV": "staging"
        },
        "binaryData": null
    });

    normalize(&mut resource);

    assert!(resource["metadata"].get("annotations").is_none());
    assert!(resource["metadata"].get("finalizers").is_none());
    assert!(resource.get("binaryData").is_none());
    assert_eq!(resource["data"]["APP_ENV"], "staging");
}

#[test]
fn parses_multi_doc_kind_list_empty_docs_and_skips_non_k8s() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();

    fs::create_dir_all(root.join(".git")).expect("create .git");
    fs::write(
        root.join(".git/ignored.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: ignored\n",
    )
    .expect("write .git file");

    fs::write(
        root.join("kustomization.yaml"),
        "resources:\n  - stack.yaml\n",
    )
    .expect("write kustomization");

    fs::write(
        root.join("values.yaml"),
        "replicaCount: 2\nimage:\n  repository: nginx\n",
    )
    .expect("write non-k8s yaml");

    let stack = "\
---
# empty leading doc
---
apiVersion: v1
kind: List
items:
  - apiVersion: v1
    kind: ConfigMap
    metadata:
      name: cm-one
      namespace: apps
    data:
      k: v
  - apiVersion: v1
    kind: ServiceAccount
    metadata:
      name: sa-one
      namespace: apps
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: apps
spec:
  replicas: 2
";
    fs::write(root.join("stack.yaml"), stack).expect("write stack");

    let path_str = root.to_str().expect("utf8 path");
    let manifests = load_manifests(path_str).expect("load manifests");

    assert_eq!(manifests.len(), 3);
    assert_eq!(manifests[0].kind, "ConfigMap");
    assert_eq!(manifests[0].name, "cm-one");
    assert_eq!(manifests[0].doc_index, 1);
    assert_eq!(manifests[1].kind, "Deployment");
    assert_eq!(manifests[1].name, "web");
    assert_eq!(manifests[1].doc_index, 2);
    assert!(manifests[1].span.start_line < manifests[1].span.end_line);
    assert_eq!(manifests[2].kind, "ServiceAccount");
    assert_eq!(manifests[2].name, "sa-one");
}

#[test]
fn rejects_duplicate_resources_citing_both_files() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();

    let manifest = "\
apiVersion: v1
kind: ConfigMap
metadata:
  name: shared-config
  namespace: prod
data:
  key: val
";
    fs::write(root.join("a.yaml"), manifest).expect("write a.yaml");
    fs::write(root.join("b.yaml"), manifest).expect("write b.yaml");

    let path_str = root.to_str().expect("utf8 path");
    let err = load_manifests(path_str).expect_err("expected duplicate error");

    match err {
        DriftError::DuplicateResource {
            kind,
            name,
            first_path,
            second_path,
            ..
        } => {
            assert_eq!(kind, "ConfigMap");
            assert_eq!(name, "shared-config");
            assert_eq!(first_path.to_str(), Some("a.yaml"));
            assert_eq!(second_path.to_str(), Some("b.yaml"));
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
}
