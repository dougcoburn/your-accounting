//! The recipe catalog (U25): code, version, slots, match hints, window, definition.

use accounting_kernel::v2::days_apart;

use crate::v2::model::RecipeFault;

/// Stored on every event this catalog builds. A later version does not rewrite it (AT-012).
pub const VERSION: &str = "1";

pub const TRANSFER: &str = "transfer";
pub const CARD_PAYOFF: &str = "card_payoff";
pub const CARD_PURCHASE: &str = "card_purchase";
pub const REFUND: &str = "refund";
pub const DIVIDEND_INTEREST: &str = "dividend_interest";
pub const RECURRING_BILL: &str = "recurring_bill";
pub const PAYCHECK: &str = "paycheck";
pub const MORTGAGE_PAYMENT: &str = "mortgage_payment";
pub const AMAZON_ORDER: &str = "amazon_order";
pub const AMAZON_REFUND: &str = "amazon_refund";
/// A card or bank line in one entity's books that pays for (or refunds)
/// another entity's expense: one half per entity, due-to/due-from (ADR 0013).
pub const CROSS_ENTITY_CHARGE: &str = "cross_entity_charge";
/// One entity paying another back: a bank outflow in the debtor's books and
/// the inflow in the creditor's, one half each, settling open claims.
pub const CROSS_ENTITY_SETTLEMENT: &str = "cross_entity_settlement";

/// Debtor outflow date to creditor inflow date, either way.
pub const SETTLEMENT_WINDOW_DAYS: i64 = 7;

/// Hard cap on participants in one suggested group, including the anchor (ADR 0006).
pub const N_SUM_MAX: usize = 4;

/// How far back a refund may look for a purchase to link. The refund still commits alone.
pub const REFUND_LINK_WINDOW_DAYS: i64 = 92;

/// Pay date to a deposit or deferral observation. A Friday pay can post the next week.
pub const PAYCHECK_WINDOW_DAYS: i64 = 7;

/// Servicer statement payment date to the bank debit, either way.
pub const MORTGAGE_WINDOW_DAYS: i64 = 5;

/// Inferred Amazon charge (ship date) or refund date to the card line, either way.
pub const AMAZON_WINDOW_DAYS: i64 = 7;

/// One declared role on a recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub role: &'static str,
    pub required: bool,
    pub kind: SlotKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    Observation,
    Category,
    ExpectedMovement,
}

/// Match hints live on the recipe, not in a global matcher (ADR 0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchHints {
    pub window_days: i64,
    /// Clamped to [`N_SUM_MAX`] by the suggester.
    pub max_participants: usize,
    /// Exact money. A non-zero tolerance is not used by this slice.
    pub amount_tolerance_minor: i64,
    /// Card payoff compares a statement delta when the caller supplies one.
    pub statement_balance: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecipeContract {
    pub code: &'static str,
    pub version: &'static str,
    /// One line of purpose text for a picker. No source text.
    pub definition: &'static str,
    pub slots: &'static [Slot],
    pub hints: MatchHints,
}

const TRANSFER_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "inflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "inflow_2",
        required: false,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "inflow_3",
        required: false,
        kind: SlotKind::Observation,
    },
];

const PAYOFF_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "inflow",
        required: true,
        kind: SlotKind::Observation,
    },
];

const PURCHASE_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
];

const REFUND_SLOTS: &[Slot] = &[
    Slot {
        role: "inflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
    Slot {
        role: "purchase_link",
        required: false,
        kind: SlotKind::Observation,
    },
];

const INCOME_SLOTS: &[Slot] = &[
    Slot {
        role: "inflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
];

const BILL_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
];

const PAYCHECK_SLOTS: &[Slot] = &[
    Slot {
        role: "net_pay",
        required: false,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "tax",
        required: false,
        kind: SlotKind::Category,
    },
    Slot {
        role: "pre_tax_401k",
        required: false,
        kind: SlotKind::ExpectedMovement,
    },
    Slot {
        role: "roth_401k",
        required: false,
        kind: SlotKind::ExpectedMovement,
    },
    Slot {
        role: "hsa_employee",
        required: false,
        kind: SlotKind::ExpectedMovement,
    },
    Slot {
        role: "hsa_employer",
        required: false,
        kind: SlotKind::ExpectedMovement,
    },
    Slot {
        role: "benefit",
        required: false,
        kind: SlotKind::Category,
    },
    Slot {
        role: "employer_paid",
        required: false,
        kind: SlotKind::Category,
    },
];

const MORTGAGE_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "principal",
        required: true,
        kind: SlotKind::Category,
    },
    Slot {
        role: "interest",
        required: true,
        kind: SlotKind::Category,
    },
    Slot {
        role: "escrow",
        required: false,
        kind: SlotKind::Category,
    },
    Slot {
        role: "late_fee",
        required: false,
        kind: SlotKind::Category,
    },
];

const AMAZON_ORDER_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
];

const CROSS_ENTITY_CHARGE_SLOTS: &[Slot] = &[
    Slot {
        role: "line",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
];

const CROSS_ENTITY_SETTLEMENT_SLOTS: &[Slot] = &[
    Slot {
        role: "outflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "inflow",
        required: true,
        kind: SlotKind::Observation,
    },
];

const AMAZON_REFUND_SLOTS: &[Slot] = &[
    Slot {
        role: "inflow",
        required: true,
        kind: SlotKind::Observation,
    },
    Slot {
        role: "category",
        required: true,
        kind: SlotKind::Category,
    },
];

/// Own-account transfer, card payoff, card purchase, refund, dividend or
/// interest, recurring bill, paycheck, and mortgage payment. Cross-entity recipes are not here.
pub fn catalog() -> &'static [RecipeContract] {
    const ALL: &[RecipeContract] = &[
        RecipeContract {
            code: TRANSFER,
            version: VERSION,
            definition: "Movement between two transparent accounts of this entity. No income or expense.",
            slots: TRANSFER_SLOTS,
            hints: MatchHints {
                window_days: 3,
                max_participants: N_SUM_MAX,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: CARD_PAYOFF,
            version: VERSION,
            definition: "Payment from a cash account to a card. Same posting shape as a transfer, plus a statement-balance hint.",
            slots: PAYOFF_SLOTS,
            hints: MatchHints {
                window_days: 3,
                max_participants: 2,
                amount_tolerance_minor: 0,
                statement_balance: true,
            },
        },
        RecipeContract {
            code: CARD_PURCHASE,
            version: VERSION,
            definition: "Card outflow posted to an expense category.",
            slots: PURCHASE_SLOTS,
            hints: MatchHints {
                window_days: 0,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: REFUND,
            version: VERSION,
            definition: "Inflow credited to the original expense category. It may stand alone, and linked amounts cannot exceed the purchase.",
            slots: REFUND_SLOTS,
            hints: MatchHints {
                window_days: REFUND_LINK_WINDOW_DAYS,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: DIVIDEND_INTEREST,
            version: VERSION,
            definition: "Inflow of dividends or interest posted to an income category.",
            slots: INCOME_SLOTS,
            hints: MatchHints {
                window_days: 0,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: RECURRING_BILL,
            version: VERSION,
            definition: "Cash outflow posted to an expense category.",
            slots: BILL_SLOTS,
            hints: MatchHints {
                window_days: 0,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: PAYCHECK,
            version: VERSION,
            definition: "Gross-to-net paycheck. Each line is its own group and balances with no clearing account. An unmatched deposit, deferral, or employer HSA stays a draft expected slot.",
            slots: PAYCHECK_SLOTS,
            hints: MatchHints {
                window_days: PAYCHECK_WINDOW_DAYS,
                max_participants: N_SUM_MAX,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: MORTGAGE_PAYMENT,
            version: VERSION,
            definition: "Cash outflow to a mortgage servicer split into principal (the loan), interest, escrow and any late fee. Legs come from servicer statement evidence and must sum to the payment.",
            slots: MORTGAGE_SLOTS,
            hints: MatchHints {
                window_days: MORTGAGE_WINDOW_DAYS,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: AMAZON_ORDER,
            version: VERSION,
            definition: "Card or bank outflows paying inferred Amazon shipment charges, one debit per category leg. Legs come from the order export (evidence) and collapse when every item shares category and entity.",
            slots: AMAZON_ORDER_SLOTS,
            hints: MatchHints {
                window_days: AMAZON_WINDOW_DAYS,
                max_participants: N_SUM_MAX,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: AMAZON_REFUND,
            version: VERSION,
            definition: "A card or bank inflow refunding an Amazon order, credited back to the refunded item's category.",
            slots: AMAZON_REFUND_SLOTS,
            hints: MatchHints {
                window_days: AMAZON_WINDOW_DAYS,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: CROSS_ENTITY_CHARGE,
            version: VERSION,
            definition: "A card or bank line in one entity's books for another entity's expense (or its refund). The paying half credits the line and debits the due-from account; the other entity's half debits the category and credits its due-to account. Each half opens a claim.",
            slots: CROSS_ENTITY_CHARGE_SLOTS,
            hints: MatchHints {
                window_days: 0,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
        RecipeContract {
            code: CROSS_ENTITY_SETTLEMENT,
            version: VERSION,
            definition: "One entity paying another back: the debtor's bank outflow debits its due-to account, the creditor's bank inflow credits its due-from account, and both halves pay the oldest open claims first.",
            slots: CROSS_ENTITY_SETTLEMENT_SLOTS,
            hints: MatchHints {
                window_days: SETTLEMENT_WINDOW_DAYS,
                max_participants: 1,
                amount_tolerance_minor: 0,
                statement_balance: false,
            },
        },
    ];
    ALL
}

pub fn contract(code: &str) -> Option<&'static RecipeContract> {
    catalog().iter().find(|recipe| recipe.code == code)
}

/// Both the instance id and the counterpart are set, or neither is.
/// Expectations belong only to a cross-entity half (ADR 0004).
pub fn instance_fields_ok(
    recipe_instance_id: Option<&str>,
    counterpart_entity_id: Option<&str>,
    expectation_count: usize,
) -> bool {
    match (recipe_instance_id, counterpart_entity_id) {
        (None, None) => expectation_count == 0,
        (Some(instance), Some(counterpart)) => {
            !instance.is_empty() && !counterpart.is_empty() && expectation_count >= 1
        }
        _ => false,
    }
}

/// Absolute calendar-day distance at most `window_days`. A bad date is outside.
pub fn within_window(a: &str, b: &str, window_days: i64) -> bool {
    if window_days < 0 {
        return false;
    }
    days_apart(a, b).is_some_and(|days| days.abs() <= window_days)
}

pub(crate) fn fault(code: &'static str) -> RecipeFault {
    RecipeFault::new(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_declares_the_slice_and_stays_inside_the_n_sum_cap() {
        let codes: Vec<_> = catalog().iter().map(|recipe| recipe.code).collect();
        assert_eq!(
            codes,
            vec![
                TRANSFER,
                CARD_PAYOFF,
                CARD_PURCHASE,
                REFUND,
                DIVIDEND_INTEREST,
                RECURRING_BILL,
                PAYCHECK,
                MORTGAGE_PAYMENT,
                AMAZON_ORDER,
                AMAZON_REFUND,
                CROSS_ENTITY_CHARGE,
                CROSS_ENTITY_SETTLEMENT,
            ]
        );
        for recipe in catalog() {
            assert_eq!(recipe.version, VERSION);
            assert!(!recipe.definition.is_empty());
            assert!(!recipe.slots.is_empty());
            assert!(recipe.hints.max_participants <= N_SUM_MAX);
            assert!(recipe.hints.max_participants >= 1);
            assert_eq!(recipe.hints.amount_tolerance_minor, 0);
            assert!(contract(recipe.code).is_some());
        }
        assert!(contract(CARD_PAYOFF).unwrap().hints.statement_balance);
        assert!(!contract(TRANSFER).unwrap().hints.statement_balance);
        assert_eq!(contract(TRANSFER).unwrap().hints.window_days, 3);
        assert_eq!(contract(PAYCHECK).unwrap().hints.window_days, 7);
    }

    #[test]
    fn instance_fields_are_both_or_neither() {
        assert!(instance_fields_ok(None, None, 0));
        assert!(!instance_fields_ok(None, None, 1));
        assert!(!instance_fields_ok(
            Some("01ARZ3NDEKTSV4RRFFQ69G0001"),
            None,
            1
        ));
        assert!(instance_fields_ok(
            Some("01ARZ3NDEKTSV4RRFFQ69G0001"),
            Some("01ARZ3NDEKTSV4RRFFQ69G0002"),
            1
        ));
    }

    #[test]
    fn window_is_inclusive_and_rejects_a_bad_date() {
        assert!(within_window("2025-10-15", "2025-10-18", 3));
        assert!(!within_window("2025-10-15", "2025-10-19", 3));
        assert!(within_window("2025-10-18", "2025-10-15", 3));
        assert!(!within_window("not-a-date", "2025-10-15", 3));
    }
}
