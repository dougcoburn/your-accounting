//! Review page operations (slice 7: U37 part, U36 shared service functions).
//!
//! One module for ya serve and any later screen or command. It builds the
//! review board from the worklist read model, computes evidence tiers and
//! flags, previews a journal, and runs Commit, Clear recipe, Add category and
//! the Commit run. Domain checks stay in the kernel and accounting-recipes:
//! every write goes through commit_recipe / stage_changeset, dissolve_group,
//! or crate::correct. Nothing here renders HTML or logs.
//!
//! Tier (UX H3): T1 saved rule and every declared Match hint, T2 every declared
//! Match hint, T3 some, T4 no suggestion (the Unassigned lane). A recipe with a
//! Category slot declares a "category" hint that only a saved rule or a mapped
//! category can supply, so a category recipe is at most T3 until saved rules
//! exist (plan section 5). Monarch hints are evidence on the Why line and never
//! set the tier alone.
//!
//! ReviewInputs (slice 7b): each stored paystub whose deposit legs land in the
//! entity is one Suggested paycheck group (crate::paycheck). It is T2 when
//! every net-pay leg matched a deposit by last 4, amount and window, else T3.
//! Its deposit observations are not offered to other recipes. Commit writes the
//! whole gross-to-net change set through commit_recipe with a stable settlement
//! instance id, so one paystub commits once. ReviewInputs are not simple, so they
//! never join a Commit run.
//!
//! Recipe defaults and overrides (slice 7c): the board resolves paycheck
//! fields with saved recipe defaults (registry.sqlite); the detail page and
//! Commit also take the reviewer's overrides, and Commit can save them as the
//! defaults. A pick that is not a candidate refuses the Commit or the save.

use std::collections::{BTreeMap, BTreeSet};

use accounting_kernel::v2::{
    hint_join, hint_leg_facts, is_ulid, match_observations, normalize_payee,
    observation_descriptions, recipe_instance_ids, review_command_facts, substate, AccountType,
    Code, Error, EvidenceTarget, Kernel, LedgerKind, MatchObservation, NewEvidence,
    NewLedgerAccount, Side, HINT_JOIN_WINDOW_DAYS,
};
use accounting_recipes::v2::{
    add_escrow_disbursements, commit_recipe, contract, expand_amazon_order, expand_amazon_refund,
    expand_card_payoff, expand_card_purchase, expand_card_purchase_split, expand_dividend,
    expand_mortgage_payment, expand_recurring_bill, expand_recurring_bill_split, expand_refund,
    expand_transfer, stage_changeset, AmazonPart, CategoryAccount, ChangeSet, Leg, MortgagePart,
    RecipeFault, SlotKind, SplitPart, AMAZON_ORDER, AMAZON_REFUND, CARD_PAYOFF, CARD_PURCHASE,
    DIVIDEND_INTEREST, MORTGAGE_PAYMENT, PAYCHECK, RECURRING_BILL, REFUND, TRANSFER,
};

use crate::amazon;
use crate::error::AppError;
use crate::mortgage;
use crate::paycheck::{self, Choices, ReviewInputs, SlotChoice, StubInput};
use crate::registry::Registry;
use crate::rules::{self, RuleHit, RuleMember, RuleSet, SavedRule, ScopeChoice};
use crate::worklist::{in_month, is_month, load_parts, WorklistReport};

/// Deterministic evidence level of a suggestion. T4 is the Unassigned lane, not a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    T1,
    T2,
    T3,
}

impl Tier {
    pub fn code(self) -> &'static str {
        match self {
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    Suggested,
    Interpreted,
    Reconciled,
}

impl GroupKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Suggested => "suggested",
            Self::Interpreted => "interpreted",
            Self::Reconciled => "reconciled",
        }
    }
}

/// A group's address on the page: "s.RECIPE.ID.ID" for a suggestion (not
/// stored), "d.GROUP" for a draft, "r.GROUP" for a reconciled group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupKey {
    Suggested {
        recipe_id: String,
        observation_ids: Vec<String>,
    },
    Draft(String),
    Reconciled(String),
    /// A stored paystub's paycheck occurrence, by its settlement instance id.
    Paycheck(String),
    /// A mortgage payment debit (slice 11), by its observation id.
    Mortgage(String),
    /// An Amazon order block (slice 12), by its card lines (sorted).
    Amazon(Vec<String>),
    /// An Amazon refund (slice 12), by its card or bank inflow.
    AmazonRefund(String),
}

impl GroupKey {
    pub fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split('.');
        let kind = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        match kind {
            "s" => {
                let (recipe, ids) = rest.split_first()?;
                contract(recipe)?;
                if ids.is_empty() || !ids.iter().all(|id| is_ulid(id)) {
                    return None;
                }
                let mut sorted: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
                sorted.sort();
                sorted.dedup();
                if sorted.len() != ids.len() {
                    return None;
                }
                Some(Self::Suggested {
                    recipe_id: recipe.to_string(),
                    observation_ids: sorted,
                })
            }
            "d" if rest.len() == 1 && is_ulid(rest[0]) => Some(Self::Draft(rest[0].to_string())),
            "r" if rest.len() == 1 && is_ulid(rest[0]) => {
                Some(Self::Reconciled(rest[0].to_string()))
            }
            "p" if rest.len() == 1 && is_ulid(rest[0]) => Some(Self::Paycheck(rest[0].to_string())),
            "m" if rest.len() == 1 && is_ulid(rest[0]) => Some(Self::Mortgage(rest[0].to_string())),
            "a" if !rest.is_empty() && rest.iter().all(|id| is_ulid(id)) => {
                let ids: Vec<String> = rest.iter().map(|id| id.to_string()).collect();
                let mut sorted = ids.clone();
                sorted.sort();
                sorted.dedup();
                (sorted == ids).then_some(Self::Amazon(ids))
            }
            "ar" if rest.len() == 1 && is_ulid(rest[0]) => {
                Some(Self::AmazonRefund(rest[0].to_string()))
            }
            _ => None,
        }
    }

    pub fn format(&self) -> String {
        match self {
            Self::Suggested {
                recipe_id,
                observation_ids,
            } => format!("s.{recipe_id}.{}", observation_ids.join(".")),
            Self::Draft(id) => format!("d.{id}"),
            Self::Reconciled(id) => format!("r.{id}"),
            Self::Paycheck(id) => format!("p.{id}"),
            Self::Mortgage(id) => format!("m.{id}"),
            Self::Amazon(ids) => format!("a.{}", ids.join(".")),
            Self::AmazonRefund(id) => format!("ar.{id}"),
        }
    }
}

/// One observation on the board. Amounts are for the page only, never logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewMember {
    pub observation_id: String,
    pub occurred_date: String,
    pub financial_account_id: Option<String>,
    pub direction: Option<String>,
    pub amount_minor: Option<i64>,
    pub currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewGroup {
    pub key: String,
    pub kind: GroupKind,
    pub recipe_id: String,
    pub tier: Option<Tier>,
    /// Hint names that matched. No source text.
    pub why: Vec<&'static str>,
    pub substate: Option<&'static str>,
    pub flags: Vec<&'static str>,
    pub members: Vec<ReviewMember>,
    pub expected_roles: Vec<String>,
    pub occurred_date: String,
    /// Saved rules that propose this group (slice 8); with rule_conflict when they disagree.
    pub rule_ids: Vec<String>,
    /// The category a saved rule pre-fills.
    pub category_id: Option<String>,
    /// Categories the matching rules name when they disagree (rule_conflict):
    /// the category picker lists them first and pre-selects none.
    pub preferred_categories: Vec<String>,
    /// Split hint legs (a card purchase or bill matched by several Monarch
    /// rows): one category pick per leg. Empty otherwise.
    pub split_legs: Vec<SplitLeg>,
}

impl ReviewGroup {
    /// Outflow total, else inflow total, in the first currency seen.
    pub fn amount(&self) -> Option<(i64, String)> {
        let currency = self.members.iter().find_map(|m| m.currency.clone())?;
        let sum = |dir: &str| -> i64 {
            self.members
                .iter()
                .filter(|m| m.direction.as_deref() == Some(dir))
                .filter(|m| m.currency.as_deref() == Some(currency.as_str()))
                .filter_map(|m| m.amount_minor)
                .sum()
        };
        let out = sum("outflow");
        Some((if out != 0 { out } else { sum("inflow") }, currency))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewBoard {
    pub month: Option<String>,
    pub revision: i64,
    pub report: WorklistReport,
    /// Sorted: tier, Occurred date, recipe type, lowest observation id.
    pub groups: Vec<ReviewGroup>,
    pub unassigned: Vec<ReviewMember>,
    pub voided: Vec<ReviewMember>,
    /// Financial account id to (name, last 4).
    pub accounts: BTreeMap<String, (String, Option<String>)>,
}

/// What the Next-step link points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextStep {
    Run(usize),
    Group(String),
    Unassigned,
    Done,
}

/// The hint names a recipe declares (ADR 0006: hints live on the recipe).
pub fn declared_hints(recipe_id: &str) -> Vec<&'static str> {
    let Some(recipe) = contract(recipe_id) else {
        return Vec::new();
    };
    let mut hints = if recipe.hints.max_participants >= 2 {
        vec!["amount", "direction", "window", "account_kind"]
    } else {
        vec!["direction", "account_kind"]
    };
    if recipe
        .slots
        .iter()
        .any(|slot| slot.kind == SlotKind::Category)
    {
        hints.push("category");
    }
    hints
}

/// Tier from the hints that matched and whether a saved rule proposes the group.
pub fn tier(recipe_id: &str, why: &[&str], saved_rule: bool) -> Tier {
    let all = declared_hints(recipe_id)
        .iter()
        .all(|hint| why.contains(hint));
    match (all, saved_rule) {
        (true, true) => Tier::T1,
        (true, false) => Tier::T2,
        _ => Tier::T3,
    }
}

/// A simple recipe needs no answer from the reviewer: every slot is an
/// observation (no category, no expected movement), and it is not a paycheck.
pub fn is_simple(recipe_id: &str) -> bool {
    recipe_id != PAYCHECK
        && contract(recipe_id).is_some_and(|recipe| {
            recipe
                .slots
                .iter()
                .all(|slot| slot.kind == SlotKind::Observation)
        })
}

/// The category account type a recipe needs, if it has a Category slot.
pub fn category_type(recipe_id: &str) -> Option<&'static str> {
    match recipe_id {
        CARD_PURCHASE | RECURRING_BILL | REFUND => Some("expense"),
        DIVIDEND_INTEREST => Some("income"),
        _ => None,
    }
}

/// Why a group is not in the Commit run, or None when it is eligible.
pub fn run_exclusion(group: &ReviewGroup) -> Option<&'static str> {
    match group.kind {
        GroupKind::Reconciled => Some("reconciled"),
        GroupKind::Interpreted => {
            if let Some(sub) = group.substate.filter(|sub| *sub != "ready") {
                return Some(sub);
            }
            if !is_simple(&group.recipe_id) {
                return Some("not_simple");
            }
            group.flags.first().copied()
        }
        GroupKind::Suggested => {
            if !matches!(group.tier, Some(Tier::T1 | Tier::T2)) {
                return Some("not_t1_t2");
            }
            if !is_simple(&group.recipe_id) {
                return Some("not_simple");
            }
            group.flags.first().copied()
        }
    }
}

/// Eligible groups and excluded (group, reason) pairs, in board order.
pub type RunPlan<'a> = (Vec<&'a ReviewGroup>, Vec<(&'a ReviewGroup, &'static str)>);

pub fn run_plan(board: &ReviewBoard) -> RunPlan<'_> {
    let mut eligible = Vec::new();
    let mut excluded = Vec::new();
    for group in board
        .groups
        .iter()
        .filter(|g| g.kind != GroupKind::Reconciled)
    {
        match run_exclusion(group) {
            None => eligible.push(group),
            Some(reason) => excluded.push((group, reason)),
        }
    }
    (eligible, excluded)
}

pub fn next_step(board: &ReviewBoard) -> NextStep {
    let (eligible, _) = run_plan(board);
    if !eligible.is_empty() {
        return NextStep::Run(eligible.len());
    }
    if let Some(group) = board
        .groups
        .iter()
        .find(|g| g.kind != GroupKind::Reconciled)
    {
        return NextStep::Group(group.key.clone());
    }
    if !board.unassigned.is_empty() {
        return NextStep::Unassigned;
    }
    NextStep::Done
}

fn member_of(row: &MatchObservation) -> ReviewMember {
    ReviewMember {
        observation_id: row.id.clone(),
        occurred_date: row.occurred_date.clone(),
        financial_account_id: Some(row.financial_account_id.clone()),
        direction: Some(row.direction.clone()),
        amount_minor: Some(row.amount_minor),
        currency: Some(row.currency.clone()),
    }
}

fn bare(id: &str, date: &str) -> ReviewMember {
    ReviewMember {
        observation_id: id.to_string(),
        occurred_date: date.to_string(),
        financial_account_id: None,
        direction: None,
        amount_minor: None,
        currency: None,
    }
}

/// Load the board. month is YYYY-MM; anything else means every month.
pub fn load(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    month: Option<&str>,
) -> Result<ReviewBoard, AppError> {
    let month = month.map(str::trim).filter(|value| is_month(value));
    let parts = load_parts(kernel, hint_feed_ids, month)?;
    let free = free_observations(&parts);
    let paycheck_list = paycheck_groups(kernel, paychecks, &free)?;
    let mut claimed: BTreeSet<String> = paycheck_list
        .iter()
        .flat_map(|group| group.members.iter().map(|m| m.observation_id.clone()))
        .collect();
    let join = hint_join(kernel, hint_feed_ids, HINT_JOIN_WINDOW_DAYS)?;
    let joined: BTreeSet<&str> = join
        .joined
        .iter()
        .map(|row| row.statement_observation_id.as_str())
        .chain(
            join.split
                .iter()
                .map(|row| row.statement_observation_id.as_str()),
        )
        .collect();
    let split_of: BTreeMap<&str, &[String]> = join
        .split
        .iter()
        .map(|row| {
            (
                row.statement_observation_id.as_str(),
                row.hint_observation_ids.as_slice(),
            )
        })
        .collect();
    let split_facts: BTreeMap<String, accounting_kernel::v2::HintLegFact> = if join.split.is_empty()
    {
        BTreeMap::new()
    } else {
        let ids: Vec<String> = join
            .split
            .iter()
            .flat_map(|row| row.hint_observation_ids.iter().cloned())
            .collect();
        hint_leg_facts(kernel, &ids)?
            .into_iter()
            .map(|fact| (fact.id.clone(), fact))
            .collect()
    };
    // Mortgage payments (slice 11): a debit a stored statement explains, or
    // one anticipated from the loan's last statement. Its debit is claimed,
    // so no other recipe (and no Monarch split) is offered for it.
    let mortgage_books = mortgage_books(kernel, &parts.matched, &free)?;
    let mut mortgage_list = Vec::new();
    for proposal in &mortgage_books.proposals {
        if claimed.contains(&proposal.observation_id) {
            continue;
        }
        let Some(row) = free.iter().find(|row| row.id == proposal.observation_id) else {
            continue;
        };
        let monarch = monarch_rows(&proposal.observation_id, &split_of, &split_facts);
        let detail = mortgage_detail_of(
            &mortgage_books,
            proposal,
            row,
            &monarch,
            &paychecks.mortgage_defaults,
            &Choices::new(),
            None,
        );
        mortgage_list.push(mortgage_group(proposal, row, &detail));
        claimed.insert(proposal.observation_id.clone());
    }
    // Amazon orders and refunds (slice 12): card lines a stored export
    // explains. A block is offered only when every line is free and
    // unclaimed; it claims them, so no Monarch split or card purchase is
    // offered for them. Amazon evidence outranks a Monarch hint.
    let amazon_books = amazon::books(kernel, hint_feed_ids)?;
    let free_by_id: BTreeMap<&str, &MatchObservation> =
        free.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut amazon_list = Vec::new();
    for (key, block, kind) in amazon_blocks(&amazon_books) {
        let rows: Option<Vec<&MatchObservation>> = block
            .lines
            .iter()
            .map(|id| {
                if claimed.contains(id) {
                    None
                } else {
                    free_by_id.get(id.as_str()).copied()
                }
            })
            .collect();
        let Some(rows) = rows else {
            continue;
        };
        let monarch = match block.lines.as_slice() {
            [only] => monarch_rows(only, &split_of, &split_facts)
                .into_iter()
                .map(|(_, amount)| amount)
                .collect(),
            _ => Vec::new(),
        };
        let detail = amazon_detail_of(
            &amazon_books,
            block,
            kind,
            &paychecks.amazon,
            &amazon::Picks::new(),
            &monarch,
        );
        amazon_list.push(amazon_group(&key, &rows, &detail));
        claimed.extend(block.lines.iter().cloned());
    }
    let amazon_tied: BTreeSet<&str> = amazon_books
        .orders
        .tied_lines
        .iter()
        .chain(amazon_books.refunds.tied_lines.iter())
        .map(String::as_str)
        .collect();
    let expense_leaves = if join.split.is_empty() {
        Vec::new()
    } else {
        categories(kernel, "expense")?
    };
    let tied: BTreeSet<&str> = join
        .ambiguous
        .iter()
        .flat_map(|tie| tie.statement_observation_ids.iter().map(String::as_str))
        .collect();
    let by_id: BTreeMap<&str, &MatchObservation> = parts
        .matched
        .iter()
        .map(|row| (row.id.as_str(), row))
        .collect();
    let dates: BTreeMap<&str, &str> = parts
        .facts
        .observations
        .iter()
        .map(|row| (row.id.as_str(), row.occurred_date.as_str()))
        .collect();
    let members = |ids: &[String]| -> Vec<ReviewMember> {
        ids.iter()
            .map(|id| match by_id.get(id.as_str()) {
                Some(row) => member_of(row),
                None => bare(id, dates.get(id.as_str()).copied().unwrap_or("")),
            })
            .collect()
    };
    let evidence_flags = |ids: &[String], recipe: &str| -> Vec<&'static str> {
        let mut flags = Vec::new();
        if ids.iter().any(|id| tied.contains(id.as_str())) {
            flags.push("hint_tie");
        }
        if ids.iter().any(|id| amazon_tied.contains(id.as_str())) {
            flags.push("amazon_tie");
        }
        if ids.iter().any(|id| split_of.contains_key(id.as_str())) {
            flags.push("split_hint");
        }
        if ids.iter().any(|id| {
            by_id
                .get(id.as_str())
                .is_none_or(|row| row.ledger_account_id.is_none())
        }) {
            flags.push("black_box");
        }
        if category_type(recipe).is_some() {
            flags.push("needs_category");
        }
        flags
    };
    let earliest = |members: &[ReviewMember]| {
        members
            .iter()
            .map(|m| m.occurred_date.clone())
            .min()
            .unwrap_or_default()
    };

    // Descriptions are read only when a saved rule has a description pattern,
    // and only normalized, in memory, to be matched.
    let descriptions = if paychecks
        .rules
        .iter()
        .any(|rule| rule.scope.description_regex().is_some())
    {
        let ids: Vec<String> = parts
            .suggestions
            .iter()
            .flat_map(|s| s.observation_ids.iter().cloned())
            .collect();
        normalized_descriptions(kernel, &ids)?
    } else {
        BTreeMap::new()
    };
    let rule_set = RuleSet::new(&paychecks.rules);
    let mut groups = Vec::new();
    for suggestion in parts
        .suggestions
        .iter()
        .filter(|s| !s.observation_ids.iter().any(|id| claimed.contains(id)))
    {
        let mut why = suggestion.why.clone();
        if suggestion
            .observation_ids
            .iter()
            .all(|id| joined.contains(id.as_str()))
        {
            why.push("monarch_hint");
        }
        let members = members(&suggestion.observation_ids);
        let mut flags = evidence_flags(&suggestion.observation_ids, suggestion.recipe_id);
        let (mut rule_ids, mut category_id, mut saved_rule) = (Vec::new(), None, false);
        let mut preferred_categories = Vec::new();
        let split_legs = match (suggestion.recipe_id, suggestion.observation_ids.as_slice()) {
            (CARD_PURCHASE | RECURRING_BILL, [only]) => split_of
                .get(only.as_str())
                .map(|hint_ids| split_legs_of(hint_ids, &split_facts, &expense_leaves))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        if !split_legs.is_empty() && split_legs.iter().all(|leg| leg.category_id.is_some()) {
            flags.retain(|flag| *flag != "needs_category");
        }
        match rule_set.evaluate(suggestion.recipe_id, &rule_members(&members, &descriptions)) {
            RuleHit::None => {}
            RuleHit::One {
                rule_ids: ids,
                category_id: category,
            } => {
                why.push("saved_rule");
                if category.is_some() && category_type(suggestion.recipe_id).is_some() {
                    why.push("category");
                    flags.retain(|flag| *flag != "needs_category");
                }
                rule_ids = ids;
                category_id = category;
                saved_rule = true;
            }
            RuleHit::Conflict {
                rule_ids: ids,
                categories,
            } => {
                flags.push("rule_conflict");
                rule_ids = ids;
                preferred_categories = categories;
            }
        }
        groups.push(ReviewGroup {
            key: GroupKey::Suggested {
                recipe_id: suggestion.recipe_id.to_string(),
                observation_ids: suggestion.observation_ids.clone(),
            }
            .format(),
            kind: GroupKind::Suggested,
            recipe_id: suggestion.recipe_id.to_string(),
            tier: Some(tier(suggestion.recipe_id, &why, saved_rule)),
            why,
            substate: None,
            flags,
            occurred_date: earliest(&members),
            members,
            expected_roles: Vec::new(),
            rule_ids,
            category_id,
            preferred_categories,
            split_legs,
        });
    }
    for draft in &parts.drafts {
        let mut flags = Vec::new();
        if draft.facts.expected_slots > 0 {
            flags.push("expected_slot");
        }
        if draft.facts.slot_unfilled {
            flags.push("slot_unfilled");
        }
        if draft.facts.residual_nonzero {
            flags.push("residual");
        }
        flags.extend(evidence_flags(&draft.member_ids, &draft.recipe_id));
        let members = members(&draft.member_ids);
        groups.push(ReviewGroup {
            key: GroupKey::Draft(draft.id.clone()).format(),
            kind: GroupKind::Interpreted,
            recipe_id: draft.recipe_id.clone(),
            tier: None,
            why: Vec::new(),
            substate: Some(substate(&draft.facts).code()),
            flags,
            occurred_date: earliest(&members),
            members,
            expected_roles: draft.expected_roles.clone(),
            rule_ids: Vec::new(),
            category_id: None,
            preferred_categories: Vec::new(),
            split_legs: Vec::new(),
        });
    }
    let mut links: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for link in &parts.facts.reconciled_links {
        links
            .entry(link.group_id.as_str())
            .or_default()
            .push(link.observation_id.clone());
    }
    for group in &parts.facts.reconciled_groups {
        let mut ids = links.remove(group.group_id.as_str()).unwrap_or_default();
        ids.sort();
        ids.dedup();
        let members = members(&ids);
        groups.push(ReviewGroup {
            key: GroupKey::Reconciled(group.group_id.clone()).format(),
            kind: GroupKind::Reconciled,
            recipe_id: group.recipe_id.clone(),
            tier: None,
            why: Vec::new(),
            substate: None,
            flags: Vec::new(),
            occurred_date: earliest(&members),
            members,
            expected_roles: Vec::new(),
            rule_ids: Vec::new(),
            category_id: None,
            preferred_categories: Vec::new(),
            split_legs: Vec::new(),
        });
    }
    groups.extend(paycheck_list);
    groups.extend(mortgage_list);
    groups.extend(amazon_list);
    groups.retain(|group| match month {
        None => true,
        Some(month) => {
            in_month(&group.occurred_date, month)
                || group
                    .members
                    .iter()
                    .any(|m| in_month(&m.occurred_date, month))
        }
    });
    groups.sort_by(|a, b| {
        let rank = |g: &ReviewGroup| g.tier.map(|t| t as u8).unwrap_or(9);
        let low = |g: &ReviewGroup| g.members.first().map(|m| m.observation_id.clone());
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.occurred_date.cmp(&b.occurred_date))
            .then_with(|| a.recipe_id.cmp(&b.recipe_id))
            .then_with(|| low(a).cmp(&low(b)))
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut unassigned = Vec::new();
    let mut voided = Vec::new();
    for row in &parts.report.rows {
        match row.lane {
            "unassigned" => unassigned.push(match by_id.get(row.id.as_str()) {
                Some(found) => member_of(found),
                None => bare(&row.id, &row.occurred_date),
            }),
            "voided" => voided.push(bare(&row.id, &row.occurred_date)),
            _ => {}
        }
    }
    let accounts = kernel
        .list_financial_accounts()?
        .into_iter()
        .map(|row| (row.id, (row.name, row.last4)))
        .collect();
    Ok(ReviewBoard {
        month: month.map(str::to_string),
        revision: kernel.revision()?,
        report: parts.report,
        groups,
        unassigned,
        voided,
        accounts,
    })
}

fn split_legs_of(
    hint_ids: &[String],
    facts: &BTreeMap<String, accounting_kernel::v2::HintLegFact>,
    leaves: &[(String, String)],
) -> Vec<SplitLeg> {
    let legs: Vec<SplitLeg> = hint_ids
        .iter()
        .filter_map(|id| facts.get(id))
        .map(|fact| SplitLeg {
            hint_observation_id: fact.id.clone(),
            amount_minor: fact.amount_minor,
            currency: fact.currency.clone(),
            category_id: prefill_split_category(&fact.category, leaves),
            monarch_category: fact.category.clone(),
        })
        .collect();
    if legs.len() == hint_ids.len() {
        legs
    } else {
        Vec::new()
    }
}

pub fn find<'a>(board: &'a ReviewBoard, key: &str) -> Option<&'a ReviewGroup> {
    board.groups.iter().find(|group| group.key == key)
}

/// One journal line for the preview. Names are ledger account names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewLine {
    /// The settlement group's role (paycheck lines: net_pay, tax_federal, ...); empty otherwise.
    pub group: String,
    pub account_name: String,
    pub side: &'static str,
    pub amount_minor: i64,
    pub currency: String,
}

/// The balanced journal for one group, or why it cannot be built yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    Lines(Vec<PreviewLine>),
    Missing(&'static str),
}

/// Leaf categories of one account type, (id, name), for the picker.
pub fn categories(kernel: &Kernel, account_type: &str) -> Result<Vec<(String, String)>, AppError> {
    Ok(kernel
        .ledger_categories()?
        .into_iter()
        .filter(|row| row.account_type == account_type)
        .map(|row| (row.id, row.name))
        .collect())
}

fn category_account(
    kernel: &Kernel,
    recipe_id: &str,
    category_id: Option<&str>,
) -> Result<Option<CategoryAccount>, AppError> {
    let Some(wanted) = category_type(recipe_id) else {
        return Ok(None);
    };
    let Some(id) = category_id.filter(|id| !id.is_empty()) else {
        return Err(AppError::new("needs_category", "pick a category first"));
    };
    let found = categories(kernel, wanted)?
        .into_iter()
        .any(|(candidate, _)| candidate == id);
    if !found {
        return Err(AppError::new(
            "category",
            "that category is not a leaf of the right type",
        ));
    }
    Ok(Some(CategoryAccount {
        ledger_account_id: id.to_string(),
        account_type: wanted.to_string(),
    }))
}

/// One anticipated leg of a split hint: one Monarch row's share of a
/// statement line. The page shows it; nothing logs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitLeg {
    pub hint_observation_id: String,
    pub amount_minor: i64,
    pub currency: String,
    /// The category the row carries in Monarch (page only).
    pub monarch_category: String,
    /// The leaf category whose name equals the Monarch category, when exactly one does.
    pub category_id: Option<String>,
}

/// The leaf category named like a Monarch category (case and spacing ignored),
/// when exactly one leaf has that name. Pure.
pub fn prefill_split_category(monarch: &str, leaves: &[(String, String)]) -> Option<String> {
    let wanted = normalize_payee(monarch);
    if wanted.is_empty() {
        return None;
    }
    let mut hits = leaves
        .iter()
        .filter(|(_, name)| normalize_payee(name) == wanted);
    let first = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    Some(first.0.clone())
}

/// The category id and amount of every split leg: the reviewer's pick for leg
/// i when given, else the pre-fill. Refuses needs_category when any leg has
/// neither. Pure.
pub fn split_choices(legs: &[SplitLeg], picks: &[String]) -> Result<Vec<(String, i64)>, AppError> {
    legs.iter()
        .enumerate()
        .map(|(index, leg)| {
            picks
                .get(index)
                .map(|pick| pick.trim())
                .filter(|pick| !pick.is_empty())
                .map(str::to_string)
                .or_else(|| leg.category_id.clone())
                .map(|id| (id, leg.amount_minor))
                .ok_or_else(|| {
                    AppError::new("needs_category", "pick a category for every split leg")
                })
        })
        .collect()
}

fn split_parts(
    kernel: &Kernel,
    group: &ReviewGroup,
    picks: &[String],
) -> Result<Vec<SplitPart>, AppError> {
    let Some(wanted) = category_type(&group.recipe_id) else {
        return Err(AppError::new("not_on_page", "this recipe takes no split"));
    };
    let chosen = split_choices(&group.split_legs, picks)?;
    let leaves = categories(kernel, wanted)?;
    chosen
        .into_iter()
        .map(|(id, amount_minor)| {
            if !leaves.iter().any(|(candidate, _)| *candidate == id) {
                return Err(AppError::new(
                    "category",
                    "that category is not a leaf of the right type",
                ));
            }
            Ok(SplitPart {
                category: CategoryAccount {
                    ledger_account_id: id,
                    account_type: wanted.to_string(),
                },
                amount_minor,
            })
        })
        .collect()
}

/// Build a split group's change set: one category debit per split leg.
pub fn split_change_set(
    recipe_id: &str,
    legs: &[Leg],
    split: &[SplitLeg],
    parts: &[SplitPart],
) -> Result<ChangeSet, AppError> {
    let [leg] = legs else {
        return Err(AppError::new("shape", "code=shape"));
    };
    if split.iter().any(|row| row.currency != leg.currency) {
        return Err(AppError::new("shape", "code=shape"));
    }
    match recipe_id {
        CARD_PURCHASE => expand_card_purchase_split(leg, parts).map_err(fault),
        RECURRING_BILL => expand_recurring_bill_split(leg, parts).map_err(fault),
        _ => Err(AppError::new(
            "not_on_page",
            "this recipe does not commit a split from the review page yet",
        )),
    }
}

/// The change set Commit writes for a non-paycheck group.
fn group_change_set(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    group: &ReviewGroup,
    category_id: Option<&str>,
    split_picks: &[String],
) -> Result<(ChangeSet, Option<CategoryAccount>), AppError> {
    if !group.split_legs.is_empty() {
        let parts = split_parts(kernel, group, split_picks)?;
        let legs = legs(kernel, hint_feed_ids, group)?;
        return Ok((
            split_change_set(&group.recipe_id, &legs, &group.split_legs, &parts)?,
            None,
        ));
    }
    let category = category_account(kernel, &group.recipe_id, category_id)?;
    let legs = legs(kernel, hint_feed_ids, group)?;
    let set = change_set(&group.recipe_id, &legs, category.as_ref())?;
    Ok((set, category))
}

fn legs(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    group: &ReviewGroup,
) -> Result<Vec<Leg>, AppError> {
    let ids: BTreeSet<&str> = group
        .members
        .iter()
        .map(|m| m.observation_id.as_str())
        .collect();
    let mut legs = Vec::new();
    for row in match_observations(kernel, hint_feed_ids)? {
        if !ids.contains(row.id.as_str()) {
            continue;
        }
        let Some(ledger) = row.ledger_account_id.clone() else {
            return Err(AppError::new("black_box", "a member has no ledger account"));
        };
        legs.push(Leg {
            observation_id: row.id,
            financial_account_id: row.financial_account_id,
            ledger_account_id: ledger,
            account_kind: row.account_kind,
            tracking_mode: row.tracking_mode,
            direction: row.direction,
            amount_minor: row.amount_minor,
            currency: row.currency,
            occurred_date: row.occurred_date,
        });
    }
    if legs.len() != ids.len() || legs.is_empty() {
        return Err(AppError::new("gone", "a member is no longer live"));
    }
    legs.sort_by(|a, b| {
        (a.direction != "outflow")
            .cmp(&(b.direction != "outflow"))
            .then_with(|| a.observation_id.cmp(&b.observation_id))
    });
    Ok(legs)
}

fn fault(f: RecipeFault) -> AppError {
    AppError::new(f.code, format!("code={}", f.code))
}

/// Build the change set for a group through the recipe expanders. No write.
pub fn change_set(
    recipe_id: &str,
    legs: &[Leg],
    category: Option<&CategoryAccount>,
) -> Result<ChangeSet, AppError> {
    let single = || -> Result<&Leg, AppError> {
        match legs {
            [leg] => Ok(leg),
            _ => Err(AppError::new("shape", "code=shape")),
        }
    };
    let cat = || category.ok_or_else(|| AppError::new("needs_category", "pick a category first"));
    match recipe_id {
        TRANSFER => expand_transfer(legs).map_err(fault),
        CARD_PAYOFF => expand_card_payoff(legs).map_err(fault),
        CARD_PURCHASE => expand_card_purchase(single()?, cat()?).map_err(fault),
        RECURRING_BILL => expand_recurring_bill(single()?, cat()?).map_err(fault),
        DIVIDEND_INTEREST => expand_dividend(single()?, cat()?).map_err(fault),
        REFUND => expand_refund(single()?, cat()?, None).map_err(fault),
        _ => Err(AppError::new(
            "not_on_page",
            "this recipe does not commit from the review page yet",
        )),
    }
}

fn side_code(side: Side) -> &'static str {
    match side {
        Side::Debit => "debit",
        Side::Credit => "credit",
    }
}

/// The journal a Commit would write, or the posted journal of a reconciled group.
pub fn preview(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    group: &ReviewGroup,
    category_id: Option<&str>,
    split_picks: &[String],
    overrides: &Choices,
) -> Result<Preview, AppError> {
    let category_id = category_id
        .filter(|id| !id.is_empty())
        .or(group.category_id.as_deref());
    let name = |id: &str| -> Result<String, AppError> {
        Ok(kernel
            .ledger_account(id)?
            .map(|row| row.name)
            .unwrap_or_else(|| id.to_string()))
    };
    if let Some(GroupKey::Reconciled(group_id)) = GroupKey::parse(&group.key) {
        let ids: Vec<String> = group
            .members
            .iter()
            .map(|m| m.observation_id.clone())
            .collect();
        let facts = review_command_facts(kernel, &ids, &[])?;
        let mut lines = Vec::new();
        for event in facts
            .events
            .iter()
            .filter(|e| !e.superseded && !e.is_reversal && e.group_ids.contains(&group_id))
        {
            for line in &event.lines {
                lines.push(PreviewLine {
                    group: String::new(),
                    account_name: name(&line.ledger_account_id)?,
                    side: if line.side == "debit" {
                        "debit"
                    } else {
                        "credit"
                    },
                    amount_minor: line.amount_minor,
                    currency: line.currency.clone(),
                });
            }
        }
        return Ok(Preview::Lines(lines));
    }
    if group.substate == Some("blocked") {
        return Ok(Preview::Missing("blocked"));
    }
    if let Some((_, preview)) =
        mortgage_view(kernel, hint_feed_ids, paychecks, group, overrides, None)?
    {
        return Ok(preview);
    }
    if let Some((_, preview)) = amazon_view(
        kernel,
        hint_feed_ids,
        paychecks,
        group,
        &amazon::Picks::new(),
    )? {
        return Ok(preview);
    }
    if let Some(GroupKey::Paycheck(instance)) = GroupKey::parse(&group.key) {
        let set = match paycheck_set(kernel, hint_feed_ids, paychecks, &instance, overrides) {
            Ok((set, _)) => set,
            Err(err) => return Ok(Preview::Missing(err.code)),
        };
        return planned_lines(kernel, &set).map(Preview::Lines);
    }
    let set = match group_change_set(kernel, hint_feed_ids, group, category_id, split_picks) {
        Ok((set, _)) => set,
        Err(err) => return Ok(Preview::Missing(err.code)),
    };
    planned_lines(kernel, &set).map(Preview::Lines)
}

/// The postings of every group a change set would reconcile, by group role.
fn planned_lines(kernel: &Kernel, set: &ChangeSet) -> Result<Vec<PreviewLine>, AppError> {
    let mut lines = Vec::new();
    for planned in &set.groups {
        for posting in &planned.postings {
            lines.push(PreviewLine {
                group: planned.role.clone(),
                account_name: kernel
                    .ledger_account(&posting.ledger_account_id)?
                    .map(|row| row.name)
                    .unwrap_or_else(|| posting.ledger_account_id.clone()),
                side: side_code(posting.side),
                amount_minor: posting.amount_minor,
                currency: posting.currency.clone(),
            });
        }
    }
    Ok(lines)
}

/// Unreviewed, non-voided observations: what a new interpretation may use.
pub(crate) fn free_observations(parts: &crate::worklist::WorklistParts) -> Vec<MatchObservation> {
    let unreviewed: BTreeSet<&str> = parts
        .facts
        .observations
        .iter()
        .filter(|row| !row.voided && row.review_state.as_deref() == Some("unreviewed"))
        .map(|row| row.id.as_str())
        .collect();
    parts
        .matched
        .iter()
        .filter(|row| unreviewed.contains(row.id.as_str()))
        .cloned()
        .collect()
}

/// One Suggested paycheck group per stored stub that lands in this entity and
/// has not been committed. A stub that cannot compile (unmapped label, missing
/// categories) is still listed, flagged, so it blocks visibly. Saved recipe
/// defaults apply; overrides apply only on the detail page and at Commit.
fn paycheck_groups(
    kernel: &Kernel,
    paychecks: &ReviewInputs,
    free: &[MatchObservation],
) -> Result<Vec<ReviewGroup>, AppError> {
    if paychecks.stubs.is_empty() {
        return Ok(Vec::new());
    }
    let accounts = paycheck::entity_accounts(kernel)?;
    let committed: BTreeSet<String> = recipe_instance_ids(kernel, PAYCHECK)?.into_iter().collect();
    let none = Choices::new();
    let mut out = Vec::new();
    for stub in paychecks
        .stubs
        .iter()
        .filter(|stub| paycheck::belongs(stub, &accounts))
    {
        if committed.contains(&paycheck::instance_id(&stub.identity)) {
            continue;
        }
        let choices = paycheck::choices_for(kernel, stub, &paychecks.defaults, &none)?;
        out.push(paycheck_group(kernel, stub, free, &choices));
    }
    Ok(out)
}

fn paycheck_group(
    kernel: &Kernel,
    stub: &StubInput,
    free: &[MatchObservation],
    choices: &[SlotChoice],
) -> ReviewGroup {
    let by_id: BTreeMap<&str, &MatchObservation> =
        free.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut group = ReviewGroup {
        key: GroupKey::Paycheck(paycheck::instance_id(&stub.identity)).format(),
        kind: GroupKind::Suggested,
        recipe_id: PAYCHECK.to_string(),
        tier: Some(Tier::T3),
        why: vec!["paystub"],
        substate: None,
        flags: Vec::new(),
        members: Vec::new(),
        expected_roles: Vec::new(),
        rule_ids: Vec::new(),
        category_id: None,
        preferred_categories: Vec::new(),
        split_legs: Vec::new(),
        occurred_date: stub.pay_date.clone(),
    };
    if stub.blocker.is_none() && paycheck::account_unresolved(choices) {
        group.flags.push("account_unresolved");
    }
    let compiled = match paycheck::compile_for(kernel, stub, free, choices) {
        Ok(set) => Ok(paycheck::claim(&set)),
        Err(code @ ("paycheck_setup" | "bad_override")) => {
            group.flags.push(code);
            paycheck::claim_before_setup(kernel, stub, free, choices).ok_or(code)
        }
        Err(code) => Err(code),
    };
    match compiled {
        Ok(claim) => {
            if claim.net_matched {
                group.tier = Some(Tier::T2);
                group.why = vec!["paystub", "amount", "account_last4", "window"];
            }
            if !claim.expected.is_empty() {
                group.flags.push("expected_slot");
            }
            group.members = claim
                .members
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|row| member_of(row)))
                .collect();
            group.expected_roles = claim.expected;
        }
        Err(code) => {
            if !group.flags.contains(&code) {
                group.flags.push(code);
            }
        }
    }
    group
}

fn paycheck_stub<'a>(
    kernel: &Kernel,
    paychecks: &'a ReviewInputs,
    instance: &str,
) -> Result<&'a StubInput, AppError> {
    if recipe_instance_ids(kernel, PAYCHECK)?
        .iter()
        .any(|id| id == instance)
    {
        return Err(AppError::new(
            "reconciled",
            "this paycheck is already committed",
        ));
    }
    paychecks
        .stubs
        .iter()
        .find(|stub| paycheck::instance_id(&stub.identity) == instance)
        .ok_or_else(|| AppError::new("gone", "that paystub is no longer stored"))
}

fn paycheck_set(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    instance: &str,
    overrides: &Choices,
) -> Result<(ChangeSet, Vec<SlotChoice>), AppError> {
    let stub = paycheck_stub(kernel, paychecks, instance)?;
    let choices = paycheck::choices_for(kernel, stub, &paychecks.defaults, overrides)?;
    let parts = load_parts(kernel, hint_feed_ids, None)?;
    let free = free_observations(&parts);
    let set = paycheck::compile_for(kernel, stub, &free, &choices)
        .map_err(|code| AppError::new(code, format!("code={code}")))?;
    Ok((set, choices))
}

/// The paycheck detail view: the board group recomputed with the reviewer's
/// overrides, and every resolution field with its source. None for other groups.
pub fn paycheck_detail(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    group: &ReviewGroup,
    overrides: &Choices,
) -> Result<Option<(ReviewGroup, Vec<SlotChoice>)>, AppError> {
    let Some(GroupKey::Paycheck(instance)) = GroupKey::parse(&group.key) else {
        return Ok(None);
    };
    let Ok(stub) = paycheck_stub(kernel, paychecks, &instance) else {
        return Ok(None);
    };
    let choices = paycheck::choices_for(kernel, stub, &paychecks.defaults, overrides)?;
    let parts = load_parts(kernel, hint_feed_ids, None)?;
    let free = free_observations(&parts);
    Ok(Some((
        paycheck_group(kernel, stub, &free, &choices),
        choices,
    )))
}

/// Save (or update) the paycheck recipe defaults from the submitted fields of
/// one paycheck: every field that resolves, so anticipated accounts are
/// remembered too. A submitted id that is not a candidate refuses the save.
pub fn save_paycheck_defaults(
    kernel: &Kernel,
    registry: &Registry,
    entity_id: &str,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    key: &str,
    submitted: &Choices,
) -> Result<usize, AppError> {
    let instance = match GroupKey::parse(key) {
        Some(GroupKey::Paycheck(instance)) => instance,
        Some(GroupKey::Mortgage(observation_id)) => {
            return save_mortgage_defaults(
                kernel,
                registry,
                entity_id,
                hint_feed_ids,
                paychecks,
                &observation_id,
                submitted,
            )
        }
        _ => return Err(AppError::new("gone", "not a paycheck or mortgage group")),
    };
    let stub = paychecks
        .stubs
        .iter()
        .find(|stub| paycheck::instance_id(&stub.identity) == instance)
        .ok_or_else(|| AppError::new("gone", "that paystub is no longer stored"))?;
    let choices = paycheck::choices_for(kernel, stub, &paychecks.defaults, submitted)?;
    if choices.iter().any(|c| c.rejected_override) {
        return Err(AppError::new(
            "bad_override",
            "pick an account from the list",
        ));
    }
    registry.save_recipe_defaults(entity_id, PAYCHECK, &paycheck::defaults_to_save(&choices))
}

/// Create the paycheck categories (Wages, Payroll taxes, ...) that are missing.
pub fn setup_paycheck(kernel: &mut Kernel, expected_revision: i64) -> Result<usize, AppError> {
    paycheck::ensure_categories(kernel, expected_revision)
}

fn kernel_err(err: Error) -> AppError {
    let code = match err.code {
        Code::StaleRevision | Code::RevisionMismatch | Code::MissingExpectedRevision => {
            "stale_revision"
        }
        _ => "commit_refused",
    };
    AppError::new(code, format!("code={}", err.code.as_str()))
}

/// What the reviewer chose for one Commit: the category, paycheck overrides,
/// and where to save them as recipe defaults (registry, entity id), if asked.
#[derive(Default, Clone, Copy)]
pub struct CommitPicks<'a> {
    pub category_id: Option<&'a str>,
    pub overrides: Option<&'a Choices>,
    pub remember: Option<(&'a Registry, &'a str)>,
    /// Where to count saved-rule hits (registry, entity id).
    pub rules: Option<(&'a Registry, &'a str)>,
    /// One category id per split leg, in leg order; empty keeps the pre-fill.
    pub split_categories: Option<&'a [String]>,
    /// The reviewer's mortgage leg edits (slice 11); None keeps the proposed legs.
    pub legs: Option<&'a [mortgage::LegEdit]>,
    /// The reviewer's Amazon item picks (slice 12), by line index.
    pub amazon: Option<&'a amazon::Picks>,
    /// This line belongs to another entity: (entity slug, its category id).
    /// Commit writes a cross-entity charge (ADR 0013).
    pub belongs: Option<(&'a str, &'a str)>,
}

fn commit_found(
    kernel: &mut Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    group: &ReviewGroup,
    picks: &CommitPicks,
    expected_revision: i64,
) -> Result<(), AppError> {
    match group.kind {
        GroupKind::Reconciled => return Err(AppError::new("reconciled", "already committed")),
        GroupKind::Interpreted => {
            if let Some(sub) = group.substate.filter(|sub| *sub != "ready") {
                return Err(AppError::new(sub, "this group is not Ready"));
            }
        }
        GroupKind::Suggested => {}
    }
    if let Some(key @ (GroupKey::Amazon(_) | GroupKey::AmazonRefund(_))) =
        GroupKey::parse(&group.key)
    {
        let none = amazon::Picks::new();
        let item_picks = picks.amazon.unwrap_or(&none);
        let detail = amazon_state(kernel, hint_feed_ids, paychecks, &key, item_picks)?;
        let (set, plan) = amazon_set(kernel, hint_feed_ids, group, &detail, paychecks)?;
        match plan {
            Some(plan) => {
                let evidence = match detail.kind {
                    amazon::GroupKind::Order => vec![(
                        amazon::classes_marker(&detail.observation_ids, &detail.lines),
                        amazon::CLASSES_MEDIA_TYPE,
                        "amazon-item-classes",
                        detail
                            .observation_ids
                            .iter()
                            .map(|id| EvidenceTarget::Observation(id.clone()))
                            .collect(),
                    )],
                    amazon::GroupKind::Refund => Vec::new(),
                };
                crate::reimburse::commit_charge(
                    kernel,
                    expected_revision,
                    &paychecks.cross,
                    set,
                    &plan,
                    evidence,
                )?;
            }
            None => commit_amazon(kernel, expected_revision, &set, &detail)?,
        }
        // Remember: an overridden item becomes an ASIN rule. The Commit
        // stands even if a rule cannot be written.
        if let Some((registry, entity_id)) = picks.remember {
            for rule in amazon::remembered_rules(entity_id, &detail) {
                let _ = registry.insert_amazon_rule(entity_id, &rule);
            }
        }
        if let Some((registry, entity_id)) = picks.rules {
            let used: Vec<String> = detail
                .lines
                .iter()
                .flat_map(|line| line.class.rule_ids.iter().cloned())
                .collect::<BTreeSet<String>>()
                .into_iter()
                .collect();
            if !used.is_empty() {
                let _ = registry.record_amazon_rule_hits(entity_id, &used);
            }
        }
        return Ok(());
    }
    if let Some(GroupKey::Mortgage(observation_id)) = GroupKey::parse(&group.key) {
        let none = Choices::new();
        let overrides = picks.overrides.unwrap_or(&none);
        let (detail, _) = mortgage_state(
            kernel,
            hint_feed_ids,
            paychecks,
            &observation_id,
            overrides,
            picks.legs,
        )?;
        let set = mortgage_set(kernel, hint_feed_ids, group, &detail)?;
        commit_mortgage(kernel, expected_revision, &set, &observation_id, &detail)?;
        if let Some((registry, entity_id)) = picks.remember {
            registry.save_recipe_defaults(
                entity_id,
                MORTGAGE_PAYMENT,
                &mortgage::defaults_to_save(&detail.loan.id, &detail.slots),
            )?;
        }
        return Ok(());
    }
    if let Some(GroupKey::Paycheck(instance)) = GroupKey::parse(&group.key) {
        let none = Choices::new();
        let overrides = picks.overrides.unwrap_or(&none);
        let (set, choices) = paycheck_set(kernel, hint_feed_ids, paychecks, &instance, overrides)?;
        commit_recipe(kernel, expected_revision, &set).map_err(kernel_err)?;
        if let Some((registry, entity_id)) = picks.remember {
            registry.save_recipe_defaults(
                entity_id,
                PAYCHECK,
                &paycheck::defaults_to_save(&choices),
            )?;
        }
        return Ok(());
    }
    if let Some(belongs) = picks.belongs {
        let (set, plan) = cross_charge_set(kernel, hint_feed_ids, paychecks, group, belongs)?;
        return crate::reimburse::commit_charge(
            kernel,
            expected_revision,
            &paychecks.cross,
            set,
            &plan,
            Vec::new(),
        );
    }
    let category_id = picks
        .category_id
        .filter(|id| !id.is_empty())
        .or(group.category_id.as_deref());
    let (set, category) = group_change_set(
        kernel,
        hint_feed_ids,
        group,
        category_id,
        picks.split_categories.unwrap_or_default(),
    )?;
    if let Some(GroupKey::Draft(draft_id)) = GroupKey::parse(&group.key) {
        let mut tx = kernel
            .begin_transaction(Some(expected_revision))
            .map_err(kernel_err)?;
        tx.dissolve_group(&draft_id).map_err(kernel_err)?;
        stage_changeset(&mut tx, &set).map_err(kernel_err)?;
        tx.commit().map_err(kernel_err)?;
    } else {
        commit_recipe(kernel, expected_revision, &set).map_err(kernel_err)?;
    }
    if let Some((registry, entity_id)) = picks.rules {
        let used = category.as_ref().map(|c| c.ledger_account_id.as_str());
        if group.kind == GroupKind::Suggested && !group.rule_ids.is_empty() {
            // Of the rules that proposed this group (one agreed pre-fill, or the
            // rules in a conflict), the ones whose category was used get a hit.
            // The Commit stands even if the count cannot be written.
            if let Ok(saved) = registry.saved_rules(entity_id) {
                let proposed: Vec<&SavedRule> = saved
                    .iter()
                    .filter(|rule| group.rule_ids.contains(&rule.id))
                    .collect();
                let ids = rules::hit_rule_ids(&proposed, used);
                if !ids.is_empty() {
                    let _ = registry.record_rule_hits(entity_id, &ids);
                }
            }
        }
    }
    Ok(())
}

/// Commit a mortgage payment with its escrow disbursements in one transaction.
/// Each disbursement that posts also writes a marker, linked to the debit, so
/// a later statement that lists the same disbursement skips it.
fn commit_mortgage(
    kernel: &mut Kernel,
    expected_revision: i64,
    set: &ChangeSet,
    observation_id: &str,
    detail: &mortgage::MortgageDetail,
) -> Result<(), AppError> {
    let mut tx = kernel
        .begin_transaction(Some(expected_revision))
        .map_err(kernel_err)?;
    stage_changeset(&mut tx, set).map_err(kernel_err)?;
    for plan in detail
        .disbursements
        .iter()
        .filter(|plan| plan.status == mortgage::DisbursementStatus::Post)
    {
        let record = tx
            .put_evidence(NewEvidence {
                bytes: plan.marker.clone(),
                filename: Some("escrow-disbursement".to_string()),
                media_type: Some(mortgage::DISBURSEMENT_MEDIA_TYPE.to_string()),
            })
            .map_err(kernel_err)?;
        tx.link_evidence(
            &record.document_id,
            EvidenceTarget::Observation(observation_id.to_string()),
        )
        .map_err(kernel_err)?;
    }
    tx.commit().map_err(kernel_err)?;
    Ok(())
}

/// Commit one group: the reviewer's click. A refusal writes nothing.
pub fn commit_group(
    kernel: &mut Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    key: &str,
    picks: &CommitPicks,
    expected_revision: i64,
) -> Result<(), AppError> {
    let board = load(kernel, hint_feed_ids, paychecks, None)?;
    if board.revision != expected_revision {
        return Err(AppError::new(
            "stale_revision",
            "the books changed; review again",
        ));
    }
    let group = find(&board, key)
        .cloned()
        .ok_or_else(|| AppError::new("gone", "that group is no longer on the board"))?;
    commit_found(
        kernel,
        hint_feed_ids,
        paychecks,
        &group,
        picks,
        expected_revision,
    )
}

/// Clear recipe: dissolve a draft so its observations return to the queue.
pub fn clear_recipe(
    kernel: &mut Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    key: &str,
    expected_revision: i64,
) -> Result<(), AppError> {
    let Some(GroupKey::Draft(draft_id)) = GroupKey::parse(key) else {
        return Err(AppError::new(
            "not_draft",
            "only an Interpreted draft can be cleared",
        ));
    };
    let board = load(kernel, hint_feed_ids, paychecks, None)?;
    if find(&board, key).is_none() {
        return Err(AppError::new(
            "gone",
            "that group is no longer on the board",
        ));
    }
    let mut tx = kernel
        .begin_transaction(Some(expected_revision))
        .map_err(kernel_err)?;
    tx.dissolve_group(&draft_id).map_err(kernel_err)?;
    tx.commit().map_err(kernel_err)?;
    Ok(())
}

/// A category name: 1 to 80 characters, no control characters.
pub fn category_name(value: &str) -> Result<&str, AppError> {
    let name = value.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(AppError::new(
            "category_name",
            "enter a category name of 1 to 80 characters",
        ));
    }
    Ok(name)
}

/// Add category inline: a new leaf category ledger account. Returns its id.
pub fn add_category(
    kernel: &mut Kernel,
    expected_revision: i64,
    name: &str,
    account_type: &str,
) -> Result<String, AppError> {
    let name = category_name(name)?;
    let account_type = match account_type {
        "expense" => AccountType::Expense,
        "income" => AccountType::Income,
        _ => return Err(AppError::new("category_type", "pick expense or income")),
    };
    if !kernel.ledger_categories_named(name)?.is_empty() {
        return Err(AppError::new(
            "category_exists",
            "a category with that name exists",
        ));
    }
    let mut tx = kernel
        .begin_transaction(Some(expected_revision))
        .map_err(kernel_err)?;
    let id = tx
        .create_ledger_account(NewLedgerAccount {
            id: None,
            financial_account_id: None,
            account_type,
            kind: LedgerKind::Category,
            parent_id: None,
            name: name.to_string(),
        })
        .map_err(kernel_err)?;
    tx.commit().map_err(kernel_err)?;
    Ok(id)
}

/// The Commit run's second step. Each group is its own commit (its own
/// verdict). It stops at the first refusal and reports how many committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub committed: usize,
    pub refused: Option<&'static str>,
}

pub fn commit_run(
    kernel: &mut Kernel,
    hint_feed_ids: &[String],
    paychecks: &ReviewInputs,
    keys: &[String],
    rule_hits: Option<(&Registry, &str)>,
    expected_revision: i64,
) -> Result<RunOutcome, AppError> {
    if kernel.revision()? != expected_revision {
        return Ok(RunOutcome {
            committed: 0,
            refused: Some("stale_revision"),
        });
    }
    let mut committed = 0;
    let mut revision = expected_revision;
    for key in keys {
        let board = load(kernel, hint_feed_ids, paychecks, None)?;
        let refused = match find(&board, key) {
            None => Some("gone"),
            Some(group) => match run_exclusion(group) {
                Some(reason) => Some(reason),
                None => commit_found(
                    kernel,
                    hint_feed_ids,
                    paychecks,
                    &group.clone(),
                    &CommitPicks {
                        rules: rule_hits,
                        ..CommitPicks::default()
                    },
                    revision,
                )
                .err()
                .map(|err| err.code),
            },
        };
        if refused.is_some() {
            return Ok(RunOutcome { committed, refused });
        }
        committed += 1;
        revision = kernel.revision()?;
    }
    Ok(RunOutcome {
        committed,
        refused: None,
    })
}

// ----- mortgage payments (slice 11) ---------------------------------------

/// What the mortgage groups read from the books once per board.
#[derive(Default)]
struct MortgageBooks {
    proposals: Vec<mortgage::Proposal>,
    expense: Vec<(String, String)>,
    escrow_assets: Vec<(String, String)>,
    /// sha256 of each posted escrow-disbursement marker.
    posted_markers: BTreeSet<String>,
}

fn mortgage_books(
    kernel: &Kernel,
    matched: &[MatchObservation],
    free: &[MatchObservation],
) -> Result<MortgageBooks, AppError> {
    let (stored, _) = mortgage::stored(kernel)?;
    if stored.is_empty() {
        return Ok(MortgageBooks::default());
    }
    let accounts = paycheck::entity_accounts(kernel)?;
    let loans = mortgage::loans(&accounts);
    let free_ids: BTreeSet<String> = free.iter().map(|row| row.id.clone()).collect();
    Ok(MortgageBooks {
        proposals: mortgage::proposals(&stored, &loans, &mortgage::debits(matched), &free_ids),
        expense: categories(kernel, "expense")?,
        escrow_assets: mortgage::escrow_assets(&accounts),
        posted_markers: mortgage::posted_markers(kernel)?,
    })
}

/// (Monarch category, amount) of each split row on one statement line.
fn monarch_rows(
    statement_id: &str,
    split_of: &BTreeMap<&str, &[String]>,
    facts: &BTreeMap<String, accounting_kernel::v2::HintLegFact>,
) -> Vec<(String, i64)> {
    let Some(ids) = split_of.get(statement_id) else {
        return Vec::new();
    };
    let rows: Vec<(String, i64)> = ids
        .iter()
        .filter_map(|id| facts.get(id))
        .map(|fact| (fact.category.clone(), fact.amount_minor.abs()))
        .collect();
    if rows.len() == ids.len() {
        rows
    } else {
        Vec::new()
    }
}

fn mortgage_detail_of(
    books: &MortgageBooks,
    proposal: &mortgage::Proposal,
    row: &MatchObservation,
    monarch: &[(String, i64)],
    defaults: &Choices,
    overrides: &Choices,
    edits: Option<&[mortgage::LegEdit]>,
) -> mortgage::MortgageDetail {
    mortgage::detail(&mortgage::DetailInputs {
        proposal,
        payment_minor: row.amount_minor,
        currency: &row.currency,
        monarch_rows: monarch,
        expense: &books.expense,
        escrow_assets: &books.escrow_assets,
        posted_markers: &books.posted_markers,
        defaults,
        overrides,
        edits,
    })
}

fn mortgage_group(
    proposal: &mortgage::Proposal,
    row: &MatchObservation,
    detail: &mortgage::MortgageDetail,
) -> ReviewGroup {
    let mut why = if proposal.evidence {
        vec!["mortgage_statement", "amount", "window"]
    } else {
        vec!["anticipated"]
    };
    if detail.monarch_agrees == Some(true) {
        why.push("monarch_hint");
    }
    ReviewGroup {
        key: GroupKey::Mortgage(proposal.observation_id.clone()).format(),
        kind: GroupKind::Suggested,
        recipe_id: MORTGAGE_PAYMENT.to_string(),
        tier: Some(if proposal.evidence {
            Tier::T2
        } else {
            Tier::T3
        }),
        why,
        substate: None,
        flags: detail.flags(),
        members: vec![member_of(row)],
        expected_roles: Vec::new(),
        occurred_date: row.occurred_date.clone(),
        rule_ids: Vec::new(),
        category_id: None,
        preferred_categories: Vec::new(),
        split_legs: Vec::new(),
    }
}

/// One mortgage group recomputed from the books with the reviewer's slot
/// overrides and leg edits: (detail, the debit).
fn mortgage_state(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    observation_id: &str,
    overrides: &Choices,
    edits: Option<&[mortgage::LegEdit]>,
) -> Result<(mortgage::MortgageDetail, MatchObservation), AppError> {
    let parts = load_parts(kernel, hint_feed_ids, None)?;
    let free = free_observations(&parts);
    let books = mortgage_books(kernel, &parts.matched, &free)?;
    let gone = || AppError::new("gone", "that mortgage payment is no longer on the board");
    let proposal = books
        .proposals
        .iter()
        .find(|p| p.observation_id == observation_id)
        .ok_or_else(gone)?;
    let row = free
        .iter()
        .find(|row| row.id == observation_id)
        .cloned()
        .ok_or_else(gone)?;
    let join = hint_join(kernel, hint_feed_ids, HINT_JOIN_WINDOW_DAYS)?;
    let split_of: BTreeMap<&str, &[String]> = join
        .split
        .iter()
        .map(|s| {
            (
                s.statement_observation_id.as_str(),
                s.hint_observation_ids.as_slice(),
            )
        })
        .collect();
    let facts = match split_of.get(observation_id) {
        Some(ids) => hint_leg_facts(kernel, ids)?
            .into_iter()
            .map(|fact| (fact.id.clone(), fact))
            .collect(),
        None => BTreeMap::new(),
    };
    let monarch = monarch_rows(observation_id, &split_of, &facts);
    let detail = mortgage_detail_of(
        &books,
        proposal,
        &row,
        &monarch,
        &inputs.mortgage_defaults,
        overrides,
        edits,
    );
    Ok((detail, row))
}

fn mortgage_set(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    group: &ReviewGroup,
    detail: &mortgage::MortgageDetail,
) -> Result<ChangeSet, AppError> {
    if detail.slots.iter().any(|slot| slot.rejected_override) {
        return Err(AppError::new(
            "bad_override",
            "pick an account from the list",
        ));
    }
    if let Some(code) = detail.commit_block() {
        return Err(AppError::new(code, format!("code={code}")));
    }
    let rows = match &detail.edits {
        Some(edits) => {
            if !mortgage::edits_use_known_accounts(edits, &detail.leg_accounts) {
                return Err(AppError::new("leg_account", "code=leg_account"));
            }
            mortgage::check_edits(detail.payment_minor, edits)
        }
        None => mortgage::check_legs(detail.payment_minor, &detail.legs),
    }
    .map_err(|problem| AppError::new(problem.code(), format!("code={}", problem.code())))?;
    let legs = legs(kernel, hint_feed_ids, group)?;
    let [leg] = legs.as_slice() else {
        return Err(AppError::new("shape", "code=shape"));
    };
    let parts: Vec<MortgagePart> = rows
        .into_iter()
        .map(|(ledger_account_id, amount_minor)| MortgagePart {
            ledger_account_id,
            amount_minor,
        })
        .collect();
    let set = expand_mortgage_payment(leg, &parts).map_err(fault)?;
    let disbursements = mortgage::escrow_parts(detail)
        .map_err(|code| AppError::new(code, format!("code={code}")))?;
    add_escrow_disbursements(set, &disbursements).map_err(fault)
}

/// The mortgage view of a group: its detail (with the reviewer's overrides
/// and leg edits) and the journal Commit would write, or why not yet. None
/// for any other group.
pub fn mortgage_view(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    group: &ReviewGroup,
    overrides: &Choices,
    edits: Option<&[mortgage::LegEdit]>,
) -> Result<Option<(mortgage::MortgageDetail, Preview)>, AppError> {
    let Some(GroupKey::Mortgage(observation_id)) = GroupKey::parse(&group.key) else {
        return Ok(None);
    };
    let (detail, _) = mortgage_state(
        kernel,
        hint_feed_ids,
        inputs,
        &observation_id,
        overrides,
        edits,
    )?;
    let preview = match mortgage_set(kernel, hint_feed_ids, group, &detail) {
        Ok(set) => Preview::Lines(planned_lines(kernel, &set)?),
        Err(err) => Preview::Missing(err.code),
    };
    Ok(Some((detail, preview)))
}

/// Save one loan's mortgage slots (interest, escrow, late fee) as recipe
/// defaults. A submitted id that is not a candidate refuses the save.
fn save_mortgage_defaults(
    kernel: &Kernel,
    registry: &Registry,
    entity_id: &str,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    observation_id: &str,
    submitted: &Choices,
) -> Result<usize, AppError> {
    let (detail, _) = mortgage_state(
        kernel,
        hint_feed_ids,
        inputs,
        observation_id,
        submitted,
        None,
    )?;
    if detail.slots.iter().any(|c| c.rejected_override) {
        return Err(AppError::new(
            "bad_override",
            "pick an account from the list",
        ));
    }
    registry.save_recipe_defaults(
        entity_id,
        MORTGAGE_PAYMENT,
        &mortgage::defaults_to_save(&detail.loan.id, &detail.slots),
    )
}

// ----- Amazon orders and refunds (slice 12) --------------------------------

/// Every block of the Amazon matching with its group key: orders, then refunds.
fn amazon_blocks(
    books: &amazon::AmazonBooks,
) -> Vec<(GroupKey, &amazon::Block, amazon::GroupKind)> {
    let orders = books.orders.blocks.iter().map(|block| {
        (
            GroupKey::Amazon(block.lines.clone()),
            block,
            amazon::GroupKind::Order,
        )
    });
    let refunds = books
        .refunds
        .blocks
        .iter()
        .filter_map(|block| match block.lines.as_slice() {
            [only] => Some((
                GroupKey::AmazonRefund(only.clone()),
                block,
                amazon::GroupKind::Refund,
            )),
            _ => None,
        });
    orders.chain(refunds).collect()
}

fn amazon_detail_of(
    books: &amazon::AmazonBooks,
    block: &amazon::Block,
    kind: amazon::GroupKind,
    inputs: &amazon::AmazonInputs,
    picks: &amazon::Picks,
    monarch: &[i64],
) -> amazon::AmazonDetail {
    match kind {
        amazon::GroupKind::Order => amazon::order_detail(books, block, inputs, picks, monarch),
        amazon::GroupKind::Refund => amazon::refund_detail(books, block, inputs, picks),
    }
}

fn amazon_group(
    key: &GroupKey,
    rows: &[&MatchObservation],
    detail: &amazon::AmazonDetail,
) -> ReviewGroup {
    let (recipe, hint) = match detail.kind {
        amazon::GroupKind::Order => (AMAZON_ORDER, "amazon_order"),
        amazon::GroupKind::Refund => (AMAZON_REFUND, "amazon_refund"),
    };
    let mut why = vec![hint, "amount", "window"];
    if detail.monarch_agrees == Some(true) {
        why.push("monarch_hint");
    }
    let members: Vec<ReviewMember> = rows.iter().map(|row| member_of(row)).collect();
    ReviewGroup {
        key: key.format(),
        kind: GroupKind::Suggested,
        recipe_id: recipe.to_string(),
        tier: Some(if detail.commit_block().is_none() {
            Tier::T2
        } else {
            Tier::T3
        }),
        why,
        substate: None,
        flags: detail.flags(),
        occurred_date: members
            .iter()
            .map(|m| m.occurred_date.clone())
            .min()
            .unwrap_or_default(),
        members,
        expected_roles: Vec::new(),
        rule_ids: Vec::new(),
        category_id: None,
        preferred_categories: Vec::new(),
        split_legs: Vec::new(),
    }
}

/// Monarch split amounts on one statement line, if it has a split hint.
fn monarch_amounts(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    observation_id: &str,
) -> Result<Vec<i64>, AppError> {
    let join = hint_join(kernel, hint_feed_ids, HINT_JOIN_WINDOW_DAYS)?;
    let split_of: BTreeMap<&str, &[String]> = join
        .split
        .iter()
        .map(|s| {
            (
                s.statement_observation_id.as_str(),
                s.hint_observation_ids.as_slice(),
            )
        })
        .collect();
    let facts = match split_of.get(observation_id) {
        Some(ids) => hint_leg_facts(kernel, ids)?
            .into_iter()
            .map(|fact| (fact.id.clone(), fact))
            .collect(),
        None => BTreeMap::new(),
    };
    Ok(monarch_rows(observation_id, &split_of, &facts)
        .into_iter()
        .map(|(_, amount)| amount)
        .collect())
}

/// One Amazon group recomputed from the books with the reviewer's picks.
fn amazon_state(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    key: &GroupKey,
    picks: &amazon::Picks,
) -> Result<amazon::AmazonDetail, AppError> {
    let gone = || AppError::new("gone", "that Amazon group is no longer on the board");
    let parts = load_parts(kernel, hint_feed_ids, None)?;
    let free: BTreeSet<String> = free_observations(&parts)
        .into_iter()
        .map(|row| row.id)
        .collect();
    let books = amazon::books(kernel, hint_feed_ids)?;
    let (_, block, kind) = amazon_blocks(&books)
        .into_iter()
        .find(|(found, _, _)| found == key)
        .ok_or_else(gone)?;
    if !block.lines.iter().all(|id| free.contains(id)) {
        return Err(gone());
    }
    let monarch = match (kind, block.lines.as_slice()) {
        (amazon::GroupKind::Order, [only]) => monarch_amounts(kernel, hint_feed_ids, only)?,
        _ => Vec::new(),
    };
    Ok(amazon_detail_of(
        &books,
        block,
        kind,
        &inputs.amazon,
        picks,
        &monarch,
    ))
}

/// The change set an Amazon group would commit, or why not yet. No write.
/// The Amazon change set for this entity's books, and the cross-entity plan
/// when items belong to another entity (ADR 0013): this entity's set then
/// carries a due-from (order) or due-to (refund) leg for those items.
fn amazon_set(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    group: &ReviewGroup,
    detail: &amazon::AmazonDetail,
    inputs: &ReviewInputs,
) -> Result<(ChangeSet, Option<crate::cross_entity::ChargePlan>), AppError> {
    let entities = &inputs.amazon.entities;
    let known = |slug: &str| slug == detail.home || entities.iter().any(|(s, _)| s == slug);
    if detail.lines.iter().any(|line| !known(&line.class.entity)) {
        return Err(AppError::new("bad_entity", "code=bad_entity"));
    }
    if let Some(code) = detail.commit_block() {
        return Err(AppError::new(code, format!("code={code}")));
    }
    let expense: BTreeSet<String> = categories(kernel, "expense")?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let mut charge = Vec::new();
    for leg in &detail.legs {
        let Some(category) = leg.category.clone() else {
            return Err(AppError::new("item_unresolved", "code=item_unresolved"));
        };
        if leg.entity == detail.home && !expense.contains(&category) {
            return Err(AppError::new("bad_category", "code=bad_category"));
        }
        charge.push(crate::cross_entity::ChargeLeg {
            entity: leg.entity.clone(),
            category,
            amount_minor: leg.amount_minor,
        });
    }
    let mut cross = inputs.cross.clone();
    if cross.home_slug.is_empty() {
        cross.home_slug = detail.home.clone();
    }
    let plan =
        crate::cross_entity::plan_charge(&cross, detail.kind == amazon::GroupKind::Order, &charge)
            .map_err(|code| AppError::new(code, format!("code={code}")))?;
    let parts: Vec<AmazonPart> = match &plan {
        Some(plan) => plan.home_parts.clone(),
        None => charge
            .iter()
            .map(|leg| AmazonPart {
                ledger_account_id: leg.category.clone(),
                amount_minor: leg.amount_minor,
                party_id: None,
            })
            .collect(),
    };
    let legs = legs(kernel, hint_feed_ids, group)?;
    let set = match detail.kind {
        amazon::GroupKind::Order => expand_amazon_order(&legs, &parts),
        amazon::GroupKind::Refund => expand_amazon_refund(&legs, &parts),
    }
    .map_err(fault)?;
    Ok((set, plan))
}

/// Recipes whose single line may be booked to another entity instead.
pub const CROSS_ENTITY_SOURCES: [&str; 3] = [CARD_PURCHASE, RECURRING_BILL, REFUND];

/// A Suggested one-line group booked to another entity: the paying half's
/// set (the line against the due-from or due-to account) and the plan.
fn cross_charge_set(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    group: &ReviewGroup,
    belongs: (&str, &str),
) -> Result<(ChangeSet, crate::cross_entity::ChargePlan), AppError> {
    if group.kind != GroupKind::Suggested
        || group.members.len() != 1
        || !CROSS_ENTITY_SOURCES.contains(&group.recipe_id.as_str())
    {
        return Err(AppError::new(
            "cross_entity_shape",
            "code=cross_entity_shape",
        ));
    }
    let (slug, category) = belongs;
    if slug == inputs.cross.home_slug {
        return Err(AppError::new("cross_entity_self", "code=cross_entity_self"));
    }
    let legs = legs(kernel, hint_feed_ids, group)?;
    let outflow = legs[0].direction == "outflow";
    let plan = crate::cross_entity::plan_charge(
        &inputs.cross,
        outflow,
        &[crate::cross_entity::ChargeLeg {
            entity: slug.to_string(),
            category: category.to_string(),
            amount_minor: legs[0].amount_minor,
        }],
    )
    .map_err(|code| AppError::new(code, format!("code={code}")))?
    .ok_or_else(|| AppError::new("cross_entity_self", "code=cross_entity_self"))?;
    let set = accounting_recipes::v2::expand_cross_entity_charge(&legs, &plan.home_parts)
        .map_err(fault)?;
    Ok((set, plan))
}

/// Both halves' journal lines for a charge plan.
fn cross_lines(
    kernel: &Kernel,
    inputs: &ReviewInputs,
    set: &ChangeSet,
    plan: &crate::cross_entity::ChargePlan,
) -> Result<Vec<PreviewLine>, AppError> {
    let group = set
        .groups
        .first()
        .ok_or_else(|| AppError::new("commit_refused", "empty"))?;
    let currency = group
        .postings
        .first()
        .map(|p| p.currency.clone())
        .unwrap_or_default();
    crate::reimburse::charge_preview(
        &inputs.cross,
        planned_lines(kernel, set)?,
        set.recipe_id,
        &group.effective_date,
        &currency,
        plan,
    )
}

/// The journal a one-line group would write when booked to another entity:
/// both entities' lines, or why not. None when the group cannot be.
pub fn cross_view(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    group: &ReviewGroup,
    belongs: (&str, &str),
) -> Result<Preview, AppError> {
    match cross_charge_set(kernel, hint_feed_ids, inputs, group, belongs) {
        Ok((set, plan)) => Ok(Preview::Lines(cross_lines(kernel, inputs, &set, &plan)?)),
        Err(err) if err.code == "gone" => Err(err),
        Err(err) => Ok(Preview::Missing(err.code)),
    }
}

/// Can this group be booked to another entity on the review page?
pub fn cross_eligible(group: &ReviewGroup) -> bool {
    group.kind == GroupKind::Suggested
        && group.members.len() == 1
        && CROSS_ENTITY_SOURCES.contains(&group.recipe_id.as_str())
}

/// Commit an Amazon group. An order also links a marker of the class each
/// item was booked to, so a later refund maps back. One transaction.
fn commit_amazon(
    kernel: &mut Kernel,
    expected_revision: i64,
    set: &ChangeSet,
    detail: &amazon::AmazonDetail,
) -> Result<(), AppError> {
    let mut tx = kernel
        .begin_transaction(Some(expected_revision))
        .map_err(kernel_err)?;
    stage_changeset(&mut tx, set).map_err(kernel_err)?;
    if detail.kind == amazon::GroupKind::Order {
        let record = tx
            .put_evidence(NewEvidence {
                bytes: amazon::classes_marker(&detail.observation_ids, &detail.lines),
                filename: Some("amazon-item-classes".to_string()),
                media_type: Some(amazon::CLASSES_MEDIA_TYPE.to_string()),
            })
            .map_err(kernel_err)?;
        for id in &detail.observation_ids {
            tx.link_evidence(&record.document_id, EvidenceTarget::Observation(id.clone()))
                .map_err(kernel_err)?;
        }
    }
    tx.commit().map_err(kernel_err)?;
    Ok(())
}

/// The Amazon view of a group: its detail with the reviewer's picks and the
/// journal Commit would write, or why not yet. None for any other group.
pub fn amazon_view(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    group: &ReviewGroup,
    picks: &amazon::Picks,
) -> Result<Option<(amazon::AmazonDetail, Preview)>, AppError> {
    let Some(key @ (GroupKey::Amazon(_) | GroupKey::AmazonRefund(_))) = GroupKey::parse(&group.key)
    else {
        return Ok(None);
    };
    let detail = amazon_state(kernel, hint_feed_ids, inputs, &key, picks)?;
    let preview = match amazon_set(kernel, hint_feed_ids, group, &detail, inputs) {
        Ok((set, None)) => Preview::Lines(planned_lines(kernel, &set)?),
        Ok((set, Some(plan))) => match cross_lines(kernel, inputs, &set, &plan) {
            Ok(lines) => Preview::Lines(lines),
            Err(err) => Preview::Missing(err.code),
        },
        Err(err) => Preview::Missing(err.code),
    };
    Ok(Some((detail, preview)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_rule_promotes_only_a_full_hint_set_to_t1() {
        let card = ["direction", "account_kind", "saved_rule", "category"];
        assert_eq!(tier(CARD_PURCHASE, &card, true), Tier::T1);
        assert_eq!(
            tier(CARD_PURCHASE, &card[..3], true),
            Tier::T3,
            "no category, no T1"
        );
        assert_eq!(tier(CARD_PURCHASE, &card, false), Tier::T2);
        let transfer = [
            "amount",
            "direction",
            "window",
            "account_kind",
            "saved_rule",
        ];
        assert_eq!(tier(TRANSFER, &transfer, true), Tier::T1);
        assert_eq!(tier(TRANSFER, &transfer[1..], true), Tier::T3);
    }

    #[test]
    fn rule_members_carry_account_direction_and_a_normalized_description() {
        let member = ReviewMember {
            observation_id: "O".into(),
            occurred_date: "2025-11-14".into(),
            financial_account_id: Some("CARD".into()),
            direction: Some("outflow".into()),
            amount_minor: Some(1),
            currency: Some("USD".into()),
        };
        assert_eq!(
            rule_members(
                &[member],
                &BTreeMap::from([("O".to_string(), "acme fuel 77".to_string())])
            ),
            vec![RuleMember {
                account_id: "CARD".into(),
                direction: "outflow".into(),
                description: Some("acme fuel 77".into())
            }]
        );
    }

    const A: &str = "01HZX0000000000000000000AA";
    const B: &str = "01HZX0000000000000000000BB";

    fn group(kind: GroupKind, recipe: &str, tier: Option<Tier>) -> ReviewGroup {
        ReviewGroup {
            key: "s.transfer.x".into(),
            kind,
            recipe_id: recipe.into(),
            tier,
            why: Vec::new(),
            substate: None,
            flags: Vec::new(),
            members: Vec::new(),
            expected_roles: Vec::new(),
            rule_ids: Vec::new(),
            category_id: None,
            preferred_categories: Vec::new(),
            split_legs: Vec::new(),
            occurred_date: "2025-10-01".into(),
        }
    }

    #[test]
    fn keys_round_trip_and_reject_junk() {
        let key = GroupKey::parse(&format!("s.transfer.{B}.{A}")).expect("key");
        assert_eq!(key.format(), format!("s.transfer.{A}.{B}"));
        assert_eq!(
            GroupKey::parse(&format!("d.{A}")),
            Some(GroupKey::Draft(A.into()))
        );
        assert_eq!(
            GroupKey::parse(&format!("r.{A}")),
            Some(GroupKey::Reconciled(A.into()))
        );
        let dup = format!("s.transfer.{A}.{A}");
        let two = format!("d.{A}.{B}");
        let unknown = format!("s.nosuch.{A}");
        for bad in [
            "",
            "s",
            "s.transfer",
            "x.abc",
            "d.nope",
            "s.transfer.<b>",
            dup.as_str(),
            two.as_str(),
            unknown.as_str(),
        ] {
            assert_eq!(GroupKey::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn tiers_follow_declared_hints() {
        let pair = ["amount", "direction", "window", "account_kind"];
        assert_eq!(tier(TRANSFER, &pair, false), Tier::T2);
        assert_eq!(tier(TRANSFER, &pair, true), Tier::T1);
        assert_eq!(tier(TRANSFER, &pair[..2], false), Tier::T3);
        assert_eq!(tier(CARD_PAYOFF, &pair, false), Tier::T2);
        assert_eq!(
            tier(CARD_PURCHASE, &["direction", "account_kind"], false),
            Tier::T3
        );
        assert_eq!(
            tier(
                CARD_PURCHASE,
                &["direction", "account_kind", "category"],
                true
            ),
            Tier::T1
        );
    }

    #[test]
    fn simple_recipes_and_category_types() {
        assert!(is_simple(TRANSFER));
        assert!(is_simple(CARD_PAYOFF));
        assert!(!is_simple(CARD_PURCHASE));
        assert!(!is_simple(PAYCHECK));
        assert_eq!(category_type(CARD_PURCHASE), Some("expense"));
        assert_eq!(category_type(DIVIDEND_INTEREST), Some("income"));
        assert_eq!(category_type(TRANSFER), None);
    }

    #[test]
    fn run_exclusions_name_the_reason() {
        assert_eq!(
            run_exclusion(&group(GroupKind::Suggested, TRANSFER, Some(Tier::T2))),
            None
        );
        assert_eq!(
            run_exclusion(&group(GroupKind::Suggested, TRANSFER, Some(Tier::T3))),
            Some("not_t1_t2")
        );
        assert_eq!(
            run_exclusion(&group(GroupKind::Suggested, CARD_PURCHASE, Some(Tier::T2))),
            Some("not_simple")
        );
        let mut flagged = group(GroupKind::Suggested, TRANSFER, Some(Tier::T2));
        flagged.flags.push("hint_tie");
        assert_eq!(run_exclusion(&flagged), Some("hint_tie"));
        let mut draft = group(GroupKind::Interpreted, TRANSFER, None);
        draft.substate = Some("blocked");
        assert_eq!(run_exclusion(&draft), Some("blocked"));
        draft.substate = Some("ready");
        assert_eq!(run_exclusion(&draft), None);
        assert_eq!(
            run_exclusion(&group(GroupKind::Reconciled, TRANSFER, None)),
            Some("reconciled")
        );
    }

    #[test]
    fn group_amount_prefers_outflows() {
        let mut g = group(GroupKind::Suggested, TRANSFER, None);
        for (id, dir) in [(A, "outflow"), (B, "inflow")] {
            g.members.push(ReviewMember {
                observation_id: id.into(),
                occurred_date: "2025-10-01".into(),
                financial_account_id: None,
                direction: Some(dir.into()),
                amount_minor: Some(500),
                currency: Some("USD".into()),
            });
        }
        assert_eq!(g.amount(), Some((500, "USD".to_string())));
        assert_eq!(group(GroupKind::Suggested, TRANSFER, None).amount(), None);
    }

    #[test]
    fn category_names_are_bounded() {
        assert_eq!(category_name("  Groceries ").expect("ok"), "Groceries");
        assert!(category_name("").is_err());
        assert!(category_name("a\nb").is_err());
        assert!(category_name(&"x".repeat(81)).is_err());
    }

    fn split_leg(amount_minor: i64, monarch: &str, category_id: Option<&str>) -> SplitLeg {
        SplitLeg {
            hint_observation_id: format!("h{amount_minor}"),
            amount_minor,
            currency: "USD".into(),
            monarch_category: monarch.into(),
            category_id: category_id.map(str::to_string),
        }
    }

    #[test]
    fn split_category_prefill_needs_one_leaf_with_that_name() {
        let leaves = vec![
            ("C1".to_string(), "Clothing".to_string()),
            ("C2".to_string(), "Gifts".to_string()),
            ("C3".to_string(), "gifts".to_string()),
        ];
        assert_eq!(
            prefill_split_category("  clothing ", &leaves),
            Some("C1".into())
        );
        assert_eq!(prefill_split_category("Gifts", &leaves), None);
        assert_eq!(prefill_split_category("Household", &leaves), None);
        assert_eq!(prefill_split_category("", &leaves), None);
    }

    #[test]
    fn split_choices_take_the_pick_then_the_prefill() {
        let legs = [
            split_leg(5_000, "Clothing", Some("C1")),
            split_leg(2_500, "Gifts", None),
            split_leg(1_500, "Household", None),
        ];
        assert_eq!(
            split_choices(&legs, &[]).unwrap_err().code,
            "needs_category"
        );
        assert_eq!(
            split_choices(&legs, &["".into(), "C2".into(), "C4".into()]).expect("all picked"),
            vec![
                ("C1".into(), 5_000),
                ("C2".into(), 2_500),
                ("C4".into(), 1_500)
            ]
        );
        assert_eq!(
            split_choices(&legs, &["C9".into(), "C2".into(), "C4".into()]).expect("override")[0],
            ("C9".to_string(), 5_000)
        );
    }
}

/// Normalized descriptions by observation id (rules::normalize_description).
/// They are read once to be matched against a saved rule's pattern and are
/// never stored, logged or rendered.
pub fn normalized_descriptions(
    kernel: &Kernel,
    observation_ids: &[String],
) -> Result<BTreeMap<String, String>, AppError> {
    Ok(observation_descriptions(kernel, observation_ids)?
        .into_iter()
        .map(|(id, text)| (id, rules::normalize_description(&text)))
        .collect())
}

/// A board member as a saved rule sees it.
pub fn rule_members(
    members: &[ReviewMember],
    descriptions: &BTreeMap<String, String>,
) -> Vec<RuleMember> {
    members
        .iter()
        .map(|m| RuleMember {
            account_id: m.financial_account_id.clone().unwrap_or_default(),
            direction: m.direction.clone().unwrap_or_default(),
            description: descriptions.get(&m.observation_id).cloned(),
        })
        .collect()
}

/// The scopes a rule made from this committed group may take, narrowest
/// first, as (code, label). The code is the Make a rule form's scope value.
/// A one-account group may be scoped by a description pattern or the whole
/// account; a transfer or card payoff takes its account pair.
pub fn rule_scope_options(group: &ReviewGroup) -> Vec<(&'static str, &'static str)> {
    if group.kind != GroupKind::Reconciled || group.recipe_id == PAYCHECK {
        return Vec::new();
    }
    match rules::default_scope(&rule_members(&group.members, &BTreeMap::new())) {
        Ok(rules::Scope::Account { .. }) => vec![
            ("account_regex", "This account + description regex"),
            ("account", "Whole account"),
        ],
        Ok(rules::Scope::AccountPair { .. }) => vec![("account_pair", "This account pair")],
        _ => Vec::new(),
    }
}

/// The category ledger account a reconciled group posted to, if any.
fn posted_category(
    kernel: &Kernel,
    group: &ReviewGroup,
    group_id: &str,
) -> Result<Option<String>, AppError> {
    let ids: Vec<String> = group
        .members
        .iter()
        .map(|m| m.observation_id.clone())
        .collect();
    let facts = review_command_facts(kernel, &ids, &[])?;
    for event in facts
        .events
        .iter()
        .filter(|e| !e.superseded && !e.is_reversal && e.group_ids.iter().any(|g| g == group_id))
    {
        for line in &event.lines {
            if let Some(row) = kernel.ledger_account(&line.ledger_account_id)? {
                if row.kind == LedgerKind::Category.as_str() {
                    return Ok(Some(row.id));
                }
            }
        }
    }
    Ok(None)
}

/// How the reviewer scoped a rule: the scope code from rule_scope_options and,
/// for account_regex, the typed pattern.
#[derive(Debug, Clone, Copy, Default)]
pub struct RuleChoice<'a> {
    pub scope_code: Option<&'a str>,
    pub pattern: Option<&'a str>,
}

/// Make a rule from one committed group: its recipe type, the chosen scope
/// (scope_code from rule_scope_options; None is the whole account or pair; a
/// description regex needs the typed pattern), and the category it posted to. Returns the rule id. The same rule twice is refused
/// (rule_exists); a rule never commits anything.
pub fn make_rule(
    kernel: &Kernel,
    registry: &Registry,
    entity_id: &str,
    hint_feed_ids: &[String],
    inputs: &ReviewInputs,
    key: &str,
    choice: RuleChoice<'_>,
) -> Result<String, AppError> {
    let Some(GroupKey::Reconciled(group_id)) = GroupKey::parse(key) else {
        return Err(AppError::new(
            "rule_not_committed",
            "a rule comes from a committed group",
        ));
    };
    let board = load(kernel, hint_feed_ids, inputs, None)?;
    let group = find(&board, key)
        .ok_or_else(|| AppError::new("gone", "that group is no longer on the board"))?;
    let category = posted_category(kernel, group, &group_id)?;
    let code = choice.scope_code.filter(|code| !code.is_empty());
    let default = rules::default_scope(&rule_members(&group.members, &BTreeMap::new()))
        .map_err(|code| AppError::new(code, format!("code={code}")))?;
    let scope_choice = match code {
        None => ScopeChoice::Default,
        Some("account_regex") => ScopeChoice::Regex(choice.pattern.unwrap_or("")),
        Some(code) if code == default.kind() => ScopeChoice::Default,
        Some(_) => {
            return Err(AppError::new(
                "rule_scope",
                "that scope does not fit this group",
            ))
        }
    };
    let descriptions = if matches!(scope_choice, ScopeChoice::Regex(_)) {
        let ids: Vec<String> = group
            .members
            .iter()
            .map(|m| m.observation_id.clone())
            .collect();
        normalized_descriptions(kernel, &ids)?
    } else {
        BTreeMap::new()
    };
    let members = rule_members(&group.members, &descriptions);
    let rule = rules::rule_from_group(
        entity_id,
        &group.recipe_id,
        &members,
        scope_choice,
        category.as_deref(),
        category_type(&group.recipe_id).is_some(),
        &group_id,
    )
    .map_err(|code| AppError::new(code, format!("code={code}")))?;
    if !registry.insert_saved_rule(entity_id, &rule)? {
        return Err(AppError::new("rule_exists", "that rule is already saved"));
    }
    Ok(rule.id)
}

/// One saved rule for the Rules list, with display names and how many groups
/// it proposes right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRow {
    pub rule: SavedRule,
    /// Account names in scope order (from, to for a pair).
    pub accounts: Vec<String>,
    pub category_name: Option<String>,
    pub proposing: usize,
    pub conflicting: usize,
}

pub fn rule_rows(
    kernel: &Kernel,
    board: &ReviewBoard,
    rules: &[SavedRule],
) -> Result<Vec<RuleRow>, AppError> {
    let mut out = Vec::new();
    for rule in rules {
        let accounts = rule
            .scope
            .accounts()
            .iter()
            .map(|id| {
                board
                    .accounts
                    .get(*id)
                    .map(|(name, _)| name.clone())
                    .unwrap_or_else(|| "(account gone)".to_string())
            })
            .collect();
        let category_name = match &rule.category_id {
            Some(id) => Some(
                kernel
                    .ledger_account(id)?
                    .map(|row| row.name)
                    .unwrap_or_else(|| "(category gone)".to_string()),
            ),
            None => None,
        };
        let with_rule =
            |g: &&ReviewGroup| g.kind == GroupKind::Suggested && g.rule_ids.contains(&rule.id);
        let proposing = board
            .groups
            .iter()
            .filter(with_rule)
            .filter(|g| !g.flags.contains(&"rule_conflict"))
            .count();
        let conflicting = board
            .groups
            .iter()
            .filter(with_rule)
            .filter(|g| g.flags.contains(&"rule_conflict"))
            .count();
        out.push(RuleRow {
            rule: rule.clone(),
            accounts,
            category_name,
            proposing,
            conflicting,
        });
    }
    Ok(out)
}
