//! Local import: copy a PDF into the data directory, run `bankstmt extract`,
//! then import the canonical JSON. Already-extracted JSON is imported directly.
//!
//! The extractor command is `BANKSTMT_CMD`, then `bankstmt_cmd` in the config,
//! then `bankstmt` on `PATH`, then `uv run --frozen --quiet --project
//! <checkout>/tools/bankstmt bankstmt` when `uv` is on `PATH` and the vendored
//! extractor is present. A configured command is split on whitespace (no shell
//! quoting). The argument shape is fixed:
//! `bankstmt extract <pdf> -o <data>/extracted/<name>.json`, with absolute
//! paths, run from the data directory so the extractor's own map is
//! `<data>/local/accounts.toml`.
//! Exit 2 and exit 3 are distinct per-file errors. Other files still run.
//! A missing executable stops PDF extraction and explains how to install it.
//! Extractor stderr is not printed.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use accounting_kernel::v2::Kernel;

use crate::error::ImportError;
use crate::{import_statement_json, AccountBinding, ImportRequest};

const SETUP_HINT: &str = "\
bankstmt is not on PATH and uv was not found. Install uv, then from the checkout run: \
uv tool install --python 3.12 ./tools/bankstmt (see docs/LOCAL_SETUP.md).";

/// The vendored extractor in this checkout, located at build time.
fn vendored_extractor() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tools/bankstmt")
}

#[derive(Debug, Clone)]
pub struct ImportConfig {
    pub feed_id: String,
    pub feed_name: String,
    pub bankstmt_cmd: Option<String>,
    pub bankstmt_debug: bool,
    pub account: Vec<ConfigAccount>,
}

#[derive(Debug, Clone)]
pub struct ConfigAccount {
    pub bank: String,
    pub kind: String,
    pub key: String,
    pub financial_account_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalOutcome {
    pub imported: u32,
    pub errors: Vec<String>,
}

pub fn load_config(path: &Path) -> Result<ImportConfig, ImportError> {
    let text = fs::read_to_string(path).map_err(|_| ImportError::file("config"))?;
    parse_config(&text).map_err(|_| ImportError::file("config"))
}

/// The subset of TOML the example config uses: comments, `key = "value"`,
/// `key = true`, and `[[account]]` tables.
fn parse_config(text: &str) -> Result<ImportConfig, ()> {
    let mut config = ImportConfig {
        feed_id: String::new(),
        feed_name: String::new(),
        bankstmt_cmd: None,
        bankstmt_debug: false,
        account: Vec::new(),
    };
    let mut current: Option<ConfigAccount> = None;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line == "[[account]]" {
            if let Some(account) = current.take() {
                config.account.push(account);
            }
            current = Some(empty_account());
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(())?;
        let key = key.trim();
        let value = value.trim();
        if let Some(account) = current.as_mut() {
            let text = quoted(value)?;
            match key {
                "bank" => account.bank = text,
                "kind" => account.kind = text,
                "key" => account.key = text,
                "financial_account_id" => account.financial_account_id = text,
                _ => return Err(()),
            }
        } else {
            match key {
                "feed_id" => config.feed_id = quoted(value)?,
                "feed_name" => config.feed_name = quoted(value)?,
                "bankstmt_cmd" => config.bankstmt_cmd = Some(quoted(value)?),
                "bankstmt_debug" => config.bankstmt_debug = bool_value(value)?,
                _ => return Err(()),
            }
        }
    }
    if let Some(account) = current {
        config.account.push(account);
    }
    if config.feed_id.is_empty() || config.feed_name.is_empty() {
        return Err(());
    }
    for account in &config.account {
        if account.bank.is_empty()
            || account.kind.is_empty()
            || account.key.is_empty()
            || account.financial_account_id.is_empty()
        {
            return Err(());
        }
    }
    Ok(config)
}

fn empty_account() -> ConfigAccount {
    ConfigAccount {
        bank: String::new(),
        kind: String::new(),
        key: String::new(),
        financial_account_id: String::new(),
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    for (index, byte) in line.bytes().enumerate() {
        if byte == b'"' {
            in_string = !in_string;
        } else if byte == b'#' && !in_string {
            return &line[..index];
        }
    }
    line
}

fn quoted(value: &str) -> Result<String, ()> {
    let body = value
        .strip_prefix('"')
        .ok_or(())?
        .strip_suffix('"')
        .ok_or(())?;
    if body.contains(['\\', '"']) {
        return Err(());
    }
    Ok(body.to_string())
}

fn bool_value(value: &str) -> Result<bool, ()> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(()),
    }
}

pub fn import_statement_paths(
    kernel: &mut Kernel,
    config: &ImportConfig,
    data_dir: &Path,
    paths: &[PathBuf],
    command: Option<&str>,
) -> Result<LocalOutcome, ImportError> {
    fs::create_dir_all(data_dir.join("inbox")).map_err(|_| ImportError::file("inbox"))?;
    fs::create_dir_all(data_dir.join("extracted")).map_err(|_| ImportError::file("extracted"))?;
    let files = expand(paths).map_err(|_| ImportError::file("path"))?;
    let executable = resolve_command(config, command);
    let bindings = bindings(config);
    let mut imported = 0;
    let mut errors = Vec::new();
    let mut tool_missing = false;
    for (index, path) in files.iter().enumerate() {
        let file_no = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if !path.exists() {
            errors.push(format!("file={file_no} column=missing"));
            continue;
        }
        let json_path = if is_json(path) {
            path.clone()
        } else if tool_missing {
            errors.push(format!("file={file_no} column=extractor"));
            continue;
        } else {
            match extract_pdf(&executable, config.bankstmt_debug, data_dir, path) {
                Ok(extracted) => extracted,
                Err(ExtractError::MissingTool) => {
                    tool_missing = true;
                    errors.push(format!("file={file_no} {SETUP_HINT}"));
                    continue;
                }
                Err(ExtractError::Column(column)) => {
                    errors.push(format!("file={file_no} column={column}"));
                    continue;
                }
            }
        };
        match import_one(kernel, config, &bindings, &json_path) {
            Ok(_) => imported += 1,
            Err(err) => errors.push(format!("file={file_no} {err}")),
        }
    }
    Ok(LocalOutcome { imported, errors })
}

fn import_one(
    kernel: &mut Kernel,
    config: &ImportConfig,
    bindings: &[AccountBinding<'_>],
    json_path: &Path,
) -> Result<(), ImportError> {
    let json = fs::read_to_string(json_path).map_err(|_| ImportError::file("json"))?;
    let revision = kernel.revision().map_err(ImportError::kernel)?;
    import_statement_json(
        kernel,
        &ImportRequest {
            json: &json,
            feed_id: &config.feed_id,
            feed_name: &config.feed_name,
            expected_revision: revision,
            accounts: bindings,
        },
    )?;
    Ok(())
}

fn bindings(config: &ImportConfig) -> Vec<AccountBinding<'_>> {
    config
        .account
        .iter()
        .map(|row| AccountBinding {
            bank: &row.bank,
            kind: &row.kind,
            key: &row.key,
            financial_account_id: &row.financial_account_id,
        })
        .collect()
}

fn resolve_command(config: &ImportConfig, command: Option<&str>) -> Vec<String> {
    let usable = |value: &String| !value.trim().is_empty();
    let explicit = command
        .map(str::to_string)
        .filter(usable)
        .or_else(|| std::env::var("BANKSTMT_CMD").ok().filter(usable))
        .or_else(|| config.bankstmt_cmd.clone().filter(usable));
    if let Some(value) = explicit {
        return split_command(&value);
    }
    default_command(on_path("bankstmt"), on_path("uv"), &vendored_extractor())
}

fn default_command(has_bankstmt: bool, has_uv: bool, vendored: &Path) -> Vec<String> {
    if !has_bankstmt && has_uv && vendored.join("pyproject.toml").is_file() {
        let project = vendored
            .canonicalize()
            .unwrap_or_else(|_| vendored.to_path_buf());
        return vec![
            "uv".to_string(),
            "run".to_string(),
            "--frozen".to_string(),
            "--quiet".to_string(),
            "--project".to_string(),
            project.to_string_lossy().into_owned(),
            "bankstmt".to_string(),
        ];
    }
    vec!["bankstmt".to_string()]
}

/// Whitespace split. A relative program path with a separator is made
/// absolute because the extractor runs from the data directory.
fn split_command(value: &str) -> Vec<String> {
    let mut parts: Vec<String> = value.split_whitespace().map(str::to_string).collect();
    if let Some(program) = parts.first_mut() {
        let path = Path::new(program.as_str());
        if path.is_relative() && path.components().count() > 1 {
            if let Ok(cwd) = std::env::current_dir() {
                *program = cwd.join(path).to_string_lossy().into_owned();
            }
        }
    }
    parts
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

enum ExtractError {
    MissingTool,
    Column(&'static str),
}

fn extract_pdf(
    executable: &[String],
    debug: bool,
    data_dir: &Path,
    pdf: &Path,
) -> Result<PathBuf, ExtractError> {
    let (program, prefix) = executable.split_first().ok_or(ExtractError::MissingTool)?;
    let data_dir = data_dir
        .canonicalize()
        .map_err(|_| ExtractError::Column("inbox"))?;
    let data_dir = data_dir.as_path();
    let stored = copy_inbox(data_dir, pdf).map_err(|_| ExtractError::Column("inbox"))?;
    let name = stored
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("statement");
    let output = data_dir.join("extracted").join(format!("{name}.json"));
    let mut command = Command::new(program);
    command.args(prefix).current_dir(data_dir);
    if debug {
        command.arg("--debug");
    }
    command.arg("extract").arg(&stored).arg("-o").arg(&output);
    let output_status = match command.output() {
        Ok(output) => output,
        Err(err) if err.kind() == ErrorKind::NotFound => return Err(ExtractError::MissingTool),
        Err(_) => return Err(ExtractError::Column("extractor")),
    };
    match output_status.status.code() {
        Some(0) if output.is_file() => Ok(output),
        Some(0) => Err(ExtractError::Column("extractor")),
        Some(1) => Err(ExtractError::Column("usage")),
        Some(2) => Err(ExtractError::Column("reconciliation")),
        Some(3) => Err(ExtractError::Column("unsupported")),
        _ => Err(ExtractError::Column("extractor")),
    }
}

fn copy_inbox(data_dir: &Path, src: &Path) -> std::io::Result<PathBuf> {
    let name = src
        .file_name()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "file name"))?;
    let dest = data_dir.join("inbox").join(name);
    if dest.exists() && same_file(src, &dest) {
        return Ok(dest);
    }
    fs::copy(src, &dest)?;
    Ok(dest)
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn expand(paths: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut nested = Vec::new();
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let child = entry.path();
                if child.is_file() && (is_json(&child) || is_pdf(&child)) {
                    nested.push(child);
                }
            }
            nested.sort();
            files.extend(nested);
        } else {
            files.push(path.clone());
        }
    }
    Ok(files)
}

fn is_json(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("json")
}

fn is_pdf(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("pdf")
}

#[cfg(test)]
mod command_tests {
    use super::*;

    #[test]
    fn default_prefers_bankstmt_on_path() {
        let vendored = vendored_extractor();
        assert_eq!(default_command(true, true, &vendored), vec!["bankstmt"]);
    }

    #[test]
    fn default_falls_back_to_uv_run_on_vendored_copy() {
        let vendored = vendored_extractor();
        let command = default_command(false, true, &vendored);
        assert_eq!(
            command[..5],
            ["uv", "run", "--frozen", "--quiet", "--project"]
        );
        assert!(command[5].ends_with("bankstmt"));
        assert_eq!(command[6], "bankstmt");
    }

    #[test]
    fn default_without_uv_is_plain_bankstmt() {
        let vendored = vendored_extractor();
        assert_eq!(default_command(false, false, &vendored), vec!["bankstmt"]);
        let missing = Path::new("/nonexistent/tools/bankstmt");
        assert_eq!(default_command(false, true, missing), vec!["bankstmt"]);
    }

    #[test]
    fn configured_command_splits_on_whitespace() {
        assert_eq!(
            split_command("uv run --project /x bankstmt"),
            vec!["uv", "run", "--project", "/x", "bankstmt"]
        );
        assert_eq!(split_command("/abs/bankstmt"), vec!["/abs/bankstmt"]);
    }
}
