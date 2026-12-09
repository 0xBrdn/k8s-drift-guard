pub mod config;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::DriftError;
use crate::cli::SeverityLevel;
use crate::diff::DriftItem;
use crate::policy::config::PolicyConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }
}

impl From<Severity> for SeverityLevel {
    fn from(severity: Severity) -> Self {
        match severity {
            Severity::Low => SeverityLevel::Low,
            Severity::Medium => SeverityLevel::Medium,
            Severity::High => SeverityLevel::High,
            Severity::Critical => SeverityLevel::Critical,
        }
    }
}

impl From<SeverityLevel> for Severity {
    fn from(level: SeverityLevel) -> Self {
        match level {
            SeverityLevel::Low => Severity::Low,
            SeverityLevel::Medium => Severity::Medium,
            SeverityLevel::High => Severity::High,
            SeverityLevel::Critical => Severity::Critical,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedDrift {
    pub item: DriftItem,
    pub severity: Severity,
}

pub fn load_policy(
    manifest_path: &str,
    explicit_config: Option<&Path>,
) -> Result<PolicyConfig, DriftError> {
    PolicyConfig::load_optional(manifest_path, explicit_config)
}

pub fn evaluate_policy(
    items: &[DriftItem],
    policy: &PolicyConfig,
    min_severity: SeverityLevel,
) -> Result<Vec<EvaluatedDrift>, DriftError> {
    let min_sev = Severity::from(min_severity);
    let mut evaluated = Vec::new();

    for item in items {
        if policy.is_ignored(&item.kind, &item.path) {
            continue;
        }

        let severity = policy
            .severity_override(&item.path)
            .unwrap_or_else(|| default_severity(&item.kind, &item.path));

        if severity >= min_sev {
            evaluated.push(EvaluatedDrift {
                item: item.clone(),
                severity,
            });
        }
    }

    Ok(evaluated)
}

fn default_severity(kind: &str, path: &str) -> Severity {
    // Privilege escalation, host namespaces, and RBAC bindings/rules carry highest blast radius.
    if path.contains("securityContext")
        || path.contains("hostNetwork")
        || path.contains("hostPID")
        || path.contains("hostIPC")
        || path.contains("hostPath")
        || (matches!(kind, "Role" | "ClusterRole")
            && (path == "/rules" || path.starts_with("/rules/")))
        || (matches!(kind, "RoleBinding" | "ClusterRoleBinding")
            && (path.starts_with("/subjects") || path.starts_with("/roleRef")))
    {
        return Severity::Critical;
    }

    if (kind == "Secret" && (path == "/data" || path.starts_with("/data/")))
        || kind == "NetworkPolicy"
        || path.ends_with("/image")
    {
        return Severity::High;
    }

    if path.ends_with("/replicas") || path.contains("/env") || path.contains("/resources") {
        return Severity::Medium;
    }

    if path.starts_with("/metadata/labels") || path.starts_with("/metadata/annotations") {
        return Severity::Low;
    }

    Severity::Medium
}
