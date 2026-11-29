//! Statement roll-forward.
//!
//! Deposit: `closing = opening + credits − debits`.
//! Card and loan, printed as the amount owed: `closing = opening − credits + debits`.
//! A card credit is a payment or a return. A card debit is a purchase, fee, or
//! interest. A loan credit is a payment. A loan debit is an advance, fee, or
//! interest.
//!
//! When `ending_balance` is absent, `new_balance` is the closing. A missing
//! opening is computed from the same rule, so a mortgage that does not print
//! an opening still chains. When no opening and no closing are printed, the
//! account is a pass-through: opening 0, closing 0, and credits must equal
//! debits. The closing is stored in that printed sign. For a card or a loan
//! that is the amount owed, which is the kernel's sign for a liability.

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

pub(crate) fn roll(
    kind: &str,
    summary: Summary,
    credits: i64,
    debits: i64,
) -> Result<Roll, &'static str> {
    let owed = matches!(kind, "card" | "loan");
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
            let moved = movement(owed, opening, credits, debits);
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
            let opening = if owed {
                i128::from(closing) + i128::from(credits) - i128::from(debits)
            } else {
                i128::from(closing) - i128::from(credits) + i128::from(debits)
            };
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

fn movement(owed: bool, opening: i64, credits: i64, debits: i64) -> i128 {
    let opening = i128::from(opening);
    let credits = i128::from(credits);
    let debits = i128::from(debits);
    if owed {
        opening - credits + debits
    } else {
        opening + credits - debits
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(beginning: Option<i64>, ending: Option<i64>, new_balance: Option<i64>) -> Summary {
        Summary {
            beginning,
            ending,
            new_balance,
        }
    }

    #[test]
    fn deposit_adds_credits_and_subtracts_debits() {
        let rolled = roll(
            "deposit",
            summary(Some(100_000), Some(106_000), None),
            10_000,
            4_000,
        )
        .expect("roll");
        assert_eq!(rolled.closing_minor, 106_000);
        assert_eq!(rolled.kind, BalanceKind::Printed);
    }

    #[test]
    fn card_and_loan_are_owed_positive() {
        let card = roll(
            "card",
            summary(Some(20_000), None, Some(21_200)),
            4_000,
            5_200,
        )
        .expect("card");
        assert_eq!(card.opening_minor, 20_000);
        assert_eq!(card.closing_minor, 21_200);
        let loan = roll("loan", summary(None, Some(90_000), None), 10_000, 0).expect("loan");
        assert_eq!(loan.opening_minor, 100_000);
        assert_eq!(loan.closing_minor, 90_000);
        assert_eq!(loan.kind, BalanceKind::Computed);
    }
}
