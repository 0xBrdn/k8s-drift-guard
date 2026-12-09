pub mod normalizer;

use crate::DriftError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveResource {
    pub api_version: String,
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub payload: serde_json::Value,
}

pub async fn fetch_live_resources(
    _context: Option<&str>,
    _fallback_namespace: Option<&str>,
    _concurrency: usize,
) -> Result<Vec<LiveResource>, DriftError> {
    Err(DriftError::NotImplemented {
        feature: "k8s live resource fetcher".to_string(),
    })
}
