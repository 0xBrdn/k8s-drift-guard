use std::fs;
use std::process::Command;

use k8s_drift_guard::cli::SeverityLevel;
use k8s_drift_guard::diff::compute_drift;
use k8s_drift_guard::git::load_manifests;
use k8s_drift_guard::k8s::discovery::ClusterDiscovery;
use k8s_drift_guard::k8s::{build_client, fetch_live_resources};
use k8s_drift_guard::policy::{evaluate_policy, load_policy};
use tempfile::TempDir;

fn kubectl_apply_and_wait(yaml_path: &str, ns: &str) -> Result<(), String> {
    let status = Command::new("kubectl")
        .args(["apply", "-f", yaml_path])
        .output()
        .map_err(|err| format!("failed to run kubectl apply: {err}"))?;
    if !status.status.success() {
        return Err(String::from_utf8_lossy(&status.stderr).trim().to_string());
    }

    let _ = Command::new("kubectl")
        .args([
            "wait",
            "--for=condition=complete",
            "job/contract-job",
            "-n",
            ns,
            "--timeout=60s",
        ])
        .output();
    Ok(())
}

#[tokio::test]
#[ignore = "requires a live Kubernetes cluster (kind) to verify built-in server defaults"]
async fn minimal_manifests_for_supported_kinds_produce_zero_drift() {
    let ns = "drift-defaults-contract";
    let tmp = TempDir::new().expect("create temp dir");

    // Covers namespaced and cluster-scoped supported kinds from §2 / D1.
    let minimal_bundle = format!(
        "\
apiVersion: v1
kind: Namespace
metadata:
  name: {ns}
---
apiVersion: v1
kind: ServiceAccount
metadata:
  name: contract-sa
  namespace: {ns}
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: contract-cm
  namespace: {ns}
data:
  hello: world
---
apiVersion: v1
kind: Secret
metadata:
  name: contract-secret
  namespace: {ns}
type: Opaque
stringData:
  token: contract-token
---
apiVersion: v1
kind: Service
metadata:
  name: contract-svc
  namespace: {ns}
spec:
  selector:
    app: web
  ports:
    - port: 80
      targetPort: 8080
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: contract-deploy
  namespace: {ns}
spec:
  selector:
    matchLabels:
      app: web
  template:
    metadata:
      labels:
        app: web
    spec:
      containers:
        - name: pause
          image: registry.k8s.io/pause:3.9
---
apiVersion: batch/v1
kind: Job
metadata:
  name: contract-job
  namespace: {ns}
spec:
  template:
    spec:
      restartPolicy: Never
      containers:
        - name: job
          image: registry.k8s.io/pause:3.9
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: contract-netpol
  namespace: {ns}
spec:
  podSelector: {{}}
  policyTypes:
    - Ingress
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: contract-role
  namespace: {ns}
rules:
  - apiGroups: [\"\"]
    resources: [\"configmaps\"]
    verbs: [\"get\"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: contract-rb
  namespace: {ns}
subjects:
  - kind: ServiceAccount
    name: contract-sa
    namespace: {ns}
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: Role
  name: contract-role
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: contract-clusterrole
rules:
  - apiGroups: [\"\"]
    resources: [\"pods\"]
    verbs: [\"list\"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: contract-crb
subjects:
  - kind: ServiceAccount
    name: contract-sa
    namespace: {ns}
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: contract-clusterrole
"
    );

    let file_path = tmp.path().join("minimal.yaml");
    fs::write(&file_path, &minimal_bundle).expect("write minimal manifests");

    let cleanup = || {
        let _ = Command::new("kubectl")
            .args([
                "delete",
                "clusterrolebinding",
                "contract-crb",
                "--ignore-not-found",
            ])
            .output();
        let _ = Command::new("kubectl")
            .args([
                "delete",
                "clusterrole",
                "contract-clusterrole",
                "--ignore-not-found",
            ])
            .output();
        let _ = Command::new("kubectl")
            .args(["delete", "ns", ns, "--wait=true", "--timeout=60s"])
            .output();
    };

    if let Err(err) = kubectl_apply_and_wait(file_path.to_str().unwrap_or(""), ns) {
        cleanup();
        panic!("{err}");
    }

    let path_str = file_path.to_str().unwrap_or("");
    let desired = load_manifests(path_str).expect("load minimal desired manifests");
    let policy = load_policy(path_str, None).expect("load default policy");
    let client = build_client(None).await.expect("build kube client");
    let discovery = ClusterDiscovery::discover(&client)
        .await
        .expect("discover cluster resources");

    let live = fetch_live_resources(&client, &discovery, &desired, Some(ns), 8)
        .await
        .expect("fetch live resources for contract check");
    let drifts = compute_drift(&desired, &live).expect("compute drifts against server defaults");
    let evaluated = evaluate_policy(&drifts, &policy, SeverityLevel::Low).expect("evaluate policy");

    cleanup();

    assert!(
        evaluated.is_empty(),
        "expected zero drift on minimal supported manifests, found: {evaluated:#?}"
    );
}
