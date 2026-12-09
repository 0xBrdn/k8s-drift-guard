use clap::Parser;
use tracing_subscriber::EnvFilter;

use k8s_drift_guard::cli::{self, Cli};
use k8s_drift_guard::report::exit_code::ExitCode;

fn init_tracing(verbosity: u8) {
    let default_level = match verbosity {
        0 => "warn",
        1 => "info",
        _ => "debug",
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    // Keep stdout reserved for reports so machine and terminal output stay clean.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    init_tracing(cli.global.verbose);

    match cli::execute(cli).await {
        Ok(code) => code.into(),
        Err(err) => {
            tracing::error!("{err}");
            ExitCode::Error.into()
        }
    }
}
