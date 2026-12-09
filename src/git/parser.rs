use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::DriftError;
use crate::git::{DesiredManifest, TextSpan};

pub type ParsedManifest = DesiredManifest;

struct DocumentSlice<'a> {
    doc_index: usize,
    raw_text: &'a str,
    span: TextSpan,
}

pub fn parse_yaml_stream(
    source_path: &Path,
    content: &str,
) -> Result<Vec<DesiredManifest>, DriftError> {
    let slices = split_yaml_documents(content);
    let mut results = Vec::new();

    for slice in slices {
        let value: Value = match serde_yaml_ng::from_str(slice.raw_text) {
            Ok(val) => val,
            Err(err) => {
                return Err(DriftError::InvalidManifest {
                    path: source_path.to_path_buf(),
                    message: format!("document {} yaml parse error: {err}", slice.doc_index),
                });
            }
        };

        if value.is_null() {
            continue;
        }

        extract_resources(
            source_path,
            slice.doc_index,
            slice.raw_text,
            &slice.span,
            value,
            &mut results,
        )?;
    }

    Ok(results)
}

fn extract_resources(
    source_path: &Path,
    doc_index: usize,
    raw_text: &str,
    span: &TextSpan,
    value: Value,
    out: &mut Vec<DesiredManifest>,
) -> Result<(), DriftError> {
    let Some(obj) = value.as_object() else {
        tracing::warn!(
            path = %source_path.display(),
            doc_index,
            "skipping non-mapping yaml document"
        );
        return Ok(());
    };

    let api_version = obj.get("apiVersion").and_then(Value::as_str);
    let kind = obj.get("kind").and_then(Value::as_str);

    // Non-Kubernetes YAML files in a repo (Helm values, CI configs) are skipped with a warning.
    let (Some(api_version), Some(kind)) = (api_version, kind) else {
        tracing::warn!(
            path = %source_path.display(),
            doc_index,
            "skipping yaml document without apiVersion or kind"
        );
        return Ok(());
    };

    if is_list_kind(api_version, kind) {
        let items = obj.get("items").and_then(Value::as_array).ok_or_else(|| {
            DriftError::InvalidManifest {
                path: source_path.to_path_buf(),
                message: format!(
                    "document {doc_index} has kind {kind} without a valid items array"
                ),
            }
        })?;

        for item in items {
            if item.is_null() {
                continue;
            }
            extract_resources(source_path, doc_index, raw_text, span, item.clone(), out)?;
        }
        return Ok(());
    }

    let metadata = obj
        .get("metadata")
        .and_then(Value::as_object)
        .ok_or_else(|| DriftError::InvalidManifest {
            path: source_path.to_path_buf(),
            message: format!("document {doc_index} ({kind}) is missing required metadata object"),
        })?;

    let name = metadata
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DriftError::InvalidManifest {
            path: source_path.to_path_buf(),
            message: format!("document {doc_index} ({kind}) is missing required metadata.name"),
        })?;

    let namespace = metadata
        .get("namespace")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned);

    out.push(DesiredManifest {
        source_path: source_path.to_path_buf(),
        doc_index,
        raw_text: raw_text.to_string(),
        span: span.clone(),
        api_version: api_version.to_string(),
        kind: kind.to_string(),
        namespace,
        name: name.to_string(),
        value,
    });

    Ok(())
}

fn is_list_kind(api_version: &str, kind: &str) -> bool {
    kind == "List" && api_version == "v1"
}

pub fn check_duplicates(manifests: &[DesiredManifest]) -> Result<(), DriftError> {
    let mut seen: HashMap<(String, Option<String>, String), &PathBuf> = HashMap::new();

    for manifest in manifests {
        let key = (
            manifest.kind.clone(),
            manifest.namespace.clone(),
            manifest.name.clone(),
        );
        if let Some(first_path) = seen.get(&key) {
            let namespace_label = manifest
                .namespace
                .as_deref()
                .map(|ns| format!("namespace {ns}"))
                .unwrap_or_else(|| "cluster scope".to_string());
            return Err(DriftError::DuplicateResource {
                kind: manifest.kind.clone(),
                namespace_label,
                name: manifest.name.clone(),
                first_path: (*first_path).clone(),
                second_path: manifest.source_path.clone(),
            });
        }
        seen.insert(key, &manifest.source_path);
    }

    Ok(())
}

fn split_yaml_documents(content: &str) -> Vec<DocumentSlice<'_>> {
    if content.is_empty() {
        return Vec::new();
    }

    let mut slices = Vec::new();
    let mut doc_start_byte = 0usize;
    let mut doc_start_line = 1usize;
    let mut current_byte = 0usize;
    let mut current_line = 1usize;
    let mut doc_index = 0usize;
    let mut in_block_scalar = false;
    let mut block_indent = 0usize;

    for line in content.split_inclusive('\n') {
        let line_end_byte = current_byte + line.len();
        let trimmed_end = line.trim_end_matches(['\r', '\n']);
        let indent = trimmed_end.chars().take_while(|c| *c == ' ').count();
        let stripped = &trimmed_end[indent..];

        if in_block_scalar && !stripped.is_empty() && indent <= block_indent {
            in_block_scalar = false;
        }

        if !in_block_scalar && is_document_separator(stripped) {
            if current_byte > doc_start_byte {
                let raw_text = &content[doc_start_byte..current_byte];
                slices.push(DocumentSlice {
                    doc_index,
                    raw_text,
                    span: TextSpan {
                        start_byte: doc_start_byte,
                        end_byte: current_byte,
                        start_line: doc_start_line,
                        end_line: current_line.saturating_sub(1).max(doc_start_line),
                    },
                });
                doc_index += 1;
            }
            doc_start_byte = line_end_byte;
            doc_start_line = current_line + 1;
        } else if !in_block_scalar && starts_block_scalar(stripped) {
            in_block_scalar = true;
            block_indent = indent;
        }

        current_byte = line_end_byte;
        current_line += 1;
    }

    if doc_start_byte < content.len() {
        let raw_text = &content[doc_start_byte..];
        slices.push(DocumentSlice {
            doc_index,
            raw_text,
            span: TextSpan {
                start_byte: doc_start_byte,
                end_byte: content.len(),
                start_line: doc_start_line,
                end_line: current_line.saturating_sub(1).max(doc_start_line),
            },
        });
    }

    slices
}

fn is_document_separator(stripped: &str) -> bool {
    if let Some(rest) = stripped.strip_prefix("---") {
        rest.is_empty() || rest.starts_with([' ', '\t', '#'])
    } else if let Some(rest) = stripped.strip_prefix("...") {
        rest.is_empty() || rest.starts_with([' ', '\t', '#'])
    } else {
        false
    }
}

fn starts_block_scalar(stripped: &str) -> bool {
    if stripped.starts_with('#') {
        return false;
    }
    let Some((_, rhs)) = stripped.split_once(':') else {
        return false;
    };
    let rhs_no_comment = rhs.split('#').next().unwrap_or("").trim();
    matches!(rhs_no_comment, "|" | "|-" | "|+" | ">" | ">-" | ">+")
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct MinimalHeader {
    #[serde(rename = "apiVersion")]
    api_version: Option<String>,
    kind: Option<String>,
}
