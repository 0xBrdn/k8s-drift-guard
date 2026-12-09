use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, MarkedYaml, Scalar, YamlData};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use similar::TextDiff;

use crate::DriftError;
use crate::diff::{DriftItem, DriftKind};
use crate::git::DesiredManifest;
use crate::k8s::UnmanagedResource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnremediableItem {
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchOutput {
    pub patch_text: String,
    pub patched_files: Vec<PathBuf>,
    pub unremediable: Vec<UnremediableItem>,
}

struct ByteEdit {
    start: usize,
    end: usize,
    replacement: String,
}

pub fn generate_unified_patch(
    base_dir: &Path,
    desired: &[DesiredManifest],
    drifts: &[DriftItem],
    unmanaged: &[UnmanagedResource],
    allow_reformat: bool,
) -> Result<PatchOutput, DriftError> {
    for u in unmanaged {
        if u.kind == "Secret" {
            return Err(DriftError::PolicyViolation {
                rule: "no-secret-remediation".to_string(),
                message: format!(
                    "remediation refused for secret resource {}/{}/{}",
                    u.kind, u.namespace, u.name
                ),
            });
        }
    }

    for item in drifts {
        if item.kind == "Secret" {
            let ns = item.namespace.as_deref().unwrap_or("<cluster>");
            return Err(DriftError::PolicyViolation {
                rule: "no-secret-remediation".to_string(),
                message: format!(
                    "remediation refused for secret resource {}/{}/{}",
                    item.kind, ns, item.name
                ),
            });
        }
    }

    let mut unremediable = Vec::new();
    for u in unmanaged {
        unremediable.push(UnremediableItem {
            kind: u.kind.clone(),
            namespace: Some(u.namespace.clone()),
            name: u.name.clone(),
            path: String::new(),
            reason: "unmanaged resource has no source manifest in git".to_string(),
        });
    }

    let mut edits_by_doc: HashMap<(PathBuf, usize), Vec<ByteEdit>> = HashMap::new();

    for item in drifts {
        if item.drift_type == DriftKind::MissingInCluster {
            unremediable.push(UnremediableItem {
                kind: item.kind.clone(),
                namespace: item.namespace.clone(),
                name: item.name.clone(),
                path: item.path.clone(),
                reason: "resource is missing in cluster and cannot be auto-remediated".to_string(),
            });
            continue;
        }

        let Some(manifest) = desired
            .iter()
            .find(|m| m.kind == item.kind && m.namespace == item.namespace && m.name == item.name)
        else {
            unremediable.push(UnremediableItem {
                kind: item.kind.clone(),
                namespace: item.namespace.clone(),
                name: item.name.clone(),
                path: item.path.clone(),
                reason: "no matching desired manifest found".to_string(),
            });
            continue;
        };

        if is_structural_list_change(&item.path, item.drift_type) {
            unremediable.push(UnremediableItem {
                kind: item.kind.clone(),
                namespace: item.namespace.clone(),
                name: item.name.clone(),
                path: item.path.clone(),
                reason: "structural list change is not auto-remediable in v1".to_string(),
            });
            continue;
        }

        match item.drift_type {
            DriftKind::ModifiedField => {
                let Some(actual_str) = item.actual.as_deref() else {
                    continue;
                };
                if let Some(edit) = find_scalar_edit(&manifest.raw_text, &item.path, actual_str) {
                    edits_by_doc
                        .entry((manifest.source_path.clone(), manifest.doc_index))
                        .or_default()
                        .push(edit);
                } else if allow_reformat {
                    tracing::warn!(
                        kind = %item.kind,
                        name = %item.name,
                        path = %item.path,
                        "falling back to full-document yaml reformat because span edit was not matched"
                    );
                } else {
                    return Err(DriftError::PatchError {
                        path: manifest.source_path.clone(),
                        message: format!(
                            "unable to locate targeted yaml span for {}; pass --allow-reformat to rewrite document",
                            item.path
                        ),
                    });
                }
            }
            DriftKind::AddedField | DriftKind::RemovedField => {
                if let Some(edit) = find_map_key_edit(
                    &manifest.raw_text,
                    &item.path,
                    item.drift_type,
                    item.actual.as_deref(),
                ) {
                    edits_by_doc
                        .entry((manifest.source_path.clone(), manifest.doc_index))
                        .or_default()
                        .push(edit);
                } else if allow_reformat {
                    tracing::warn!(
                        kind = %item.kind,
                        name = %item.name,
                        path = %item.path,
                        "falling back to full-document yaml reformat for map key change"
                    );
                } else {
                    return Err(DriftError::PatchError {
                        path: manifest.source_path.clone(),
                        message: format!(
                            "unable to apply targeted map edit for {}; pass --allow-reformat to rewrite document",
                            item.path
                        ),
                    });
                }
            }
            DriftKind::MissingInCluster => {}
        }
    }

    let mut per_file_updated: BTreeMap<PathBuf, (String, String)> = BTreeMap::new();
    for manifest in desired {
        let entry = per_file_updated
            .entry(manifest.source_path.clone())
            .or_insert_with(|| {
                let original = fs::read_to_string(&manifest.source_path).unwrap_or_default();
                (original.clone(), original)
            });

        if let Some(mut doc_edits) =
            edits_by_doc.remove(&(manifest.source_path.clone(), manifest.doc_index))
        {
            if allow_reformat {
                let mut val = manifest.value.clone();
                apply_json_pointer_override(
                    &mut val,
                    drifts,
                    &manifest.kind,
                    &manifest.namespace,
                    &manifest.name,
                );
                if let Ok(rendered) = serde_yaml_ng::to_string(&val) {
                    replace_doc_slice(&mut entry.1, &manifest.raw_text, &rendered);
                }
            } else {
                doc_edits.sort_by_key(|edit| std::cmp::Reverse(edit.start));
                let mut updated_doc = manifest.raw_text.clone();
                for edit in doc_edits {
                    if edit.start <= edit.end && edit.end <= updated_doc.len() {
                        updated_doc.replace_range(edit.start..edit.end, &edit.replacement);
                    }
                }
                replace_doc_slice(&mut entry.1, &manifest.raw_text, &updated_doc);
            }
        }
    }

    let mut combined_patch = String::new();
    let mut patched_files = Vec::new();

    for (file_path, (before, after)) in per_file_updated {
        if before == after {
            continue;
        }
        let rel = file_path
            .strip_prefix(base_dir)
            .unwrap_or(&file_path)
            .to_string_lossy()
            .replace('\\', "/");

        let diff = TextDiff::from_lines(&before, &after);
        let unified = diff
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{rel}"), &format!("b/{rel}"))
            .to_string();

        if !unified.is_empty() {
            combined_patch.push_str(&unified);
            patched_files.push(file_path);
        }
    }

    Ok(PatchOutput {
        patch_text: combined_patch,
        patched_files,
        unremediable,
    })
}

pub fn write_patch_file(output_file: &Path, patch_text: &str) -> Result<(), DriftError> {
    if let Some(parent) = output_file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| DriftError::PatchError {
            path: output_file.to_path_buf(),
            message: format!("failed to create patch output directory: {err}"),
        })?;
    }

    fs::write(output_file, patch_text).map_err(|err| DriftError::PatchError {
        path: output_file.to_path_buf(),
        message: format!("failed to write patch file: {err}"),
    })
}

fn is_structural_list_change(pointer: &str, drift_type: DriftKind) -> bool {
    if !matches!(drift_type, DriftKind::AddedField | DriftKind::RemovedField) {
        return false;
    }
    let last = pointer.rsplit('/').next().unwrap_or("");
    last.parse::<usize>().is_ok()
}

fn locate_key_line(raw_doc: &str, key_name: &str) -> Option<usize> {
    let docs = MarkedYaml::load_from_str(raw_doc).ok()?;
    for doc in &docs {
        if let Some(line) = find_scalar_line(doc, key_name) {
            return Some(line);
        }
    }
    None
}

fn find_scalar_line(node: &MarkedYaml<'_>, key_name: &str) -> Option<usize> {
    match &node.data {
        YamlData::Mapping(map) => {
            for (k, v) in map {
                let is_match = matches!(
                    &k.data,
                    YamlData::Value(Scalar::String(s)) if s.as_ref() == key_name
                );
                if is_match && matches!(&v.data, YamlData::Value(_)) {
                    return Some(v.span.start.line());
                }
                if let Some(found) = find_scalar_line(v, key_name) {
                    return Some(found);
                }
            }
            None
        }
        YamlData::Sequence(seq) => {
            for item in seq {
                if let Some(found) = find_scalar_line(item, key_name) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn find_scalar_edit(raw_doc: &str, pointer: &str, new_value: &str) -> Option<ByteEdit> {
    let key = pointer.rsplit('/').next()?;
    let target_line = locate_key_line(raw_doc, key);
    let mut offset = 0usize;

    for (idx, line) in raw_doc.split_inclusive('\n').enumerate() {
        let line_num = idx + 1;
        let trimmed_end = line.trim_end_matches(['\r', '\n']);

        let line_matches = match target_line {
            Some(t_line) => line_num == t_line || trimmed_end.contains(key),
            None => true,
        };

        if line_matches && let Some((prefix, rest)) = trimmed_end.split_once(':') {
            let clean_key = prefix.trim().trim_matches('"').trim_matches('\'');
            if clean_key == key {
                let after_colon = rest.trim_start();
                let leading_ws = rest.len() - after_colon.len();
                let val_part = after_colon.split('#').next().unwrap_or("").trim();
                if !val_part.is_empty()
                    && let Some(rel_pos) = after_colon.find(val_part)
                {
                    let colon_byte = offset + prefix.len() + 1;
                    let start = colon_byte + leading_ws + rel_pos;
                    let end = start + val_part.len();
                    let formatted = format_yaml_scalar(val_part, new_value);
                    return Some(ByteEdit {
                        start,
                        end,
                        replacement: formatted,
                    });
                }
            }
        }

        offset += line.len();
    }

    None
}

fn find_map_key_edit(
    raw_doc: &str,
    pointer: &str,
    drift_type: DriftKind,
    actual_val: Option<&str>,
) -> Option<ByteEdit> {
    let key = pointer.rsplit('/').next()?;
    let mut offset = 0usize;

    for line in raw_doc.split_inclusive('\n') {
        let trimmed_end = line.trim_end_matches(['\r', '\n']);
        if drift_type == DriftKind::RemovedField {
            let clean_key = trimmed_end
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if clean_key == key {
                return Some(ByteEdit {
                    start: offset,
                    end: offset + line.len(),
                    replacement: String::new(),
                });
            }
        }
        offset += line.len();
    }

    if drift_type == DriftKind::AddedField
        && let Some(val) = actual_val
    {
        let insert_at = raw_doc.len();
        let sep = if raw_doc.ends_with('\n') { "" } else { "\n" };
        return Some(ByteEdit {
            start: insert_at,
            end: insert_at,
            replacement: format!("{sep}{key}: {val}\n"),
        });
    }

    None
}

fn format_yaml_scalar(existing_token: &str, new_val: &str) -> String {
    if existing_token.starts_with('"') && existing_token.ends_with('"') && existing_token.len() >= 2
    {
        let escaped = new_val.replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else if existing_token.starts_with('\'')
        && existing_token.ends_with('\'')
        && existing_token.len() >= 2
    {
        let escaped = new_val.replace('\'', "''");
        format!("'{escaped}'")
    } else {
        new_val.to_string()
    }
}

fn replace_doc_slice(file_buf: &mut String, old_doc: &str, new_doc: &str) {
    if !old_doc.is_empty()
        && let Some(pos) = file_buf.find(old_doc)
    {
        file_buf.replace_range(pos..pos + old_doc.len(), new_doc);
    }
}

fn apply_json_pointer_override(
    root: &mut Value,
    drifts: &[DriftItem],
    kind: &str,
    namespace: &Option<String>,
    name: &str,
) {
    for item in drifts {
        if item.kind != kind || item.name != name || &item.namespace != namespace {
            continue;
        }
        if item.drift_type == DriftKind::ModifiedField
            && let Some(act) = item.actual.as_deref()
            && let Some(target) = root.pointer_mut(&item.path)
        {
            *target = Value::String(act.to_string());
        }
    }
}
