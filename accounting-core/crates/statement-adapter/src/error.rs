//! Import faults name an account key and a statement period, or a column.
//! They do not carry transaction text.

use std::fmt;

use accounting_kernel::v2::Error as KernelError;

/// One account in a statement file failed. The import wrote nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountFault {
    pub account_key: String,
    /// Empty when the period text itself is not a date.
    pub period_start: String,
    pub period_end: String,
    pub column: &'static str,
    /// For `column=chain`: the balances that did not connect. Never part of
    /// `Display`, so amounts stay out of logs and messages.
    pub chain: Option<ChainDetail>,
}

/// Why a statement did not chain onto the account's history: its opening
/// balance is not the closing of the latest statement on file that ends
/// before this one starts. Amounts are minor units in the stored sign
/// (deposit: held; card and loan: owed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainDetail {
    /// End of the latest stored statement before this one.
    pub prior_period_end: String,
    pub prior_closing_minor: i64,
    /// This statement's period start and opening balance.
    pub period_start: String,
    pub opening_minor: i64,
    /// True when the statement printed no opening and it was computed from
    /// the closing and the transactions.
    pub opening_computed: bool,
    /// Days between the two periods, `(first, last)` inclusive, if any.
    pub gap: Option<(String, String)>,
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
            chain: None,
        }])
    }

    pub fn chain(
        account_key: &str,
        period_start: &str,
        period_end: &str,
        detail: ChainDetail,
    ) -> Self {
        Self::Accounts(vec![AccountFault {
            account_key: account_key.to_string(),
            period_start: period_start.to_string(),
            period_end: period_end.to_string(),
            column: "chain",
            chain: Some(detail),
        }])
    }

    /// The chain detail of the first fault, if it is a chain fault.
    pub fn chain_detail(&self) -> Option<&ChainDetail> {
        match self {
            Self::Accounts(faults) => faults.iter().find_map(|fault| fault.chain.as_ref()),
            _ => None,
        }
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
