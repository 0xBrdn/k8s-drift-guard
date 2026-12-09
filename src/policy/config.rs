use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::DriftError;
use crate::policy::Severity;

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct PolicyConfig {
    #[serde(default)]
    pub ignore_paths: Vec<String>,

    #[serde(default)]
    pub ignore_paths_by_kind: BTreeMap<String, Vec<String>>,

    #[serde(default)]
    pub severity_overrides: BTreeMap<String, Severity>,
}

impl PolicyConfig {
    pub fn load_optional(
        manifest_path: &str,
        explicit_config: Option<&Path>,
    ) -> Result<Self, DriftError> {
        if let Some(cfg_path) = explicit_config {
            let content =
                fs::read_to_string(cfg_path).map_err(|err| DriftError::InvalidManifest {
                    path: cfg_path.to_path_buf(),
                    message: format!("failed to read policy config: {err}"),
                })?;
            return serde_yaml_ng::from_str(&content).map_err(|err| DriftError::InvalidManifest {
                path: cfg_path.to_path_buf(),
                message: format!("invalid policy yaml: {err}"),
            });
        }

        if manifest_path == "-" {
            return Ok(Self::default());
        }

        let candidate = Path::new(manifest_path).join(".driftguard.yaml");
        if !candidate.exists() {
            return Ok(Self::default());
        }

        let content =
            fs::read_to_string(&candidate).map_err(|err| DriftError::InvalidManifest {
                path: candidate.clone(),
                message: format!("failed to read policy config: {err}"),
            })?;
        serde_yaml_ng::from_str(&content).map_err(|err| DriftError::InvalidManifest {
            path: candidate,
            message: format!("invalid policy yaml: {err}"),
        })
    }

    pub fn is_ignored(&self, kind: &str, pointer_path: &str) -> bool {
        if self
            .ignore_paths
            .iter()
            .any(|pat| wildcard_path_matches(pat, pointer_path))
        {
            return true;
        }

        if let Some(kind_patterns) = self.ignore_paths_by_kind.get(kind) {
            return kind_patterns
                .iter()
                .any(|pat| wildcard_path_matches(pat, pointer_path));
        }

        false
    }

    pub fn severity_override(&self, pointer_path: &str) -> Option<Severity> {
        self.severity_overrides
            .iter()
            .find(|(pat, _)| wildcard_path_matches(pat, pointer_path))
            .map(|(_, sev)| *sev)
    }
}

pub(crate) fn wildcard_path_matches(pattern: &str, candidate: &str) -> bool {
    if pattern == candidate {
        return true;
    }
    let pat_segments: Vec<&str> = pattern.trim_start_matches('/').split('/').collect();
    let cand_segments: Vec<&str> = candidate.trim_start_matches('/').split('/').collect();

    if pat_segments.len() != cand_segments.len() {
        return false;
    }

    pat_segments
        .iter()
        .zip(cand_segments.iter())
        .all(|(p, c)| *p == "*" || *p == *c)
}
