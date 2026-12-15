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
//! A PDF keeps its file name in the inbox; a different PDF with the same name
//! is stored as <stem>-<sha256 prefix>.pdf, never over the earlier one.
//! Exit 2 and exit 3 are distinct per-file errors. Other files still run.
//! A missing executable stops PDF extraction and explains how to install it.
//! Extractor stderr is not printed.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use accounting_kernel::v2::{is_ulid, Kernel};

use crate::error::ImportError;
use crate::{AccountBinding, ImportRequest};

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
    /// Set together with `hint_feed_name`. Observations of this feed are hints:
    /// the application excludes them from worklist counts, and a posting that
    /// links one is an import finding. The kernel has no column for the role.
    pub hint_feed_id: Option<String>,
    pub hint_feed_name: Option<String>,
    pub hint_account: Vec<HintAccount>,
}

/// A Monarch account bound to one entity. A last-4 row names a financial
/// account. A payroll row names the Monarch account and is the payroll
/// cross-check (not posted).
///
/// An explicit row also carries monarch_account, the full Monarch account
/// name (the Account column, e.g. "Cinder Visa (...5582)"), and optionally the
/// institution and kind of the ya account it maps to. Explicit rows may share
/// a last 4; each serves only its own Monarch account name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HintAccount {
    pub last4: Option<String>,
    pub name: Option<String>,
    pub financial_account_id: Option<String>,
    pub entity: Option<String>,
    pub payroll: bool,
    pub monarch_account: Option<String>,
    pub institution: Option<String>,
    pub kind: Option<String>,
}

/// A Monarch account name compared for an explicit mapping: trimmed, single
/// spaces, lowercase.
pub fn monarch_account_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Debug, Clone)]
pub struct ConfigAccount {
    pub bank: String,
    pub kind: String,
    pub key: String,
    pub financial_account_id: String,
    /// Registry slug of the entity database this row routes to. A row without
    /// one (configs written before `ya serve`) binds in any single-kernel
    /// import here; `ya` routes it to the default or only entity.
    pub entity: Option<String>,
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
/// `key = true`, `[[account]]` tables, and the hint-feed keys.
fn parse_config(text: &str) -> Result<ImportConfig, ()> {
    let mut config = ImportConfig {
        feed_id: String::new(),
        feed_name: String::new(),
        bankstmt_cmd: None,
        bankstmt_debug: false,
        account: Vec::new(),
        hint_feed_id: None,
        hint_feed_name: None,
        hint_account: Vec::new(),
    };
    let mut current: Option<OpenTable> = None;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line == "[[account]]" || line == "[[hint_account]]" {
            flush_table(&mut config, current.take());
            current = Some(if line == "[[account]]" {
                OpenTable::Account(empty_account())
            } else {
                OpenTable::Hint(empty_hint())
            });
            continue;
        }
        let (key, value) = line.split_once('=').ok_or(())?;
        let key = key.trim();
        let value = value.trim();
        match current.as_mut() {
            Some(OpenTable::Account(account)) => {
                let text = quoted(value)?;
                match key {
                    "bank" => account.bank = text,
                    "kind" => account.kind = text,
                    "key" => account.key = text,
                    "financial_account_id" => account.financial_account_id = text,
                    "entity" => account.entity = Some(text),
                    _ => return Err(()),
                }
            }
            Some(OpenTable::Hint(account)) => match key {
                "last4" => account.last4 = Some(quoted(value)?),
                "name" => account.name = Some(quoted(value)?),
                "financial_account_id" => account.financial_account_id = Some(quoted(value)?),
                "entity" => account.entity = Some(quoted(value)?),
                "payroll" => account.payroll = bool_value(value)?,
                "monarch_account" => account.monarch_account = Some(quoted(value)?),
                "institution" => account.institution = Some(quoted(value)?),
                "kind" => account.kind = Some(quoted(value)?),
                _ => return Err(()),
            },
            None => match key {
                "feed_id" => config.feed_id = quoted(value)?,
                "feed_name" => config.feed_name = quoted(value)?,
                "bankstmt_cmd" => config.bankstmt_cmd = Some(quoted(value)?),
                "bankstmt_debug" => config.bankstmt_debug = bool_value(value)?,
                "hint_feed_id" => config.hint_feed_id = Some(quoted(value)?),
                "hint_feed_name" => config.hint_feed_name = Some(quoted(value)?),
                _ => return Err(()),
            },
        }
    }
    flush_table(&mut config, current);
    if config.feed_id.is_empty() || config.feed_name.is_empty() {
        return Err(());
    }
    for account in &config.account {
        if account.bank.is_empty()
            || account.kind.is_empty()
            || account.key.is_empty()
            || account.financial_account_id.is_empty()
            || account.entity.as_deref() == Some("")
        {
            return Err(());
        }
    }
    validate_hints(&config)?;
    Ok(config)
}

enum OpenTable {
    Account(ConfigAccount),
    Hint(HintAccount),
}

fn flush_table(config: &mut ImportConfig, table: Option<OpenTable>) {
    match table {
        Some(OpenTable::Account(account)) => config.account.push(account),
        Some(OpenTable::Hint(account)) => config.hint_account.push(account),
        None => {}
    }
}

fn empty_hint() -> HintAccount {
    HintAccount::default()
}

/// Both hint-feed keys, or neither. A payroll row is a name only. Any other
/// row is a 4-digit last 4, a financial account, and an entity. The same
/// name cannot be mapped twice. A last 4 is mapped at most once by a row
/// without monarch_account; explicit rows (with monarch_account) may share a
/// last 4, and no two name the same Monarch account. institution and kind go
/// only with monarch_account and, when the file has an [[account]] row for the
/// same financial account, must equal its bank and kind.
fn validate_hints(config: &ImportConfig) -> Result<(), ()> {
    match (&config.hint_feed_id, &config.hint_feed_name) {
        (None, None) if config.hint_account.is_empty() => return Ok(()),
        (Some(id), Some(name)) if is_ulid(id) && plain_value(name) => {}
        _ => return Err(()),
    }
    let mut last4s = std::collections::BTreeSet::new();
    let mut names = std::collections::BTreeSet::new();
    let mut monarch_names = std::collections::BTreeSet::new();
    for account in &config.hint_account {
        let explicit = match account.monarch_account.as_deref() {
            None => {
                if account.institution.is_some() || account.kind.is_some() {
                    return Err(());
                }
                false
            }
            Some(name) => {
                let key = monarch_account_key(name);
                if account.payroll
                    || !plain_value(name)
                    || key.is_empty()
                    || !monarch_names.insert(key)
                {
                    return Err(());
                }
                if [&account.institution, &account.kind].iter().any(|value| {
                    value
                        .as_deref()
                        .is_some_and(|v| !plain_value(v) || v.trim().is_empty())
                }) {
                    return Err(());
                }
                let statement_row = config.account.iter().find(|row| {
                    Some(row.financial_account_id.as_str())
                        == account.financial_account_id.as_deref()
                });
                if let Some(row) = statement_row {
                    if account
                        .institution
                        .as_deref()
                        .is_some_and(|v| v != row.bank)
                        || account.kind.as_deref().is_some_and(|v| v != row.kind)
                    {
                        return Err(());
                    }
                }
                true
            }
        };
        let entity = account.entity.as_deref().unwrap_or("");
        if !plain_value(entity) {
            return Err(());
        }
        if account.payroll {
            let name = account.name.as_deref().unwrap_or("");
            if !plain_value(name)
                || account.last4.is_some()
                || account.financial_account_id.is_some()
                || !names.insert(name.to_string())
            {
                return Err(());
            }
        } else {
            let last4 = account.last4.as_deref().unwrap_or("");
            let id = account.financial_account_id.as_deref().unwrap_or("");
            if last4.len() != 4
                || !last4.bytes().all(|byte| byte.is_ascii_digit())
                || !plain_value(id)
                || account.name.is_some()
                || (!explicit && !last4s.insert(last4.to_string()))
            {
                return Err(());
            }
        }
    }
    Ok(())
}

fn empty_account() -> ConfigAccount {
    ConfigAccount {
        bank: String::new(),
        kind: String::new(),
        key: String::new(),
        financial_account_id: String::new(),
        entity: None,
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

/// A value that `parse_config` reads back unchanged inside double quotes.
fn plain_value(value: &str) -> bool {
    !value.is_empty() && !value.contains(['\\', '"', '\n', '\r', '#'])
}

/// Text of one `[[account]]` table in the format `parse_config` reads.
fn account_block(row: &ConfigAccount) -> String {
    let mut out = format!(
        "\n[[account]]\nbank = \"{}\"\nkind = \"{}\"\nkey = \"{}\"\nfinancial_account_id = \"{}\"\n",
        row.bank, row.kind, row.key, row.financial_account_id
    );
    if let Some(entity) = &row.entity {
        out.push_str(&format!("entity = \"{entity}\"\n"));
    }
    out
}

/// Append one `(bank, kind, key) -> financial account` row to the config,
/// creating the file (fresh feed id) when it is missing. Existing text and
/// comments are kept. A row whose `(bank, kind, key)` is already mapped for
/// the same entity (or by a row without an entity) is refused with
/// `column=duplicate`; nothing is written.
pub fn append_config_account(
    path: &Path,
    row: &ConfigAccount,
    new_feed_id: &str,
) -> Result<(), ImportError> {
    let values = [
        row.bank.as_str(),
        row.kind.as_str(),
        row.key.as_str(),
        row.financial_account_id.as_str(),
    ];
    if values.iter().any(|value| !plain_value(value))
        || row
            .entity
            .as_deref()
            .is_some_and(|entity| !plain_value(entity))
    {
        return Err(ImportError::file("config_value"));
    }
    let mut text = if path.is_file() {
        let text = fs::read_to_string(path).map_err(|_| ImportError::file("config"))?;
        let config = parse_config(&text).map_err(|_| ImportError::file("config"))?;
        // A row without an entity binds in every entity, so it collides too.
        if config.account.iter().any(|existing| {
            existing.bank == row.bank
                && existing.kind == row.kind
                && existing.key == row.key
                && (existing.entity == row.entity
                    || existing.entity.is_none()
                    || row.entity.is_none())
        }) {
            return Err(ImportError::file("duplicate"));
        }
        text
    } else {
        if !plain_value(new_feed_id) {
            return Err(ImportError::file("config_value"));
        }
        format!(
            "# Written by ya serve. Rows map (bank, kind, key) to a financial account\n\
             # in the entity database named by entity.\n\
             feed_id = \"{new_feed_id}\"\nfeed_name = \"Bank statements\"\n"
        )
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&account_block(row));
    parse_config(&text).map_err(|_| ImportError::file("config"))?;
    write_replacing(path, text.as_bytes()).map_err(|_| ImportError::file("config"))
}

/// Set `hint_feed_id` and `hint_feed_name` when they are absent. An existing
/// hint feed id is returned unchanged and nothing is written. `new_id` is
/// used only when the file has no hint feed yet.
pub fn ensure_hint_feed(path: &Path, new_id: &str) -> Result<String, ImportError> {
    let text = fs::read_to_string(path).map_err(|_| ImportError::file("config"))?;
    let config = parse_config(&text).map_err(|_| ImportError::file("config"))?;
    if let Some(id) = config.hint_feed_id {
        return Ok(id);
    }
    if !is_ulid(new_id) || !plain_value(new_id) {
        return Err(ImportError::file("config_value"));
    }
    let updated = insert_hint_header(&text, new_id);
    parse_config(&updated).map_err(|_| ImportError::file("config"))?;
    write_replacing(path, updated.as_bytes()).map_err(|_| ImportError::file("config"))?;
    Ok(new_id.to_string())
}

fn insert_hint_header(text: &str, id: &str) -> String {
    let insert = format!("hint_feed_id = \"{id}\"\nhint_feed_name = \"Monarch hints\"\n");
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let at = lines.iter().position(|raw| {
        let line = strip_comment(raw).trim();
        line == "[[account]]" || line == "[[hint_account]]"
    });
    let mut out = String::new();
    match at {
        Some(index) => {
            for line in lines.iter().take(index) {
                out.push_str(line);
            }
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&insert);
            for line in lines.iter().skip(index) {
                out.push_str(line);
            }
        }
        None => {
            out.push_str(text);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&insert);
        }
    }
    out
}

/// Append one hint-account row. The file must already name a hint feed.
/// A repeated last 4 or payroll name is `column=duplicate` and is not written.
pub fn append_hint_account(path: &Path, row: &HintAccount) -> Result<(), ImportError> {
    if !hint_values_plain(row) {
        return Err(ImportError::file("config_value"));
    }
    let mut text = fs::read_to_string(path).map_err(|_| ImportError::file("config"))?;
    let config = parse_config(&text).map_err(|_| ImportError::file("config"))?;
    if config.hint_feed_id.is_none() {
        return Err(ImportError::file("config"));
    }
    if config
        .hint_account
        .iter()
        .any(|existing| hint_conflicts(existing, row))
    {
        return Err(ImportError::file("duplicate"));
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&hint_block(row));
    parse_config(&text).map_err(|_| ImportError::file("config"))?;
    write_replacing(path, text.as_bytes()).map_err(|_| ImportError::file("config"))
}

fn hint_values_plain(row: &HintAccount) -> bool {
    row.monarch_account.as_deref().is_none_or(plain_value)
        && row.institution.as_deref().is_none_or(plain_value)
        && row.kind.as_deref().is_none_or(plain_value)
        && row.last4.as_deref().is_none_or(plain_value)
        && row.name.as_deref().is_none_or(plain_value)
        && row.financial_account_id.as_deref().is_none_or(plain_value)
        && row.entity.as_deref().is_none_or(plain_value)
}

fn hint_conflicts(existing: &HintAccount, row: &HintAccount) -> bool {
    match (&existing.monarch_account, &row.monarch_account) {
        (Some(left), Some(right)) => {
            return monarch_account_key(left) == monarch_account_key(right)
        }
        (None, None) => {}
        // An explicit row and a last-4 row may share a last 4.
        _ => return false,
    }
    match (&existing.last4, &row.last4) {
        (Some(left), Some(right)) if left == right => return true,
        _ => {}
    }
    match (&existing.name, &row.name) {
        (Some(left), Some(right)) if left == right => return true,
        _ => {}
    }
    false
}

fn hint_block(row: &HintAccount) -> String {
    let mut out = String::from("\n[[hint_account]]\n");
    if let Some(last4) = &row.last4 {
        out.push_str(&format!("last4 = \"{last4}\"\n"));
    }
    if let Some(name) = &row.name {
        out.push_str(&format!("name = \"{name}\"\n"));
    }
    if let Some(name) = &row.monarch_account {
        out.push_str(&format!("monarch_account = \"{name}\"\n"));
    }
    if let Some(institution) = &row.institution {
        out.push_str(&format!("institution = \"{institution}\"\n"));
    }
    if let Some(kind) = &row.kind {
        out.push_str(&format!("kind = \"{kind}\"\n"));
    }
    if let Some(id) = &row.financial_account_id {
        out.push_str(&format!("financial_account_id = \"{id}\"\n"));
    }
    if row.payroll {
        out.push_str("payroll = true\n");
    }
    if let Some(entity) = &row.entity {
        out.push_str(&format!("entity = \"{entity}\"\n"));
    }
    out
}

/// `text` with every `[[account]]` and `[[hint_account]]` row for
/// `financial_account_id` set to `entity = "<entity>"` (an existing `entity` line is replaced, otherwise
/// one is added after the `financial_account_id` line). Every other line,
/// comments included, is kept byte for byte. Returns the new text and how
/// many rows changed (hint rows included; a payroll hint row has no financial
/// account id and is never changed). `column=config` when the text does not parse before
/// or after; `column=config_value` for an unsafe entity value.
pub fn repoint_config_text(
    text: &str,
    financial_account_id: &str,
    entity: &str,
) -> Result<(String, usize), ImportError> {
    if !plain_value(entity) {
        return Err(ImportError::file("config_value"));
    }
    parse_config(text).map_err(|_| ImportError::file("config"))?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // (start, end) line ranges of each [[account]] and [[hint_account]] table.
    // A hint row names a financial account too, so it moves with the account.
    // A payroll hint row has no `financial_account_id` and never matches.
    let mut blocks = Vec::new();
    let mut table_start = None;
    for (index, raw) in lines.iter().enumerate() {
        let header = strip_comment(raw).trim();
        if header == "[[account]]" || header == "[[hint_account]]" {
            if let Some(begin) = table_start.take() {
                blocks.push((begin, index));
            }
            table_start = Some(index);
        } else if header.starts_with('[') && header.ends_with(']') {
            // Some other table ends the current one.
            if let Some(begin) = table_start.take() {
                blocks.push((begin, index));
            }
        }
    }
    if let Some(begin) = table_start {
        blocks.push((begin, lines.len()));
    }
    let field = |raw: &str| -> Option<(String, String)> {
        let line = strip_comment(raw).trim();
        let (key, value) = line.split_once('=')?;
        Some((key.trim().to_string(), quoted(value.trim()).ok()?))
    };
    let entity_line = format!("entity = \"{entity}\"\n");
    let mut replace = std::collections::BTreeMap::new();
    let mut insert_after = std::collections::BTreeMap::new();
    let mut changed = 0;
    for (begin, end) in blocks {
        let mut id_line = None;
        let mut existing = None;
        let mut matches = false;
        for (index, raw) in lines.iter().enumerate().take(end).skip(begin + 1) {
            match field(raw) {
                Some((key, value)) if key == "financial_account_id" => {
                    id_line = Some(index);
                    matches = value == financial_account_id;
                }
                Some((key, _)) if key == "entity" => existing = Some(index),
                _ => {}
            }
        }
        if !matches {
            continue;
        }
        changed += 1;
        match (existing, id_line) {
            (Some(index), _) => {
                replace.insert(index, entity_line.clone());
            }
            (None, Some(index)) => {
                insert_after.insert(index, entity_line.clone());
            }
            (None, None) => return Err(ImportError::file("config")),
        }
    }
    let mut out = String::with_capacity(text.len() + 32 * changed);
    for (index, raw) in lines.iter().enumerate() {
        match replace.get(&index) {
            Some(line) => out.push_str(line),
            None => out.push_str(raw),
        }
        if let Some(line) = insert_after.get(&index) {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    parse_config(&out).map_err(|_| ImportError::file("config"))?;
    Ok((out, changed))
}

/// Replace the config file with `text` after checking it parses. Keeps the
/// old file's permissions (temp file, then rename).
pub fn write_config_text(path: &Path, text: &str) -> Result<(), ImportError> {
    parse_config(text).map_err(|_| ImportError::file("config"))?;
    write_replacing(path, text.as_bytes()).map_err(|_| ImportError::file("config"))
}

/// Write to a sibling temp file, keep the old file's permissions, then rename.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config");
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    fs::write(&tmp, bytes)?;
    if let Ok(meta) = fs::metadata(path) {
        fs::set_permissions(&tmp, meta.permissions())?;
    }
    fs::rename(&tmp, path)
}

/// Outcome of one input file. Carries counts, columns, and account keys only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStatus {
    /// Committed. `inserted + revised` may be zero only when the file had no rows.
    Imported {
        inserted: u32,
        revised: u32,
        unchanged: u32,
    },
    /// Already imported and unchanged: the commit was a no-op.
    Skipped,
    /// Nothing was written for this file.
    Failed { column: String, message: String },
}

/// One statement account that no `[[account]]` row maps. `key` is the map key
/// (last 4 when printed, else `account_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedAccount {
    pub bank: String,
    pub kind: String,
    pub key: String,
    pub product: String,
    pub last4: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResult {
    /// 1-based position in the expanded input list.
    pub index: u32,
    pub path: PathBuf,
    pub status: FileStatus,
    /// Filled when `status` failed with `column=account` and the extracted
    /// JSON names accounts that no configured row maps.
    pub unmapped: Vec<UnmappedAccount>,
}

/// Import every file and keep going after a per-file error. Errors are
/// `file=<n> <reason>` lines that name columns and account keys only.
pub fn import_statement_paths(
    kernel: &mut Kernel,
    config: &ImportConfig,
    data_dir: &Path,
    paths: &[PathBuf],
    command: Option<&str>,
) -> Result<LocalOutcome, ImportError> {
    let results = import_statement_files(kernel, config, None, data_dir, paths, command)?;
    let mut imported = 0;
    let mut errors = Vec::new();
    for result in results {
        match result.status {
            FileStatus::Imported { .. } | FileStatus::Skipped => imported += 1,
            FileStatus::Failed { message, .. } => {
                errors.push(format!("file={} {message}", result.index))
            }
        }
    }
    Ok(LocalOutcome { imported, errors })
}

/// One input file after extraction: the canonical JSON, or the column (and
/// message) that stopped it. Nothing has been imported yet.
#[derive(Debug, Clone)]
pub struct ExtractedFile {
    /// Why the extractor refused it (exit 3), when that is the failure.
    pub unsupported: Option<crate::unsupported::UnsupportedDetail>,
    /// Sections whose heading the extractor's map lacks: present in `json`
    /// under a placeholder key, never imported (see `headings`).
    pub unmapped_headings: Vec<crate::headings::UnmappedHeading>,
    pub index: u32,
    pub path: PathBuf,
    pub json: Result<String, (String, String)>,
}

/// Expand directories, run the extractor on PDFs, and read every JSON. A
/// missing extractor stops extraction for the remaining PDFs.
pub fn extract_statement_files(
    config: &ImportConfig,
    data_dir: &Path,
    paths: &[PathBuf],
    command: Option<&str>,
) -> Result<Vec<ExtractedFile>, ImportError> {
    fs::create_dir_all(data_dir.join("inbox")).map_err(|_| ImportError::file("inbox"))?;
    fs::create_dir_all(data_dir.join("extracted")).map_err(|_| ImportError::file("extracted"))?;
    let files = expand(paths).map_err(|_| ImportError::file("path"))?;
    let executable = resolve_command(config, command);
    let mut out = Vec::with_capacity(files.len());
    let mut tool_missing = false;
    for (index, path) in files.iter().enumerate() {
        let file_no = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let mut unsupported = None;
        let mut headings = Vec::new();
        let fail = |column: &str, message: String| Err((column.to_string(), message));
        let json = if !path.exists() {
            fail("missing", "column=missing".to_string())
        } else if is_json(path) {
            fs::read_to_string(path).or_else(|_| fail("json", "column=json".to_string()))
        } else if tool_missing {
            fail("extractor", "column=extractor".to_string())
        } else {
            match extract_pdf(&executable, config.bankstmt_debug, data_dir, path) {
                Ok((extracted, refs)) => match fs::read_to_string(&extracted) {
                    Ok(json) if refs.is_empty() => Ok(json),
                    // Unmapped headings are warnings only: their sections are
                    // emptied before any strict read, in memory and in the
                    // cached extraction that `ya serve` re-reads.
                    Ok(json) => match crate::headings::quarantine(&json, &refs) {
                        Some((emptied, found)) => {
                            headings = found;
                            match fs::write(&extracted, &emptied) {
                                Ok(()) => Ok(emptied),
                                Err(_) => fail("json", "column=json".to_string()),
                            }
                        }
                        None => Ok(json),
                    },
                    Err(_) => fail("json", "column=json".to_string()),
                },
                Err(ExtractError::MissingTool) => {
                    tool_missing = true;
                    fail("extractor", SETUP_HINT.to_string())
                }
                Err(ExtractError::Column(column)) => fail(column, format!("column={column}")),
                Err(ExtractError::Unsupported(detail)) => {
                    let message = format!("column=unsupported reason={}", detail.reason);
                    unsupported = Some(detail);
                    fail("unsupported", message)
                }
            }
        };
        out.push(ExtractedFile {
            unsupported: unsupported.take(),
            unmapped_headings: headings,
            index: file_no,
            path: path.clone(),
            json,
        });
    }
    Ok(out)
}

/// `import_statement_paths` with one result per file, all into one kernel.
/// With `entity` set, only `[[account]]` rows for that entity (or with no
/// entity) are bindings.
pub fn import_statement_files(
    kernel: &mut Kernel,
    config: &ImportConfig,
    entity: Option<&str>,
    data_dir: &Path,
    paths: &[PathBuf],
    command: Option<&str>,
) -> Result<Vec<FileResult>, ImportError> {
    let extracted = extract_statement_files(config, data_dir, paths, command)?;
    let bindings = bindings(config, entity);
    let mut results = Vec::with_capacity(extracted.len());
    for file in extracted {
        let json = match file.json {
            Ok(json) => json,
            Err((column, message)) => {
                results.push(FileResult {
                    index: file.index,
                    path: file.path,
                    status: FileStatus::Failed { column, message },
                    unmapped: Vec::new(),
                });
                continue;
            }
        };
        let importable: Vec<usize> = statement_accounts(&json)
            .map(|accounts| {
                accounts
                    .iter()
                    .enumerate()
                    .filter(|(_, account)| !crate::headings::is_placeholder_key(&account.key))
                    .map(|(index, _)| index)
                    .collect()
            })
            .unwrap_or_default();
        if !file.unmapped_headings.is_empty() && importable.is_empty() {
            results.push(FileResult {
                index: file.index,
                path: file.path,
                status: FileStatus::Failed {
                    column: "unmapped_heading".to_string(),
                    message: format!(
                        "column=unmapped_heading headings={}",
                        file.unmapped_headings.len()
                    ),
                },
                unmapped: Vec::new(),
            });
            continue;
        }
        let only = (!file.unmapped_headings.is_empty()).then_some(importable.as_slice());
        match import_one(kernel, config, &bindings, &json, only) {
            Ok(report) => results.push(FileResult {
                index: file.index,
                path: file.path,
                status: if report.noop {
                    FileStatus::Skipped
                } else {
                    FileStatus::Imported {
                        inserted: report.inserted,
                        revised: report.revised,
                        unchanged: report.unchanged,
                    }
                },
                unmapped: Vec::new(),
            }),
            Err(err) => {
                let column = error_column(&err);
                let unmapped = if column == "account" {
                    unmapped_accounts(&json, &bindings)
                } else {
                    Vec::new()
                };
                results.push(FileResult {
                    index: file.index,
                    path: file.path,
                    status: FileStatus::Failed {
                        column: column.to_string(),
                        message: err.to_string(),
                    },
                    unmapped,
                });
            }
        }
    }
    Ok(results)
}

pub fn error_column(err: &ImportError) -> &'static str {
    match err {
        ImportError::File { column } => column,
        ImportError::Accounts(faults) => faults
            .first()
            .map(|fault| fault.column)
            .unwrap_or("account"),
        ImportError::Kernel(_) => "kernel",
    }
}

/// Accounts in a statement document that no binding maps by `(bank, kind, key)`.
fn unmapped_accounts(json: &str, bindings: &[AccountBinding<'_>]) -> Vec<UnmappedAccount> {
    statement_accounts(json)
        .map(|accounts| {
            accounts
                .into_iter()
                .filter(|account| {
                    !bindings.iter().any(|binding| {
                        binding.bank == account.bank
                            && binding.kind == account.kind
                            && binding.key == account.key
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The accounts a statement document names, keyed the way `[[account]]` rows
/// map them. No transactions, amounts, or descriptions.
pub fn statement_accounts(json: &str) -> Result<Vec<UnmappedAccount>, ImportError> {
    let doc = crate::parse::parse_document(json)?;
    Ok(doc
        .accounts
        .iter()
        .map(|account| UnmappedAccount {
            bank: doc.bank.clone(),
            kind: account.kind.clone(),
            key: account.map_key().to_string(),
            product: account.product.clone(),
            last4: account.number_last4.clone(),
        })
        .collect())
}

fn import_one(
    kernel: &mut Kernel,
    config: &ImportConfig,
    bindings: &[AccountBinding<'_>],
    json: &str,
    only: Option<&[usize]>,
) -> Result<crate::ImportReport, ImportError> {
    let revision = kernel.revision().map_err(ImportError::kernel)?;
    crate::import_statement_sections(
        kernel,
        &ImportRequest {
            json,
            feed_id: &config.feed_id,
            feed_name: &config.feed_name,
            expected_revision: revision,
            accounts: bindings,
        },
        only,
    )
}

fn bindings<'a>(config: &'a ImportConfig, entity: Option<&str>) -> Vec<AccountBinding<'a>> {
    config
        .account
        .iter()
        .filter(|row| match (entity, row.entity.as_deref()) {
            (Some(wanted), Some(routed)) => wanted == routed,
            _ => true,
        })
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
    Unsupported(crate::unsupported::UnsupportedDetail),
    MissingTool,
    Column(&'static str),
}

/// Run the extractor on one PDF. On an unmapped heading, re-run it from a
/// private working directory with placeholder map entries (`headings`), up
/// to `MAX_HEADINGS` times. Returns the output and the placeholder refs, in
/// placeholder-number order.
fn extract_pdf(
    executable: &[String],
    debug: bool,
    data_dir: &Path,
    pdf: &Path,
) -> Result<(PathBuf, Vec<String>), ExtractError> {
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
    let mut refs: Vec<String> = Vec::new();
    loop {
        let work = if refs.is_empty() {
            None
        } else {
            Some(
                crate::headings::WorkDir::create(data_dir, &refs)
                    .map_err(|_| ExtractError::Column("inbox"))?,
            )
        };
        let cwd = work.as_ref().map_or(data_dir, |work| work.path());
        let mut command = Command::new(program);
        command.args(prefix).current_dir(cwd);
        if debug {
            command.arg("--debug");
        }
        command.arg("extract").arg(&stored).arg("-o").arg(&output);
        let output_status = match command.output() {
            Ok(output) => output,
            Err(err) if err.kind() == ErrorKind::NotFound => return Err(ExtractError::MissingTool),
            Err(_) => return Err(ExtractError::Column("extractor")),
        };
        drop(work);
        return match output_status.status.code() {
            Some(0) if output.is_file() => Ok((output, refs)),
            Some(0) => Err(ExtractError::Column("extractor")),
            Some(1) => Err(ExtractError::Column("usage")),
            Some(2) => Err(ExtractError::Column("reconciliation")),
            Some(3) => {
                let detail =
                    crate::unsupported::classify(&String::from_utf8_lossy(&output_status.stderr));
                match detail.heading_ref.as_deref() {
                    Some(reference)
                        if detail.reason == "unmapped_heading"
                            && crate::headings::writable_ref(reference)
                            && !refs.iter().any(|known| known == reference)
                            && refs.len() < crate::headings::MAX_HEADINGS =>
                    {
                        refs.push(reference.to_string());
                        continue;
                    }
                    _ => Err(ExtractError::Unsupported(detail)),
                }
            }
            _ => Err(ExtractError::Column("extractor")),
        };
    }
}

/// Copy one PDF into the inbox and return the stored path. A file keeps its
/// own name when that name is free. When the name is taken by a file with
/// different bytes (two folders can each hold a "statement.pdf"), the copy
/// is stored as "<stem>-<sha256 prefix>.<ext>" instead, so no earlier
/// statement is overwritten. An existing copy is reused only after its
/// SHA-256 matches the source. The extracted JSON is named from the stored
/// path, so it is unique per distinct document too.
fn copy_inbox(data_dir: &Path, src: &Path) -> std::io::Result<PathBuf> {
    let name = src
        .file_name()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "file name"))?;
    let inbox = data_dir.join("inbox");
    let plain = inbox.join(name);
    if plain.exists() && same_file(src, &plain) {
        return Ok(plain);
    }
    let bytes = fs::read(src)?;
    let digest = hex_digest(&bytes);
    let stem = src
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = src
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    let mut candidates = vec![plain];
    candidates.push(inbox.join(format!("{stem}-{}{ext}", &digest[..16])));
    for counter in 2..=MAX_INBOX_VARIANTS {
        candidates.push(inbox.join(format!("{stem}-{}-{counter}{ext}", &digest[..16])));
    }
    for dest in candidates {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(&bytes) {
                    drop(file);
                    let _ = fs::remove_file(&dest);
                    return Err(err);
                }
                return Ok(dest);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => match fs::read(&dest) {
                Ok(existing) if hex_digest(&existing) == digest => return Ok(dest),
                _ => continue,
            },
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "inbox name taken",
    ))
}

/// Same-name copies with different bytes that one inbox will hold.
const MAX_INBOX_VARIANTS: u32 = 1000;

fn hex_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
