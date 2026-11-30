//! Import faults name an account key and a statement period, or a column.
//! They do not carry transaction text.

use std::fmt;

use accounting_kernel::v2::{date_gap, days_apart, is_adjacent, Error as KernelError};

/// One account in a statement file failed. The import wrote nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFault {
    pub account_key: String,
    /// Empty when the period text itself is not a date.
    pub period_start: String,
    pub period_end: String,
    pub column: &'static str,
}

/// Which side of the statement being imported a chain pair is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainSide {
    /// Between the previous stored statement and this one.
    Before,
    /// Between this statement and the next stored one (an earlier statement
    /// imported out of order).
    After,
}

/// What a pair of statements is under ADR 0014.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainKind {
    /// Adjacent (the later starts within 7 days of the earlier end) and the
    /// later opening is not the earlier closing: an account issue to resolve.
    BalanceMismatch,
    /// More than 7 days apart: information only (the uncovered dates and the
    /// net movement still to account for), gone once statements fill it.
    CoverageGap,
}

/// A pair in an account's statement chain that importing would leave as a
/// balance mismatch (an account issue) or a coverage gap (ADR 0014). Not an
/// error: the statement still imports. Amounts are minor units in the stored
/// sign (deposit: held; card and loan: owed) and are never part of a message
/// or log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainDetail {
    pub kind: ChainKind,
    pub side: ChainSide,
    /// End and closing of the earlier statement of the pair.
    pub prior_period_end: String,
    pub prior_closing_minor: i64,
    /// Start and opening of the later statement of the pair.
    pub period_start: String,
    pub opening_minor: i64,
    /// `printed`, `computed` (the file printed no opening) or `derived`
    /// (from the stored transactions dated in a stored statement's period).
    pub opening_source: String,
    /// Days between the two periods, `(first, last)` inclusive, if any.
    pub gap: Option<(String, String)>,
    /// Days from the earlier end to the later start (1 = back to back).
    pub days_apart: i64,
}

impl ChainDetail {
    /// The pair as ADR 0014 sees it: a balance mismatch when adjacent and the
    /// balances differ, a coverage gap when more than 7 days apart, else
    /// nothing to report.
    pub fn classify(
        side: ChainSide,
        prior_period_end: &str,
        prior_closing_minor: i64,
        period_start: &str,
        opening_minor: i64,
        opening_source: &str,
    ) -> Option<Self> {
        let kind = if is_adjacent(prior_period_end, period_start) {
            if prior_closing_minor == opening_minor {
                return None;
            }
            ChainKind::BalanceMismatch
        } else {
            ChainKind::CoverageGap
        };
        Some(Self {
            kind,
            side,
            prior_period_end: prior_period_end.to_string(),
            prior_closing_minor,
            period_start: period_start.to_string(),
            opening_minor,
            opening_source: opening_source.to_string(),
            gap: date_gap(prior_period_end, period_start),
            days_apart: days_apart(prior_period_end, period_start).unwrap_or(0),
        })
    }
}

/// A failed import wrote nothing for that file.
#[derive(Debug)]
pub enum ImportError {
    File { column: &'static str },
    Accounts(Vec<AccountFault>),
    Kernel(KernelError),
}

impl ImportError {
    pub fn file(column: &'static str) -> Self {
        Self::File { column }
    }

    pub fn account(
        account_key: &str,
        period_start: &str,
        period_end: &str,
        column: &'static str,
    ) -> Self {
        Self::Accounts(vec![AccountFault {
            account_key: account_key.to_string(),
            period_start: period_start.to_string(),
            period_end: period_end.to_string(),
            column,
        }])
    }

    pub fn kernel(err: KernelError) -> Self {
        Self::Kernel(err)
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File { column } => write!(f, "column={column}"),
            Self::Accounts(faults) => {
                for (index, fault) in faults.iter().enumerate() {
                    if index > 0 {
                        f.write_str("; ")?;
                    }
                    write_fault(f, fault)?;
                }
                Ok(())
            }
            Self::Kernel(err) => write!(f, "code={}", err.code.as_str()),
        }
    }
}

fn write_fault(f: &mut fmt::Formatter<'_>, fault: &AccountFault) -> fmt::Result {
    if fault.period_start.is_empty() || fault.period_end.is_empty() {
        write!(
            f,
            "account_key={} column={}",
            fault.account_key, fault.column
        )?;
    } else {
        write!(
            f,
            "account_key={} period={}..{} column={}",
            fault.account_key, fault.period_start, fault.period_end, fault.column
        )?;
    }
    if fault.column == "account" {
        f.write_str(": map this account to an existing financial account or create one")?;
    }
    Ok(())
}

impl std::error::Error for ImportError {}
