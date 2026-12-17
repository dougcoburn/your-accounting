//! Recipe contract, expansion, suggestions, and paycheck compilation (U25, U27, U30, U28).
//!
//! Domain rules in this module take plain values and return plain values.
//! [`apply`] and [`correct`] write through the kernel transaction.
//! Neither reads a feed file, and neither knows which screen called it.

mod apply;
mod contract;
mod correct;
mod expand;
mod model;
mod participant;
mod paycheck;
mod review;
mod suggest;

pub use apply::{commit_recipe, fault_to_error, stage_changeset, AppliedGroup, AppliedRecipe};
pub use contract::{
    catalog, contract, instance_fields_ok, within_window, MatchHints, RecipeContract, Slot,
    SlotKind, AMAZON_ORDER, AMAZON_REFUND, AMAZON_WINDOW_DAYS, CARD_PAYOFF, CARD_PURCHASE,
    CROSS_ENTITY_CHARGE, CROSS_ENTITY_SETTLEMENT, DIVIDEND_INTEREST, MORTGAGE_PAYMENT,
    MORTGAGE_WINDOW_DAYS, N_SUM_MAX, PAYCHECK, PAYCHECK_WINDOW_DAYS, RECURRING_BILL, REFUND,
    REFUND_LINK_WINDOW_DAYS, SETTLEMENT_WINDOW_DAYS, TRANSFER, VERSION,
};
pub use correct::{
    commit_correction, commit_correction_with, replacement_of, CorrectionCommit, CorrectionExtras,
    CorrectionOutcome,
};
pub use expand::{
    add_escrow_disbursements, cohort_net, expand_amazon_order, expand_amazon_refund,
    expand_card_payoff, expand_card_purchase, expand_card_purchase_split, expand_counterpart_half,
    expand_cross_entity_charge, expand_cross_entity_settlement, expand_dividend,
    expand_mortgage_payment, expand_recurring_bill, expand_recurring_bill_split, expand_refund,
    expand_transfer, period_nets, refund_within_cap, AmazonPart, CategoryAccount, DatedAmount,
    EscrowDisbursementPart, Leg, MortgagePart, RefundTarget, SplitPart, ESCROW_DISBURSEMENT_ROLE,
};
pub use model::{
    ChangeSet, HalfClaims, PlanState, PlannedClaimSettlement, PlannedGroup, PlannedHalf,
    PlannedLink, PlannedMember, PlannedPosting, PlannedRefund, RecipeFault,
};
pub use participant::{
    recipes_participant, register_recipe_checks, RefundLink, CHECK_REFUND_CAP, CHECK_UNSEALED,
    PARTICIPANT_ID,
};
pub use paycheck::{
    compile_paycheck, compile_paycheck_stub, gross_to_net_ok, DeferralAccount, DepositAccount,
    PaycheckAccounts,
};
pub use review::{draft_flags, DraftFlags, MemberAmount};
pub use suggest::{suggest, StatementDelta, Suggestion, N_SUM_CANDIDATE_CAP};
