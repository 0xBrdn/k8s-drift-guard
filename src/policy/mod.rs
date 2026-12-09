use serde::{Deserialize, Serialize};

use crate::DriftError;
use crate::cli::SeverityLevel;
use crate::diff::DriftItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedDrift {
    pub item: DriftItem,
    pub severity: Severity,
}

pub fn evaluate_policy(_items: &[DriftItem]) -> Result<Vec<EvaluatedDrift>, DriftError> {
    Err(DriftError::NotImplemented {
        feature: "severity policy evaluator".to_string(),
    })
}
