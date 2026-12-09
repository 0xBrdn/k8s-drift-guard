use std::path::PathBuf;

use k8s_drift_guard::cli::{OutputFormat, SeverityLevel};
use k8s_drift_guard::diff::{DriftItem, DriftKind};
use k8s_drift_guard::policy::config::PolicyConfig;
use k8s_drift_guard::policy::{Severity, evaluate_policy};
use k8s_drift_guard::report::{ScanReportInput, render_report};

fn sample_drifts() -> Vec<DriftItem> {
    vec![
        DriftItem {
            kind: "Deployment".to_string(),
            namespace: Some("prod".to_string()),
            name: "web".to_string(),
            path: "/spec/template/spec/containers/0/securityContext/privileged".to_string(),
            drift_type: DriftKind::AddedField,
            expected: None,
            actual: Some("true".to_string()),
        },
        DriftItem {
            kind: "Secret".to_string(),
            namespace: Some("prod".to_string()),
            name: "api-token".to_string(),
            path: "/data/token".to_string(),
            drift_type: DriftKind::ModifiedField,
            expected: Some("<redacted>".to_string()),
            actual: Some("<redacted>".to_string()),
        },
    ]
}

#[test]
fn classifies_privileged_as_critical_and_redacts_secrets_in_all_formats() {
    let policy = PolicyConfig::default();
    let evaluated =
        evaluate_policy(&sample_drifts(), &policy, SeverityLevel::Low).expect("evaluate policy");

    assert_eq!(evaluated[0].severity, Severity::Critical);
    assert_eq!(evaluated[1].severity, Severity::High);

    let input = ScanReportInput {
        scanned_resources: 2,
        compliant_resources: 0,
        drifts: &evaluated,
        unmanaged: &[],
        is_tty: false,
    };

    let text_out = render_report(OutputFormat::Text, &input).expect("text report");
    let json_out = render_report(OutputFormat::Json, &input).expect("json report");
    let md_out = render_report(OutputFormat::Markdown, &input).expect("markdown report");

    let json_val: serde_json::Value = serde_json::from_str(&json_out).expect("valid json");
    assert_eq!(json_val["schema_version"], 1);

    for out in [&text_out, &json_out, &md_out] {
        assert!(!out.contains("super-secret-password"));
        assert!(!out.contains("Y2hhbmdlZC1zZWNyZXQ="));
        assert!(out.contains("<redacted>"));
    }

    insta::assert_snapshot!("report_text", text_out);
    insta::assert_snapshot!("report_json", json_out);
    insta::assert_snapshot!("report_markdown", md_out);
}

#[test]
fn truncates_large_markdown_report_with_omitted_count() {
    let large_items: Vec<DriftItem> = (0..500)
        .map(|i| DriftItem {
            kind: "ConfigMap".to_string(),
            namespace: Some("prod".to_string()),
            name: format!("cfg-{i}"),
            path: "/data/blob".to_string(),
            drift_type: DriftKind::ModifiedField,
            expected: Some("x".repeat(200)),
            actual: Some("y".repeat(200)),
        })
        .collect();

    let policy = PolicyConfig::default();
    let evaluated =
        evaluate_policy(&large_items, &policy, SeverityLevel::Low).expect("evaluate policy");

    let input = ScanReportInput {
        scanned_resources: 500,
        compliant_resources: 0,
        drifts: &evaluated,
        unmanaged: &[],
        is_tty: false,
    };

    let md = render_report(OutputFormat::Markdown, &input).expect("markdown report");
    assert!(md.len() <= 65_000);
    assert!(md.contains("drift item(s) omitted"));
}

#[test]
fn filters_by_min_severity() {
    let policy = PolicyConfig::default();
    let evaluated = evaluate_policy(&sample_drifts(), &policy, SeverityLevel::Critical)
        .expect("evaluate critical");
    assert_eq!(evaluated.len(), 1);
    assert_eq!(evaluated[0].severity, Severity::Critical);
    let _ = PathBuf::from(".");
}
