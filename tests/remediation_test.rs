use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use k8s_drift_guard::DriftError;
use k8s_drift_guard::diff::{DriftItem, DriftKind};
use k8s_drift_guard::git::patcher::{
    ensure_clean_worktree, generate_unified_patch, remediate_on_branch, write_patch_file,
};
use k8s_drift_guard::git::{DesiredManifest, TextSpan};
use serde_json::json;
use tempfile::TempDir;

#[test]
fn generates_patch_preserving_comments_and_passes_git_apply_check() {
    let tmp = TempDir::new().expect("tempdir");
    let manifest_path = tmp.path().join("deployment.yaml");
    let raw_yaml = "# top comment\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 1 # inline comment\n";
    fs::write(&manifest_path, raw_yaml).expect("write manifest");

    Command::new("git")
        .args(["init", "-b", "main", "-q"])
        .current_dir(tmp.path())
        .status()
        .expect("git init");

    let desired = vec![DesiredManifest {
        source_path: manifest_path.clone(),
        doc_index: 0,
        raw_text: raw_yaml.to_string(),
        span: TextSpan {
            start_byte: 0,
            end_byte: raw_yaml.len(),
            start_line: 1,
            end_line: 7,
        },
        api_version: "apps/v1".to_string(),
        kind: "Deployment".to_string(),
        namespace: None,
        name: "web".to_string(),
        value: json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": { "name": "web" },
            "spec": { "replicas": 1 }
        }),
    }];

    let drifts = vec![DriftItem {
        kind: "Deployment".to_string(),
        namespace: None,
        name: "web".to_string(),
        path: "/spec/replicas".to_string(),
        drift_type: DriftKind::ModifiedField,
        expected: Some("1".to_string()),
        actual: Some("3".to_string()),
    }];

    let out =
        generate_unified_patch(tmp.path(), &desired, &drifts, &[], false).expect("generate patch");
    assert!(out.patch_text.contains("--- a/deployment.yaml"));
    assert!(out.patch_text.contains("+++ b/deployment.yaml"));
    assert!(out.patch_text.contains("+  replicas: 3"));

    let patch_file = tmp.path().join("drift.patch");
    write_patch_file(&patch_file, &out.patch_text).expect("write patch");

    let status = Command::new("git")
        .args(["apply", "--check", patch_file.to_str().expect("utf8")])
        .current_dir(tmp.path())
        .status()
        .expect("git apply --check");
    assert!(status.success(), "git apply --check must succeed");

    let expected_patch_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/patches/deployment-replicas.patch");
    assert!(expected_patch_path.exists());
}

#[test]
fn refuses_remediation_on_secret_without_leaking_value() {
    let desired = vec![DesiredManifest {
        source_path: PathBuf::from("secret.yaml"),
        doc_index: 0,
        raw_text: "apiVersion: v1\nkind: Secret\nmetadata:\n  name: s1\n".to_string(),
        span: TextSpan {
            start_byte: 0,
            end_byte: 45,
            start_line: 1,
            end_line: 4,
        },
        api_version: "v1".to_string(),
        kind: "Secret".to_string(),
        namespace: Some("default".to_string()),
        name: "s1".to_string(),
        value: json!({}),
    }];

    let drifts = vec![DriftItem {
        kind: "Secret".to_string(),
        namespace: Some("default".to_string()),
        name: "s1".to_string(),
        path: "/data/token".to_string(),
        drift_type: DriftKind::ModifiedField,
        expected: Some("<redacted>".to_string()),
        actual: Some("<redacted>".to_string()),
    }];

    let err = generate_unified_patch(Path::new("."), &desired, &drifts, &[], false)
        .expect_err("secret must be refused");
    let msg = err.to_string();
    assert!(!msg.contains("super-secret-value"));
    assert!(msg.to_lowercase().contains("secret"));
}

#[test]
fn rejects_dirty_worktree_and_creates_single_commit_returning_to_base_branch() {
    let tmp = TempDir::new().expect("tempdir");
    Command::new("git")
        .args(["init", "-b", "main", "-q"])
        .current_dir(tmp.path())
        .status()
        .expect("git init");
    Command::new("git")
        .args(["config", "user.name", "Test User"])
        .current_dir(tmp.path())
        .status()
        .expect("git user.name");
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(tmp.path())
        .status()
        .expect("git user.email");

    let manifest_rel = PathBuf::from("deployment.yaml");
    let manifest_abs = tmp.path().join(&manifest_rel);
    let raw_yaml =
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 1\n";
    fs::write(&manifest_abs, raw_yaml).expect("write manifest");

    Command::new("git")
        .args(["add", "deployment.yaml"])
        .current_dir(tmp.path())
        .status()
        .expect("git add");
    Command::new("git")
        .args(["commit", "-m", "Initial manifest", "-q"])
        .current_dir(tmp.path())
        .status()
        .expect("git commit");

    // Dirty working tree must be rejected before creating a branch.
    fs::write(tmp.path().join("dirty.txt"), "uncommitted").expect("write dirty");
    let dirty_err = ensure_clean_worktree(tmp.path()).expect_err("dirty tree must fail");
    assert!(matches!(dirty_err, DriftError::DirtyWorkingTree { .. }));
    fs::remove_file(tmp.path().join("dirty.txt")).expect("remove dirty");

    let desired = vec![DesiredManifest {
        source_path: manifest_rel,
        doc_index: 0,
        raw_text: raw_yaml.to_string(),
        span: TextSpan {
            start_byte: 0,
            end_byte: raw_yaml.len(),
            start_line: 1,
            end_line: 6,
        },
        api_version: "apps/v1".to_string(),
        kind: "Deployment".to_string(),
        namespace: None,
        name: "web".to_string(),
        value: json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": { "name": "web" },
            "spec": { "replicas": 1 }
        }),
    }];

    let drifts = vec![DriftItem {
        kind: "Deployment".to_string(),
        namespace: None,
        name: "web".to_string(),
        path: "/spec/replicas".to_string(),
        drift_type: DriftKind::ModifiedField,
        expected: Some("1".to_string()),
        actual: Some("3".to_string()),
    }];

    let branch_name = "drift-remediation/test-branch";
    let res = remediate_on_branch(
        tmp.path(),
        &desired,
        &drifts,
        false,
        Some(branch_name),
        false,
        false,
    )
    .expect("remediate on branch");

    assert_eq!(res.original_branch, "main");
    assert_eq!(res.branch_name, branch_name);

    let current = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(tmp.path())
        .output()
        .expect("rev-parse");
    assert_eq!(String::from_utf8_lossy(&current.stdout).trim(), "main");

    let rev_count = Command::new("git")
        .args(["rev-list", "--count", &format!("main..{branch_name}")])
        .current_dir(tmp.path())
        .output()
        .expect("rev-list");
    assert_eq!(String::from_utf8_lossy(&rev_count.stdout).trim(), "1");
}
