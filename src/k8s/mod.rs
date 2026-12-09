pub mod discovery;
pub mod normalizer;

use std::collections::HashSet;
use std::time::Duration;

use futures::stream::{self, StreamExt};
use kube::Client;
use kube::api::{DynamicObject, ListParams};
use kube::config::{Config, KubeConfigOptions};
use kube::discovery::Scope;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::timeout;

use crate::DriftError;
use crate::git::DesiredManifest;
use crate::k8s::discovery::{ClusterDiscovery, DiscoveryOutcome};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

const UNMANAGED_KINDS: &[(&str, &str)] = &[
    ("v1", "ConfigMap"),
    ("v1", "Secret"),
    ("v1", "ServiceAccount"),
    ("v1", "Service"),
    ("apps/v1", "Deployment"),
    ("networking.k8s.io/v1", "Ingress"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveResource {
    pub api_version: String,
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveFetchResult {
    Present(LiveResource),
    MissingInCluster {
        api_version: String,
        kind: String,
        namespace: Option<String>,
        name: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmanagedResource {
    pub api_version: String,
    pub kind: String,
    pub namespace: String,
    pub name: String,
}

pub async fn build_client(context: Option<&str>) -> Result<Client, DriftError> {
    let config = match context {
        Some(ctx) => Config::from_kubeconfig(&KubeConfigOptions {
            context: Some(ctx.to_string()),
            ..Default::default()
        })
        .await
        .map_err(|err| DriftError::KubernetesClient {
            resource: "kubeconfig".to_string(),
            message: format!("failed to load kubeconfig context '{ctx}': {err}"),
        })?,
        None => Config::infer()
            .await
            .map_err(|err| DriftError::KubernetesClient {
                resource: "kubeconfig".to_string(),
                message: format!("failed to infer kubernetes config: {err}"),
            })?,
    };

    Client::try_from(config).map_err(|err| DriftError::KubernetesClient {
        resource: "client".to_string(),
        message: format!("failed to build kubernetes client: {err}"),
    })
}

pub async fn fetch_live_resources(
    client: &Client,
    discovery: &ClusterDiscovery,
    desired: &[DesiredManifest],
    fallback_namespace: Option<&str>,
    concurrency: usize,
) -> Result<Vec<LiveFetchResult>, DriftError> {
    let limit = concurrency.max(1);

    let results: Vec<Result<LiveFetchResult, DriftError>> = stream::iter(desired.iter())
        .map(|manifest| {
            let resolved = discovery.resolve(&manifest.api_version, &manifest.kind);
            // Cluster-scoped resources do not live in a namespace even when --namespace is passed.
            let effective_ns = match &resolved {
                DiscoveryOutcome::Resolved(target) if target.scope == Scope::Cluster => None,
                _ => manifest
                    .namespace
                    .as_deref()
                    .or(fallback_namespace)
                    .map(ToOwned::to_owned),
            };

            async move {
                match resolved {
                    DiscoveryOutcome::UnknownKind { api_version, kind } => {
                        tracing::warn!(
                            api_version = %api_version,
                            kind = %kind,
                            name = %manifest.name,
                            "kind not registered in cluster discovery; reporting as missing in cluster"
                        );
                        Ok(LiveFetchResult::MissingInCluster {
                            api_version,
                            kind,
                            namespace: effective_ns,
                            name: manifest.name.clone(),
                            reason: "resource kind not found in cluster api discovery".to_string(),
                        })
                    }
                    DiscoveryOutcome::Resolved(target) => {
                        let api = ClusterDiscovery::dynamic_api(
                            client.clone(),
                            &target,
                            effective_ns.as_deref(),
                        );
                        let resource_label = format_resource_label(
                            &manifest.kind,
                            effective_ns.as_deref(),
                            &manifest.name,
                        );

                        let raw_obj: DynamicObject =
                            match timeout(REQUEST_TIMEOUT, api.get(&manifest.name)).await {
                                Ok(Ok(obj)) => obj,
                                Ok(Err(kube::Error::Api(api_err))) if api_err.code == 404 => {
                                    return Ok(LiveFetchResult::MissingInCluster {
                                        api_version: manifest.api_version.clone(),
                                        kind: manifest.kind.clone(),
                                        namespace: effective_ns,
                                        name: manifest.name.clone(),
                                        reason: api_err.message,
                                    });
                                }
                                Ok(Err(kube::Error::Api(api_err))) if api_err.code == 403 => {
                                    return Err(DriftError::KubernetesForbidden {
                                        status: 403,
                                        resource: resource_label,
                                        verb: "get".to_string(),
                                        message: api_err.message,
                                    });
                                }
                                Ok(Err(err)) => {
                                    return Err(DriftError::KubernetesClient {
                                        resource: resource_label,
                                        message: err.to_string(),
                                    });
                                }
                                Err(_) => {
                                    return Err(DriftError::KubernetesClient {
                                        resource: resource_label,
                                        message: format!(
                                            "request timed out after {}s",
                                            REQUEST_TIMEOUT.as_secs()
                                        ),
                                    });
                                }
                            };

                        let mut payload = serde_json::to_value(&raw_obj).map_err(|err| {
                            DriftError::KubernetesClient {
                                resource: resource_label.clone(),
                                message: format!("failed to serialize live object: {err}"),
                            }
                        })?;
                        normalizer::normalize(&mut payload);

                        Ok(LiveFetchResult::Present(LiveResource {
                            api_version: manifest.api_version.clone(),
                            kind: manifest.kind.clone(),
                            namespace: effective_ns,
                            name: manifest.name.clone(),
                            payload,
                        }))
                    }
                }
            }
        })
        .buffer_unordered(limit)
        .collect()
        .await;

    let mut fetched = Vec::with_capacity(results.len());
    for item in results {
        fetched.push(item?);
    }

    fetched.sort_by(|a, b| key_of(a).cmp(&key_of(b)));
    Ok(fetched)
}

pub async fn detect_unmanaged_resources(
    client: &Client,
    discovery: &ClusterDiscovery,
    desired: &[DesiredManifest],
    namespace: &str,
) -> Result<Vec<UnmanagedResource>, DriftError> {
    let managed_keys: HashSet<(String, String, String)> = desired
        .iter()
        .map(|m| {
            let ns = m.namespace.as_deref().unwrap_or(namespace).to_string();
            (m.kind.clone(), ns, m.name.clone())
        })
        .collect();

    let mut unmanaged = Vec::new();

    for (api_version, kind) in UNMANAGED_KINDS {
        let DiscoveryOutcome::Resolved(target) = discovery.resolve(api_version, kind) else {
            continue;
        };

        let api = ClusterDiscovery::dynamic_api(client.clone(), &target, Some(namespace));
        let resource_label = format!("{kind}/{namespace}");

        let list = timeout(REQUEST_TIMEOUT, api.list(&ListParams::default()))
            .await
            .map_err(|_| DriftError::KubernetesClient {
                resource: resource_label.clone(),
                message: format!("list timed out after {}s", REQUEST_TIMEOUT.as_secs()),
            })?
            .map_err(|err| match err {
                kube::Error::Api(api_err) if api_err.code == 403 => {
                    DriftError::KubernetesForbidden {
                        status: 403,
                        resource: resource_label.clone(),
                        verb: "list".to_string(),
                        message: api_err.message,
                    }
                }
                other => DriftError::KubernetesClient {
                    resource: resource_label.clone(),
                    message: other.to_string(),
                },
            })?;

        for item in list.items {
            if is_excluded_unmanaged(&item, kind) {
                continue;
            }
            let Some(name) = item.metadata.name.clone() else {
                continue;
            };
            if managed_keys.contains(&(kind.to_string(), namespace.to_string(), name.clone())) {
                continue;
            }

            let mut payload =
                serde_json::to_value(&item).map_err(|err| DriftError::KubernetesClient {
                    resource: format!("{kind}/{namespace}/{name}"),
                    message: format!("failed to serialize live resource: {err}"),
                })?;
            normalizer::normalize(&mut payload);

            unmanaged.push(UnmanagedResource {
                api_version: (*api_version).to_string(),
                kind: (*kind).to_string(),
                namespace: namespace.to_string(),
                name,
            });
        }
    }

    unmanaged.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.namespace.cmp(&b.namespace))
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(unmanaged)
}

fn is_excluded_unmanaged(obj: &DynamicObject, kind: &str) -> bool {
    let has_owner_refs = obj
        .metadata
        .owner_references
        .as_ref()
        .is_some_and(|refs| !refs.is_empty());
    if has_owner_refs {
        return true;
    }

    let name = obj.metadata.name.as_deref().unwrap_or("");
    if kind == "ConfigMap" && name == "kube-root-ca.crt" {
        return true;
    }
    if kind == "ServiceAccount" && name == "default" {
        return true;
    }
    if kind == "Secret"
        && let Some(secret_type) = obj.data.get("type").and_then(Value::as_str)
        && (secret_type == "kubernetes.io/service-account-token"
            || secret_type == "helm.sh/release.v1")
    {
        return true;
    }

    false
}

fn key_of(item: &LiveFetchResult) -> (&str, Option<&str>, &str) {
    match item {
        LiveFetchResult::Present(res) => (&res.kind, res.namespace.as_deref(), &res.name),
        LiveFetchResult::MissingInCluster {
            kind,
            namespace,
            name,
            ..
        } => (kind, namespace.as_deref(), name),
    }
}

fn format_resource_label(kind: &str, namespace: Option<&str>, name: &str) -> String {
    match namespace {
        Some(ns) => format!("{kind}/{ns}/{name}"),
        None => format!("{kind}/{name}"),
    }
}
