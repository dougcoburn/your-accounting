//! ChangeSet values. No database types.

use accounting_kernel::v2::Side;

/// A recipe could not build a commit. `code` is a short token. It is never
/// an amount, a description, or a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecipeFault {
    pub code: &'static str,
}

impl RecipeFault {
    pub const fn new(code: &'static str) -> Self {
        Self { code }
    }
}

/// What one recipe occurrence asks the kernel to commit.
///
/// `settlement_instance_id` is written on the settlement groups so the lines
/// of one paycheck can be read back together. It is not an ADR 0004 recipe
/// instance: the events leave `recipe_instance_id` unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSet {
    pub recipe_id: &'static str,
    pub recipe_version: &'static str,
    pub settlement_instance_id: Option<String>,
    pub groups: Vec<PlannedGroup>,
    /// One half of a cross-entity recipe instance (ADR 0004, ADR 0013): the
    /// set then holds exactly one reconciled group, whose event carries it.
    pub half: Option<PlannedHalf>,
}

/// The cross-entity fields of a half, and what it does to claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedHalf {
    pub recipe_instance_id: String,
    pub counterpart_entity_id: String,
    /// (currency, amount) the counterpart half carries, one per currency.
    pub expectations: Vec<(String, i64)>,
    pub claims: HalfClaims,
}

/// Every posting with a party opens a claim, or named lines settle claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HalfClaims {
    Open,
    Settle(Vec<PlannedClaimSettlement>),
}

/// Pay part of an open claim with the posting at `line_index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedClaimSettlement {
    pub line_index: usize,
    pub obligation_id: String,
    pub amount_minor: i64,
}

/// One settlement group inside a [`ChangeSet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedGroup {
    pub role: String,
    pub state: PlanState,
    pub effective_date: String,
    /// A recipe code or a slot role. Not source text.
    pub description: String,
    pub postings: Vec<PlannedPosting>,
    pub links: Vec<PlannedLink>,
    pub refund: Option<PlannedRefund>,
    pub members: Vec<PlannedMember>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanState {
    /// Open the group already reconciled. It has postings and no expected slot.
    Reconcile,
    /// Draft. It has members and no postings (INV-006).
    Draft,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPosting {
    pub ledger_account_id: String,
    pub currency: String,
    pub side: Side,
    pub amount_minor: i64,
    /// The counterparty of a receivable or payable line (ADR 0003).
    pub party_id: Option<String>,
}

/// Observation link by line position, the same index observation import uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedLink {
    pub line_index: usize,
    pub observation_id: String,
}

/// A contra-expense link. The cap is checked before insert and again by INV-015.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRefund {
    pub line_index: usize,
    pub purchase_posting_id: String,
    pub amount_minor: i64,
    pub purchase_amount_minor: i64,
    pub already_linked_minor: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedMember {
    Observation {
        role: String,
        observation_id: String,
    },
    Expected {
        role: String,
    },
}

pub(crate) fn postings_balance(postings: &[PlannedPosting]) -> bool {
    let mut nets: Vec<(&str, i64)> = Vec::new();
    for posting in postings {
        if posting.amount_minor <= 0 || posting.currency.is_empty() {
            return false;
        }
        let signed = match posting.side {
            Side::Debit => posting.amount_minor,
            Side::Credit => -posting.amount_minor,
        };
        if let Some((_, net)) = nets
            .iter_mut()
            .find(|(currency, _)| *currency == posting.currency)
        {
            match net.checked_add(signed) {
                Some(next) => *net = next,
                None => return false,
            }
        } else {
            nets.push((posting.currency.as_str(), signed));
        }
    }
    !nets.is_empty() && nets.iter().all(|(_, net)| *net == 0)
}
