use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::DriftError;
use crate::report::exit_code::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "k8s-drift-guard",
    version,
    about = "CLI and Kubernetes drift checker comparing live cluster state against Git manifests"
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Args)]
pub struct GlobalArgs {
    /// Increase log verbosity on stderr (-v, -vv)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Kubeconfig context name
    #[arg(long, global = true)]
    pub context: Option<String>,

    /// Fallback namespace when metadata.namespace is omitted
    #[arg(short, long, global = true)]
    pub namespace: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Compare live cluster state against desired Git manifests
    Scan(ScanArgs),
    /// Generate a Git patch or branch remediation from live drift
    Remediate(RemediateArgs),
}

#[derive(Debug, Clone, Args)]
pub struct ScanArgs {
    /// Manifests directory, or '-' to read rendered manifests from stdin
    #[arg(long, default_value = ".")]
    pub path: String,

    /// Output report format
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub output: OutputFormat,

    /// Policy config file path (defaults to <path>/.driftguard.yaml if present)
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Minimum severity threshold for filtering and --fail-on-drift
    #[arg(long, value_enum, default_value_t = SeverityLevel::Low)]
    pub min_severity: SeverityLevel,

    /// Exit with code 2 when drift at or above --min-severity is detected
    #[arg(long)]
    pub fail_on_drift: bool,

    /// Report live resources in --namespace that have no matching Git manifest
    #[arg(long)]
    pub detect_unmanaged: bool,

    /// Maximum concurrent Kubernetes API requests
    #[arg(long, default_value_t = 16)]
    pub concurrency: usize,
}

#[derive(Debug, Args)]
pub struct RemediateArgs {
    #[arg(long, default_value = ".")]
    pub path: PathBuf,
    #[arg(long, value_enum, default_value_t = RemediationMode::Patch)]
    pub mode: RemediationMode,
    #[arg(long, default_value = "drift.patch")]
    pub output_file: PathBuf,
    #[arg(long)]
    pub branch_name: Option<String>,
    #[arg(long)]
    pub open_pr: bool,
    #[arg(long)]
    pub checkout: bool,
    #[arg(long)]
    pub allow_reformat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
    Markdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum SeverityLevel {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum RemediationMode {
    Patch,
    Branch,
}

pub async fn execute(cli: Cli) -> Result<ExitCode, DriftError> {
    match cli.command {
        Command::Scan(args) => {
            if args.detect_unmanaged && cli.global.namespace.is_none() {
                return Err(DriftError::InvalidManifest {
                    path: std::path::PathBuf::from(&args.path),
                    message: "--detect-unmanaged requires --namespace".to_string(),
                });
            }

            let policy = crate::policy::load_policy(&args.path, args.config.as_deref())?;
            let desired = crate::git::load_manifests(&args.path)?;
            let client = crate::k8s::build_client(cli.global.context.as_deref()).await?;
            let discovery = crate::k8s::discovery::ClusterDiscovery::discover(&client).await?;
            let live = crate::k8s::fetch_live_resources(
                &client,
                &discovery,
                &desired,
                cli.global.namespace.as_deref(),
                args.concurrency,
            )
            .await?;

            let raw_drifts = crate::diff::compute_drift(&desired, &live)?;
            let evaluated =
                crate::policy::evaluate_policy(&raw_drifts, &policy, args.min_severity)?;

            let unmanaged = if args.detect_unmanaged {
                let ns = cli.global.namespace.as_deref().unwrap_or("");
                crate::k8s::detect_unmanaged_resources(&client, &discovery, &desired, ns).await?
            } else {
                Vec::new()
            };

            let drifted_keys: std::collections::HashSet<(String, Option<String>, String)> =
                evaluated
                    .iter()
                    .map(|e| {
                        (
                            e.item.kind.clone(),
                            e.item.namespace.clone(),
                            e.item.name.clone(),
                        )
                    })
                    .collect();

            let scanned_resources = desired.len();
            let compliant_resources = desired
                .iter()
                .filter(|d| {
                    !drifted_keys.contains(&(d.kind.clone(), d.namespace.clone(), d.name.clone()))
                })
                .count();

            let is_tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
            let report = crate::report::render_report(
                args.output,
                &crate::report::ScanReportInput {
                    scanned_resources,
                    compliant_resources,
                    drifts: &evaluated,
                    unmanaged: &unmanaged,
                    is_tty,
                },
            )?;

            println!("{report}");

            if args.fail_on_drift && !evaluated.is_empty() {
                return Ok(ExitCode::DriftDetected);
            }

            Ok(ExitCode::Clean)
        }
        Command::Remediate(args) => match args.mode {
            RemediationMode::Patch => {
                let desired = crate::git::load_manifests(&args.path.to_string_lossy())?;
                let client = crate::k8s::build_client(cli.global.context.as_deref()).await?;
                let discovery = crate::k8s::discovery::ClusterDiscovery::discover(&client).await?;
                let live = crate::k8s::fetch_live_resources(
                    &client,
                    &discovery,
                    &desired,
                    cli.global.namespace.as_deref(),
                    16,
                )
                .await?;

                let drifts = crate::diff::compute_drift(&desired, &live)?;
                let patch_out = crate::git::patcher::generate_unified_patch(
                    &args.path,
                    &desired,
                    &drifts,
                    &[],
                    args.allow_reformat,
                )?;

                for item in &patch_out.unremediable {
                    tracing::warn!(
                        kind = %item.kind,
                        namespace = ?item.namespace,
                        name = %item.name,
                        path = %item.path,
                        reason = %item.reason,
                        "unremediable item"
                    );
                }

                crate::git::patcher::write_patch_file(&args.output_file, &patch_out.patch_text)?;

                if !patch_out.patch_text.is_empty() {
                    return Ok(ExitCode::DriftDetected);
                }
                Ok(ExitCode::Clean)
            }
            RemediationMode::Branch => {
                crate::git::patcher::ensure_clean_worktree(&args.path)?;

                let desired = crate::git::load_manifests(&args.path.to_string_lossy())?;
                let client = crate::k8s::build_client(cli.global.context.as_deref()).await?;
                let discovery = crate::k8s::discovery::ClusterDiscovery::discover(&client).await?;
                let live = crate::k8s::fetch_live_resources(
                    &client,
                    &discovery,
                    &desired,
                    cli.global.namespace.as_deref(),
                    16,
                )
                .await?;

                let drifts = crate::diff::compute_drift(&desired, &live)?;
                let patch_out = crate::git::patcher::generate_unified_patch(
                    &args.path,
                    &desired,
                    &drifts,
                    &[],
                    args.allow_reformat,
                )?;

                for item in &patch_out.unremediable {
                    tracing::warn!(
                        kind = %item.kind,
                        namespace = ?item.namespace,
                        name = %item.name,
                        path = %item.path,
                        reason = %item.reason,
                        "unremediable item"
                    );
                }

                let branch_res = crate::git::patcher::remediate_on_branch(
                    &args.path,
                    &desired,
                    &drifts,
                    args.allow_reformat,
                    args.branch_name.as_deref(),
                    args.checkout,
                    args.open_pr,
                )?;

                if !branch_res.committed_resources.is_empty() {
                    return Ok(ExitCode::DriftDetected);
                }
                Ok(ExitCode::Clean)
            }
        },
    }
}
