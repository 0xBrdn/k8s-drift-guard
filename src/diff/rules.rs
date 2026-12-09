use std::collections::HashSet;

use crate::git::DesiredManifest;
use crate::k8s::LiveResource;

const IGNORED_SYSTEM_ANNOTATIONS: &[&str] = &[
    "kubectl.kubernetes.io/last-applied-configuration",
    "deployment.kubernetes.io/revision",
    "control-plane.alpha.kubernetes.io/leader",
];

#[derive(Debug, Clone, Default)]
pub struct DiffContext {
    pub hpa_targeted_workloads: HashSet<(Option<String>, String, String)>,
    pub user_ignored_paths: Vec<String>,
}

impl DiffContext {
    pub fn from_resources(desired: &[DesiredManifest], live: &[LiveResource]) -> Self {
        let mut targeted = HashSet::new();

        for manifest in desired {
            if manifest.kind == "HorizontalPodAutoscaler"
                && let Some(target) =
                    extract_hpa_target(&manifest.value, manifest.namespace.as_deref())
            {
                targeted.insert(target);
            }
        }

        for res in live {
            if res.kind == "HorizontalPodAutoscaler"
                && let Some(target) = extract_hpa_target(&res.payload, res.namespace.as_deref())
            {
                targeted.insert(target);
            }
        }

        Self {
            hpa_targeted_workloads: targeted,
            user_ignored_paths: Vec::new(),
        }
    }

    pub fn is_ignored(
        &self,
        kind: &str,
        namespace: Option<&str>,
        name: &str,
        json_pointer: &str,
    ) -> bool {
        if json_pointer == "/metadata/ownerReferences"
            || json_pointer.starts_with("/metadata/ownerReferences/")
        {
            return true;
        }

        if let Some(ann_key) = json_pointer.strip_prefix("/metadata/annotations/") {
            let decoded = unescape_json_pointer_segment(ann_key);
            if IGNORED_SYSTEM_ANNOTATIONS.contains(&decoded.as_str()) {
                return true;
            }
        }

        // Ignore replicas drift when an HPA manages scaling for this workload.
        if json_pointer == "/spec/replicas"
            && matches!(kind, "Deployment" | "StatefulSet" | "ReplicaSet")
        {
            let key = (
                namespace.map(ToOwned::to_owned),
                kind.to_string(),
                name.to_string(),
            );
            if self.hpa_targeted_workloads.contains(&key) {
                return true;
            }
        }

        self.user_ignored_paths
            .iter()
            .any(|pattern| path_matches(pattern, json_pointer))
    }
}

fn extract_hpa_target(
    val: &serde_json::Value,
    hpa_ns: Option<&str>,
) -> Option<(Option<String>, String, String)> {
    let target_ref = val.get("spec")?.get("scaleTargetRef")?.as_object()?;
    let target_kind = target_ref.get("kind")?.as_str()?;
    let target_name = target_ref.get("name")?.as_str()?;
    Some((
        hpa_ns.map(ToOwned::to_owned),
        target_kind.to_string(),
        target_name.to_string(),
    ))
}

fn unescape_json_pointer_segment(seg: &str) -> String {
    seg.replace("~1", "/").replace("~0", "~")
}

fn path_matches(pattern: &str, candidate: &str) -> bool {
    if pattern == candidate {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return candidate.starts_with(prefix) && candidate[prefix.len()..].starts_with('/');
    }
    false
}
