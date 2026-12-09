pub mod defaults;
pub mod merge_keys;
pub mod redact;
pub mod rules;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::DriftError;
use crate::diff::defaults::apply_server_defaults;
use crate::diff::merge_keys::{ListStrategy, associative_item_key, list_strategy};
use crate::diff::redact::{prepare_secret_for_comparison, redact_secret_values};
use crate::diff::rules::DiffContext;
use crate::git::DesiredManifest;
use crate::k8s::{LiveFetchResult, LiveResource, normalizer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
    desired: &[DesiredManifest],
    live_results: &[LiveFetchResult],
) -> Result<Vec<DriftItem>, DriftError> {
    let live_present: Vec<&LiveResource> = live_results
        .iter()
        .filter_map(|r| match r {
            LiveFetchResult::Present(res) => Some(res),
            LiveFetchResult::MissingInCluster { .. } => None,
        })
        .collect();

    let live_present_slice: Vec<LiveResource> =
        live_present.iter().map(|&res| res.clone()).collect();
    let ctx = DiffContext::from_resources(desired, &live_present_slice);
    let mut items = Vec::new();

    for entry in live_results {
        if let LiveFetchResult::MissingInCluster {
            kind,
            namespace,
            name,
            ..
        } = entry
        {
            items.push(build_drift_item(
                kind,
                namespace.clone(),
                name,
                "",
                DriftKind::MissingInCluster,
                Some("present".to_string()),
                Some("missing".to_string()),
            ));
        }
    }

    for manifest in desired {
        let matched = live_present.iter().find(|res| {
            res.kind == manifest.kind
                && res.namespace == manifest.namespace
                && res.name == manifest.name
        });

        let Some(live_res) = matched else {
            items.push(build_drift_item(
                &manifest.kind,
                manifest.namespace.clone(),
                &manifest.name,
                "",
                DriftKind::MissingInCluster,
                Some("present".to_string()),
                Some("missing".to_string()),
            ));
            continue;
        };

        let mut expected_val = manifest.value.clone();
        if manifest.kind == "Secret" {
            prepare_secret_for_comparison(&mut expected_val);
        }
        normalizer::normalize(&mut expected_val);
        let strict = apply_server_defaults(&manifest.kind, &mut expected_val);

        let mut actual_val = live_res.payload.clone();
        if manifest.kind == "Secret" {
            prepare_secret_for_comparison(&mut actual_val);
        }
        normalizer::normalize(&mut actual_val);

        diff_values(
            &manifest.kind,
            manifest.namespace.as_deref(),
            &manifest.name,
            "",
            None,
            strict,
            &ctx,
            &expected_val,
            &actual_val,
            &mut items,
        );
    }

    items.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.namespace.cmp(&b.namespace))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.drift_type.cmp(&b.drift_type))
    });

    Ok(items)
}

#[allow(clippy::too_many_arguments)]
fn diff_values(
    kind: &str,
    namespace: Option<&str>,
    name: &str,
    pointer: &str,
    last_key: Option<&str>,
    strict: bool,
    ctx: &DiffContext,
    expected: &Value,
    actual: &Value,
    out: &mut Vec<DriftItem>,
) {
    if ctx.is_ignored(kind, namespace, name, pointer) {
        return;
    }

    if values_semantically_equal(expected, actual) {
        return;
    }

    match (expected, actual) {
        (Value::Object(exp_map), Value::Object(act_map)) => {
            diff_objects(
                kind, namespace, name, pointer, strict, ctx, exp_map, act_map, out,
            );
        }
        (Value::Array(exp_arr), Value::Array(act_arr)) => {
            diff_arrays(
                kind, namespace, name, pointer, last_key, strict, ctx, exp_arr, act_arr, out,
            );
        }
        _ => {
            out.push(build_drift_item(
                kind,
                namespace.map(ToOwned::to_owned),
                name,
                pointer,
                DriftKind::ModifiedField,
                Some(format_scalar_or_json(expected)),
                Some(format_scalar_or_json(actual)),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn diff_objects(
    kind: &str,
    namespace: Option<&str>,
    name: &str,
    pointer: &str,
    strict: bool,
    ctx: &DiffContext,
    exp_map: &Map<String, Value>,
    act_map: &Map<String, Value>,
    out: &mut Vec<DriftItem>,
) {
    let mut all_keys: BTreeSet<&String> = BTreeSet::new();
    all_keys.extend(exp_map.keys());
    if strict {
        all_keys.extend(act_map.keys());
    }

    for key in all_keys {
        let child_ptr = format!("{pointer}/{}", escape_json_pointer_segment(key));
        if ctx.is_ignored(kind, namespace, name, &child_ptr) {
            continue;
        }

        match (exp_map.get(key), act_map.get(key)) {
            (Some(exp_v), Some(act_v)) => {
                diff_values(
                    kind,
                    namespace,
                    name,
                    &child_ptr,
                    Some(key.as_str()),
                    strict,
                    ctx,
                    exp_v,
                    act_v,
                    out,
                );
            }
            (Some(exp_v), None) => {
                out.push(build_drift_item(
                    kind,
                    namespace.map(ToOwned::to_owned),
                    name,
                    &child_ptr,
                    DriftKind::RemovedField,
                    Some(format_scalar_or_json(exp_v)),
                    None,
                ));
            }
            (None, Some(act_v)) if strict => {
                out.push(build_drift_item(
                    kind,
                    namespace.map(ToOwned::to_owned),
                    name,
                    &child_ptr,
                    DriftKind::AddedField,
                    None,
                    Some(format_scalar_or_json(act_v)),
                ));
            }
            (None, Some(_)) | (None, None) => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn diff_arrays(
    kind: &str,
    namespace: Option<&str>,
    name: &str,
    pointer: &str,
    last_key: Option<&str>,
    strict: bool,
    ctx: &DiffContext,
    exp_arr: &[Value],
    act_arr: &[Value],
    out: &mut Vec<DriftItem>,
) {
    match list_strategy(pointer, last_key) {
        ListStrategy::ByKey(key_fields) => {
            let mut act_by_key: BTreeMap<String, (usize, &Value)> = BTreeMap::new();
            for (idx, item) in act_arr.iter().enumerate() {
                if let Some(k) = associative_item_key(item, key_fields, "TCP") {
                    act_by_key.entry(k).or_insert((idx, item));
                }
            }

            let mut matched_live_indices = BTreeSet::new();

            for exp_item in exp_arr {
                let Some(k) = associative_item_key(exp_item, key_fields, "TCP") else {
                    continue;
                };
                if let Some(&(live_idx, act_item)) = act_by_key.get(&k) {
                    matched_live_indices.insert(live_idx);
                    let item_ptr = format!("{pointer}/{live_idx}");
                    diff_values(
                        kind, namespace, name, &item_ptr, last_key, strict, ctx, exp_item,
                        act_item, out,
                    );
                } else {
                    out.push(build_drift_item(
                        kind,
                        namespace.map(ToOwned::to_owned),
                        name,
                        pointer,
                        DriftKind::RemovedField,
                        Some(format_scalar_or_json(exp_item)),
                        None,
                    ));
                }
            }

            if strict {
                for (live_idx, act_item) in act_arr.iter().enumerate() {
                    if !matched_live_indices.contains(&live_idx) {
                        let item_ptr = format!("{pointer}/{live_idx}");
                        out.push(build_drift_item(
                            kind,
                            namespace.map(ToOwned::to_owned),
                            name,
                            &item_ptr,
                            DriftKind::AddedField,
                            None,
                            Some(format_scalar_or_json(act_item)),
                        ));
                    }
                }
            }
        }
        ListStrategy::UnorderedSet => {
            let mut matched_act = vec![false; act_arr.len()];
            for exp_item in exp_arr {
                if let Some((found_idx, _)) = act_arr.iter().enumerate().find(|(idx, act_item)| {
                    !matched_act[*idx] && values_semantically_equal(exp_item, act_item)
                }) {
                    matched_act[found_idx] = true;
                } else {
                    out.push(build_drift_item(
                        kind,
                        namespace.map(ToOwned::to_owned),
                        name,
                        pointer,
                        DriftKind::RemovedField,
                        Some(format_scalar_or_json(exp_item)),
                        None,
                    ));
                }
            }

            if strict {
                for (idx, act_item) in act_arr.iter().enumerate() {
                    if !matched_act[idx] {
                        let item_ptr = format!("{pointer}/{idx}");
                        out.push(build_drift_item(
                            kind,
                            namespace.map(ToOwned::to_owned),
                            name,
                            &item_ptr,
                            DriftKind::AddedField,
                            None,
                            Some(format_scalar_or_json(act_item)),
                        ));
                    }
                }
            }
        }
        ListStrategy::Ordered => {
            let common = exp_arr.len().min(act_arr.len());
            for idx in 0..common {
                let item_ptr = format!("{pointer}/{idx}");
                diff_values(
                    kind,
                    namespace,
                    name,
                    &item_ptr,
                    last_key,
                    strict,
                    ctx,
                    &exp_arr[idx],
                    &act_arr[idx],
                    out,
                );
            }

            if exp_arr.len() > common {
                for (offset, exp_item) in exp_arr[common..].iter().enumerate() {
                    let item_ptr = format!("{pointer}/{}", common + offset);
                    out.push(build_drift_item(
                        kind,
                        namespace.map(ToOwned::to_owned),
                        name,
                        &item_ptr,
                        DriftKind::RemovedField,
                        Some(format_scalar_or_json(exp_item)),
                        None,
                    ));
                }
            } else if strict && act_arr.len() > common {
                for (offset, act_item) in act_arr[common..].iter().enumerate() {
                    let item_ptr = format!("{pointer}/{}", common + offset);
                    out.push(build_drift_item(
                        kind,
                        namespace.map(ToOwned::to_owned),
                        name,
                        &item_ptr,
                        DriftKind::AddedField,
                        None,
                        Some(format_scalar_or_json(act_item)),
                    ));
                }
            }
        }
    }
}

fn values_semantically_equal(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }

    // Support intOrString equivalence between integer and numeric string representations.
    match (a, b) {
        (Value::Number(n), Value::String(s)) | (Value::String(s), Value::Number(n)) => {
            n.to_string() == *s
        }
        _ => false,
    }
}

fn format_scalar_or_json(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn escape_json_pointer_segment(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

fn build_drift_item(
    kind: &str,
    namespace: Option<String>,
    name: &str,
    path: &str,
    drift_type: DriftKind,
    expected: Option<String>,
    actual: Option<String>,
) -> DriftItem {
    let (redacted_expected, redacted_actual) = redact_secret_values(kind, expected, actual);
    DriftItem {
        kind: kind.to_string(),
        namespace,
        name: name.to_string(),
        path: path.to_string(),
        drift_type,
        expected: redacted_expected,
        actual: redacted_actual,
    }
}
