pub mod exit_code;

use crate::DriftError;
use crate::cli::OutputFormat;
use crate::policy::EvaluatedDrift;

pub fn render_report(
    _format: OutputFormat,
    _drifts: &[EvaluatedDrift],
) -> Result<String, DriftError> {
    Err(DriftError::NotImplemented {
        feature: "drift report renderer".to_string(),
    })
}
