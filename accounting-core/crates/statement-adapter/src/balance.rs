//! Statement roll-forward.
//!
//! The check is `opening + credits − debits = closing` on the signed summary
//! figures. A credit adds and a debit subtracts. When `ending_balance` is
//! absent, `new_balance` is the closing. A missing opening with a printed
//! closing is computed (`closing − credits + debits`) so a mortgage that does
//! not print an opening still chains. When no opening and no closing are
//! printed, the account is a pass-through: opening 0, closing 0, and credits
//! must equal debits.
//!
//! Card statements that print a positive amount owed do not follow this
//! formula: a purchase would increase that owed balance, and a debit here
//! decreases the signed figure. Fixtures and this check use the signed formula
//! above. A file that fails it is rejected with the account key and period.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BalanceKind {
    Printed,
    Computed,
    PassThrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Roll {
    pub opening_minor: i64,
    pub closing_minor: i64,
    pub kind: BalanceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Summary {
    pub beginning: Option<i64>,
    pub ending: Option<i64>,
    pub new_balance: Option<i64>,
}

pub(crate) fn roll(summary: Summary, credits: i64, debits: i64) -> Result<Roll, &'static str> {
    let closing = match (summary.ending, summary.new_balance) {
        (Some(ending), Some(new_balance)) if ending != new_balance => return Err("summary"),
        (Some(ending), _) => ending,
        (None, Some(new_balance)) => new_balance,
        (None, None) => {
            if summary.beginning.is_some() || credits != debits {
                return Err("summary");
            }
            return Ok(Roll {
                opening_minor: 0,
                closing_minor: 0,
                kind: BalanceKind::PassThrough,
            });
        }
    };
    match summary.beginning {
        Some(opening) => {
            let moved = i128::from(opening) + i128::from(credits) - i128::from(debits);
            if moved != i128::from(closing) {
                return Err("summary");
            }
            Ok(Roll {
                opening_minor: opening,
                closing_minor: closing,
                kind: BalanceKind::Printed,
            })
        }
        None => {
            let opening = i128::from(closing) - i128::from(credits) + i128::from(debits);
            let opening_minor = i64::try_from(opening).map_err(|_| "summary")?;
            Ok(Roll {
                opening_minor,
                closing_minor: closing,
                kind: BalanceKind::Computed,
            })
        }
    }
}

pub(crate) fn parse_amount(raw: &str) -> Option<i64> {
    parse_cents(raw, false)
}

pub(crate) fn parse_balance(raw: &str) -> Option<i64> {
    if raw == "-0.00" {
        return None;
    }
    parse_cents(raw, true)
}

fn parse_cents(raw: &str, signed: bool) -> Option<i64> {
    let (neg, body) = match raw.strip_prefix('-') {
        Some(body) if signed => (true, body),
        Some(_) => return None,
        None => (false, raw),
    };
    let (whole, frac) = body.split_once('.')?;
    if whole.is_empty()
        || frac.len() != 2
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !frac.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let dollars: i128 = whole.parse().ok()?;
    let cents: i128 = frac.parse().ok()?;
    let mut minor = dollars.checked_mul(100)?.checked_add(cents)?;
    if neg {
        minor = -minor;
    }
    i64::try_from(minor).ok()
}
