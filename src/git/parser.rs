use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::DriftError;
use crate::git::{DesiredManifest, TextSpan};

pub fn parse_yaml_stream(
    source_path: &Path,
    content: &str,
) -> Result<Vec<DesiredManifest>, DriftError> {
    let mut out = Vec::new();
    let mut current_start = 0usize;
    let mut current_line = 1usize;
    let mut raw_doc_index = 0usize;

    for chunk in content.split("\n---") {
        let doc_text = if raw_doc_index == 0 {
            chunk.to_string()
        } else {
            format!("---{chunk}")
        };
        let end_byte = current_start + doc_text.len();
        let doc_lines = doc_text.lines().count().max(1);
        let start_line = current_line;
        let end_line = start_line + doc_lines.saturating_sub(1);
        let trimmed = doc_text.trim();

        if !trimmed.is_empty() && trimmed != "---" {
            let parsed: Value =
                serde_yaml_ng::from_str(&doc_text).map_err(|err| DriftError::InvalidManifest {
                    path: source_path.to_path_buf(),
                    message: format!("failed to parse yaml document {raw_doc_index}: {err}"),
                })?;

            if let Some(obj) = parsed.as_object() {
                let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
                let api_version = obj.get("apiVersion").and_then(Value::as_str).unwrap_or("");

                if kind == "List" {
                    if let Some(items) = obj.get("items").and_then(Value::as_array) {
                        for (item_idx, item) in items.iter().enumerate() {
                            let Some(item_obj) = item.as_object() else {
                                continue;
                            };
                            let item_kind =
                                item_obj.get("kind").and_then(Value::as_str).unwrap_or("");
                            let item_api = item_obj
                                .get("apiVersion")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let name = item_obj
                                .get("metadata")
                                .and_then(Value::as_object)
                                .and_then(|m| m.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let namespace = item_obj
                                .get("metadata")
                                .and_then(Value::as_object)
                                .and_then(|m| m.get("namespace"))
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);

                            if item_kind.is_empty() || item_api.is_empty() || name.is_empty() {
                                tracing::warn!(
                                    path = %source_path.display(),
                                    index = item_idx,
                                    "skipping list item missing apiVersion, kind, or metadata.name"
                                );
                                continue;
                            }

                            out.push(DesiredManifest {
                                source_path: source_path.to_path_buf(),
                                doc_index: raw_doc_index,
                                raw_text: doc_text.clone(),
                                span: TextSpan {
                                    start_byte: current_start,
                                    end_byte,
                                    start_line,
                                    end_line,
                                },
                                api_version: item_api.to_string(),
                                kind: item_kind.to_string(),
                                namespace,
                                name: name.to_string(),
                                value: item.clone(),
                            });
                        }
                    }
                } else if api_version.is_empty() || kind.is_empty() {
                    tracing::warn!(
                        path = %source_path.display(),
                        doc_index = raw_doc_index,
                        "skipping non-kubernetes or incomplete yaml document missing apiVersion or kind"
                    );
                } else {
                    let name = obj
                        .get("metadata")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get("name"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| DriftError::InvalidManifest {
                            path: source_path.to_path_buf(),
                            message: format!("missing metadata.name in document {raw_doc_index}"),
                        })?;
                    let namespace = obj
                        .get("metadata")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get("namespace"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);

                    out.push(DesiredManifest {
                        source_path: source_path.to_path_buf(),
                        doc_index: raw_doc_index,
                        raw_text: doc_text,
                        span: TextSpan {
                            start_byte: current_start,
                            end_byte,
                            start_line,
                            end_line,
                        },
                        api_version: api_version.to_string(),
                        kind: kind.to_string(),
                        namespace,
                        name: name.to_string(),
                        value: parsed,
                    });
                }
            }
        }

        current_start = end_byte + 1;
        current_line = end_line + 1;
        raw_doc_index += 1;
    }

    Ok(out)
}

pub fn check_duplicates(manifests: &[DesiredManifest]) -> Result<(), DriftError> {
    let mut seen: HashMap<(String, Option<String>, String), PathBuf> = HashMap::new();
    let mut reported_pairs: HashSet<(PathBuf, PathBuf)> = HashSet::new();

    for m in manifests {
        let key = (m.kind.clone(), m.namespace.clone(), m.name.clone());
        if let Some(first_path) = seen.get(&key) {
            let pair = if first_path <= &m.source_path {
                (first_path.clone(), m.source_path.clone())
            } else {
                (m.source_path.clone(), first_path.clone())
            };
            if reported_pairs.insert(pair) {
                return Err(DriftError::DuplicateResource {
                    kind: m.kind.clone(),
                    namespace: m.namespace.clone(),
                    name: m.name.clone(),
                    first_path: first_path.clone(),
                    second_path: m.source_path.clone(),
                });
            }
        } else {
            seen.insert(key, m.source_path.clone());
        }
    }

    Ok(())
}
