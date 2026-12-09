use std::path::{Path, PathBuf};

use crate::DriftError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredManifest {
    pub source_path: PathBuf,
    pub doc_index: usize,
    pub api_version: String,
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub value: serde_json::Value,
}

pub fn load_manifests(_root: &Path) -> Result<Vec<DesiredManifest>, DriftError> {
    Err(DriftError::NotImplemented {
        feature: "git manifest loader".to_string(),
    })
}
