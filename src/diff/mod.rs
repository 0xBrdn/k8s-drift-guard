use serde::{Deserialize, Serialize};

use crate::DriftError;
use crate::git::DesiredManifest;
use crate::k8s::LiveResource;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftKind {
    MissingInCluster,
    ModifiedField,
    AddedField,
    RemovedField,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftItem {
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub path: String,
    pub drift_type: DriftKind,
    pub expected: Option<String>,
    pub actual: Option<String>,
}

pub fn compute_drift(
    _desired: &[DesiredManifest],
    _live: &[LiveResource],
) -> Result<Vec<DriftItem>, DriftError> {
    Err(DriftError::NotImplemented {
        feature: "semantic diff engine".to_string(),
    })
}
