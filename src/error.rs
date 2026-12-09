use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DriftError {
    #[error("invalid manifest in {path}: {message}")]
    InvalidManifest { path: PathBuf, message: String },

    #[error(
        "duplicate resource {kind}/{name} in {namespace_label} across {first_path} and {second_path}"
    )]
    DuplicateResource {
        kind: String,
        namespace_label: String,
        name: String,
        first_path: PathBuf,
        second_path: PathBuf,
    },

    #[error("kubernetes forbidden ({status}) on {resource} during {verb}: {message}")]
    KubernetesForbidden {
        status: u16,
        resource: String,
        verb: String,
        message: String,
    },

    #[error("kubernetes client error on {resource}: {message}")]
    KubernetesClient { resource: String, message: String },

    #[error("resource not found: {resource}")]
    ResourceNotFound { resource: String },

    #[error("policy violation ({rule}): {message}")]
    PolicyViolation { rule: String, message: String },

    #[error("git or patch write error at {path}: {message}")]
    PatchWrite { path: PathBuf, message: String },

    #[error("working tree is dirty in {path}: commit or stash changes before branch remediation")]
    DirtyWorkingTree { path: PathBuf },

    #[error("not implemented yet: {feature}")]
    NotImplemented { feature: String },
}
