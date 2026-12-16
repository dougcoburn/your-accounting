//! Build a ChangeSet from confirmed legs. Nothing here reads or writes SQLite.

use std::collections::BTreeMap;

use accounting_kernel::v2::Side;

use crate::v2::contract::{
    self, fault, AMAZON_ORDER, AMAZON_REFUND, CARD_PAYOFF, CARD_PURCHASE, CROSS_ENTITY_CHARGE,
    CROSS_ENTITY_SETTLEMENT, DIVIDEND_INTEREST, MORTGAGE_PAYMENT, N_SUM_MAX, RECURRING_BILL,
    REFUND, TRANSFER,
};
use crate::v2::model::{
    postings_balance, ChangeSet, PlanState, PlannedGroup, PlannedLink, PlannedPosting,
    PlannedRefund, RecipeFault,
};

/// One confirmed observation and the ledger account that posts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leg {
    pub observation_id: String,
    pub financial_account_id: String,
    pub ledger_account_id: String,
    pub account_kind: String,
    pub tracking_mode: String,
    pub direction: String,
    pub amount_minor: i64,
    pub currency: String,
    pub occurred_date: String,
}

/// The category the user picked. The kernel still rejects a non-leaf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryAccount {
    pub ledger_account_id: String,
    pub account_type: String,
}

/// A purchase this refund may link. Amounts are minor units the caller already read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundTarget {
    pub purchase_posting_id: String,
    pub purchase_amount_minor: i64,
    pub already_linked_minor: i64,
}

/// One dated category amount. A debit is positive. A contra credit is negative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedAmount {
    pub effective_date: String,
    pub signed_minor: i64,
}

/// Linked refunds cannot pass the purchase (INV-015, AT-018).
pub fn refund_within_cap(purchase_minor: i64, already_linked_minor: i64, next_minor: i64) -> bool {
    next_minor > 0
        && purchase_minor > 0
        && already_linked_minor >= 0
        && already_linked_minor
            .checked_add(next_minor)
            .is_some_and(|sum| sum <= purchase_minor)
}

/// Period totals from category lines. The month is the effective date's `YYYY-MM`.
pub fn period_nets(lines: &[DatedAmount]) -> Option<Vec<(String, i64)>> {
    let mut nets: BTreeMap<String, i64> = BTreeMap::new();
    for line in lines {
        let month = line.effective_date.get(..7)?;
        if month.len() != 7 || month.as_bytes().get(4) != Some(&b'-') {
            return None;
        }
        let entry = nets.entry(month.to_string()).or_insert(0);
        *entry = entry.checked_add(line.signed_minor)?;
    }
    Some(nets.into_iter().collect())
}

/// Purchase amount minus linked refunds. The cohort view of one purchase (AT-017).
pub fn cohort_net(purchase_minor: i64, linked_refund_minor: i64) -> Option<i64> {
    purchase_minor.checked_sub(linked_refund_minor)
}

pub fn expand_transfer(legs: &[Leg]) -> Result<ChangeSet, RecipeFault> {
    expand_pair(TRANSFER, legs, transfer_leg)
}

pub fn expand_card_payoff(legs: &[Leg]) -> Result<ChangeSet, RecipeFault> {
    if legs.len() != 2 {
        return Err(fault("incomplete"));
    }
    expand_pair(CARD_PAYOFF, legs, payoff_leg)
}

pub fn expand_card_purchase(
    leg: &Leg,
    category: &CategoryAccount,
) -> Result<ChangeSet, RecipeFault> {
    expense_outflow(CARD_PURCHASE, leg, category, "credit_card")
}

pub fn expand_recurring_bill(
    leg: &Leg,
    category: &CategoryAccount,
) -> Result<ChangeSet, RecipeFault> {
    if !cash_like(&leg.account_kind) {
        return Err(fault("shape"));
    }
    expense_outflow(RECURRING_BILL, leg, category, &leg.account_kind)
}

pub fn expand_dividend(leg: &Leg, category: &CategoryAccount) -> Result<ChangeSet, RecipeFault> {
    if leg.direction != "inflow" || !income_account(&leg.account_kind) || !transparent(leg) {
        return Err(fault("shape"));
    }
    if category.account_type != "income" {
        return Err(fault("shape"));
    }
    let postings = vec![
        posting(
            &leg.ledger_account_id,
            &leg.currency,
            Side::Debit,
            leg.amount_minor,
        )?,
        posting(
            &category.ledger_account_id,
            &leg.currency,
            Side::Credit,
            leg.amount_minor,
        )?,
    ];
    single(DIVIDEND_INTEREST, leg, postings, 0, None)
}

pub fn expand_refund(
    leg: &Leg,
    category: &CategoryAccount,
    link: Option<&RefundTarget>,
) -> Result<ChangeSet, RecipeFault> {
    if leg.direction != "inflow" || !transparent(leg) {
        return Err(fault("shape"));
    }
    if !matches!(
        leg.account_kind.as_str(),
        "credit_card" | "checking" | "savings" | "cash"
    ) {
        return Err(fault("shape"));
    }
    if category.account_type != "expense" {
        return Err(fault("shape"));
    }
    let refund = match link {
        Some(target) => {
            if !refund_within_cap(
                target.purchase_amount_minor,
                target.already_linked_minor,
                leg.amount_minor,
            ) {
                return Err(fault("refund_cap"));
            }
            if target.purchase_posting_id.is_empty() {
                return Err(fault("shape"));
            }
            Some(PlannedRefund {
                line_index: 1,
                purchase_posting_id: target.purchase_posting_id.clone(),
                amount_minor: leg.amount_minor,
                purchase_amount_minor: target.purchase_amount_minor,
                already_linked_minor: target.already_linked_minor,
            })
        }
        None => None,
    };
    let postings = vec![
        posting(
            &leg.ledger_account_id,
            &leg.currency,
            Side::Debit,
            leg.amount_minor,
        )?,
        posting(
            &category.ledger_account_id,
            &leg.currency,
            Side::Credit,
            leg.amount_minor,
        )?,
    ];
    single(REFUND, leg, postings, 0, refund)
}

/// One category share of a split outflow. Shares sum to the leg exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPart {
    pub category: CategoryAccount,
    pub amount_minor: i64,
}

/// A card purchase split across categories: one debit per part, one card credit.
pub fn expand_card_purchase_split(
    leg: &Leg,
    parts: &[SplitPart],
) -> Result<ChangeSet, RecipeFault> {
    split_outflow(CARD_PURCHASE, leg, parts, "credit_card")
}

/// A recurring bill split across categories: one debit per part, one cash credit.
pub fn expand_recurring_bill_split(
    leg: &Leg,
    parts: &[SplitPart],
) -> Result<ChangeSet, RecipeFault> {
    if !cash_like(&leg.account_kind) {
        return Err(fault("shape"));
    }
    split_outflow(RECURRING_BILL, leg, parts, &leg.account_kind)
}

/// One debit line of a mortgage payment: principal (the loan's liability
/// ledger), interest, escrow or a late fee, or a leg the reviewer added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MortgagePart {
    pub ledger_account_id: String,
    pub amount_minor: i64,
}

/// A mortgage payment: one debit per part, one cash credit. The parts must
/// sum exactly to the outflow (integer cents), else unbalanced.
pub fn expand_mortgage_payment(
    leg: &Leg,
    parts: &[MortgagePart],
) -> Result<ChangeSet, RecipeFault> {
    if leg.direction != "outflow" || !cash_like(&leg.account_kind) || !transparent(leg) {
        return Err(fault("shape"));
    }
    if parts.is_empty() {
        return Err(fault("shape"));
    }
    let total = parts
        .iter()
        .try_fold(0i64, |sum, part| sum.checked_add(part.amount_minor))
        .ok_or_else(|| fault("shape"))?;
    if total != leg.amount_minor {
        return Err(fault("unbalanced"));
    }
    let mut postings = Vec::with_capacity(parts.len() + 1);
    for part in parts {
        postings.push(posting(
            &part.ledger_account_id,
            &leg.currency,
            Side::Debit,
            part.amount_minor,
        )?);
    }
    postings.push(posting(
        &leg.ledger_account_id,
        &leg.currency,
        Side::Credit,
        leg.amount_minor,
    )?);
    single(MORTGAGE_PAYMENT, leg, postings, parts.len(), None)
}

/// One disbursement the servicer paid out of escrow: debit an expense, credit
/// the escrow asset. It is its own journal entry, dated when it was paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscrowDisbursementPart {
    pub date: String,
    pub expense_account_id: String,
    pub escrow_account_id: String,
    pub currency: String,
    pub amount_minor: i64,
}

/// Add one balanced journal entry per escrow disbursement to a mortgage
/// payment's change set, so they commit atomically with it. The payment's own
/// legs are untouched. An empty list returns the set as it was. Pure.
pub fn add_escrow_disbursements(
    mut set: ChangeSet,
    items: &[EscrowDisbursementPart],
) -> Result<ChangeSet, RecipeFault> {
    if set.recipe_id != MORTGAGE_PAYMENT {
        return Err(fault("shape"));
    }
    for item in items {
        if item.date.len() != 10
            || item.expense_account_id == item.escrow_account_id
            || item.amount_minor <= 0
        {
            return Err(fault("shape"));
        }
        let postings = vec![
            posting(
                &item.expense_account_id,
                &item.currency,
                Side::Debit,
                item.amount_minor,
            )?,
            posting(
                &item.escrow_account_id,
                &item.currency,
                Side::Credit,
                item.amount_minor,
            )?,
        ];
        if !postings_balance(&postings) {
            return Err(fault("unbalanced"));
        }
        set.groups.push(PlannedGroup {
            role: ESCROW_DISBURSEMENT_ROLE.to_string(),
            state: PlanState::Reconcile,
            effective_date: item.date.clone(),
            description: ESCROW_DISBURSEMENT_ROLE.to_string(),
            postings,
            links: Vec::new(),
            refund: None,
            members: Vec::new(),
        });
    }
    Ok(set)
}

/// Role and description of a disbursement group inside a mortgage change set.
pub const ESCROW_DISBURSEMENT_ROLE: &str = "escrow_disbursement";

/// One category leg of an Amazon charge or refund: the ledger account and amount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmazonPart {
    pub ledger_account_id: String,
    pub amount_minor: i64,
    /// Set on a due-from or due-to line: the other entity's party (ADR 0013).
    pub party_id: Option<String>,
}

/// Amazon charges paid by one or more card or bank outflows (n:1 or 1:n):
/// one debit per leg, one credit per outflow, each credit linked to its
/// observation. The legs must sum exactly to the outflows.
pub fn expand_amazon_order(
    outflows: &[Leg],
    parts: &[AmazonPart],
) -> Result<ChangeSet, RecipeFault> {
    amazon_lines(AMAZON_ORDER, "outflow", outflows, parts)
}

/// An Amazon refund: one debit per inflow (linked), one credit per leg back
/// to the refunded item's category. The legs must sum exactly to the inflows.
pub fn expand_amazon_refund(
    inflows: &[Leg],
    parts: &[AmazonPart],
) -> Result<ChangeSet, RecipeFault> {
    amazon_lines(AMAZON_REFUND, "inflow", inflows, parts)
}

/// A card or bank line (outflow, or an inflow refunding one) that is wholly
/// or partly another entity's: one part per own category and one due-from
/// (outflow) or due-to (inflow) part with the other entity's party. The parts
/// sum exactly to the line. This is the paying entity's half.
pub fn expand_cross_entity_charge(
    lines: &[Leg],
    parts: &[AmazonPart],
) -> Result<ChangeSet, RecipeFault> {
    let Some(first) = lines.first() else {
        return Err(fault("shape"));
    };
    if parts.iter().filter(|p| p.party_id.is_some()).count() != 1 {
        return Err(fault("shape"));
    }
    let direction = first.direction.clone();
    if direction != "outflow" && direction != "inflow" {
        return Err(fault("shape"));
    }
    amazon_lines(CROSS_ENTITY_CHARGE, &direction, lines, parts)
}

/// The other entity's half of a charge: no observation. For an outflow the
/// paying entity made, the categories are debited and the due-to part (with
/// the paying entity's party) credited; for an inflow, the reverse.
pub fn expand_counterpart_half(
    code: &'static str,
    effective_date: &str,
    currency: &str,
    outflow: bool,
    categories: &[AmazonPart],
    inter: &AmazonPart,
) -> Result<ChangeSet, RecipeFault> {
    if categories.is_empty()
        || categories.iter().any(|p| p.party_id.is_some())
        || inter.party_id.is_none()
    {
        return Err(fault("shape"));
    }
    let total = categories
        .iter()
        .try_fold(0i64, |acc, p| acc.checked_add(p.amount_minor))
        .ok_or_else(|| fault("shape"))?;
    if total != inter.amount_minor {
        return Err(fault("unbalanced"));
    }
    let (category_side, inter_side) = if outflow {
        (Side::Debit, Side::Credit)
    } else {
        (Side::Credit, Side::Debit)
    };
    let mut postings = Vec::with_capacity(categories.len() + 1);
    for part in categories {
        postings.push(posting(
            &part.ledger_account_id,
            currency,
            category_side,
            part.amount_minor,
        )?);
    }
    let mut line = posting(
        &inter.ledger_account_id,
        currency,
        inter_side,
        inter.amount_minor,
    )?;
    line.party_id = inter.party_id.clone();
    postings.push(line);
    if !postings_balance(&postings) {
        return Err(fault("unbalanced"));
    }
    Ok(one(
        code,
        effective_date.to_string(),
        code,
        postings,
        Vec::new(),
        None,
    ))
}

/// One half of a reimbursement: the debtor's bank outflow debits its due-to
/// account, or the creditor's bank inflow credits its due-from account. The
/// due part carries the other entity's party and equals the line.
pub fn expand_cross_entity_settlement(
    line: &Leg,
    due: &AmazonPart,
) -> Result<ChangeSet, RecipeFault> {
    if !cash_like(&line.account_kind)
        || !transparent(line)
        || line.amount_minor <= 0
        || due.party_id.is_none()
    {
        return Err(fault("shape"));
    }
    if due.amount_minor != line.amount_minor {
        return Err(fault("unbalanced"));
    }
    let (due_side, line_side) = match line.direction.as_str() {
        "outflow" => (Side::Debit, Side::Credit),
        "inflow" => (Side::Credit, Side::Debit),
        _ => return Err(fault("shape")),
    };
    let mut due_line = posting(
        &due.ledger_account_id,
        &line.currency,
        due_side,
        due.amount_minor,
    )?;
    due_line.party_id = due.party_id.clone();
    let postings = vec![
        due_line,
        posting(
            &line.ledger_account_id,
            &line.currency,
            line_side,
            line.amount_minor,
        )?,
    ];
    let links = vec![PlannedLink {
        line_index: 1,
        observation_id: line.observation_id.clone(),
    }];
    Ok(one(
        CROSS_ENTITY_SETTLEMENT,
        line.occurred_date.clone(),
        CROSS_ENTITY_SETTLEMENT,
        postings,
        links,
        None,
    ))
}

fn amazon_lines(
    code: &'static str,
    direction: &str,
    legs: &[Leg],
    parts: &[AmazonPart],
) -> Result<ChangeSet, RecipeFault> {
    let Some(first) = legs.first() else {
        return Err(fault("shape"));
    };
    if legs.len() > N_SUM_MAX || parts.is_empty() {
        return Err(fault("shape"));
    }
    for leg in legs {
        let kind_ok = leg.account_kind == "credit_card" || cash_like(&leg.account_kind);
        if leg.direction != direction
            || !kind_ok
            || !transparent(leg)
            || leg.currency != first.currency
            || leg.amount_minor <= 0
        {
            return Err(fault("shape"));
        }
    }
    let legs_total = legs
        .iter()
        .try_fold(0i64, |acc, l| acc.checked_add(l.amount_minor))
        .ok_or_else(|| fault("shape"))?;
    let parts_total = parts
        .iter()
        .try_fold(0i64, |acc, p| acc.checked_add(p.amount_minor))
        .ok_or_else(|| fault("shape"))?;
    if legs_total != parts_total {
        return Err(fault("unbalanced"));
    }
    let (part_side, leg_side) = if direction == "outflow" {
        (Side::Debit, Side::Credit)
    } else {
        (Side::Credit, Side::Debit)
    };
    let mut postings = Vec::with_capacity(parts.len() + legs.len());
    for part in parts {
        let mut line = posting(
            &part.ledger_account_id,
            &first.currency,
            part_side,
            part.amount_minor,
        )?;
        line.party_id = part.party_id.clone();
        postings.push(line);
    }
    let mut links = Vec::with_capacity(legs.len());
    for leg in legs {
        links.push(PlannedLink {
            line_index: postings.len(),
            observation_id: leg.observation_id.clone(),
        });
        postings.push(posting(
            &leg.ledger_account_id,
            &leg.currency,
            leg_side,
            leg.amount_minor,
        )?);
    }
    if !postings_balance(&postings) {
        return Err(fault("unbalanced"));
    }
    Ok(one(code, earliest(legs), code, postings, links, None))
}

fn split_outflow(
    code: &'static str,
    leg: &Leg,
    parts: &[SplitPart],
    kind: &str,
) -> Result<ChangeSet, RecipeFault> {
    if leg.direction != "outflow" || leg.account_kind != kind || !transparent(leg) {
        return Err(fault("shape"));
    }
    if parts.len() < 2
        || parts
            .iter()
            .any(|part| part.category.account_type != "expense")
    {
        return Err(fault("shape"));
    }
    let total = parts
        .iter()
        .try_fold(0i64, |sum, part| sum.checked_add(part.amount_minor))
        .ok_or_else(|| fault("shape"))?;
    if total != leg.amount_minor {
        return Err(fault("unbalanced"));
    }
    let mut postings = Vec::with_capacity(parts.len() + 1);
    for part in parts {
        postings.push(posting(
            &part.category.ledger_account_id,
            &leg.currency,
            Side::Debit,
            part.amount_minor,
        )?);
    }
    postings.push(posting(
        &leg.ledger_account_id,
        &leg.currency,
        Side::Credit,
        leg.amount_minor,
    )?);
    single(code, leg, postings, parts.len(), None)
}

fn expense_outflow(
    code: &'static str,
    leg: &Leg,
    category: &CategoryAccount,
    kind: &str,
) -> Result<ChangeSet, RecipeFault> {
    if leg.direction != "outflow" || leg.account_kind != kind || !transparent(leg) {
        return Err(fault("shape"));
    }
    if category.account_type != "expense" {
        return Err(fault("shape"));
    }
    let postings = vec![
        posting(
            &category.ledger_account_id,
            &leg.currency,
            Side::Debit,
            leg.amount_minor,
        )?,
        posting(
            &leg.ledger_account_id,
            &leg.currency,
            Side::Credit,
            leg.amount_minor,
        )?,
    ];
    single(code, leg, postings, 1, None)
}

fn expand_pair(
    code: &'static str,
    legs: &[Leg],
    shape: fn(&Leg, &Leg) -> bool,
) -> Result<ChangeSet, RecipeFault> {
    let hints = contract::contract(code).ok_or(fault("shape"))?.hints;
    if legs.len() < 2 || legs.len() > hints.max_participants {
        return Err(fault("incomplete"));
    }
    let outflow = &legs[0];
    if outflow.direction != "outflow" || !transparent(outflow) {
        return Err(fault("shape"));
    }
    let mut inflow_total = 0i64;
    for inflow in &legs[1..] {
        if !shape(outflow, inflow) || !transparent(inflow) || inflow.direction != "inflow" {
            return Err(fault("shape"));
        }
        if inflow.currency != outflow.currency
            || inflow.financial_account_id == outflow.financial_account_id
        {
            return Err(fault("shape"));
        }
        if !contract::within_window(
            &outflow.occurred_date,
            &inflow.occurred_date,
            hints.window_days,
        ) {
            return Err(fault("window"));
        }
        inflow_total = inflow_total
            .checked_add(inflow.amount_minor)
            .ok_or(fault("shape"))?;
    }
    if inflow_total != outflow.amount_minor {
        return Err(fault("shape"));
    }
    let mut seen = vec![outflow.observation_id.as_str()];
    for inflow in &legs[1..] {
        if seen.contains(&inflow.observation_id.as_str()) {
            return Err(fault("shape"));
        }
        seen.push(inflow.observation_id.as_str());
    }
    let mut postings = vec![posting(
        &outflow.ledger_account_id,
        &outflow.currency,
        Side::Credit,
        outflow.amount_minor,
    )?];
    let mut links = vec![PlannedLink {
        line_index: 0,
        observation_id: outflow.observation_id.clone(),
    }];
    for (index, inflow) in legs[1..].iter().enumerate() {
        postings.push(posting(
            &inflow.ledger_account_id,
            &inflow.currency,
            Side::Debit,
            inflow.amount_minor,
        )?);
        links.push(PlannedLink {
            line_index: index + 1,
            observation_id: inflow.observation_id.clone(),
        });
    }
    if !postings_balance(&postings) {
        return Err(fault("unbalanced"));
    }
    Ok(one(code, earliest(legs), code, postings, links, None))
}

fn transfer_leg(outflow: &Leg, inflow: &Leg) -> bool {
    transfer_asset(&outflow.account_kind) && transfer_asset(&inflow.account_kind)
}

fn payoff_leg(outflow: &Leg, inflow: &Leg) -> bool {
    cash_like(&outflow.account_kind) && inflow.account_kind == "credit_card"
}

fn single(
    code: &'static str,
    leg: &Leg,
    postings: Vec<PlannedPosting>,
    link_at: usize,
    refund: Option<PlannedRefund>,
) -> Result<ChangeSet, RecipeFault> {
    if leg.amount_minor <= 0 {
        return Err(fault("shape"));
    }
    if !postings_balance(&postings) {
        return Err(fault("unbalanced"));
    }
    Ok(one(
        code,
        leg.occurred_date.clone(),
        code,
        postings,
        vec![PlannedLink {
            line_index: link_at,
            observation_id: leg.observation_id.clone(),
        }],
        refund,
    ))
}

fn one(
    code: &'static str,
    date: String,
    description: &'static str,
    postings: Vec<PlannedPosting>,
    links: Vec<PlannedLink>,
    refund: Option<PlannedRefund>,
) -> ChangeSet {
    ChangeSet {
        recipe_id: code,
        recipe_version: contract::VERSION,
        settlement_instance_id: None,
        half: None,
        groups: vec![PlannedGroup {
            role: code.to_string(),
            state: PlanState::Reconcile,
            effective_date: date,
            description: description.to_string(),
            postings,
            links,
            refund,
            members: Vec::new(),
        }],
    }
}

fn posting(
    ledger_account_id: &str,
    currency: &str,
    side: Side,
    amount_minor: i64,
) -> Result<PlannedPosting, RecipeFault> {
    if ledger_account_id.is_empty() || amount_minor <= 0 || currency.len() != 3 {
        return Err(fault("shape"));
    }
    Ok(PlannedPosting {
        ledger_account_id: ledger_account_id.to_string(),
        currency: currency.to_string(),
        side,
        amount_minor,
        party_id: None,
    })
}

fn earliest(legs: &[Leg]) -> String {
    legs.iter()
        .map(|leg| leg.occurred_date.as_str())
        .min()
        .unwrap_or("")
        .to_string()
}

fn transparent(leg: &Leg) -> bool {
    leg.tracking_mode == "transparent"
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

#[cfg(test)]
mod tests {
    use super::*;

    fn leg(id: &str, account: &str, kind: &str, direction: &str, amount: i64, date: &str) -> Leg {
        Leg {
            observation_id: id.to_string(),
            financial_account_id: account.to_string(),
            ledger_account_id: format!("ledger-{account}"),
            account_kind: kind.to_string(),
            tracking_mode: "transparent".to_string(),
            direction: direction.to_string(),
            amount_minor: amount,
            currency: "USD".to_string(),
            occurred_date: date.to_string(),
        }
    }

    fn expense() -> CategoryAccount {
        CategoryAccount {
            ledger_account_id: "groceries".to_string(),
            account_type: "expense".to_string(),
        }
    }

    #[test]
    fn transfer_of_five_hundred_has_no_category_posting() {
        let set = expand_transfer(&[
            leg(
                "out",
                "checking",
                "checking",
                "outflow",
                50_000,
                "2025-10-15",
            ),
            leg("inn", "card", "credit_card", "inflow", 50_000, "2025-10-16"),
        ]);
        assert!(set.is_err());
        let set = expand_card_payoff(&[
            leg(
                "out",
                "checking",
                "checking",
                "outflow",
                50_000,
                "2025-10-15",
            ),
            leg("inn", "card", "credit_card", "inflow", 50_000, "2025-10-16"),
        ])
        .expect("payoff");
        assert!(set.settlement_instance_id.is_none());
        let group = &set.groups[0];
        assert!(group
            .postings
            .iter()
            .all(|posting| posting.ledger_account_id.starts_with("ledger-")));
        assert!(postings_balance(&group.postings));
    }

    #[test]
    fn n_sum_transfer_balances_and_a_fifth_part_does_not() {
        let set = expand_transfer(&[
            leg("out", "checking", "checking", "outflow", 60, "2025-10-01"),
            leg("a", "broker", "brokerage", "inflow", 10, "2025-10-01"),
            leg("b", "broker", "brokerage", "inflow", 20, "2025-10-02"),
            leg("c", "savings", "savings", "inflow", 30, "2025-10-03"),
        ])
        .expect("transfer");
        assert_eq!(set.groups[0].links.len(), 4);
        assert!(expand_transfer(&[
            leg("out", "checking", "checking", "outflow", 100, "2025-10-01"),
            leg("a", "broker", "brokerage", "inflow", 20, "2025-10-01"),
            leg("b", "broker", "brokerage", "inflow", 20, "2025-10-01"),
            leg("c", "broker", "brokerage", "inflow", 20, "2025-10-01"),
            leg("d", "broker", "brokerage", "inflow", 20, "2025-10-01"),
            leg("e", "broker", "brokerage", "inflow", 20, "2025-10-01"),
        ])
        .is_err());
    }

    #[test]
    fn refund_cap_rejects_the_excess_and_a_linked_hundred_fits() {
        let purchase = RefundTarget {
            purchase_posting_id: "post-1".to_string(),
            purchase_amount_minor: 10_000,
            already_linked_minor: 0,
        };
        let card = leg(
            "back",
            "card",
            "credit_card",
            "inflow",
            11_000,
            "2025-10-02",
        );
        assert_eq!(
            expand_refund(&card, &expense(), Some(&purchase))
                .unwrap_err()
                .code,
            "refund_cap"
        );
        let card = leg(
            "back",
            "card",
            "credit_card",
            "inflow",
            10_000,
            "2025-10-02",
        );
        let set = expand_refund(&card, &expense(), Some(&purchase)).expect("refund");
        assert_eq!(set.groups[0].refund.as_ref().unwrap().line_index, 1);
        assert_eq!(set.groups[0].postings[1].side, Side::Credit);
        let alone = expand_refund(&card, &expense(), None).expect("standalone");
        assert!(alone.groups[0].refund.is_none());
    }

    #[test]
    fn period_and_cohort_split_september_from_october() {
        let periods = period_nets(&[
            DatedAmount {
                effective_date: "2025-09-12".to_string(),
                signed_minor: 10_000,
            },
            DatedAmount {
                effective_date: "2025-10-03".to_string(),
                signed_minor: -10_000,
            },
        ])
        .expect("periods");
        assert_eq!(
            periods,
            vec![
                ("2025-09".to_string(), 10_000),
                ("2025-10".to_string(), -10_000)
            ]
        );
        assert_eq!(cohort_net(10_000, 10_000), Some(0));
    }

    #[test]
    fn purchase_debits_the_category_and_credits_the_card() {
        let set = expand_card_purchase(
            &leg(
                "buy",
                "card",
                "credit_card",
                "outflow",
                10_000,
                "2025-09-12",
            ),
            &expense(),
        )
        .expect("purchase");
        let postings = &set.groups[0].postings;
        assert_eq!(postings[0].side, Side::Debit);
        assert_eq!(postings[0].ledger_account_id, "groceries");
        assert_eq!(postings[1].side, Side::Credit);
        assert_eq!(set.groups[0].links[0].line_index, 1);
    }

    fn part(account: &str, amount_minor: i64) -> SplitPart {
        SplitPart {
            category: CategoryAccount {
                ledger_account_id: account.to_string(),
                account_type: "expense".to_string(),
            },
            amount_minor,
        }
    }

    #[test]
    fn split_card_purchase_posts_one_debit_per_part_and_links_the_card_line() {
        let card = leg(
            "obs-card",
            "card",
            "credit_card",
            "outflow",
            9_000,
            "2025-10-10",
        );
        let parts = [
            part("apparel", 5_000),
            part("gifts", 2_500),
            part("household", 1_500),
        ];
        let set = expand_card_purchase_split(&card, &parts).expect("split");
        let group = &set.groups[0];
        assert_eq!(group.role, CARD_PURCHASE);
        assert_eq!(group.postings.len(), 4);
        assert_eq!(group.postings[0].ledger_account_id, "apparel");
        assert_eq!(group.postings[2].amount_minor, 1_500);
        assert_eq!(group.postings[3].side, Side::Credit);
        assert_eq!(group.postings[3].amount_minor, 9_000);
        assert_eq!(group.links[0].line_index, 3);
        assert_eq!(group.links[0].observation_id, "obs-card");
    }

    #[test]
    fn split_refuses_a_partial_sum_one_part_or_a_non_expense() {
        let card = leg(
            "obs-card",
            "card",
            "credit_card",
            "outflow",
            9_000,
            "2025-10-10",
        );
        let short = [part("apparel", 5_000), part("gifts", 2_500)];
        assert_eq!(
            expand_card_purchase_split(&card, &short).unwrap_err(),
            fault("unbalanced")
        );
        assert_eq!(
            expand_card_purchase_split(&card, &[part("apparel", 9_000)]).unwrap_err(),
            fault("shape")
        );
        let mut income = part("salary", 4_000);
        income.category.account_type = "income".into();
        assert_eq!(
            expand_card_purchase_split(&card, &[part("apparel", 5_000), income]).unwrap_err(),
            fault("shape")
        );
        let cash = leg(
            "obs-cash",
            "chk",
            "checking",
            "outflow",
            9_000,
            "2025-10-10",
        );
        assert!(expand_recurring_bill_split(&cash, &[part("a", 4_000), part("b", 5_000)]).is_ok());
        assert_eq!(
            expand_card_purchase_split(&cash, &[part("a", 4_000), part("b", 5_000)]).unwrap_err(),
            fault("shape")
        );
    }

    #[test]
    fn a_mortgage_payment_posts_one_debit_per_leg_and_must_balance() {
        let cash = leg("o1", "chk", "checking", "outflow", 245_000, "2025-10-01");
        let parts = [
            MortgagePart {
                ledger_account_id: "loan".into(),
                amount_minor: 61_240,
            },
            MortgagePart {
                ledger_account_id: "interest".into(),
                amount_minor: 138_810,
            },
            MortgagePart {
                ledger_account_id: "escrow".into(),
                amount_minor: 44_950,
            },
        ];
        let set = expand_mortgage_payment(&cash, &parts).expect("mortgage");
        assert_eq!(set.recipe_id, MORTGAGE_PAYMENT);
        let group = &set.groups[0];
        assert_eq!(group.postings.len(), 4);
        assert_eq!(group.links[0].line_index, 3);
        assert_eq!(group.postings[3].side, Side::Credit);
        assert_eq!(group.postings[3].ledger_account_id, "ledger-chk");
        let short = &parts[..2];
        assert_eq!(
            expand_mortgage_payment(&cash, short).unwrap_err().code,
            "unbalanced"
        );
        assert_eq!(
            expand_mortgage_payment(&cash, &[]).unwrap_err().code,
            "shape"
        );
        let card = leg(
            "o2",
            "card",
            "credit_card",
            "outflow",
            245_000,
            "2025-10-01",
        );
        assert_eq!(
            expand_mortgage_payment(&card, &parts).unwrap_err().code,
            "shape"
        );
    }

    #[test]
    fn escrow_disbursements_are_their_own_balanced_entries_on_the_payment_set() {
        let cash = leg("o1", "chk", "checking", "outflow", 245_000, "2025-10-01");
        let parts = [
            MortgagePart {
                ledger_account_id: "loan".into(),
                amount_minor: 200_050,
            },
            MortgagePart {
                ledger_account_id: "interest".into(),
                amount_minor: 44_950,
            },
        ];
        let base = expand_mortgage_payment(&cash, &parts).expect("mortgage");
        let item = |amount: i64, expense: &str| EscrowDisbursementPart {
            date: "2025-10-15".into(),
            expense_account_id: expense.into(),
            escrow_account_id: "escrow".into(),
            currency: "USD".into(),
            amount_minor: amount,
        };
        assert_eq!(
            add_escrow_disbursements(base.clone(), &[]).unwrap(),
            base,
            "no disbursements changes nothing"
        );
        let set = add_escrow_disbursements(
            base.clone(),
            &[item(120_000, "tax"), item(80_000, "hazard")],
        )
        .expect("disbursements");
        assert_eq!(set.groups.len(), 3);
        assert_eq!(set.groups[0], base.groups[0], "payment legs are untouched");
        for group in &set.groups[1..] {
            assert_eq!(group.postings.len(), 2);
            assert!(group.links.is_empty());
            assert_eq!(group.effective_date, "2025-10-15");
            assert!(postings_balance(&group.postings));
            assert_eq!(group.postings[1].side, Side::Credit);
            assert_eq!(group.postings[1].ledger_account_id, "escrow");
        }
        assert_eq!(set.groups[1].postings[0].ledger_account_id, "tax");
        assert_eq!(set.groups[2].postings[0].ledger_account_id, "hazard");
        for bad in [
            item(0, "tax"),
            item(-5, "tax"),
            item(100, "escrow"),
            EscrowDisbursementPart {
                date: "soon".into(),
                ..item(100, "tax")
            },
        ] {
            assert_eq!(
                add_escrow_disbursements(base.clone(), &[bad])
                    .unwrap_err()
                    .code,
                "shape"
            );
        }
    }

    #[test]
    fn an_amazon_order_debits_each_leg_and_credits_each_card_line() {
        let a = leg("o1", "card", "credit_card", "outflow", 4_000, "2025-10-13");
        let b = leg("o2", "card", "credit_card", "outflow", 2_480, "2025-10-14");
        let parts = [
            AmazonPart {
                ledger_account_id: "home".into(),
                amount_minor: 5_000,
                party_id: None,
            },
            AmazonPart {
                ledger_account_id: "books".into(),
                amount_minor: 1_480,
                party_id: None,
            },
        ];
        let set = expand_amazon_order(&[a.clone(), b.clone()], &parts).expect("order");
        assert_eq!(set.recipe_id, AMAZON_ORDER);
        let group = &set.groups[0];
        assert_eq!(group.effective_date, "2025-10-13");
        assert_eq!(group.postings.len(), 4);
        assert!(postings_balance(&group.postings));
        assert_eq!(group.postings[0].side, Side::Debit);
        assert_eq!(group.postings[2].side, Side::Credit);
        let links: Vec<(usize, &str)> = group
            .links
            .iter()
            .map(|l| (l.line_index, l.observation_id.as_str()))
            .collect();
        assert_eq!(links, vec![(2, "o1"), (3, "o2")]);
        // The legs must sum to the card lines exactly.
        assert_eq!(
            expand_amazon_order(std::slice::from_ref(&a), &parts)
                .unwrap_err()
                .code,
            "unbalanced"
        );
        assert_eq!(expand_amazon_order(&[], &parts).unwrap_err().code, "shape");
        assert_eq!(
            expand_amazon_order(std::slice::from_ref(&a), &[])
                .unwrap_err()
                .code,
            "shape"
        );
        // A refund runs the other way: card debit, category credit.
        let back = leg("o3", "card", "credit_card", "inflow", 1_944, "2025-10-27");
        let refund = expand_amazon_refund(
            &[back],
            &[AmazonPart {
                ledger_account_id: "home".into(),
                amount_minor: 1_944,
                party_id: None,
            }],
        )
        .expect("refund");
        assert_eq!(refund.recipe_id, AMAZON_REFUND);
        assert_eq!(refund.groups[0].postings[0].side, Side::Credit);
        assert_eq!(refund.groups[0].postings[1].side, Side::Debit);
        assert_eq!(refund.groups[0].links[0].line_index, 1);
        // An outflow is not a refund.
        assert_eq!(
            expand_amazon_refund(&[a], &parts[..1]).unwrap_err().code,
            "shape"
        );
    }

    fn line(id: &str, kind: &str, direction: &str, amount: i64) -> Leg {
        Leg {
            observation_id: id.to_string(),
            financial_account_id: "fin".to_string(),
            ledger_account_id: format!("{kind}-ledger"),
            account_kind: kind.to_string(),
            tracking_mode: "transparent".to_string(),
            direction: direction.to_string(),
            amount_minor: amount,
            currency: "USD".to_string(),
            occurred_date: "2025-10-14".to_string(),
        }
    }

    fn xpart(ledger: &str, amount: i64, party: Option<&str>) -> AmazonPart {
        AmazonPart {
            ledger_account_id: ledger.to_string(),
            amount_minor: amount,
            party_id: party.map(str::to_string),
        }
    }

    #[test]
    fn a_cross_entity_charge_splits_the_line_into_own_and_due_from_parts() {
        let card = line("card", "credit_card", "outflow", 9_000);
        let set = expand_cross_entity_charge(
            std::slice::from_ref(&card),
            &[
                xpart("supplies", 2_500, None),
                xpart("due-from", 6_500, Some("party")),
            ],
        )
        .expect("charge");
        assert_eq!(set.recipe_id, CROSS_ENTITY_CHARGE);
        let lines = &set.groups[0].postings;
        assert_eq!(lines[1].party_id.as_deref(), Some("party"));
        assert_eq!(lines[1].side, Side::Debit);
        assert_eq!(lines[2].side, Side::Credit);
        assert_eq!(set.groups[0].links[0].line_index, 2);
        // Exactly one due part; the parts sum to the line.
        assert!(expand_cross_entity_charge(
            std::slice::from_ref(&card),
            &[xpart("supplies", 9_000, None)]
        )
        .is_err());
        assert_eq!(
            expand_cross_entity_charge(
                std::slice::from_ref(&card),
                &[xpart("due-from", 8_999, Some("party"))]
            )
            .expect_err("sum")
            .code,
            "unbalanced"
        );
        // A refund inflow credits the due-to part.
        let refund = expand_cross_entity_charge(
            &[line("card", "credit_card", "inflow", 400)],
            &[xpart("due-to", 400, Some("party"))],
        )
        .expect("refund");
        assert_eq!(refund.groups[0].postings[0].side, Side::Credit);
    }

    #[test]
    fn the_counterpart_half_mirrors_the_due_line_without_an_observation() {
        let half = expand_counterpart_half(
            CROSS_ENTITY_CHARGE,
            "2025-10-14",
            "USD",
            true,
            &[
                xpart("repairs", 4_000, None),
                xpart("supplies", 2_500, None),
            ],
            &xpart("due-to", 6_500, Some("home-party")),
        )
        .expect("half");
        let group = &half.groups[0];
        assert!(group.links.is_empty());
        assert_eq!(group.postings[0].side, Side::Debit);
        assert_eq!(group.postings[2].side, Side::Credit);
        assert_eq!(group.postings[2].party_id.as_deref(), Some("home-party"));
        let refund = expand_counterpart_half(
            AMAZON_REFUND,
            "2025-10-14",
            "USD",
            false,
            &[xpart("supplies", 400, None)],
            &xpart("due-from", 400, Some("home-party")),
        )
        .expect("refund half");
        assert_eq!(refund.groups[0].postings[1].side, Side::Debit);
        assert!(expand_counterpart_half(
            CROSS_ENTITY_CHARGE,
            "2025-10-14",
            "USD",
            true,
            &[xpart("supplies", 400, None)],
            &xpart("due-to", 401, Some("home-party")),
        )
        .is_err());
    }

    #[test]
    fn a_settlement_half_moves_cash_against_the_due_account() {
        let out = expand_cross_entity_settlement(
            &line("bank", "checking", "outflow", 7_000),
            &xpart("due-to", 7_000, Some("creditor")),
        )
        .expect("debtor half");
        assert_eq!(out.recipe_id, CROSS_ENTITY_SETTLEMENT);
        assert_eq!(out.groups[0].postings[0].side, Side::Debit);
        assert_eq!(out.groups[0].links[0].line_index, 1);
        let inflow = expand_cross_entity_settlement(
            &line("bank", "savings", "inflow", 7_000),
            &xpart("due-from", 7_000, Some("debtor")),
        )
        .expect("creditor half");
        assert_eq!(inflow.groups[0].postings[0].side, Side::Credit);
        assert!(expand_cross_entity_settlement(
            &line("card", "credit_card", "outflow", 7_000),
            &xpart("due-to", 7_000, Some("creditor")),
        )
        .is_err());
        assert!(expand_cross_entity_settlement(
            &line("bank", "checking", "outflow", 7_000),
            &xpart("due-to", 7_000, None),
        )
        .is_err());
    }
}
