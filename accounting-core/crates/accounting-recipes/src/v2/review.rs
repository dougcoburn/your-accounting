//! Draft-group flags for the worklist sub-states.
//!
//! Plain values in, plain values out. A missing counterpart is an expected
//! slot (Blocked). A missing category is an unfilled slot (Draft). A transfer
//! or card payoff whose observation amounts do not net has a residual (Draft).

use crate::v2::contract::{self, SlotKind, CARD_PAYOFF, TRANSFER};

/// One observation member's amount. No description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAmount {
    pub direction: String,
    pub amount_minor: i64,
    pub currency: String,
}

/// What the worklist needs from one draft, before the question flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftFlags {
    pub expected_slots: u32,
    pub slot_unfilled: bool,
    pub residual_nonzero: bool,
}

/// `filled_roles` are observation members. `expected_roles` are stored expected
/// slots. A required observation or expected-movement slot with neither is
/// itself an expected slot. An unknown recipe code counts only the stored
/// expected slots, and treats amounts that do not net as a residual.
pub fn draft_flags(
    recipe_id: &str,
    filled_roles: &[String],
    expected_roles: &[String],
    amounts: &[MemberAmount],
) -> DraftFlags {
    let stored_expected = u32::try_from(expected_roles.len()).unwrap_or(u32::MAX);
    let Some(recipe) = contract::contract(recipe_id) else {
        return DraftFlags {
            expected_slots: stored_expected,
            slot_unfilled: false,
            residual_nonzero: stored_expected == 0 && nets_nonzero(amounts),
        };
    };
    let mut missing_expected = 0u32;
    let mut slot_unfilled = false;
    for slot in recipe.slots {
        if !slot.required {
            continue;
        }
        let present = filled_roles.iter().any(|role| role == slot.role)
            || expected_roles.iter().any(|role| role == slot.role);
        if present {
            continue;
        }
        match slot.kind {
            SlotKind::Observation | SlotKind::ExpectedMovement => missing_expected += 1,
            SlotKind::Category => slot_unfilled = true,
        }
    }
    let expected_slots = stored_expected.saturating_add(missing_expected);
    let residual_nonzero = expected_slots == 0 && pair_recipe(recipe.code) && nets_nonzero(amounts);
    DraftFlags {
        expected_slots,
        slot_unfilled,
        residual_nonzero,
    }
}

fn pair_recipe(code: &str) -> bool {
    code == TRANSFER || code == CARD_PAYOFF
}

/// True when the signed amounts do not net to zero in every currency.
fn nets_nonzero(amounts: &[MemberAmount]) -> bool {
    if amounts.is_empty() {
        return false;
    }
    let mut nets: Vec<(&str, i64)> = Vec::new();
    for amount in amounts {
        if amount.amount_minor <= 0 || amount.currency.is_empty() {
            return true;
        }
        let signed = match amount.direction.as_str() {
            "outflow" => amount.amount_minor,
            "inflow" => -amount.amount_minor,
            _ => return true,
        };
        if let Some((_, net)) = nets
            .iter_mut()
            .find(|(currency, _)| *currency == amount.currency)
        {
            match net.checked_add(signed) {
                Some(next) => *net = next,
                None => return true,
            }
        } else {
            nets.push((amount.currency.as_str(), signed));
        }
    }
    nets.iter().any(|(_, net)| *net != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::contract::{CARD_PURCHASE, PAYCHECK};

    fn money(direction: &str, amount: i64) -> MemberAmount {
        MemberAmount {
            direction: direction.to_string(),
            amount_minor: amount,
            currency: "USD".to_string(),
        }
    }

    fn roles(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn a_balanced_transfer_is_ready_and_a_gap_is_blocked() {
        let ready = draft_flags(
            TRANSFER,
            &roles(&["outflow", "inflow"]),
            &[],
            &[money("outflow", 4200), money("inflow", 4200)],
        );
        assert_eq!(
            ready,
            DraftFlags {
                expected_slots: 0,
                slot_unfilled: false,
                residual_nonzero: false,
            }
        );
        let missing = draft_flags(
            TRANSFER,
            &roles(&["outflow"]),
            &[],
            &[money("outflow", 4200)],
        );
        assert_eq!(missing.expected_slots, 1);
        assert!(!missing.slot_unfilled);
        let stored = draft_flags(
            TRANSFER,
            &roles(&["outflow"]),
            &roles(&["inflow"]),
            &[money("outflow", 4200)],
        );
        assert_eq!(stored.expected_slots, 1);
        assert!(!stored.residual_nonzero);
    }

    #[test]
    fn an_unbalanced_pair_is_a_residual_and_a_category_is_unfilled() {
        let residual = draft_flags(
            CARD_PAYOFF,
            &roles(&["outflow", "inflow"]),
            &[],
            &[money("outflow", 4200), money("inflow", 4100)],
        );
        assert!(residual.residual_nonzero);
        assert_eq!(residual.expected_slots, 0);
        let purchase = draft_flags(
            CARD_PURCHASE,
            &roles(&["outflow"]),
            &[],
            &[money("outflow", 1800)],
        );
        assert!(purchase.slot_unfilled);
        assert_eq!(purchase.expected_slots, 0);
        assert!(!purchase.residual_nonzero);
    }

    #[test]
    fn an_n_sum_that_nets_has_no_residual() {
        let flags = draft_flags(
            TRANSFER,
            &roles(&["outflow", "inflow", "inflow_2"]),
            &[],
            &[
                money("outflow", 5000),
                money("inflow", 2000),
                money("inflow", 3000),
            ],
        );
        assert!(!flags.residual_nonzero);
        assert_eq!(flags.expected_slots, 0);
    }

    #[test]
    fn a_stored_paycheck_expected_slot_counts_once() {
        let flags = draft_flags(PAYCHECK, &[], &roles(&["hsa_employer"]), &[]);
        assert_eq!(flags.expected_slots, 1);
        assert!(!flags.slot_unfilled);
    }

    #[test]
    fn an_unknown_recipe_counts_stored_slots_and_a_one_sided_amount() {
        let blocked = draft_flags("u17_probe", &roles(&["outflow"]), &roles(&["inflow"]), &[]);
        assert_eq!(blocked.expected_slots, 1);
        let residual = draft_flags(
            "u17_probe",
            &roles(&["outflow"]),
            &[],
            &[money("outflow", 1500)],
        );
        assert!(residual.residual_nonzero);
        assert_eq!(residual.expected_slots, 0);
    }
}
