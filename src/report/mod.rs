pub mod exit_code;

use std::collections::BTreeMap;
use std::env;

use serde::Serialize;

use crate::DriftError;
use crate::cli::OutputFormat;
use crate::k8s::UnmanagedResource;
use crate::policy::{EvaluatedDrift, Severity};

const MAX_MARKDOWN_BYTES: usize = 64_500;

#[derive(Debug, Clone, Default)]
pub struct ScanReportInput<'a> {
    pub scanned_resources: usize,
    pub compliant_resources: usize,
    pub drifts: &'a [EvaluatedDrift],
    pub unmanaged: &'a [UnmanagedResource],
    pub is_tty: bool,
}

#[derive(Debug, Serialize)]
struct JsonReport<'a> {
    schema_version: u32,
    summary: JsonSummary,
    drifts: &'a [EvaluatedDrift],
    unmanaged: &'a [UnmanagedResource],
}

#[derive(Debug, Serialize)]
struct JsonSummary {
    scanned_resources: usize,
    compliant_resources: usize,
    total_drifts: usize,
    by_severity: BTreeMap<&'static str, usize>,
}

pub fn render_report(
    format: OutputFormat,
    input: &ScanReportInput<'_>,
) -> Result<String, DriftError> {
    match format {
        OutputFormat::Text => Ok(render_text(input)),
        OutputFormat::Json => render_json(input),
        OutputFormat::Markdown => Ok(render_markdown(input)),
    }
}

fn use_color(is_tty: bool) -> bool {
    is_tty && env::var_os("NO_COLOR").is_none()
}

fn colorize(text: &str, severity: Severity, enabled: bool) -> String {
    if !enabled {
        return text.to_string();
    }
    let code = match severity {
        Severity::Critical => "1;31",
        Severity::High => "31",
        Severity::Medium => "33",
        Severity::Low => "36",
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}

fn render_text(input: &ScanReportInput<'_>) -> String {
    let colored = use_color(input.is_tty);
    let counts = severity_counts(input.drifts);

    let mut out = String::new();
    out.push_str(&format!(
        "Scanned: {} | Compliant: {} | Drifts: {}\n",
        input.scanned_resources,
        input.compliant_resources,
        input.drifts.len()
    ));
    out.push_str(&format!(
        "Severities: critical={}, high={}, medium={}, low={}\n",
        counts[&Severity::Critical],
        counts[&Severity::High],
        counts[&Severity::Medium],
        counts[&Severity::Low]
    ));

    if !input.drifts.is_empty() {
        out.push_str("\nDrifts:\n");
        for entry in input.drifts {
            let sev_label = colorize(entry.severity.as_str(), entry.severity, colored);
            let ns = entry.item.namespace.as_deref().unwrap_or("<cluster>");
            let path = if entry.item.path.is_empty() {
                "<resource>"
            } else {
                &entry.item.path
            };
            let exp = entry.item.expected.as_deref().unwrap_or("<none>");
            let act = entry.item.actual.as_deref().unwrap_or("<none>");
            out.push_str(&format!(
                "  [{sev_label}] {}/{} ({}) path={path} type={:?} expected={exp} actual={act}\n",
                entry.item.kind, entry.item.name, ns, entry.item.drift_type
            ));
        }
    }

    if !input.unmanaged.is_empty() {
        out.push_str("\nUnmanaged resources:\n");
        for u in input.unmanaged {
            out.push_str(&format!(
                "  {}/{}/{} ({})\n",
                u.kind, u.namespace, u.name, u.api_version
            ));
        }
    }

    out
}

fn render_json(input: &ScanReportInput<'_>) -> Result<String, DriftError> {
    let counts = severity_counts(input.drifts);
    let mut by_severity = BTreeMap::new();
    by_severity.insert("critical", counts[&Severity::Critical]);
    by_severity.insert("high", counts[&Severity::High]);
    by_severity.insert("medium", counts[&Severity::Medium]);
    by_severity.insert("low", counts[&Severity::Low]);

    let payload = JsonReport {
        schema_version: 1,
        summary: JsonSummary {
            scanned_resources: input.scanned_resources,
            compliant_resources: input.compliant_resources,
            total_drifts: input.drifts.len(),
            by_severity,
        },
        drifts: input.drifts,
        unmanaged: input.unmanaged,
    };

    serde_json::to_string_pretty(&payload).map_err(|err| DriftError::InvalidManifest {
        path: std::path::PathBuf::from("<report>"),
        message: format!("failed to serialize json report: {err}"),
    })
}

fn render_markdown(input: &ScanReportInput<'_>) -> String {
    let counts = severity_counts(input.drifts);
    let mut header = String::new();
    header.push_str("## Kubernetes Drift Report\n\n");
    header.push_str(&format!(
        "- Scanned resources: **{}**\n- Compliant resources: **{}**\n- Total drifts: **{}**\n\n",
        input.scanned_resources,
        input.compliant_resources,
        input.drifts.len()
    ));
    header.push_str("| Severity | Count |\n|---|---|\n");
    for sev in [
        Severity::Critical,
        Severity::High,
        Severity::Medium,
        Severity::Low,
    ] {
        header.push_str(&format!("| {} | {} |\n", sev.as_str(), counts[&sev]));
    }
    header.push_str("\n### Drift Details\n\n");

    let mut body_blocks: Vec<String> = Vec::new();
    for entry in input.drifts {
        let ns = entry.item.namespace.as_deref().unwrap_or("<cluster>");
        let path = if entry.item.path.is_empty() {
            "<resource>"
        } else {
            &entry.item.path
        };
        let exp = entry.item.expected.as_deref().unwrap_or("<none>");
        let act = entry.item.actual.as_deref().unwrap_or("<none>");
        body_blocks.push(format!(
            "```diff\n# [{}] {}/{} ({}) path={} ({:?})\n- expected: {}\n+ actual:   {}\n```\n\n",
            entry.severity.as_str(),
            entry.item.kind,
            entry.item.name,
            ns,
            path,
            entry.item.drift_type,
            exp,
            act
        ));
    }

    let mut out = header;
    let total_blocks = body_blocks.len();
    let mut included = 0usize;

    for block in &body_blocks {
        let notice_reserve = 128usize;
        if out.len() + block.len() + notice_reserve > MAX_MARKDOWN_BYTES {
            break;
        }
        out.push_str(block);
        included += 1;
    }

    if included < total_blocks {
        let omitted = total_blocks - included;
        out.push_str(&format!(
            "\n> Truncated output to stay below GitHub comment size limits: {omitted} drift item(s) omitted.\n"
        ));
    }

    if !input.unmanaged.is_empty() {
        out.push_str("\n### Unmanaged Resources\n\n");
        for u in input.unmanaged {
            let line = format!(
                "- `{}/{}/{}` (`{}`)\n",
                u.kind, u.namespace, u.name, u.api_version
            );
            if out.len() + line.len() > MAX_MARKDOWN_BYTES {
                break;
            }
            out.push_str(&line);
        }
    }

    out
}

fn severity_counts(drifts: &[EvaluatedDrift]) -> BTreeMap<Severity, usize> {
    let mut map = BTreeMap::new();
    map.insert(Severity::Critical, 0);
    map.insert(Severity::High, 0);
    map.insert(Severity::Medium, 0);
    map.insert(Severity::Low, 0);
    for d in drifts {
        if let Some(c) = map.get_mut(&d.severity) {
            *c += 1;
        }
    }
    map
}
