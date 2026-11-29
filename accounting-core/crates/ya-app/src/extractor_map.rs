//! The extractor's own account map, `<data>/local/accounts.toml`
//! (tools/bankstmt `accounts.py`). AFCU statements print account headings
//! without numbers, so each heading needs `[accounts."afcu:<heading>"]` with
//! a `key` (and optionally `last4`). Other entries (for example a `bank_id`
//! used only by OFX export) are kept byte for byte and never shown.
//!
//! Only the subset `accounts.py` documents is edited: comments, blank lines,
//! `[accounts."<bank>:<rest>"]` headers, and `name = "value"` lines. Any
//! other line makes the file read-only here (`column=format`). The file is
//! written with mode 600 and its values are never logged.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::AppError;

pub const HEADING_BANKS: &[&str] = &["afcu"];

pub fn map_path(data_dir: &Path) -> PathBuf {
    data_dir.join("local").join("accounts.toml")
}

/// Case-folded, whitespace-collapsed heading (the extractor's lookup form).
pub fn normalize_heading(heading: &str) -> String {
    heading
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingEntry {
    pub bank: String,
    pub heading: String,
    pub key: String,
    pub last4: Option<String>,
    pub has_bank_id: bool,
}

#[derive(Debug, Clone)]
enum Line {
    Raw(String),
    Header {
        reference: String,
        raw: String,
    },
    Field {
        name: String,
        value: String,
        raw: String,
    },
}

#[derive(Debug, Clone)]
pub struct ExtractorMap {
    lines: Vec<Line>,
}

fn quoted(value: &str) -> Option<String> {
    let body = value.strip_prefix('"')?.strip_suffix('"')?;
    (!body.contains(['"', '\\'])).then(|| body.to_string())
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

impl ExtractorMap {
    pub fn parse(text: &str) -> Result<Self, AppError> {
        let unsupported = || {
            AppError::new(
                "format",
                "local/accounts.toml uses TOML this page does not edit; edit it by hand",
            )
        };
        let mut lines = Vec::new();
        let mut in_section = false;
        for raw in text.lines() {
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                lines.push(Line::Raw(raw.to_string()));
                continue;
            }
            if let Some(rest) = line.strip_prefix("[accounts.") {
                let reference = rest
                    .strip_suffix(']')
                    .and_then(quoted)
                    .ok_or_else(unsupported)?;
                if !reference.contains(':') {
                    return Err(unsupported());
                }
                in_section = true;
                lines.push(Line::Header {
                    reference,
                    raw: raw.to_string(),
                });
                continue;
            }
            let (name, value) = line.split_once('=').ok_or_else(unsupported)?;
            if !in_section {
                return Err(unsupported());
            }
            let value = quoted(value.trim()).ok_or_else(unsupported)?;
            lines.push(Line::Field {
                name: name.trim().to_string(),
                value,
                raw: raw.to_string(),
            });
        }
        Ok(Self { lines })
    }

    pub fn load(path: &Path) -> Result<Self, AppError> {
        if !path.exists() {
            return Ok(Self { lines: Vec::new() });
        }
        let text = fs::read_to_string(path)
            .map_err(|_| AppError::new("format", "cannot read local/accounts.toml"))?;
        Self::parse(&text)
    }

    /// Heading entries for banks in [`HEADING_BANKS`]. `bank_id` is reported
    /// only as present or absent.
    pub fn heading_entries(&self) -> Vec<HeadingEntry> {
        let mut out: Vec<HeadingEntry> = Vec::new();
        let mut current: Option<usize> = None;
        for line in &self.lines {
            match line {
                Line::Header { reference, .. } => {
                    let (bank, rest) = reference.split_once(':').unwrap_or(("", ""));
                    if HEADING_BANKS.contains(&bank) {
                        out.push(HeadingEntry {
                            bank: bank.to_string(),
                            heading: normalize_heading(rest),
                            key: String::new(),
                            last4: None,
                            has_bank_id: false,
                        });
                        current = Some(out.len() - 1);
                    } else {
                        current = None;
                    }
                }
                Line::Field { name, value, .. } => {
                    if let Some(entry) = current.and_then(|index| out.get_mut(index)) {
                        match name.as_str() {
                            "key" => entry.key = value.clone(),
                            "last4" => entry.last4 = Some(value.clone()),
                            "bank_id" => entry.has_bank_id = true,
                            _ => {}
                        }
                    }
                }
                Line::Raw(_) => {}
            }
        }
        out
    }

    /// Add a heading entry, or update `key` and `last4` on the existing one.
    /// Other fields (such as `bank_id`) and comments are kept.
    pub fn upsert_heading(
        &mut self,
        bank: &str,
        heading: &str,
        key: &str,
        last4: Option<&str>,
    ) -> Result<(), AppError> {
        if !HEADING_BANKS.contains(&bank) {
            return Err(AppError::new(
                "bank",
                "only heading-mapped banks are edited here",
            ));
        }
        let heading = normalize_heading(heading);
        let plain = |value: &str| {
            !value.is_empty()
                && !value.contains(['"', '\\', '\n', '\r', '#', ']'])
                && value.len() <= 120
        };
        if !plain(&heading) {
            return Err(AppError::new(
                "heading",
                "enter the heading as printed (no quotes)",
            ));
        }
        let key = key.trim();
        if !plain(key) {
            return Err(AppError::new("key", "enter a key (no quotes)"));
        }
        if let Some(last4) = last4 {
            if last4.len() != 4 || !last4.bytes().all(|b| b.is_ascii_digit()) {
                return Err(AppError::new(
                    "last4",
                    "last 4 must be exactly four digits, or empty",
                ));
            }
        }
        let start = self.lines.iter().position(|line| match line {
            Line::Header { reference, .. } => reference
                .split_once(':')
                .is_some_and(|(b, rest)| b == bank && normalize_heading(rest) == heading),
            _ => false,
        });
        let Some(start) = start else {
            if self
                .lines
                .last()
                .is_some_and(|line| !matches!(line, Line::Raw(raw) if raw.trim().is_empty()))
            {
                self.lines.push(Line::Raw(String::new()));
            }
            self.lines.push(Line::Header {
                reference: format!("{bank}:{heading}"),
                raw: format!("[accounts.\"{bank}:{heading}\"]"),
            });
            self.lines.push(field("key", key));
            if let Some(last4) = last4 {
                self.lines.push(field("last4", last4));
            }
            return Ok(());
        };
        let end = self.lines[start + 1..]
            .iter()
            .position(|line| matches!(line, Line::Header { .. }))
            .map(|offset| start + 1 + offset)
            .unwrap_or(self.lines.len());
        let mut section: Vec<Line> = self.lines[start + 1..end]
            .iter()
            .filter(|line| !matches!(line, Line::Field { name, .. } if name == "key" || name == "last4"))
            .cloned()
            .collect();
        let mut insert = vec![field("key", key)];
        if let Some(last4) = last4 {
            insert.push(field("last4", last4));
        }
        let at = section
            .iter()
            .position(|line| matches!(line, Line::Field { .. }))
            .unwrap_or_else(|| {
                section
                    .iter()
                    .rposition(|line| !matches!(line, Line::Raw(raw) if raw.trim().is_empty()))
                    .map(|index| index + 1)
                    .unwrap_or(0)
            });
        for (offset, line) in insert.into_iter().enumerate() {
            section.insert(at + offset, line);
        }
        self.lines.splice(start + 1..end, section);
        Ok(())
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            match line {
                Line::Raw(raw) | Line::Header { raw, .. } | Line::Field { raw, .. } => {
                    out.push_str(raw)
                }
            }
            out.push('\n');
        }
        out
    }

    /// Write with mode 600 (directory 700), via a temp file and rename.
    pub fn save(&self, path: &Path) -> Result<(), AppError> {
        let fail = |_| AppError::new("write", "cannot write local/accounts.toml");
        let text = self.render();
        Self::parse(&text)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(fail)?;
            set_mode(parent, 0o700).map_err(fail)?;
        }
        let tmp = path.with_file_name(".accounts.toml.tmp");
        fs::write(&tmp, text.as_bytes()).map_err(fail)?;
        set_mode(&tmp, 0o600).map_err(fail)?;
        fs::rename(&tmp, path).map_err(fail)
    }
}

fn field(name: &str, value: &str) -> Line {
    Line::Field {
        name: name.to_string(),
        value: value.to_string(),
        raw: format!("{name} = \"{value}\""),
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}
