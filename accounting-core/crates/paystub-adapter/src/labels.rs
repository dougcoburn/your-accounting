//! The label map: printed line label -> `paycheck_gross_to_net` role.
//!
//! The file format is a small TOML subset (section headers and
//! `"label" = "role"` lines, `#` comments), parsed here so the crate needs
//! no TOML dependency. Errors name the line number only, never its text.

use std::fs;
use std::path::Path;

use crate::{PaystubError, Section};

/// The committed generic map, also the built-in default.
pub const DEFAULT_LABELS: &str = include_str!("../paystub-labels.example.toml");

/// Roles a label may take, per section.
pub fn roles_for(section: Section) -> &'static [&'static str] {
    match section {
        Section::Earnings => &[
            "earnings_regular",
            "earnings_bonus",
            "earnings_overtime",
            "earnings_other",
        ],
        Section::Taxes => &[
            "tax_federal",
            "tax_medicare",
            "tax_social_security",
            "tax_state",
            "tax_local",
            "tax_other",
        ],
        Section::Deductions => &[
            "pre_tax_401k",
            "roth_401k",
            "hsa_employee",
            "benefit_expense",
            "other_deduction",
        ],
        Section::EmployerPaid => &["hsa_employer", "employer_401k", "employer_paid"],
        _ => &[],
    }
}

/// Sections that carry mapped labels, with their names in the map file.
pub const MAPPED_SECTIONS: [(Section, &str); 4] = [
    (Section::Earnings, "earnings"),
    (Section::Taxes, "taxes"),
    (Section::Deductions, "deductions"),
    (Section::EmployerPaid, "employer_paid"),
];

pub fn section_named(name: &str) -> Option<Section> {
    MAPPED_SECTIONS
        .iter()
        .find(|(_, known)| *known == name)
        .map(|(section, _)| *section)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    section: Section,
    /// Normalized key (lowercase, single spaces).
    key: String,
    role: String,
}

/// Local entries first, then the defaults.
#[derive(Debug, Clone, Default)]
pub struct LabelMap {
    entries: Vec<Entry>,
}

/// Lowercase, collapse whitespace.
pub fn normalize(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut rest = text;
    for (index, part) in parts.iter().enumerate() {
        if index == 0 {
            match rest.strip_prefix(part) {
                Some(after) => rest = after,
                None => return false,
            }
        } else if index == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
    }
    true
}

fn quoted(value: &str) -> Option<&str> {
    let body = value.strip_prefix('"')?.strip_suffix('"')?;
    (!body.contains(['"', '\\'])).then_some(body)
}

/// Strip a `#` comment that is outside quotes.
fn without_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (at, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..at],
            _ => {}
        }
    }
    line
}

impl LabelMap {
    /// Parse one map file's text.
    pub fn parse(text: &str) -> Result<Self, PaystubError> {
        let mut entries = Vec::new();
        let mut section: Option<Section> = None;
        for (number, raw) in text.lines().enumerate() {
            let line = without_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            let bad = || PaystubError::LabelMap {
                line: number + 1,
                message: "expected [section] or \"label\" = \"role\"",
            };
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = Some(section_named(name.trim()).ok_or(PaystubError::LabelMap {
                    line: number + 1,
                    message: "unknown section (earnings, taxes, deductions, employer_paid)",
                })?);
                continue;
            }
            let (key, role) = line.split_once('=').ok_or_else(bad)?;
            let key = quoted(key.trim()).ok_or_else(bad)?;
            let role = quoted(role.trim()).ok_or_else(bad)?;
            let section = section.ok_or(PaystubError::LabelMap {
                line: number + 1,
                message: "a label line must follow a [section] header",
            })?;
            if !roles_for(section).contains(&role) {
                return Err(PaystubError::LabelMap {
                    line: number + 1,
                    message: "unknown role for this section",
                });
            }
            if normalize(key).is_empty() {
                return Err(bad());
            }
            entries.push(Entry {
                section,
                key: normalize(key),
                role: role.to_string(),
            });
        }
        Ok(Self { entries })
    }

    /// The built-in default map.
    pub fn defaults() -> Self {
        Self::parse(DEFAULT_LABELS).expect("the committed example map parses")
    }

    /// The owner's map at `path` (if it exists) in front of the defaults.
    pub fn load(path: &Path) -> Result<Self, PaystubError> {
        let mut map = if path.exists() {
            let text = fs::read_to_string(path).map_err(|_| PaystubError::LabelMap {
                line: 0,
                message: "cannot read the paystub label map",
            })?;
            Self::parse(&text)?
        } else {
            Self::default()
        };
        map.entries.extend(Self::defaults().entries);
        Ok(map)
    }

    /// The role for a normalized base label: exact keys first, then
    /// patterns, each in order.
    pub fn role(&self, section: Section, base_label: &str) -> Option<&str> {
        let label = normalize(base_label);
        let in_section = || self.entries.iter().filter(move |e| e.section == section);
        in_section()
            .find(|entry| !entry.key.contains('*') && entry.key == label)
            .or_else(|| {
                in_section().find(|entry| entry.key.contains('*') && glob(&entry.key, &label))
            })
            .map(|entry| entry.role.as_str())
    }
}

/// Add or replace one entry in the owner's map file text, keeping every
/// other line. Returns the new text.
pub fn upsert(
    text: &str,
    section: Section,
    label: &str,
    role: &str,
) -> Result<String, PaystubError> {
    if !roles_for(section).contains(&role) {
        return Err(PaystubError::LabelMap {
            line: 0,
            message: "unknown role for this section",
        });
    }
    let clean = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty()
        || clean.len() > 120
        || clean.contains(['"', '\\'])
        || clean.chars().any(char::is_control)
    {
        return Err(PaystubError::LabelMap {
            line: 0,
            message: "the label must be 1 to 120 characters without quotes or backslashes",
        });
    }
    LabelMap::parse(text)?;
    let name = MAPPED_SECTIONS
        .iter()
        .find(|(known, _)| *known == section)
        .map(|(_, name)| *name)
        .unwrap_or("earnings");
    let key = normalize(&clean);
    let entry = format!("\"{clean}\" = \"{role}\"");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut current: Option<Section> = None;
    let mut header_at: Option<usize> = None;
    let mut last_in_section: Option<usize> = None;
    for (at, raw) in lines.iter().enumerate() {
        let line = without_comment(raw).trim();
        if let Some(found) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = section_named(found.trim());
            if current == Some(section) {
                header_at = Some(at);
                last_in_section = Some(at);
            }
            continue;
        }
        if current != Some(section) || line.is_empty() {
            continue;
        }
        last_in_section = Some(at);
        if let Some((existing, _)) = line.split_once('=') {
            if quoted(existing.trim()).map(normalize).as_deref() == Some(key.as_str()) {
                lines[at] = entry;
                return Ok(finish(lines));
            }
        }
    }
    match (header_at, last_in_section) {
        (Some(_), Some(last)) => lines.insert(last + 1, entry),
        _ => {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{name}]"));
            lines.push(entry);
        }
    }
    Ok(finish(lines))
}

fn finish(lines: Vec<String>) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_map_the_observed_and_hypothesized_labels() {
        let map = LabelMap::defaults();
        assert_eq!(map.role(Section::Taxes, "Federal W/H"), Some("tax_federal"));
        assert_eq!(
            map.role(Section::Taxes, "Example State W/H"),
            Some("tax_state")
        );
        assert_eq!(
            map.role(Section::Deductions, "Roth 401k %"),
            Some("roth_401k")
        );
        assert_eq!(
            map.role(Section::Deductions, "hsa  family"),
            Some("hsa_employee")
        );
        assert_eq!(
            map.role(Section::EmployerPaid, "ER HSA Family"),
            Some("hsa_employer")
        );
        assert_eq!(
            map.role(Section::EmployerPaid, "ER Dental Memo"),
            Some("employer_paid")
        );
        assert_eq!(map.role(Section::Deductions, "Pet Insurance"), None);
        // Sections do not leak into each other.
        assert_eq!(map.role(Section::Earnings, "Vision"), None);
    }

    #[test]
    fn local_entries_win_and_exact_beats_pattern() {
        let local = LabelMap::parse(
            "[deductions]\n\"401k Roth\" = \"roth_401k\"\n[employer_paid]\n\"ER *\" = \"employer_401k\"\n",
        )
        .unwrap();
        let mut map = local;
        map.entries.extend(LabelMap::defaults().entries);
        assert_eq!(
            map.role(Section::Deductions, "401k Roth"),
            Some("roth_401k")
        );
        // A local pattern comes before the default patterns.
        assert_eq!(
            map.role(Section::EmployerPaid, "ER Medical Memo"),
            Some("employer_401k")
        );
    }

    #[test]
    fn bad_maps_are_refused_by_line() {
        assert!(matches!(
            LabelMap::parse("[deductions]\n\"Vision\" = \"tax_federal\"\n"),
            Err(PaystubError::LabelMap { line: 2, .. })
        ));
        assert!(LabelMap::parse("\"Vision\" = \"benefit_expense\"\n").is_err());
        assert!(LabelMap::parse("[bogus]\n").is_err());
    }

    #[test]
    fn upsert_replaces_or_appends() {
        let text = "# mine\n[deductions]\n\"HSA EE\" = \"benefit_expense\"\n";
        let text = upsert(text, Section::Deductions, "HSA  EE", "hsa_employee").unwrap();
        assert_eq!(
            text,
            "# mine\n[deductions]\n\"HSA EE\" = \"hsa_employee\"\n"
        );
        let text = upsert(&text, Section::Deductions, "Roth 401k", "roth_401k").unwrap();
        assert!(text.contains("\"HSA EE\" = \"hsa_employee\"\n\"Roth 401k\" = \"roth_401k\"\n"));
        let text = upsert(&text, Section::Taxes, "City Tax", "tax_local").unwrap();
        assert!(text.ends_with("\n[taxes]\n\"City Tax\" = \"tax_local\"\n"));
        assert!(upsert(&text, Section::Taxes, "City Tax", "roth_401k").is_err());
        assert!(upsert("", Section::Taxes, "a\"b", "tax_local").is_err());
        let fresh = upsert("", Section::Deductions, "Roth", "roth_401k").unwrap();
        assert_eq!(fresh, "[deductions]\n\"Roth\" = \"roth_401k\"\n");
    }
}
