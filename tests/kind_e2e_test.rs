use std::fs;
use std::process::Command;

use k8s_drift_guard::cli::{OutputFormat, SeverityLevel};
use k8s_drift_guard::diff::compute_drift;
use k8s_drift_guard::git::load_manifests;
use k8s_drift_guard::git::patcher::generate_unified_patch;
use k8s_drift_guard::k8s::discovery::ClusterDiscovery;
use k8s_drift_guard::k8s::{build_client, fetch_live_resources};
use k8s_drift_guard::policy::{Severity, evaluate_policy, load_policy};
use k8s_drift_guard::report::{ScanReportInput, render_report};
use tempfile::TempDir;

const SECRET_LEAK_SENTINEL: &str = "s3cr3t-e2e-canary-value";

fn run_kubectl(args: &[&str]) -> Result<(), String> {
    let output = Command::new("kubectl")
        .args(args)
        .output()
        .map_err(|err| format!("failed to invoke kubectl: {err}"))?;

    if !output.status.success() {
        return Err(format!(
            "kubectl {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

fn wait_for_deployment_ready(namespace: &str, name: &str) -> Result<(), String> {
    run_kubectl(&[
        "rollout",
        "status",
        &format!("deployment/{name}"),
        "-n",
        namespace,
        "--timeout=90s",
    ])
}

#[tokio::test]
#[ignore = "requires a live kind cluster and kubectl access"]
async fn kind_end_to_end_drift_detection_and_patch_generation() {
    let ns = "drift-guard-e2e";
    let tmp = TempDir::new().expect("create temp dir");

    let manifests_yaml = format!(
        "\
apiVersion: v1
kind: Namespace
metadata:
  name: {ns}
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: app-config
  namespace: {ns}
  annotations:
    team.example.com/owner: platform
data:
  MODE: strict
---
apiVersion: v1
kind: Secret
metadata:
  name: app-secret
  namespace: {ns}
type: Opaque
stringData:
  API_TOKEN: {SECRET_LEAK_SENTINEL}
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: {ns}
spec:
  replicas: 1
  selector:
    matchLabels:
      app: web
  template:
    metadata:
      labels:
        app: web
    spec:
      containers:
        - name: app
          image: registry.k8s.io/pause:3.9
"
    );

    let manifest_file = tmp.path().join("stack.yaml");
    fs::write(&manifest_file, &manifests_yaml).expect("write e2e manifests");

    // Ensure cleanup even if an assertion fails mid-test.
    let cleanup = || {
        let _ = run_kubectl(&["delete", "ns", ns, "--wait=true", "--timeout=60s"]);
    };

    if let Err(err) = run_kubectl(&["apply", "-f", manifest_file.to_str().unwrap_or("")]) {
        cleanup();
        panic!("{err}");
    }
    if let Err(err) = wait_for_deployment_ready(ns, "web") {
        cleanup();
        panic!("{err}");
    }

    let path_str = manifest_file.to_str().unwrap_or("");
    let desired = load_manifests(path_str).expect("load desired manifests");
    let policy = load_policy(path_str, None).expect("load default policy");
    let client = build_client(None).await.expect("build kube client");
    let discovery = ClusterDiscovery::discover(&client)
        .await
        .expect("discover cluster api resources");

    // 1. Clean scan immediately after apply.
    let clean_live = fetch_live_resources(&client, &discovery, &desired, Some(ns), 8)
        .await
        .expect("fetch clean live resources");
    let clean_drifts = compute_drift(&desired, &clean_live).expect("compute clean drift");
    let clean_eval =
        evaluate_policy(&clean_drifts, &policy, SeverityLevel::Low).expect("evaluate clean policy");
    assert!(
        clean_eval.is_empty(),
        "expected clean scan with zero drifts, got: {clean_eval:?}"
    );

    // 2. Inject out-of-band drifts: replicas, annotation, privileged: true, Secret value.
    let inject_result = (|| -> Result<(), String> {
        run_kubectl(&["scale", "deployment/web", "-n", ns, "--replicas=2"])?;
        run_kubectl(&[
            "annotate",
            "configmap/app-config",
            "-n",
            ns,
            "ops.example.com/hotfix=true",
            "--overwrite",
        ])?;
        run_kubectl(&[
            "patch",
            "deployment/web",
            "-n",
            ns,
            "--type=strategic",
            "-p",
            r#"{"spec":{"template":{"spec":{"containers":[{"name":"app","securityContext":{"privileged":true}}]}}}}"#,
        ])?;
        run_kubectl(&[
            "patch",
            "secret/app-secret",
            "-n",
            ns,
            "--type=merge",
            "-p",
            r#"{"stringData":{"API_TOKEN":"mutated-secret-value"}}"#,
        ])?;
        Ok(())
    })();

    if let Err(err) = inject_result {
        cleanup();
        panic!("{err}");
    }

    let drifted_live = fetch_live_resources(&client, &discovery, &desired, Some(ns), 8)
        .await
        .expect("fetch drifted live resources");
    let raw_drifts = compute_drift(&desired, &drifted_live).expect("compute injected drifts");
    let evaluated =
        evaluate_policy(&raw_drifts, &policy, SeverityLevel::Low).expect("evaluate drifted policy");

    assert!(
        evaluated.iter().any(|e| {
            e.item.kind == "Deployment"
                && e.item.name == "web"
                && e.item.path.ends_with("/replicas")
        }),
        "expected replicas drift on Deployment/web"
    );
    assert!(
        evaluated.iter().any(|e| {
            e.item.kind == "ConfigMap"
                && e.item.name == "app-config"
                && e.item.path.contains("hotfix")
        }),
        "expected annotation drift on ConfigMap/app-config"
    );
    assert!(
        evaluated.iter().any(|e| {
            e.item.kind == "Deployment"
                && e.item.name == "web"
                && e.item.path.contains("securityContext")
                && e.item
                    .actual
                    .as_deref()
                    .is_some_and(|v| v.contains("privileged"))
                && e.severity == Severity::Critical
        }),
        "expected Critical drift for privileged: true on Deployment/web, got: {evaluated:?}"
    );
    assert!(
        evaluated
            .iter()
            .any(|e| e.item.kind == "Secret" && e.item.name == "app-secret"),
        "expected drift detected on Secret/app-secret"
    );

    // 3. Verify zero secret value leakage across text, json, and markdown reports.
    for fmt in [
        OutputFormat::Text,
        OutputFormat::Json,
        OutputFormat::Markdown,
    ] {
        let rendered = render_report(
            fmt,
            &ScanReportInput {
                scanned_resources: desired.len(),
                compliant_resources: 0,
                drifts: &evaluated,
                unmanaged: &[],
                is_tty: false,
            },
        )
        .expect("render report");
        assert!(
            !rendered.contains(SECRET_LEAK_SENTINEL) && !rendered.contains("mutated-secret-value"),
            "secret value leaked in {fmt:?} report"
        );
    }

    // 4. Verify patch generation on non-secret drifts.
    let non_secret_drifts: Vec<_> = raw_drifts
        .into_iter()
        .filter(|d| d.kind != "Secret")
        .collect();
    let patch_out = generate_unified_patch(tmp.path(), &desired, &non_secret_drifts, &[], false)
        .expect("generate patch for non-secret drifts");
    assert!(
        !patch_out.patch_text.is_empty(),
        "expected non-empty patch for injected drifts"
    );
    assert!(
        !patch_out.patch_text.contains(SECRET_LEAK_SENTINEL)
            && !patch_out.patch_text.contains("mutated-secret-value"),
        "secret value must never appear in generated patch"
    );

    cleanup();
}
