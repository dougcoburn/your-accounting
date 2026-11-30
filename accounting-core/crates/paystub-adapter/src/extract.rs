//! The PDF text layer, through `pdftotext -layout` (poppler-utils).
//! Its output stays in memory; its stderr is discarded.

use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::PaystubError;

/// `override_cmd`, else `YA_PDFTOTEXT`, else `pdftotext`; split on spaces
/// so a wrapper with arguments works.
pub fn pdftotext_command(override_cmd: Option<&str>) -> Vec<String> {
    let chosen = override_cmd
        .map(str::to_string)
        .or_else(|| std::env::var("YA_PDFTOTEXT").ok())
        .filter(|cmd| !cmd.trim().is_empty())
        .unwrap_or_else(|| "pdftotext".to_string());
    chosen.split_whitespace().map(str::to_string).collect()
}

/// The text of every page of `pdf`, laid out.
pub fn extract_text(command: &[String], pdf: &Path) -> Result<String, PaystubError> {
    let (program, prefix) = command.split_first().ok_or(PaystubError::MissingTool)?;
    let output = Command::new(program)
        .args(prefix)
        .arg("-layout")
        .arg("-enc")
        .arg("UTF-8")
        .arg(pdf)
        .arg("-")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            if text.trim().is_empty() {
                Err(PaystubError::NoText)
            } else {
                Ok(text)
            }
        }
        Ok(_) => Err(PaystubError::NoText),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(PaystubError::MissingTool),
        Err(_) => Err(PaystubError::NoText),
    }
}
