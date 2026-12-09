use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DriftError {
    #[error("invalid manifest at {path}: {message}")]
    InvalidManifest { path: PathBuf, message: String },

    #[error("duplicate resource {kind}/{name} found in {first_path} and {second_path}")]
    DuplicateResource {
        kind: String,
        namespace: Option<String>,
        name: String,
        first_path: PathBuf,
        second_path: PathBuf,
    },

    #[error("kubernetes client error on {resource}: {message}")]
    KubernetesClient { resource: String, message: String },

    #[error("kubernetes forbidden ({status}) on {resource} for verb {verb}: {message}")]
    KubernetesForbidden {
        status: u16,
        resource: String,
        verb: String,
        message: String,
    },

    #[error("policy violation ({rule}): {message}")]
    PolicyViolation { rule: String, message: String },

    #[error("patch error for {path}: {message}")]
    PatchError { path: PathBuf, message: String },

    #[error("working tree is dirty: {message}")]
    DirtyWorkingTree { message: String },

    #[error("git error: {message}")]
    GitError { message: String },

    #[error("feature not implemented yet: {feature}")]
    NotImplemented { feature: String },
}
