//! Paystub adapter: payroll earnings statements (PDF with a text layer)
//! into printed stubs, checks, and `paycheck_gross_to_net` input (U28).
//!
//! - [`parse`]: `pdftotext -layout` text of an ADP Workforce Now "Earnings
//!   Statement" into [`PrintedStub`]s, one per page, in file order.
//! - [`labels`]: the employer-configured label -> recipe role map
//!   ([`LabelMap`]); a committed generic example is the default and the
//!   owner's map is kept outside git.
//! - [`check`]: classify each line, flag unmapped labels, check
//!   gross - taxes - deductions = net and deposit legs = net (current and
//!   year to date), and build [`PaycheckGrossToNet`].
//! - [`extract`]: run the text extractor (`pdftotext`).
//!
//! Nothing here logs. Errors carry field names, line numbers and counts,
//! never amounts or printed text.

use std::fmt;

use serde::{Deserialize, Serialize};

pub mod check;
pub mod extract;
pub mod labels;
pub mod parse;

pub use check::{check_stub, CheckedLine, CheckedStub, Finding, PaycheckGrossToNet};
pub use extract::{extract_text, pdftotext_command};
pub use labels::{LabelMap, DEFAULT_LABELS};
pub use parse::{
    looks_like_paystub, parse_stubs, sha256_hex, PrintedLine, PrintedStub, Totals, TEMPLATE,
};

/// Where a printed line sits on the stub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Earnings,
    Taxes,
    Deductions,
    /// Net Pay Distribution: one deposit leg per row.
    Distribution,
    /// Employee Benefits rows marked `*Memo Only`: paid by the employer,
    /// not subtracted from net pay.
    EmployerPaid,
    /// Hours (Flex PTO and similar): not money.
    Accrual,
    /// A benefits-section money row that is not memo-only (an allowance or
    /// other item): reported, kept out of the net-pay check.
    Other,
}

impl Section {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Earnings => "earnings",
            Self::Taxes => "taxes",
            Self::Deductions => "deductions",
            Self::Distribution => "distribution",
            Self::EmployerPaid => "employer_paid",
            Self::Accrual => "accrual",
            Self::Other => "other",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        labels::section_named(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaystubError {
    /// The text has no "Earnings Statement" title.
    NotAPaystub,
    /// A required field is missing or unreadable.
    Header { field: &'static str },
    /// The same, on a given stub (1-based page).
    OnPage { page: usize, field: &'static str },
    /// The label map is invalid at this line (0: the file as a whole).
    LabelMap { line: usize, message: &'static str },
    /// The text extractor is not installed.
    MissingTool,
    /// The text extractor failed or found no text layer.
    NoText,
}

impl PaystubError {
    fn on_page(self, page: usize) -> Self {
        match self {
            Self::Header { field } => Self::OnPage { page, field },
            other => other,
        }
    }

    /// The `column` this error reports under.
    pub fn column(&self) -> &'static str {
        match self {
            Self::NotAPaystub => "paystub",
            Self::Header { .. } | Self::OnPage { .. } => "paystub_field",
            Self::LabelMap { .. } => "paystub_map",
            Self::MissingTool => "pdftotext",
            Self::NoText => "no_text_layer",
        }
    }
}

impl fmt::Display for PaystubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAPaystub => write!(f, "column=paystub not an earnings statement"),
            Self::Header { field } => write!(f, "column=paystub_field field={field} missing or unreadable"),
            Self::OnPage { page, field } => {
                write!(f, "column=paystub_field page={page} field={field} missing or unreadable")
            }
            Self::LabelMap { line: 0, message } => write!(f, "column=paystub_map {message}"),
            Self::LabelMap { line, message } => write!(f, "column=paystub_map line={line} {message}"),
            Self::MissingTool => write!(
                f,
                "column=pdftotext pdftotext is not installed (poppler-utils); set YA_PDFTOTEXT to override"
            ),
            Self::NoText => write!(f, "column=no_text_layer the PDF text could not be read"),
        }
    }
}

impl std::error::Error for PaystubError {}

/// A parsed file: each stub checked against the label map, plus findings
/// that span stubs.
#[derive(Debug, Clone)]
pub struct ParsedDocument {
    pub stubs: Vec<CheckedStub>,
    /// Cross-stub warnings. None at present: Year To Date values are
    /// informational and never checked, within or across stubs.
    pub warnings: Vec<Finding>,
}

/// Parse and check every stub in the extracted text.
pub fn parse_document(text: &str, map: &LabelMap) -> Result<ParsedDocument, PaystubError> {
    let printed = parse_stubs(text)?;
    Ok(ParsedDocument {
        stubs: printed
            .into_iter()
            .map(|stub| check_stub(stub, map))
            .collect(),
        warnings: Vec::new(),
    })
}
