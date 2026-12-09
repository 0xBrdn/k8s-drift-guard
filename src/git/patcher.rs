use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use saphyr::{LoadableYamlNode, MarkedYaml, Scalar, YamlData};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use similar::TextDiff;

use crate::DriftError;
use crate::cli::OutputFormat;
use crate::diff::{DriftItem, DriftKind};
use crate::git::DesiredManifest;
use crate::k8s::UnmanagedResource;
use crate::policy::EvaluatedDrift;
use crate::report::{ScanReportInput, render_report};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRemediationResult {
    pub original_branch: String,
    pub branch_name: String,
    pub committed_resources: Vec<String>,
    pub pr_url: Option<String>,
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

    let rendered_files =
        build_updated_files(base_dir, desired, drifts, &mut edits_by_doc, allow_reformat);

    let mut combined_patch = String::new();
    let mut patched_files = Vec::new();

    for (file_path, (before, after)) in rendered_files {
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

pub fn ensure_clean_worktree(repo_dir: &Path) -> Result<(), DriftError> {
    let output = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_dir)
        .output()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to run git status: {err}"),
        })?;

    if !output.status.success() {
        return Err(DriftError::GitError {
            message: format!(
                "git status failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }

    if !output.stdout.is_empty() {
        return Err(DriftError::DirtyWorkingTree {
            message: "working tree has uncommitted changes".to_string(),
        });
    }

    Ok(())
}

pub fn remediate_on_branch(
    repo_dir: &Path,
    desired: &[DesiredManifest],
    drifts: &[DriftItem],
    allow_reformat: bool,
    custom_branch: Option<&str>,
    keep_checkout: bool,
    open_pr: bool,
) -> Result<BranchRemediationResult, DriftError> {
    ensure_clean_worktree(repo_dir)?;

    let patch_out = generate_unified_patch(repo_dir, desired, drifts, &[], allow_reformat)?;
    let original_branch = current_branch_name(repo_dir)?;
    let branch_name = custom_branch
        .map(ToOwned::to_owned)
        .unwrap_or_else(default_branch_name);

    create_remediation_branch(repo_dir, &branch_name)?;

    let outcome = apply_and_commit_on_branch(
        repo_dir,
        desired,
        drifts,
        &patch_out.patched_files,
        allow_reformat,
        &original_branch,
        &branch_name,
        keep_checkout,
        open_pr,
    );

    match outcome {
        Ok(res) => Ok(res),
        Err(err) => {
            let active = current_branch_name(repo_dir).unwrap_or_else(|_| branch_name.clone());
            Err(DriftError::GitError {
                message: format!(
                    "{err}; remediation branch '{branch_name}' created from '{original_branch}', current branch is '{active}'"
                ),
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_and_commit_on_branch(
    repo_dir: &Path,
    desired: &[DesiredManifest],
    drifts: &[DriftItem],
    patched_files: &[PathBuf],
    allow_reformat: bool,
    original_branch: &str,
    branch_name: &str,
    keep_checkout: bool,
    open_pr: bool,
) -> Result<BranchRemediationResult, DriftError> {
    let mut edits_by_doc: HashMap<(PathBuf, usize), Vec<ByteEdit>> = HashMap::new();
    for item in drifts {
        if item.drift_type == DriftKind::MissingInCluster
            || is_structural_list_change(&item.path, item.drift_type)
        {
            continue;
        }
        let Some(manifest) = desired
            .iter()
            .find(|m| m.kind == item.kind && m.namespace == item.namespace && m.name == item.name)
        else {
            continue;
        };
        match item.drift_type {
            DriftKind::ModifiedField => {
                if let Some(actual_str) = item.actual.as_deref()
                    && let Some(edit) = find_scalar_edit(&manifest.raw_text, &item.path, actual_str)
                {
                    edits_by_doc
                        .entry((manifest.source_path.clone(), manifest.doc_index))
                        .or_default()
                        .push(edit);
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
                }
            }
            DriftKind::MissingInCluster => {}
        }
    }

    let rendered =
        build_updated_files(repo_dir, desired, drifts, &mut edits_by_doc, allow_reformat);
    let mut modified_paths = Vec::new();
    for (file_path, (before, after)) in rendered {
        if before != after {
            let full_path = if file_path.is_absolute() {
                file_path.clone()
            } else {
                repo_dir.join(&file_path)
            };
            fs::write(&full_path, after).map_err(|err| DriftError::PatchError {
                path: full_path.clone(),
                message: format!("failed to write updated manifest: {err}"),
            })?;
            modified_paths.push(file_path);
        }
    }

    let committed_resources: Vec<String> = drifts
        .iter()
        .filter(|d| {
            patched_files.iter().any(|p| {
                desired
                    .iter()
                    .any(|m| &m.source_path == p && m.kind == d.kind && m.name == d.name)
            })
        })
        .map(|d| {
            let ns = d.namespace.as_deref().unwrap_or("<cluster>");
            format!("{}/{}/{} ({})", d.kind, ns, d.name, d.path)
        })
        .collect();

    if !modified_paths.is_empty() {
        commit_remediation_changes(repo_dir, &modified_paths, &committed_resources)?;
    }

    if !keep_checkout && original_branch != branch_name && original_branch != "HEAD" {
        checkout_branch(repo_dir, original_branch)?;
    }

    let pr_url = if open_pr {
        let evaluated: Vec<EvaluatedDrift> = drifts
            .iter()
            .cloned()
            .map(|item| EvaluatedDrift {
                severity: crate::policy::Severity::Medium,
                item,
            })
            .collect();
        let md = render_report(
            OutputFormat::Markdown,
            &ScanReportInput {
                scanned_resources: desired.len(),
                compliant_resources: desired.len().saturating_sub(committed_resources.len()),
                drifts: &evaluated,
                unmanaged: &[],
                is_tty: false,
            },
        )?;
        open_pull_request(repo_dir, branch_name, &md)?
    } else {
        None
    };

    Ok(BranchRemediationResult {
        original_branch: original_branch.to_string(),
        branch_name: branch_name.to_string(),
        committed_resources,
        pr_url,
    })
}

fn default_branch_name() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Format YYYYMMDD-HHMM in UTC from unix timestamp without extra dependencies.
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hours = rem / 3_600;
    let minutes = (rem % 3_600) / 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("drift-remediation/{year:04}{month:02}{day:02}-{hours:02}{minutes:02}")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let shift = z + 719_468;
    let era = if shift >= 0 { shift } else { shift - 146_096 } / 146_097;
    let doe = shift - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn current_branch_name(repo_dir: &Path) -> Result<String, DriftError> {
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_dir)
        .output()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to resolve current git branch: {err}"),
        })?;

    if !output.status.success() {
        return Err(DriftError::GitError {
            message: format!(
                "git rev-parse failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn create_remediation_branch(repo_dir: &Path, branch_name: &str) -> Result<(), DriftError> {
    let status = Command::new("git")
        .args(["checkout", "-b", branch_name])
        .current_dir(repo_dir)
        .status()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to create branch {branch_name}: {err}"),
        })?;

    if !status.success() {
        return Err(DriftError::GitError {
            message: format!("failed to checkout new branch {branch_name}"),
        });
    }

    Ok(())
}

fn commit_remediation_changes(
    repo_dir: &Path,
    files: &[PathBuf],
    resources: &[String],
) -> Result<(), DriftError> {
    let mut add_args = vec!["add".to_string()];
    for file in files {
        add_args.push(file.to_string_lossy().into_owned());
    }

    let add_status = Command::new("git")
        .args(&add_args)
        .current_dir(repo_dir)
        .status()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to stage remediated files: {err}"),
        })?;

    if !add_status.success() {
        return Err(DriftError::GitError {
            message: "git add failed for remediated files".to_string(),
        });
    }

    let mut body = String::from("Synchronized live cluster drift into Git:\n");
    for res in resources {
        body.push_str(&format!("- {res}\n"));
    }

    let commit_status = Command::new("git")
        .args([
            "commit",
            "-m",
            "Reconcile live cluster drift into desired manifests",
            "-m",
            &body,
        ])
        .current_dir(repo_dir)
        .status()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to commit remediated changes: {err}"),
        })?;

    if !commit_status.success() {
        return Err(DriftError::GitError {
            message: "git commit failed for remediated changes".to_string(),
        });
    }

    Ok(())
}

fn checkout_branch(repo_dir: &Path, branch: &str) -> Result<(), DriftError> {
    let status = Command::new("git")
        .args(["checkout", branch])
        .current_dir(repo_dir)
        .status()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to switch to branch {branch}: {err}"),
        })?;

    if !status.success() {
        return Err(DriftError::GitError {
            message: format!("git checkout {branch} failed"),
        });
    }

    Ok(())
}

fn open_pull_request(
    repo_dir: &Path,
    branch_name: &str,
    markdown_body: &str,
) -> Result<Option<String>, DriftError> {
    let output = Command::new("gh")
        .args([
            "pr",
            "create",
            "--head",
            branch_name,
            "--title",
            "Reconcile live Kubernetes drift",
            "--body",
            markdown_body,
        ])
        .current_dir(repo_dir)
        .output()
        .map_err(|err| DriftError::GitError {
            message: format!("failed to invoke gh pr create: {err}"),
        })?;

    if !output.status.success() {
        return Err(DriftError::GitError {
            message: format!(
                "gh pr create failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }

    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if url.is_empty() {
        Ok(None)
    } else {
        Ok(Some(url))
    }
}

fn resolve_manifest_path(repo_dir: &Path, source_path: &Path) -> PathBuf {
    if source_path.is_absolute() {
        source_path.to_path_buf()
    } else {
        repo_dir.join(source_path)
    }
}

fn build_updated_files(
    repo_dir: &Path,
    desired: &[DesiredManifest],
    drifts: &[DriftItem],
    edits_by_doc: &mut HashMap<(PathBuf, usize), Vec<ByteEdit>>,
    allow_reformat: bool,
) -> BTreeMap<PathBuf, (String, String)> {
    let mut per_file_updated: BTreeMap<PathBuf, (String, String)> = BTreeMap::new();
    for manifest in desired {
        let full_path = resolve_manifest_path(repo_dir, &manifest.source_path);
        let entry = per_file_updated
            .entry(manifest.source_path.clone())
            .or_insert_with(|| {
                let original = fs::read_to_string(&full_path).unwrap_or_default();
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
    per_file_updated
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
