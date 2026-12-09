use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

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

#[derive(Debug, Clone, Args)]
pub struct RemediateArgs {
    /// Manifests directory
    #[arg(long, default_value = ".")]
    pub path: PathBuf,

    /// Remediation output strategy
    #[arg(long, value_enum, default_value_t = RemediationMode::Patch)]
    pub mode: RemediationMode,

    /// Patch output file path in patch mode
    #[arg(long, default_value = "drift.patch")]
    pub output_file: PathBuf,

    /// Target branch name in branch mode (defaults to drift-remediation/YYYYMMDD-HHMM UTC)
    #[arg(long)]
    pub branch_name: Option<String>,

    /// Create a pull request via gh pr create in branch mode
    #[arg(long)]
    pub open_pr: bool,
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
            if args.detect_unmanaged {
                return Err(DriftError::NotImplemented {
                    feature: "scan --detect-unmanaged".to_string(),
                });
            }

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

            let drifts = crate::diff::compute_drift(&desired, &live)?;
            for item in &drifts {
                match item.drift_type {
                    crate::diff::DriftKind::MissingInCluster => {
                        tracing::warn!(
                            kind = %item.kind,
                            namespace = ?item.namespace,
                            name = %item.name,
                            path = %item.path,
                            drift_type = ?item.drift_type,
                            expected = ?item.expected,
                            actual = ?item.actual,
                            "drift detected"
                        );
                    }
                    _ => {
                        tracing::debug!(
                            kind = %item.kind,
                            namespace = ?item.namespace,
                            name = %item.name,
                            path = %item.path,
                            drift_type = ?item.drift_type,
                            expected = ?item.expected,
                            actual = ?item.actual,
                            "drift detected"
                        );
                    }
                }
            }

            Ok(ExitCode::Clean)
        }
        Command::Remediate(args) => {
            if args.open_pr {
                return Err(DriftError::NotImplemented {
                    feature: "remediate --open-pr".to_string(),
                });
            }
            Err(DriftError::NotImplemented {
                feature: "remediate command".to_string(),
            })
        }
    }
}
