//! Deterministic suggestions (U30). Order does not depend on input order.
//! N-sum search stops at [`N_SUM_MAX`] participants and a fixed candidate cap.
//! A suggestion is not a commit.

use accounting_kernel::v2::MatchObservation;

use crate::v2::contract::{
    self, CARD_PAYOFF, CARD_PURCHASE, DIVIDEND_INTEREST, N_SUM_MAX, RECURRING_BILL, REFUND,
    TRANSFER,
};

/// Nearest inflows considered for one outflow. Combinations stay inside the enum cap.
pub const N_SUM_CANDIDATE_CAP: usize = 12;

const ENUM_CAP: u32 = 256;

/// Optional card-payoff hint. Absent means the hint was not compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementDelta {
    pub financial_account_id: String,
    pub delta_minor: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub recipe_id: &'static str,
    pub recipe_version: &'static str,
    /// Observation ids, sorted, so the same set always prints the same way.
    pub observation_ids: Vec<String>,
    /// Hint names that matched, in a fixed order. No source text.
    pub why: Vec<&'static str>,
}

/// Ranked proposals. The same observations in any input order return the same list.
/// An observation is in at most one suggestion. Ties break by recipe rank, then ids.
pub fn suggest(observations: &[MatchObservation], deltas: &[StatementDelta]) -> Vec<Suggestion> {
    let mut rows: Vec<&MatchObservation> = observations
        .iter()
        .filter(|row| row.amount_minor > 0)
        .collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    let mut candidates = Vec::new();
    candidates.extend(payoff_candidates(&rows, deltas));
    candidates.extend(transfer_candidates(&rows));
    candidates.extend(single_candidates(&rows));
    candidates.sort_by(|a, b| {
        rank(a.recipe_id)
            .cmp(&rank(b.recipe_id))
            .then(a.observation_ids.cmp(&b.observation_ids))
    });
    let mut free: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let mut chosen = Vec::new();
    for candidate in candidates {
        if candidate
            .observation_ids
            .iter()
            .all(|id| free.iter().any(|free_id| *free_id == id))
        {
            free.retain(|id| !candidate.observation_ids.iter().any(|taken| taken == id));
            chosen.push(candidate);
        }
    }
    chosen
}

fn payoff_candidates(rows: &[&MatchObservation], deltas: &[StatementDelta]) -> Vec<Suggestion> {
    let window = hints(CARD_PAYOFF).window_days;
    let mut out = Vec::new();
    for outflow in rows.iter().filter(|row| {
        row.direction == "outflow" && cash_like(&row.account_kind) && transparent(row)
    }) {
        for inflow in rows.iter().filter(|row| {
            row.direction == "inflow"
                && row.account_kind == "credit_card"
                && transparent(row)
                && row.currency == outflow.currency
                && row.amount_minor == outflow.amount_minor
                && contract::within_window(&outflow.occurred_date, &row.occurred_date, window)
        }) {
            let mut why = vec!["amount", "direction", "window", "account_kind"];
            if deltas.iter().any(|delta| {
                delta.financial_account_id == inflow.financial_account_id
                    && delta.delta_minor == inflow.amount_minor
            }) {
                why.push("statement_balance");
            }
            out.push(suggestion(
                CARD_PAYOFF,
                vec![outflow.id.clone(), inflow.id.clone()],
                why,
            ));
        }
    }
    out
}

fn transfer_candidates(rows: &[&MatchObservation]) -> Vec<Suggestion> {
    let hints = hints(TRANSFER);
    let max_extra = hints.max_participants.min(N_SUM_MAX).saturating_sub(1);
    let mut out = Vec::new();
    for outflow in rows.iter().filter(|row| {
        row.direction == "outflow" && transfer_asset(&row.account_kind) && transparent(row)
    }) {
        let mut eligible: Vec<&MatchObservation> = rows
            .iter()
            .copied()
            .filter(|row| {
                row.id != outflow.id
                    && row.direction == "inflow"
                    && transfer_asset(&row.account_kind)
                    && transparent(row)
                    && row.currency == outflow.currency
                    && row.financial_account_id != outflow.financial_account_id
                    && row.amount_minor > 0
                    && row.amount_minor <= outflow.amount_minor
                    && contract::within_window(
                        &outflow.occurred_date,
                        &row.occurred_date,
                        hints.window_days,
                    )
            })
            .collect();
        eligible.sort_by(|a, b| {
            day_span(outflow, a)
                .cmp(&day_span(outflow, b))
                .then(a.id.cmp(&b.id))
        });
        eligible.truncate(N_SUM_CANDIDATE_CAP);
        eligible.sort_by(|a, b| a.id.cmp(&b.id));
        let amounts: Vec<i64> = eligible.iter().map(|row| row.amount_minor).collect();
        let Some(combos) = summing_subsets(outflow.amount_minor, &amounts, max_extra) else {
            continue;
        };
        for combo in combos {
            let mut ids = vec![outflow.id.clone()];
            let mut why = vec!["amount", "direction", "window", "account_kind"];
            for index in combo {
                ids.push(eligible[index].id.clone());
            }
            if ids.len() > 2 {
                why.push("n_sum");
            }
            out.push(suggestion(TRANSFER, ids, why));
        }
    }
    out
}

fn single_candidates(rows: &[&MatchObservation]) -> Vec<Suggestion> {
    let mut out = Vec::new();
    for row in rows {
        if !transparent(row) {
            continue;
        }
        let why = vec!["direction", "account_kind"];
        if row.direction == "outflow" && row.account_kind == "credit_card" {
            out.push(suggestion(CARD_PURCHASE, vec![row.id.clone()], why));
        } else if row.direction == "outflow" && cash_like(&row.account_kind) {
            out.push(suggestion(RECURRING_BILL, vec![row.id.clone()], why));
        } else if row.direction == "inflow" && row.account_kind == "credit_card" {
            let mut why = why;
            if purchase_link(rows, row) {
                why.push("purchase_link");
            }
            out.push(suggestion(REFUND, vec![row.id.clone()], why));
        } else if row.direction == "inflow" && income_account(&row.account_kind) {
            out.push(suggestion(DIVIDEND_INTEREST, vec![row.id.clone()], why));
        }
    }
    out
}

fn purchase_link(rows: &[&MatchObservation], refund: &MatchObservation) -> bool {
    rows.iter().any(|row| {
        row.financial_account_id == refund.financial_account_id
            && row.direction == "outflow"
            && row.amount_minor >= refund.amount_minor
            && purchase_on_or_before(&row.occurred_date, &refund.occurred_date)
    })
}

fn suggestion(code: &'static str, mut ids: Vec<String>, why: Vec<&'static str>) -> Suggestion {
    ids.sort();
    Suggestion {
        recipe_id: code,
        recipe_version: contract::VERSION,
        observation_ids: ids,
        why,
    }
}

fn hints(code: &str) -> contract::MatchHints {
    contract::contract(code)
        .map(|recipe| recipe.hints)
        .unwrap_or(contract::MatchHints {
            window_days: 0,
            max_participants: 1,
            amount_tolerance_minor: 0,
            statement_balance: false,
        })
}

fn rank(code: &str) -> u8 {
    match code {
        CARD_PAYOFF => 0,
        TRANSFER => 1,
        CARD_PURCHASE => 2,
        RECURRING_BILL => 3,
        REFUND => 4,
        DIVIDEND_INTEREST => 5,
        _ => 9,
    }
}

fn purchase_on_or_before(purchase: &str, refund: &str) -> bool {
    accounting_kernel::v2::days_apart(purchase, refund)
        .is_some_and(|days| (0..=contract::REFUND_LINK_WINDOW_DAYS).contains(&days))
}

fn day_span(anchor: &MatchObservation, other: &MatchObservation) -> i64 {
    accounting_kernel::v2::days_apart(&anchor.occurred_date, &other.occurred_date)
        .map(|days| days.abs())
        .unwrap_or(i64::MAX)
}

fn transparent(row: &MatchObservation) -> bool {
    row.tracking_mode == "transparent"
}

fn cash_like(kind: &str) -> bool {
    matches!(kind, "checking" | "savings" | "cash")
}

fn transfer_asset(kind: &str) -> bool {
    cash_like(kind) || matches!(kind, "brokerage" | "retirement" | "hsa")
}

fn income_account(kind: &str) -> bool {
    cash_like(kind) || kind == "brokerage"
}

/// Subsets of size 1..=`max_parts` that sum to `target`, in lexicographic index order.
/// `None` when a size cannot be enumerated inside [`ENUM_CAP`].
fn summing_subsets(target: i64, amounts: &[i64], max_parts: usize) -> Option<Vec<Vec<usize>>> {
    if target <= 0 {
        return Some(Vec::new());
    }
    let max_parts = max_parts.min(N_SUM_MAX).min(amounts.len());
    let mut found = Vec::new();
    for size in 1..=max_parts {
        let mut indexes: Vec<usize> = (0..size).collect();
        let mut seen = 0u32;
        loop {
            seen += 1;
            if seen > ENUM_CAP {
                return None;
            }
            let sum = indexes
                .iter()
                .try_fold(0i64, |acc, &index| acc.checked_add(amounts[index]));
            if sum == Some(target) {
                found.push(indexes.clone());
            }
            if !next_combination(&mut indexes, amounts.len()) {
                break;
            }
        }
    }
    Some(found)
}

fn next_combination(indexes: &mut [usize], n: usize) -> bool {
    let k = indexes.len();
    if k == 0 || k > n {
        return false;
    }
    let mut i = k;
    while i > 0 {
        i -= 1;
        if indexes[i] < n - k + i {
            indexes[i] += 1;
            for j in i + 1..k {
                indexes[j] = indexes[j - 1] + 1;
            }
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        id: &str,
        account: &str,
        kind: &str,
        direction: &str,
        amount: i64,
        date: &str,
    ) -> MatchObservation {
        MatchObservation {
            id: id.to_string(),
            external_id: id.to_string(),
            financial_account_id: account.to_string(),
            occurred_date: date.to_string(),
            direction: direction.to_string(),
            amount_minor: amount,
            currency: "USD".to_string(),
            account_kind: kind.to_string(),
            tracking_mode: "transparent".to_string(),
            ledger_account_id: None,
            account_type: None,
        }
    }

    fn ids(suggestions: &[Suggestion]) -> Vec<(&str, Vec<&str>)> {
        suggestions
            .iter()
            .map(|suggestion| {
                (
                    suggestion.recipe_id,
                    suggestion
                        .observation_ids
                        .iter()
                        .map(String::as_str)
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn order_is_stable_when_the_input_is_reversed() {
        let rows = vec![
            row("m-2", "card", "credit_card", "outflow", 40, "2025-10-02"),
            row("m-1", "card", "credit_card", "outflow", 10, "2025-10-01"),
        ];
        let forward = suggest(&rows, &[]);
        let mut reversed = rows.clone();
        reversed.reverse();
        assert_eq!(ids(&forward), ids(&suggest(&reversed, &[])));
        assert_eq!(
            ids(&forward),
            vec![(CARD_PURCHASE, vec!["m-1"]), (CARD_PURCHASE, vec!["m-2"]),]
        );
    }

    #[test]
    fn card_payoff_wins_over_a_transfer_and_can_name_the_balance_hint() {
        let rows = vec![
            row("out", "chk", "checking", "outflow", 500, "2025-10-15"),
            row("inn", "card", "credit_card", "inflow", 500, "2025-10-16"),
        ];
        let plain = suggest(&rows, &[]);
        assert_eq!(ids(&plain), vec![(CARD_PAYOFF, vec!["inn", "out"])]);
        assert!(!plain[0].why.contains(&"statement_balance"));
        let hinted = suggest(
            &rows,
            &[StatementDelta {
                financial_account_id: "card".to_string(),
                delta_minor: 500,
            }],
        );
        assert!(hinted[0].why.contains(&"statement_balance"));
    }

    #[test]
    fn equal_inflows_break_by_id_and_the_other_stays_a_dividend() {
        let rows = vec![
            row("out", "chk", "checking", "outflow", 100, "2025-10-01"),
            row("b", "bro", "brokerage", "inflow", 100, "2025-10-01"),
            row("a", "bro2", "brokerage", "inflow", 100, "2025-10-01"),
        ];
        assert_eq!(
            ids(&suggest(&rows, &[])),
            vec![(TRANSFER, vec!["a", "out"]), (DIVIDEND_INTEREST, vec!["b"]),]
        );
    }

    #[test]
    fn n_sum_matches_three_parts_and_refuses_five() {
        let three = vec![
            row("out", "chk", "checking", "outflow", 60, "2025-10-01"),
            row("a", "bro", "brokerage", "inflow", 10, "2025-10-01"),
            row("b", "bro", "brokerage", "inflow", 20, "2025-10-02"),
            row("c", "sav", "savings", "inflow", 30, "2025-10-03"),
        ];
        let matched = suggest(&three, &[]);
        assert_eq!(ids(&matched), vec![(TRANSFER, vec!["a", "b", "c", "out"])]);
        assert!(matched[0].why.contains(&"n_sum"));

        let five = vec![
            row("out", "chk", "checking", "outflow", 100, "2025-10-01"),
            row("a", "bro", "brokerage", "inflow", 20, "2025-10-01"),
            row("b", "bro", "brokerage", "inflow", 20, "2025-10-01"),
            row("c", "bro", "brokerage", "inflow", 20, "2025-10-01"),
            row("d", "bro", "brokerage", "inflow", 20, "2025-10-01"),
            row("e", "bro", "brokerage", "inflow", 20, "2025-10-01"),
        ];
        let suggestions = suggest(&five, &[]);
        assert!(suggestions
            .iter()
            .all(|suggestion| suggestion.recipe_id != TRANSFER));
        assert_eq!(suggestions[0].recipe_id, RECURRING_BILL);
    }

    #[test]
    fn a_later_purchase_is_not_a_refund_link_hint() {
        let near = vec![
            row("buy", "card", "credit_card", "outflow", 100, "2025-09-01"),
            row("back", "card", "credit_card", "inflow", 40, "2025-10-01"),
        ];
        let suggestions = suggest(&near, &[]);
        let refund = suggestions
            .iter()
            .find(|suggestion| suggestion.recipe_id == REFUND)
            .unwrap();
        assert!(refund.why.contains(&"purchase_link"));
        let far = vec![
            row("buy", "card", "credit_card", "outflow", 100, "2025-01-01"),
            row("back", "card", "credit_card", "inflow", 40, "2025-10-01"),
        ];
        let refund = suggest(&far, &[])
            .into_iter()
            .find(|suggestion| suggestion.recipe_id == REFUND)
            .unwrap();
        assert!(!refund.why.contains(&"purchase_link"));
    }

    #[test]
    fn outside_the_window_is_not_a_transfer() {
        let rows = vec![
            row("out", "chk", "checking", "outflow", 80, "2025-10-01"),
            row("inn", "bro", "brokerage", "inflow", 80, "2025-10-05"),
        ];
        assert_eq!(
            ids(&suggest(&rows, &[])),
            vec![
                (RECURRING_BILL, vec!["out"]),
                (DIVIDEND_INTEREST, vec!["inn"]),
            ]
        );
    }

    #[test]
    fn a_black_box_outflow_is_not_suggested() {
        let mut cash = row("box", "cash", "cash", "outflow", 20, "2025-10-01");
        cash.tracking_mode = "black_box".to_string();
        assert!(suggest(&[cash], &[]).is_empty());
    }

    #[test]
    fn summing_subsets_stop_when_the_enumeration_cap_is_hit() {
        let amounts = vec![1i64; 40];
        assert!(summing_subsets(3, &amounts, 2).is_none());
        assert_eq!(
            summing_subsets(30, &[10, 20, 30], 3).unwrap(),
            vec![vec![2], vec![0, 1]]
        );
    }
}
