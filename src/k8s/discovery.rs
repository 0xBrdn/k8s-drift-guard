use std::collections::HashMap;

use kube::Client;
use kube::api::{ApiResource, DynamicObject};
use kube::core::GroupVersionKind;
use kube::discovery::{Discovery, Scope};

use crate::DriftError;

#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    pub api_resource: ApiResource,
    pub scope: Scope,
}

#[derive(Debug, Clone)]
pub enum DiscoveryOutcome {
    Resolved(ResolvedTarget),
    UnknownKind { api_version: String, kind: String },
}

#[derive(Debug, Clone)]
pub struct ClusterDiscovery {
    entries: HashMap<(String, String), ResolvedTarget>,
}

impl ClusterDiscovery {
    pub async fn discover(client: &Client) -> Result<Self, DriftError> {
        let discovery = Discovery::new(client.clone()).run().await.map_err(|err| {
            DriftError::KubernetesClient {
                resource: "discovery".to_string(),
                message: format!("failed to discover cluster api resources: {err}"),
            }
        })?;

        let mut entries = HashMap::new();

        for group in discovery.groups() {
            let group_name = group.name().to_string();
            for (api_resource, caps) in group.recommended_resources() {
                let api_version = if group_name.is_empty() {
                    api_resource.version.clone()
                } else {
                    format!("{group_name}/{}", api_resource.version)
                };
                let key = (api_version, api_resource.kind.clone());
                entries.insert(
                    key,
                    ResolvedTarget {
                        api_resource,
                        scope: caps.scope,
                    },
                );
            }
        }

        Ok(Self { entries })
    }

    pub fn resolve(&self, api_version: &str, kind: &str) -> DiscoveryOutcome {
        if let Some(target) = self
            .entries
            .get(&(api_version.to_string(), kind.to_string()))
        {
            return DiscoveryOutcome::Resolved(target.clone());
        }

        let (group_part, version_part) = match api_version.split_once('/') {
            Some((g, v)) => (g, v),
            None => ("", api_version),
        };
        let gvk = GroupVersionKind {
            group: group_part.to_string(),
            version: version_part.to_string(),
            kind: kind.to_string(),
        };
        let version_key = if gvk.group.is_empty() {
            gvk.version.clone()
        } else {
            format!("{}/{}", gvk.group, gvk.version)
        };
        if let Some(target) = self.entries.get(&(version_key, gvk.kind)) {
            return DiscoveryOutcome::Resolved(target.clone());
        }

        DiscoveryOutcome::UnknownKind {
            api_version: api_version.to_string(),
            kind: kind.to_string(),
        }
    }

    pub fn dynamic_api(
        client: Client,
        target: &ResolvedTarget,
        namespace: Option<&str>,
    ) -> kube::Api<DynamicObject> {
        match target.scope {
            Scope::Cluster => kube::Api::all_with(client, &target.api_resource),
            Scope::Namespaced => match namespace {
                Some(ns) => kube::Api::namespaced_with(client, ns, &target.api_resource),
                None => kube::Api::all_with(client, &target.api_resource),
            },
        }
    }
}
