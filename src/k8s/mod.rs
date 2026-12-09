pub mod discovery;
pub mod normalizer;

use std::time::Duration;

use futures::stream::{self, StreamExt};
use kube::Client;
use kube::api::DynamicObject;
use kube::config::{Config, KubeConfigOptions};
use serde_json::Value;
use tokio::time::timeout;

use crate::DriftError;
use crate::git::DesiredManifest;
use crate::k8s::discovery::{ClusterDiscovery, DiscoveryOutcome};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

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
            let effective_ns = manifest
                .namespace
                .as_deref()
                .or(fallback_namespace)
                .map(ToOwned::to_owned);

            async move {
                match discovery.resolve(&manifest.api_version, &manifest.kind) {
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

                        let raw_obj: DynamicObject = match timeout(
                            REQUEST_TIMEOUT,
                            api.get(&manifest.name),
                        )
                        .await
                        {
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

                        let mut payload =
                            serde_json::to_value(&raw_obj).map_err(|err| DriftError::KubernetesClient {
                                resource: resource_label.clone(),
                                message: format!("failed to serialize live object: {err}"),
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
