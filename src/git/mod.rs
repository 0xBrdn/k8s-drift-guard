pub mod parser;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::DriftError;
use crate::git::parser::{ParsedManifest, parse_yaml_stream};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredManifest {
    pub source_path: PathBuf,
    pub doc_index: usize,
    pub raw_text: String,
    pub span: TextSpan,
    pub api_version: String,
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFile {
    pub relative_path: PathBuf,
    pub content: String,
}

pub fn load_manifests(path_arg: &str) -> Result<Vec<DesiredManifest>, DriftError> {
    if path_arg == "-" {
        let mut content = String::new();
        io::stdin()
            .read_to_string(&mut content)
            .map_err(|err| DriftError::InvalidManifest {
                path: PathBuf::from("<stdin>"),
                message: format!("failed to read stdin: {err}"),
            })?;
        let files = vec![DiscoveredFile {
            relative_path: PathBuf::from("<stdin>"),
            content,
        }];
        return parse_discovered_files(&files);
    }

    let root = Path::new(path_arg);
    let files = discover_yaml_files(root)?;
    parse_discovered_files(&files)
}

pub fn discover_yaml_files(root: &Path) -> Result<Vec<DiscoveredFile>, DriftError> {
    if !root.exists() {
        return Err(DriftError::InvalidManifest {
            path: root.to_path_buf(),
            message: "manifest path does not exist".to_string(),
        });
    }

    let mut files = Vec::new();
    if root.is_file() {
        if is_ignored_file_name(root) {
            return Ok(files);
        }
        let content = fs::read_to_string(root).map_err(|err| DriftError::InvalidManifest {
            path: root.to_path_buf(),
            message: format!("failed to read file: {err}"),
        })?;
        let relative_path = root
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| root.to_path_buf());
        files.push(DiscoveredFile {
            relative_path,
            content,
        });
        return Ok(files);
    }

    walk_dir(root, root, &mut files)?;
    files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(files)
}

fn walk_dir(root: &Path, current: &Path, out: &mut Vec<DiscoveredFile>) -> Result<(), DriftError> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(current)
        .map_err(|err| DriftError::InvalidManifest {
            path: current.to_path_buf(),
            message: format!("failed to read directory: {err}"),
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| DriftError::InvalidManifest {
            path: current.to_path_buf(),
            message: format!("failed to iterate directory entry: {err}"),
        })?;

    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let entry_path = entry.path();
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();

        // Skip .git, .github, and any hidden directories or files.
        if name_str.starts_with('.') {
            continue;
        }

        let file_type = entry
            .file_type()
            .map_err(|err| DriftError::InvalidManifest {
                path: entry_path.clone(),
                message: format!("failed to inspect file type: {err}"),
            })?;

        if file_type.is_dir() {
            walk_dir(root, &entry_path, out)?;
            continue;
        }

        if !file_type.is_file()
            || !has_yaml_extension(&entry_path)
            || is_ignored_file_name(&entry_path)
        {
            continue;
        }

        let relative_path = entry_path
            .strip_prefix(root)
            .unwrap_or(&entry_path)
            .to_path_buf();
        let content =
            fs::read_to_string(&entry_path).map_err(|err| DriftError::InvalidManifest {
                path: relative_path.clone(),
                message: format!("failed to read manifest file: {err}"),
            })?;

        out.push(DiscoveredFile {
            relative_path,
            content,
        });
    }

    Ok(())
}

fn has_yaml_extension(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("yaml" | "yml" | "YAML" | "YML")
    )
}

fn is_ignored_file_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.starts_with('.')
        || name.eq_ignore_ascii_case("kustomization.yaml")
        || name.eq_ignore_ascii_case("kustomization.yml")
}

fn parse_discovered_files(files: &[DiscoveredFile]) -> Result<Vec<DesiredManifest>, DriftError> {
    let mut manifests = Vec::new();
    for file in files {
        let parsed: Vec<ParsedManifest> = parse_yaml_stream(&file.relative_path, &file.content)?;
        manifests.extend(parsed);
    }

    parser::check_duplicates(&manifests)?;
    manifests.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.namespace.cmp(&b.namespace))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(manifests)
}
