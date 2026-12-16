//! Cross-entity charges and reimbursements (ADR 0013): the pure rules.
//!
//! A card or bank line in one entity's books may pay for another entity's
//! expense. It commits as two halves of one recipe instance (ADR 0004): the
//! paying entity credits the line and debits its due-from account; the other
//! entity debits the category and credits its due-to account. Each half opens
//! a claim. A reimbursement is two more halves, the debtor's bank outflow and
//! the creditor's inflow, paying the oldest open claims first.
//!
//! Nothing here reads SQLite or the registry; [`crate::reimburse`] does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use accounting_kernel::v2::Side;
use accounting_recipes::v2::{
    contract, within_window, AmazonPart, ChangeSet, HalfClaims, PlanState, PlannedClaimSettlement,
    PlannedGroup, PlannedHalf, PlannedLink, PlannedPosting, SETTLEMENT_WINDOW_DAYS, VERSION,
};

/// The recipe id the per-pair accounts are saved under in `recipe_defaults`.
pub const DEFAULTS_RECIPE: &str = "cross_entity";

/// Evidence media type of the counterpart half's spec, stored with the half
/// written first, so a half that did not land can be written later.
pub const HALF_SPEC_MEDIA_TYPE: &str = "application/vnd.ya.cross-entity-half+json";

/// Which inter-entity account: what the other entity owes this one (a
/// receivable) or what this entity owes it (a payable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Due {
    From,
    To,
}

impl Due {
    pub const BOTH: [Due; 2] = [Due::From, Due::To];

    /// The ledger kind the account must have.
    pub fn kind(self) -> &'static str {
        match self {
            Self::From => "receivable",
            Self::To => "payable",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::From => "due_from",
            Self::To => "due_to",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::From => "Due from",
            Self::To => "Due to",
        }
    }
}

/// The recipe_defaults slot of one pair account: "due_from.<entity id>".
pub fn slot(due: Due, counterpart_entity_id: &str) -> String {
    format!("{}.{counterpart_entity_id}", due.code())
}

/// The name a created account gets, and the name an unsaved default matches.
pub fn default_name(due: Due, counterpart_name: &str) -> String {
    format!("{} {counterpart_name}", due.label())
}

/// How one pair account resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DueAccount {
    /// Saved in recipe_defaults: (ledger account id, name).
    Saved(String, String),
    /// Not saved; exactly one account of the right kind has the default name.
    Named(String, String),
    /// Saved, but that account is gone or not of the right kind.
    Invalid,
    #[default]
    Missing,
}

impl DueAccount {
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Saved(id, _) | Self::Named(id, _) => Some(id),
            _ => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Saved(_, name) | Self::Named(_, name) => Some(name),
            _ => None,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Saved(..) => "saved",
            Self::Named(..) => "by_name",
            Self::Invalid => "invalid",
            Self::Missing => "missing",
        }
    }
}

/// Resolve one pair account: a saved choice wins when it is still an
/// account of the right kind; else exactly one account with the default name
/// (case-insensitive). `accounts` are (id, name) of the right kind.
pub fn resolve_due(
    saved: Option<&str>,
    accounts: &[(String, String)],
    due: Due,
    counterpart_name: &str,
) -> DueAccount {
    if let Some(saved) = saved {
        return match accounts.iter().find(|(id, _)| id == saved) {
            Some((id, name)) => DueAccount::Saved(id.clone(), name.clone()),
            None => DueAccount::Invalid,
        };
    }
    let wanted = default_name(due, counterpart_name).to_lowercase();
    let named: Vec<&(String, String)> = accounts
        .iter()
        .filter(|(_, name)| name.to_lowercase() == wanted)
        .collect();
    match named.as_slice() {
        [(id, name)] => DueAccount::Named(id.clone(), name.clone()),
        _ => DueAccount::Missing,
    }
}

/// Another registered entity, as one entity sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counterpart {
    pub slug: String,
    pub name: String,
    pub entity_id: String,
    pub party_id: String,
    /// This entity's receivable from it, and payable to it.
    pub due_from: DueAccount,
    pub due_to: DueAccount,
    /// Its receivable from this entity, and payable to this entity.
    pub their_due_from: DueAccount,
    pub their_due_to: DueAccount,
    /// Its leaf expense categories: (id, name).
    pub categories: Vec<(String, String)>,
}

impl Counterpart {
    pub fn due(&self, due: Due) -> &DueAccount {
        match due {
            Due::From => &self.due_from,
            Due::To => &self.due_to,
        }
    }

    pub fn their_due(&self, due: Due) -> &DueAccount {
        match due {
            Due::From => &self.their_due_from,
            Due::To => &self.their_due_to,
        }
    }

    /// Are all four pair accounts resolved?
    pub fn resolved(&self) -> bool {
        Due::BOTH
            .iter()
            .all(|d| self.due(*d).id().is_some() && self.their_due(*d).id().is_some())
    }
}

/// The review board's cross-entity inputs: this entity and every other one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrossInputs {
    /// The data directory, so a commit can open the other entity's books.
    pub data_dir: Option<PathBuf>,
    pub home_slug: String,
    pub home_name: String,
    pub home_entity_id: String,
    pub home_party_id: String,
    pub counterparts: Vec<Counterpart>,
}

impl CrossInputs {
    pub fn counterpart(&self, slug: &str) -> Option<&Counterpart> {
        self.counterparts.iter().find(|c| c.slug == slug)
    }

    pub fn by_entity_id(&self, entity_id: &str) -> Option<&Counterpart> {
        self.counterparts.iter().find(|c| c.entity_id == entity_id)
    }
}

// ---------------------------------------------------------------- charges

/// One leg of a charge: the entity (slug) and category it is booked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeLeg {
    pub entity: String,
    pub category: String,
    pub amount_minor: i64,
}

/// Both halves of one cross-entity charge, before ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargePlan {
    pub counterpart: String,
    /// True when the line paid out (an order); false for a refund inflow.
    pub outflow: bool,
    /// The inter-entity amount: the other entity's legs.
    pub amount_minor: i64,
    /// This entity's categories, then the due part (with the other party).
    pub home_parts: Vec<AmazonPart>,
    /// The other entity's categories, merged by category in leg order.
    pub their_parts: Vec<AmazonPart>,
    /// The other entity's due part (with this entity's party).
    pub their_due: AmazonPart,
}

/// Plan a charge whose legs may belong to another entity. None when every
/// leg is this entity's. Legs of more than one other entity are refused.
pub fn plan_charge(
    inputs: &CrossInputs,
    outflow: bool,
    legs: &[ChargeLeg],
) -> Result<Option<ChargePlan>, &'static str> {
    let foreign: BTreeSet<&str> = legs
        .iter()
        .filter(|l| l.entity != inputs.home_slug)
        .map(|l| l.entity.as_str())
        .collect();
    let Some(slug) = foreign.iter().next() else {
        return Ok(None);
    };
    if foreign.len() > 1 {
        return Err("cross_entity_many");
    }
    let Some(counterpart) = inputs.counterpart(slug) else {
        return Err("bad_entity");
    };
    if inputs.home_party_id.is_empty() || counterpart.party_id.is_empty() {
        return Err("inter_entity_unresolved");
    }
    let (home_due, their_due) = if outflow {
        (Due::From, Due::To)
    } else {
        (Due::To, Due::From)
    };
    let (Some(home_account), Some(their_account)) = (
        counterpart.due(home_due).id(),
        counterpart.their_due(their_due).id(),
    ) else {
        return Err("inter_entity_unresolved");
    };
    let mut home_parts = Vec::new();
    let mut their: Vec<AmazonPart> = Vec::new();
    let mut amount: i64 = 0;
    for leg in legs {
        if leg.amount_minor <= 0 {
            return Err("bad_amount");
        }
        if leg.entity == inputs.home_slug {
            home_parts.push(AmazonPart {
                ledger_account_id: leg.category.clone(),
                amount_minor: leg.amount_minor,
                party_id: None,
            });
            continue;
        }
        if !counterpart
            .categories
            .iter()
            .any(|(id, _)| *id == leg.category)
        {
            return Err("bad_category");
        }
        amount = amount.checked_add(leg.amount_minor).ok_or("bad_amount")?;
        match their
            .iter_mut()
            .find(|p| p.ledger_account_id == leg.category)
        {
            Some(part) => part.amount_minor += leg.amount_minor,
            None => their.push(AmazonPart {
                ledger_account_id: leg.category.clone(),
                amount_minor: leg.amount_minor,
                party_id: None,
            }),
        }
    }
    home_parts.push(AmazonPart {
        ledger_account_id: home_account.to_string(),
        amount_minor: amount,
        party_id: Some(counterpart.party_id.clone()),
    });
    Ok(Some(ChargePlan {
        counterpart: counterpart.slug.clone(),
        outflow,
        amount_minor: amount,
        home_parts,
        their_parts: their,
        their_due: AmazonPart {
            ledger_account_id: their_account.to_string(),
            amount_minor: amount,
            party_id: Some(inputs.home_party_id.clone()),
        },
    }))
}

// ---------------------------------------------------------------- half specs

/// One line of a half spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecLine {
    pub ledger_account_id: String,
    pub side: Side,
    pub amount_minor: i64,
    pub party_id: Option<String>,
}

/// What a half does to claims: open one per party line, or pay claims named
/// by their claim instance (the opening event's recipe instance).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecClaims {
    Open,
    /// (line index, claim instance, amount).
    Settle(Vec<(usize, String, i64)>),
}

/// A half to write in one entity's books, as plain values. It is stored as
/// evidence with the half written first, so a half that did not land can be
/// rebuilt from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfSpec {
    pub recipe_id: String,
    /// The entity whose books take this half.
    pub target_entity_id: String,
    /// The entity at the other end (the half's counterpart).
    pub counterpart_entity_id: String,
    pub recipe_instance_id: String,
    pub effective_date: String,
    pub currency: String,
    pub lines: Vec<SpecLine>,
    /// (line index, observation id) when the half posts an observation.
    pub link: Option<(usize, String)>,
    pub claims: SpecClaims,
}

fn side_code(side: Side) -> &'static str {
    match side {
        Side::Debit => "debit",
        Side::Credit => "credit",
    }
}

impl HalfSpec {
    /// The inter-entity amount: lines with a party, per currency.
    pub fn due_minor(&self) -> i64 {
        self.lines
            .iter()
            .filter(|l| l.party_id.is_some())
            .map(|l| l.amount_minor)
            .sum()
    }

    pub fn to_json(&self) -> Vec<u8> {
        let lines: Vec<serde_json::Value> = self
            .lines
            .iter()
            .map(|l| {
                serde_json::json!({
                    "ledger": l.ledger_account_id,
                    "side": side_code(l.side),
                    "amount": l.amount_minor,
                    "party": l.party_id,
                })
            })
            .collect();
        let settle: Vec<serde_json::Value> = match &self.claims {
            SpecClaims::Open => Vec::new(),
            SpecClaims::Settle(rows) => rows
                .iter()
                .map(|(line, claim, amount)| {
                    serde_json::json!({"line": line, "claim": claim, "amount": amount})
                })
                .collect(),
        };
        serde_json::json!({
            "version": 1,
            "recipe": self.recipe_id,
            "target": self.target_entity_id,
            "counterpart": self.counterpart_entity_id,
            "instance": self.recipe_instance_id,
            "date": self.effective_date,
            "currency": self.currency,
            "lines": lines,
            "link": self.link.as_ref().map(|(line, id)| serde_json::json!({"line": line, "observation": id})),
            "claims": if matches!(self.claims, SpecClaims::Open) { "open" } else { "settle" },
            "settle": settle,
        })
        .to_string()
        .into_bytes()
    }

    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        if v.get("version")?.as_i64()? != 1 {
            return None;
        }
        let text = |key: &str| v.get(key)?.as_str().map(str::to_string);
        let mut lines = Vec::new();
        for line in v.get("lines")?.as_array()? {
            lines.push(SpecLine {
                ledger_account_id: line.get("ledger")?.as_str()?.to_string(),
                side: match line.get("side")?.as_str()? {
                    "debit" => Side::Debit,
                    "credit" => Side::Credit,
                    _ => return None,
                },
                amount_minor: line.get("amount")?.as_i64()?,
                party_id: line.get("party")?.as_str().map(str::to_string),
            });
        }
        let link = match v.get("link")? {
            serde_json::Value::Null => None,
            link => Some((
                usize::try_from(link.get("line")?.as_u64()?).ok()?,
                link.get("observation")?.as_str()?.to_string(),
            )),
        };
        let claims = match v.get("claims")?.as_str()? {
            "open" => SpecClaims::Open,
            "settle" => {
                let mut rows = Vec::new();
                for row in v.get("settle")?.as_array()? {
                    rows.push((
                        usize::try_from(row.get("line")?.as_u64()?).ok()?,
                        row.get("claim")?.as_str()?.to_string(),
                        row.get("amount")?.as_i64()?,
                    ));
                }
                SpecClaims::Settle(rows)
            }
            _ => return None,
        };
        Some(Self {
            recipe_id: text("recipe")?,
            target_entity_id: text("target")?,
            counterpart_entity_id: text("counterpart")?,
            recipe_instance_id: text("instance")?,
            effective_date: text("date")?,
            currency: text("currency")?,
            lines,
            link,
            claims,
        })
    }

    /// The spec of a one-group set built by a recipe expander.
    pub fn from_set(
        set: &ChangeSet,
        target_entity_id: &str,
        counterpart_entity_id: &str,
        recipe_instance_id: &str,
        claims: SpecClaims,
    ) -> Option<Self> {
        let [group] = set.groups.as_slice() else {
            return None;
        };
        let currency = group.postings.first()?.currency.clone();
        if group.links.len() > 1 || group.postings.iter().any(|p| p.currency != currency) {
            return None;
        }
        Some(Self {
            recipe_id: set.recipe_id.to_string(),
            target_entity_id: target_entity_id.to_string(),
            counterpart_entity_id: counterpart_entity_id.to_string(),
            recipe_instance_id: recipe_instance_id.to_string(),
            effective_date: group.effective_date.clone(),
            currency,
            lines: group
                .postings
                .iter()
                .map(|p| SpecLine {
                    ledger_account_id: p.ledger_account_id.clone(),
                    side: p.side,
                    amount_minor: p.amount_minor,
                    party_id: p.party_id.clone(),
                })
                .collect(),
            link: group
                .links
                .first()
                .map(|l| (l.line_index, l.observation_id.clone())),
            claims,
        })
    }

    /// The change set that writes this half. `claims` maps a claim instance
    /// to this entity's open obligation id for it.
    pub fn change_set(
        &self,
        claims: &BTreeMap<String, String>,
        expectation_minor: i64,
    ) -> Result<ChangeSet, &'static str> {
        let recipe = contract(&self.recipe_id).ok_or("unknown_recipe")?;
        let claims = match &self.claims {
            SpecClaims::Open => HalfClaims::Open,
            SpecClaims::Settle(rows) => {
                let mut out = Vec::with_capacity(rows.len());
                for (line, claim, amount) in rows {
                    out.push(PlannedClaimSettlement {
                        line_index: *line,
                        obligation_id: claims.get(claim).cloned().ok_or("claim_gone")?,
                        amount_minor: *amount,
                    });
                }
                HalfClaims::Settle(out)
            }
        };
        let postings = self
            .lines
            .iter()
            .map(|l| PlannedPosting {
                ledger_account_id: l.ledger_account_id.clone(),
                currency: self.currency.clone(),
                side: l.side,
                amount_minor: l.amount_minor,
                party_id: l.party_id.clone(),
            })
            .collect();
        Ok(ChangeSet {
            recipe_id: recipe.code,
            recipe_version: VERSION,
            settlement_instance_id: None,
            groups: vec![PlannedGroup {
                role: recipe.code.to_string(),
                state: PlanState::Reconcile,
                effective_date: self.effective_date.clone(),
                description: recipe.code.to_string(),
                postings,
                links: self
                    .link
                    .iter()
                    .map(|(line, id)| PlannedLink {
                        line_index: *line,
                        observation_id: id.clone(),
                    })
                    .collect(),
                refund: None,
                members: Vec::new(),
            }],
            half: Some(PlannedHalf {
                recipe_instance_id: self.recipe_instance_id.clone(),
                counterpart_entity_id: self.counterpart_entity_id.clone(),
                expectations: vec![(self.currency.clone(), expectation_minor)],
                claims,
            }),
        })
    }
}

/// Attach the half fields to a set an expander built for this entity.
pub fn as_half(
    mut set: ChangeSet,
    recipe_instance_id: &str,
    counterpart_entity_id: &str,
    currency: &str,
    expectation_minor: i64,
    claims: HalfClaims,
) -> ChangeSet {
    set.half = Some(PlannedHalf {
        recipe_instance_id: recipe_instance_id.to_string(),
        counterpart_entity_id: counterpart_entity_id.to_string(),
        expectations: vec![(currency.to_string(), expectation_minor)],
        claims,
    });
    set
}

// ---------------------------------------------------------------- claims

/// One claim as a screen shows it. No text but names the user gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimView {
    /// The claim instance: the opening recipe instance.
    pub instance: String,
    pub obligation_id: String,
    pub ledger_account_id: String,
    pub counterpart: String,
    /// "receivable": the other entity owes this one; "payable": the reverse.
    pub direction: String,
    pub opened_date: String,
    pub currency: String,
    pub original_minor: i64,
    pub remaining_minor: i64,
}

impl ClaimView {
    /// Open until it nets to zero (INV-022); then Completed.
    pub fn status(&self) -> &'static str {
        if self.remaining_minor == 0 {
            "completed"
        } else {
            "open"
        }
    }
}

/// Net per (counterpart, currency): receivable minus payable, open claims
/// only. Display only (ADR 0013 section 4a); nothing posts it.
pub fn net_positions(claims: &[ClaimView]) -> Vec<(String, String, i64)> {
    let mut net: BTreeMap<(String, String), i64> = BTreeMap::new();
    for claim in claims.iter().filter(|c| c.remaining_minor > 0) {
        let sign = if claim.direction == "receivable" {
            1
        } else {
            -1
        };
        *net.entry((claim.counterpart.clone(), claim.currency.clone()))
            .or_default() += sign * claim.remaining_minor;
    }
    net.into_iter().map(|((c, cur), n)| (c, cur, n)).collect()
}

/// One claim instance both entities hold open with the same amount: the
/// debtor's payable and the creditor's receivable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedClaim {
    pub instance: String,
    pub opened_date: String,
    pub currency: String,
    pub remaining_minor: i64,
    pub debtor_obligation: String,
    pub creditor_obligation: String,
    pub debtor_ledger: String,
    pub creditor_ledger: String,
}

/// Claim instances open on both sides with equal open amounts. A claim open
/// on one side only, or with different amounts, is not settleable here; the
/// review gate and the reimbursements page report it.
pub fn shared_claims(debtor: &[ClaimView], creditor: &[ClaimView]) -> Vec<SharedClaim> {
    let mut out = Vec::new();
    for owed in debtor
        .iter()
        .filter(|c| c.direction == "payable" && c.remaining_minor > 0)
    {
        let Some(held) = creditor.iter().find(|c| {
            c.direction == "receivable"
                && c.instance == owed.instance
                && c.currency == owed.currency
                && c.remaining_minor == owed.remaining_minor
        }) else {
            continue;
        };
        out.push(SharedClaim {
            instance: owed.instance.clone(),
            opened_date: owed.opened_date.clone(),
            currency: owed.currency.clone(),
            remaining_minor: owed.remaining_minor,
            debtor_obligation: owed.obligation_id.clone(),
            creditor_obligation: held.obligation_id.clone(),
            debtor_ledger: owed.ledger_account_id.clone(),
            creditor_ledger: held.ledger_account_id.clone(),
        });
    }
    out.sort_by(|a, b| {
        (a.opened_date.as_str(), a.instance.as_str())
            .cmp(&(b.opened_date.as_str(), b.instance.as_str()))
    });
    out
}

/// Pay the oldest claims first: (claim instance, amount) per claim paid.
/// More than the open total is refused.
pub fn allocate(
    claims: &[SharedClaim],
    currency: &str,
    amount_minor: i64,
) -> Result<Vec<(String, i64)>, &'static str> {
    if amount_minor <= 0 {
        return Err("bad_amount");
    }
    let mut left = amount_minor;
    let mut out = Vec::new();
    for claim in claims.iter().filter(|c| c.currency == currency) {
        if left == 0 {
            break;
        }
        let pay = left.min(claim.remaining_minor);
        out.push((claim.instance.clone(), pay));
        left -= pay;
    }
    if left > 0 {
        return Err("settlement_exceeds_claims");
    }
    Ok(out)
}

/// One bank line a reimbursement half may post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashLine {
    pub observation_id: String,
    pub occurred_date: String,
    pub direction: String,
    pub account_kind: String,
    pub amount_minor: i64,
    pub currency: String,
}

fn cash_like(kind: &str) -> bool {
    matches!(kind, "checking" | "savings" | "cash")
}

/// Pair the debtor's bank outflows with the creditor's bank inflows: same
/// currency and amount, within the settlement window, at most the open
/// claims in that currency. One-to-one, closest dates first. Returns index
/// pairs (debtor line, creditor line).
pub fn settlement_pairs(
    debtor: &[CashLine],
    creditor: &[CashLine],
    open: &BTreeMap<String, i64>,
) -> Vec<(usize, usize)> {
    let mut candidates = Vec::new();
    for (d, out) in debtor.iter().enumerate() {
        if out.direction != "outflow" || !cash_like(&out.account_kind) {
            continue;
        }
        let limit = open.get(&out.currency).copied().unwrap_or(0);
        if out.amount_minor <= 0 || out.amount_minor > limit {
            continue;
        }
        for (c, inflow) in creditor.iter().enumerate() {
            if inflow.direction != "inflow"
                || !cash_like(&inflow.account_kind)
                || inflow.currency != out.currency
                || inflow.amount_minor != out.amount_minor
                || !within_window(
                    &out.occurred_date,
                    &inflow.occurred_date,
                    SETTLEMENT_WINDOW_DAYS,
                )
            {
                continue;
            }
            let gap = accounting_kernel::v2::days_apart(&out.occurred_date, &inflow.occurred_date)
                .map(i64::abs)
                .unwrap_or(i64::MAX);
            candidates.push((gap, d, c));
        }
    }
    candidates.sort_by(|a, b| {
        (
            a.0,
            &debtor[a.1].observation_id,
            &creditor[a.2].observation_id,
        )
            .cmp(&(
                b.0,
                &debtor[b.1].observation_id,
                &creditor[b.2].observation_id,
            ))
    });
    let (mut used_d, mut used_c) = (BTreeSet::new(), BTreeSet::new());
    let mut out = Vec::new();
    for (_, d, c) in candidates {
        if used_d.contains(&d) || used_c.contains(&c) {
            continue;
        }
        used_d.insert(d);
        used_c.insert(c);
        out.push((d, c));
    }
    out.sort();
    out
}

/// A settlement's key: "x.<debtor slug>.<debtor line>.<creditor slug>.<creditor line>".
pub fn settlement_key(
    debtor: &str,
    debtor_line: &str,
    creditor: &str,
    creditor_line: &str,
) -> String {
    format!("x.{debtor}.{debtor_line}.{creditor}.{creditor_line}")
}

/// Parse a settlement key: (debtor slug, debtor line, creditor slug, creditor line).
pub fn parse_settlement_key(key: &str) -> Option<(String, String, String, String)> {
    let parts: Vec<&str> = key.split('.').collect();
    let ["x", debtor, debtor_line, creditor, creditor_line] = parts.as_slice() else {
        return None;
    };
    let slug_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 40
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    if !slug_ok(debtor)
        || !slug_ok(creditor)
        || debtor == creditor
        || !accounting_kernel::v2::is_ulid(debtor_line)
        || !accounting_kernel::v2::is_ulid(creditor_line)
    {
        return None;
    }
    Some((
        debtor.to_string(),
        debtor_line.to_string(),
        creditor.to_string(),
        creditor_line.to_string(),
    ))
}

// ---------------------------------------------------------------- half checks

/// One current half, reduced to what pairing needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfSummary {
    pub instance: String,
    pub event_id: String,
    pub recipe_id: String,
    pub effective_date: String,
    pub counterpart_entity_id: String,
    /// (currency, amount) the counterpart half must carry.
    pub expectations: Vec<(String, i64)>,
    /// Inter-entity amount per currency: party lines whose party is the
    /// counterpart entity's party.
    pub due: BTreeMap<String, i64>,
    /// INV-021: every party line's amount is attributed to claims it opened
    /// or settled.
    pub attributed: bool,
}

/// Summaries of one entity's current halves. `party_of` maps a counterpart
/// entity id to its party id; a party line counts as inter-entity only when
/// its party is the counterpart's.
pub fn summaries(
    facts: &accounting_kernel::v2::ClaimFacts,
    party_of: &BTreeMap<String, String>,
) -> Vec<HalfSummary> {
    let mut opened: BTreeMap<&str, i64> = BTreeMap::new();
    for claim in &facts.claims {
        *opened.entry(claim.opened_event_id.as_str()).or_default() += claim.original_minor;
    }
    let mut settled: BTreeMap<&str, i64> = BTreeMap::new();
    for row in &facts.settlements {
        *settled.entry(row.event_id.as_str()).or_default() += row.amount_minor;
    }
    facts
        .halves
        .iter()
        .map(|half| {
            let party = party_of.get(&half.counterpart_entity_id);
            let mut due: BTreeMap<String, i64> = BTreeMap::new();
            let (mut opening, mut reducing) = (0i64, 0i64);
            for line in half.lines.iter().filter(|l| l.party_id.is_some()) {
                if line.party_id.as_ref() == party {
                    *due.entry(line.currency.clone()).or_default() += line.amount_minor;
                }
                match (line.kind.as_str(), line.side.as_str()) {
                    ("receivable", "debit") | ("payable", "credit") => opening += line.amount_minor,
                    ("receivable", "credit") | ("payable", "debit") => {
                        reducing += line.amount_minor
                    }
                    _ => {}
                }
            }
            let event = half.event_id.as_str();
            HalfSummary {
                instance: half.recipe_instance_id.clone(),
                event_id: half.event_id.clone(),
                recipe_id: half.recipe_id.clone(),
                effective_date: half.effective_date.clone(),
                counterpart_entity_id: half.counterpart_entity_id.clone(),
                expectations: half.expectations.clone(),
                due,
                attributed: opened.get(event).copied().unwrap_or(0) == opening
                    && settled.get(event).copied().unwrap_or(0) == reducing,
            }
        })
        .collect()
}

/// Problems with one entity's halves against the other entities' halves:
/// (instance, code). Codes: missing_half, expectation_mismatch,
/// unknown_counterpart, claims_unattributed.
pub fn half_findings(
    home_entity_id: &str,
    home: &[HalfSummary],
    others: &BTreeMap<String, Vec<HalfSummary>>,
) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for half in home {
        if !half.attributed {
            out.push((half.instance.clone(), "claims_unattributed"));
        }
        let Some(theirs) = others.get(&half.counterpart_entity_id) else {
            out.push((half.instance.clone(), "unknown_counterpart"));
            continue;
        };
        let Some(pair) = theirs.iter().find(|h| h.instance == half.instance) else {
            out.push((half.instance.clone(), "missing_half"));
            continue;
        };
        let expected: BTreeMap<String, i64> = half.expectations.iter().cloned().collect();
        if pair.counterpart_entity_id != home_entity_id || expected != pair.due {
            out.push((half.instance.clone(), "expectation_mismatch"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counterpart() -> Counterpart {
        Counterpart {
            slug: "sidecar".into(),
            name: "Sidecar".into(),
            entity_id: "E2".into(),
            party_id: "P2".into(),
            due_from: DueAccount::Saved("H-AR".into(), "Due from Sidecar".into()),
            due_to: DueAccount::Named("H-AP".into(), "Due to Sidecar".into()),
            their_due_from: DueAccount::Named("S-AR".into(), "Due from Home".into()),
            their_due_to: DueAccount::Named("S-AP".into(), "Due to Home".into()),
            categories: vec![
                ("S-SUP".into(), "Supplies".into()),
                ("S-REP".into(), "Repairs".into()),
            ],
        }
    }

    fn inputs() -> CrossInputs {
        CrossInputs {
            data_dir: None,
            home_slug: "home".into(),
            home_name: "Home".into(),
            home_entity_id: "E1".into(),
            home_party_id: "P1".into(),
            counterparts: vec![counterpart()],
        }
    }

    fn leg(entity: &str, category: &str, amount: i64) -> ChargeLeg {
        ChargeLeg {
            entity: entity.into(),
            category: category.into(),
            amount_minor: amount,
        }
    }

    #[test]
    fn a_saved_account_wins_and_an_unsaved_one_resolves_only_by_a_unique_name() {
        let accounts = vec![
            ("A1".to_string(), "Due from Sidecar".to_string()),
            ("A2".to_string(), "Other".to_string()),
        ];
        assert_eq!(
            resolve_due(Some("A2"), &accounts, Due::From, "Sidecar"),
            DueAccount::Saved("A2".into(), "Other".into())
        );
        assert_eq!(
            resolve_due(Some("GONE"), &accounts, Due::From, "Sidecar"),
            DueAccount::Invalid
        );
        assert_eq!(
            resolve_due(None, &accounts, Due::From, "sidecar"),
            DueAccount::Named("A1".into(), "Due from Sidecar".into())
        );
        let twice = vec![
            ("A1".to_string(), "Due from Sidecar".to_string()),
            ("A3".to_string(), "DUE FROM SIDECAR".to_string()),
        ];
        assert_eq!(
            resolve_due(None, &twice, Due::From, "Sidecar"),
            DueAccount::Missing
        );
        assert_eq!(slot(Due::To, "E2"), "due_to.E2");
    }

    #[test]
    fn a_mixed_charge_plans_a_due_from_leg_and_the_other_entitys_categories() {
        let plan = plan_charge(
            &inputs(),
            true,
            &[
                leg("home", "H-FOOD", 1_000),
                leg("sidecar", "S-SUP", 300),
                leg("sidecar", "S-REP", 200),
                leg("sidecar", "S-SUP", 100),
            ],
        )
        .expect("plan")
        .expect("cross");
        assert_eq!(plan.amount_minor, 600);
        assert_eq!(plan.home_parts.len(), 2);
        assert_eq!(plan.home_parts[1].ledger_account_id, "H-AR");
        assert_eq!(plan.home_parts[1].party_id.as_deref(), Some("P2"));
        assert_eq!(plan.their_parts.len(), 2);
        assert_eq!(plan.their_parts[0].amount_minor, 400);
        assert_eq!(plan.their_due.ledger_account_id, "S-AP");
        assert_eq!(plan.their_due.party_id.as_deref(), Some("P1"));
        // A refund flips the accounts.
        let refund = plan_charge(&inputs(), false, &[leg("sidecar", "S-SUP", 50)])
            .expect("plan")
            .expect("cross");
        assert_eq!(refund.home_parts[0].ledger_account_id, "H-AP");
        assert_eq!(refund.their_due.ledger_account_id, "S-AR");
        // Only this entity's legs: no plan.
        assert_eq!(
            plan_charge(&inputs(), true, &[leg("home", "H-FOOD", 5)]),
            Ok(None)
        );
    }

    #[test]
    fn a_charge_is_refused_clearly_when_accounts_or_categories_do_not_resolve() {
        let mut missing = inputs();
        missing.counterparts[0].their_due_to = DueAccount::Missing;
        assert_eq!(
            plan_charge(&missing, true, &[leg("sidecar", "S-SUP", 5)]),
            Err("inter_entity_unresolved")
        );
        // The refund direction does not need the missing account.
        assert!(plan_charge(&missing, false, &[leg("sidecar", "S-SUP", 5)]).is_ok());
        assert_eq!(
            plan_charge(&inputs(), true, &[leg("sidecar", "H-FOOD", 5)]),
            Err("bad_category")
        );
        assert_eq!(
            plan_charge(&inputs(), true, &[leg("elsewhere", "S-SUP", 5)]),
            Err("bad_entity")
        );
        let mut two = inputs();
        let mut third = counterpart();
        third.slug = "third".into();
        two.counterparts.push(third);
        assert_eq!(
            plan_charge(
                &two,
                true,
                &[leg("sidecar", "S-SUP", 5), leg("third", "S-SUP", 5)]
            ),
            Err("cross_entity_many")
        );
    }

    fn claim(instance: &str, direction: &str, date: &str, remaining: i64) -> ClaimView {
        ClaimView {
            instance: instance.into(),
            obligation_id: format!("{direction}-{instance}"),
            ledger_account_id: direction.into(),
            counterpart: "x".into(),
            direction: direction.into(),
            opened_date: date.into(),
            currency: "USD".into(),
            original_minor: remaining,
            remaining_minor: remaining,
        }
    }

    #[test]
    fn a_reimbursement_pays_the_oldest_shared_claims_first() {
        let debtor = vec![
            claim("R2", "payable", "2025-10-09", 50),
            claim("R1", "payable", "2025-10-01", 120),
            claim("R3", "payable", "2025-10-10", 80),
        ];
        // R3 disagrees on the amount: not settleable.
        let creditor = vec![
            claim("R1", "receivable", "2025-10-01", 120),
            claim("R2", "receivable", "2025-10-09", 50),
            claim("R3", "receivable", "2025-10-10", 70),
        ];
        let shared = shared_claims(&debtor, &creditor);
        assert_eq!(shared.len(), 2);
        assert_eq!(shared[0].instance, "R1");
        assert_eq!(
            allocate(&shared, "USD", 70),
            Ok(vec![("R1".to_string(), 70)])
        );
        assert_eq!(
            allocate(&shared, "USD", 150),
            Ok(vec![("R1".to_string(), 120), ("R2".to_string(), 30)])
        );
        assert_eq!(
            allocate(&shared, "USD", 171),
            Err("settlement_exceeds_claims")
        );
        assert_eq!(
            allocate(&shared, "EUR", 1),
            Err("settlement_exceeds_claims")
        );
        let net = net_positions(&[
            claim("R1", "receivable", "d", 120),
            claim("R2", "payable", "d", 50),
        ]);
        assert_eq!(net, vec![("x".to_string(), "USD".to_string(), 70)]);
        let mut done = claim("R1", "receivable", "d", 0);
        done.original_minor = 120;
        assert_eq!(done.status(), "completed");
    }

    fn cash(id: &str, date: &str, direction: &str, amount: i64) -> CashLine {
        CashLine {
            observation_id: id.into(),
            occurred_date: date.into(),
            direction: direction.into(),
            account_kind: "checking".into(),
            amount_minor: amount,
            currency: "USD".into(),
        }
    }

    #[test]
    fn settlement_pairs_match_amount_window_and_the_open_total_one_to_one() {
        let debtor = vec![
            cash("D1", "2025-10-20", "outflow", 7_000),
            cash("D2", "2025-10-21", "outflow", 7_000),
            cash("D3", "2025-10-21", "outflow", 99_000),
            cash("D4", "2025-10-21", "inflow", 7_000),
        ];
        let creditor = vec![
            cash("C1", "2025-10-22", "inflow", 7_000),
            cash("C2", "2025-11-30", "inflow", 7_000),
            cash("C3", "2025-10-21", "inflow", 99_000),
        ];
        let open = BTreeMap::from([("USD".to_string(), 12_000)]);
        assert_eq!(settlement_pairs(&debtor, &creditor, &open), vec![(1, 0)]);
        let key = settlement_key(
            "sidecar",
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "home",
            "01ARZ3NDEKTSV4RRFFQ69G5FAW",
        );
        let parsed = parse_settlement_key(&key).expect("key");
        assert_eq!(parsed.0, "sidecar");
        assert!(parse_settlement_key("x.a.b.c.d").is_none());
        assert!(parse_settlement_key(&key.replace("home", "sidecar")).is_none());
    }

    #[test]
    fn a_half_spec_round_trips_and_builds_its_change_set() {
        let spec = HalfSpec {
            recipe_id: "cross_entity_settlement".into(),
            target_entity_id: "E1".into(),
            counterpart_entity_id: "E2".into(),
            recipe_instance_id: "I1".into(),
            effective_date: "2025-10-22".into(),
            currency: "USD".into(),
            lines: vec![
                SpecLine {
                    ledger_account_id: "BANK".into(),
                    side: Side::Debit,
                    amount_minor: 70,
                    party_id: None,
                },
                SpecLine {
                    ledger_account_id: "AR".into(),
                    side: Side::Credit,
                    amount_minor: 70,
                    party_id: Some("P2".into()),
                },
            ],
            link: Some((0, "OBS".into())),
            claims: SpecClaims::Settle(vec![(1, "R1".into(), 70)]),
        };
        let back = HalfSpec::from_json(&spec.to_json()).expect("parse");
        assert_eq!(back, spec);
        assert_eq!(spec.due_minor(), 70);
        let claims = BTreeMap::from([("R1".to_string(), "OB1".to_string())]);
        let set = spec.change_set(&claims, 70).expect("set");
        let half = set.half.expect("half");
        assert_eq!(
            half.claims,
            HalfClaims::Settle(vec![PlannedClaimSettlement {
                line_index: 1,
                obligation_id: "OB1".into(),
                amount_minor: 70
            }])
        );
        assert_eq!(set.groups[0].links[0].observation_id, "OBS");
        assert_eq!(
            spec.change_set(&BTreeMap::new(), 70).expect_err("gone"),
            "claim_gone"
        );
    }

    fn summary(instance: &str, counterpart: &str, expected: i64, due: i64) -> HalfSummary {
        HalfSummary {
            instance: instance.into(),
            event_id: format!("ev-{instance}"),
            recipe_id: "cross_entity_charge".into(),
            effective_date: "2025-10-01".into(),
            counterpart_entity_id: counterpart.into(),
            expectations: vec![("USD".into(), expected)],
            due: BTreeMap::from([("USD".to_string(), due)]),
            attributed: true,
        }
    }

    #[test]
    fn half_findings_report_missing_and_mismatched_halves() {
        let home = vec![
            summary("I1", "E2", 600, 600),
            summary("I2", "E2", 600, 600),
            summary("I3", "E2", 600, 600),
            summary("I4", "E9", 1, 1),
        ];
        let others = BTreeMap::from([(
            "E2".to_string(),
            vec![summary("I1", "E1", 600, 600), summary("I3", "E1", 600, 599)],
        )]);
        assert_eq!(
            half_findings("E1", &home, &others),
            vec![
                ("I2".to_string(), "missing_half"),
                ("I3".to_string(), "expectation_mismatch"),
                ("I4".to_string(), "unknown_counterpart"),
            ]
        );
    }
}
