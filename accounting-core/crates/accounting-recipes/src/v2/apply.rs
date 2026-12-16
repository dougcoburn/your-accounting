//! Write a [`ChangeSet`] through the kernel transaction.
//!
//! `commit_recipe` and `stage_changeset` do not know which screen, tool, or
//! command built the set. A caller that already holds a transaction uses
//! `stage_changeset` and commits itself.

use accounting_kernel::v2::{
    is_ulid, ClaimSettlementKind, Code, CounterpartExpectation, DraftGroup, Error, GroupMember,
    Kernel, NewClaimSettlement, NewEvent, NewObligation, NewPosting, ParticipantPayload,
    ParticipantPayloads, ReconcileGroup, Side, Transaction, OBSERVATION_IMPORT_ID,
};

use crate::v2::contract::{self, fault};
use crate::v2::expand::refund_within_cap;
use crate::v2::model::{
    ChangeSet, HalfClaims, PlanState, PlannedGroup, PlannedHalf, PlannedMember, PlannedPosting,
    RecipeFault,
};
use crate::v2::participant::{RefundLink, PARTICIPANT_ID};

/// One group this commit opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedGroup {
    pub group_id: String,
    pub recipe_id: String,
    pub role: String,
    pub state: &'static str,
    pub event_id: Option<String>,
}

/// The groups written for one [`ChangeSet`], in plan order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedRecipe {
    pub groups: Vec<AppliedGroup>,
    pub settlement_instance_id: Option<String>,
}

/// Map a domain fault onto the kernel error envelope. The token is the fault
/// code. Amounts, labels, and descriptions are not copied.
pub fn fault_to_error(fault: RecipeFault) -> Error {
    match fault.code {
        "refund_cap" => Error::new(Code::RefundCapExceeded, &["INV-015"], vec![]),
        "unmapped_label"
        | "not_ready"
        | "incomplete"
        | "earnings_do_not_sum_to_gross"
        | "net_pay_mismatch"
        | "deposits_do_not_sum_to_net" => {
            Error::new(Code::RecipeIncomplete, &["INV-008"], vec![]).with_token(fault.code)
        }
        "unbalanced" => Error::new(Code::Unbalanced, &["INV-001"], vec![]),
        code => Error::new(Code::InvalidShape, &[], vec![]).with_token(code),
    }
}

/// Begin a transaction, stage `set`, and commit it. A fault rolls the
/// transaction back and writes nothing.
pub fn commit_recipe(
    kernel: &mut Kernel,
    expected_revision: i64,
    set: &ChangeSet,
) -> Result<AppliedRecipe, Error> {
    let mut tx = kernel.begin_transaction(Some(expected_revision))?;
    let applied = stage_changeset(&mut tx, set)?;
    tx.commit()?;
    Ok(applied)
}

/// Stage `set` inside a transaction the caller already opened.
/// A storage error finishes that transaction. A shape error does not.
pub fn stage_changeset(tx: &mut Transaction<'_>, set: &ChangeSet) -> Result<AppliedRecipe, Error> {
    let recipe = contract::contract(set.recipe_id)
        .ok_or_else(|| Error::new(Code::UnknownRecipe, &[], vec![]).with_token("unknown_recipe"))?;
    if set.recipe_version != recipe.version {
        return Err(Error::new(Code::UnknownRecipe, &[], vec![]).with_token("recipe_version"));
    }
    if !contract::instance_fields_ok(None, None, 0) {
        return Err(fault_to_error(fault("shape")));
    }
    check_groups(tx, set)?;
    check_half(set)?;
    if !tx.recipe_is_registered(set.recipe_id, set.recipe_version)? {
        tx.register_recipe(set.recipe_id, set.recipe_version)?;
    }
    let settlement_instance_id = settlement_instance(tx, set)?;
    let mut groups = Vec::with_capacity(set.groups.len());
    for group in &set.groups {
        groups.push(write_group(
            tx,
            set,
            group,
            settlement_instance_id.as_deref(),
        )?);
    }
    Ok(AppliedRecipe {
        groups,
        settlement_instance_id,
    })
}

fn check_groups(tx: &Transaction<'_>, set: &ChangeSet) -> Result<(), Error> {
    if set.groups.is_empty() {
        return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("empty"));
    }
    for group in &set.groups {
        if !role_ok(&group.role) || !role_ok(&group.description) {
            return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("slot_role"));
        }
        match group.state {
            PlanState::Draft => {
                if !group.postings.is_empty()
                    || !group.links.is_empty()
                    || group.refund.is_some()
                    || group.members.is_empty()
                {
                    return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("draft"));
                }
                for member in &group.members {
                    match member {
                        PlannedMember::Observation {
                            role,
                            observation_id,
                        } => {
                            if !role_ok(role) || !is_ulid(observation_id) {
                                return Err(Error::new(Code::InvalidShape, &[], vec![])
                                    .with_token("slot_role"));
                            }
                        }
                        PlannedMember::Expected { role } => {
                            if !role_ok(role) {
                                return Err(Error::new(Code::InvalidShape, &[], vec![])
                                    .with_token("slot_role"));
                            }
                        }
                    }
                }
            }
            PlanState::Reconcile => {
                if group.postings.len() < 2 || !group.members.is_empty() {
                    return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("reconcile"));
                }
                if !balances(&group.postings) {
                    return Err(Error::new(Code::Unbalanced, &["INV-001"], vec![]));
                }
                for posting in &group.postings {
                    if !is_ulid(&posting.ledger_account_id) || posting.amount_minor <= 0 {
                        return Err(
                            Error::new(Code::InvalidShape, &[], vec![]).with_token("posting")
                        );
                    }
                }
                for link in &group.links {
                    if link.line_index >= group.postings.len() || !is_ulid(&link.observation_id) {
                        return Err(Error::new(Code::InvalidShape, &[], vec![])
                            .with_token("observation_link"));
                    }
                }
                if !group.links.is_empty() && !tx.participant_registered(OBSERVATION_IMPORT_ID) {
                    return Err(Error::new(Code::InvalidShape, &[], vec![])
                        .with_token("missing_observation_import"));
                }
                if let Some(refund) = &group.refund {
                    if refund.line_index >= group.postings.len()
                        || !is_ulid(&refund.purchase_posting_id)
                    {
                        return Err(
                            Error::new(Code::InvalidShape, &[], vec![]).with_token("refund_link")
                        );
                    }
                    if !refund_within_cap(
                        refund.purchase_amount_minor,
                        refund.already_linked_minor,
                        refund.amount_minor,
                    ) {
                        return Err(Error::new(Code::RefundCapExceeded, &["INV-015"], vec![]));
                    }
                    if !tx.participant_registered(PARTICIPANT_ID) {
                        return Err(Error::new(Code::InvalidShape, &[], vec![])
                            .with_token("missing_recipes"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// A half is one reconciled group with the cross-entity fields set and at
/// least one party line. Settle names party lines of that group.
fn check_half(set: &ChangeSet) -> Result<(), Error> {
    let Some(half) = &set.half else {
        return Ok(());
    };
    let shape =
        |token| Err(Error::new(Code::InvalidShape, &["ADR 0004"], vec![]).with_token(token));
    if set.groups.len() != 1 || set.groups[0].state != PlanState::Reconcile {
        return shape("half_group");
    }
    if !contract::instance_fields_ok(
        Some(half.recipe_instance_id.as_str()),
        Some(half.counterpart_entity_id.as_str()),
        half.expectations.len(),
    ) || !is_ulid(&half.recipe_instance_id)
        || !is_ulid(&half.counterpart_entity_id)
        || half.expectations.iter().any(|(_, amount)| *amount <= 0)
    {
        return shape("half_fields");
    }
    let postings = &set.groups[0].postings;
    let party = |index: usize| {
        postings
            .get(index)
            .is_some_and(|posting| posting.party_id.as_deref().is_some_and(is_ulid))
    };
    match &half.claims {
        HalfClaims::Open if !(0..postings.len()).any(party) => shape("half_claims"),
        HalfClaims::Settle(rows)
            if rows.is_empty()
                || rows
                    .iter()
                    .any(|row| !party(row.line_index) || row.amount_minor <= 0) =>
        {
            shape("half_claims")
        }
        _ => Ok(()),
    }
}

fn settlement_instance(tx: &mut Transaction<'_>, set: &ChangeSet) -> Result<Option<String>, Error> {
    if set.recipe_id != contract::PAYCHECK {
        if set.settlement_instance_id.is_some() {
            return Err(
                Error::new(Code::InvalidShape, &[], vec![]).with_token("settlement_instance")
            );
        }
        return Ok(None);
    }
    match &set.settlement_instance_id {
        Some(id) if is_ulid(id) => Ok(Some(id.clone())),
        Some(_) => {
            Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("settlement_instance"))
        }
        None => Ok(Some(tx.allocate_id()?)),
    }
}

fn write_group(
    tx: &mut Transaction<'_>,
    set: &ChangeSet,
    group: &PlannedGroup,
    instance: Option<&str>,
) -> Result<AppliedGroup, Error> {
    let (group_id, event_id, state) = match group.state {
        PlanState::Draft => {
            let id = tx.draft_group(DraftGroup {
                id: None,
                recipe_id: set.recipe_id.to_string(),
                recipe_version: set.recipe_version.to_string(),
                recipe_instance_id: instance.map(str::to_string),
                members: members(group)?,
            })?;
            (id, None, "draft")
        }
        PlanState::Reconcile => {
            let mut posting_ids = Vec::with_capacity(group.postings.len());
            let mut postings = Vec::with_capacity(group.postings.len());
            for posting in &group.postings {
                let id = tx.allocate_id()?;
                posting_ids.push(id.clone());
                postings.push(NewPosting {
                    id: Some(id),
                    ledger_account_id: posting.ledger_account_id.clone(),
                    currency: posting.currency.clone(),
                    side: posting.side,
                    amount_minor: posting.amount_minor,
                    party_id: posting.party_id.clone(),
                });
            }
            let event_payloads = payloads(tx, group)?;
            let event_id = tx.append_event_with(
                NewEvent {
                    id: None,
                    recipe_id: set.recipe_id.to_string(),
                    recipe_version: set.recipe_version.to_string(),
                    effective_date: group.effective_date.clone(),
                    description: group.description.clone(),
                    postings,
                    recipe_instance_id: set.half.as_ref().map(|h| h.recipe_instance_id.clone()),
                    counterpart_entity_id: set
                        .half
                        .as_ref()
                        .map(|h| h.counterpart_entity_id.clone()),
                    expectations: set
                        .half
                        .as_ref()
                        .map(|h| {
                            h.expectations
                                .iter()
                                .map(|(currency, amount)| CounterpartExpectation {
                                    currency: currency.clone(),
                                    expected_amount_minor: *amount,
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                },
                event_payloads,
            )?;
            if let Some(half) = &set.half {
                stage_claims(tx, half, group, &posting_ids)?;
            }
            let id = tx.reconcile_group(ReconcileGroup {
                group_id: None,
                id: None,
                recipe_id: set.recipe_id.to_string(),
                recipe_version: set.recipe_version.to_string(),
                recipe_instance_id: instance
                    .map(str::to_string)
                    .or_else(|| set.half.as_ref().map(|h| h.recipe_instance_id.clone())),
                posting_ids,
            })?;
            (id, Some(event_id), "reconciled")
        }
    };
    Ok(AppliedGroup {
        group_id,
        recipe_id: set.recipe_id.to_string(),
        role: group.role.clone(),
        state,
        event_id,
    })
}

/// Open a claim on each party line, or pay the claims the half names
/// (ADR 0013 section 4, INV-021).
fn stage_claims(
    tx: &mut Transaction<'_>,
    half: &PlannedHalf,
    group: &PlannedGroup,
    posting_ids: &[String],
) -> Result<(), Error> {
    match &half.claims {
        HalfClaims::Open => {
            for (posting, id) in group.postings.iter().zip(posting_ids) {
                if posting.party_id.is_some() {
                    tx.open_obligation(NewObligation {
                        id: None,
                        posting_id: id.clone(),
                    })?;
                }
            }
        }
        HalfClaims::Settle(rows) => {
            for row in rows {
                tx.settle_obligation(NewClaimSettlement {
                    id: None,
                    obligation_id: row.obligation_id.clone(),
                    posting_id: posting_ids[row.line_index].clone(),
                    kind: ClaimSettlementKind::Payment,
                    amount_minor: row.amount_minor,
                })?;
            }
        }
    }
    Ok(())
}

fn members(group: &PlannedGroup) -> Result<Vec<GroupMember>, Error> {
    group
        .members
        .iter()
        .map(|member| match member {
            PlannedMember::Observation {
                role,
                observation_id,
            } => Ok(GroupMember::Observation {
                role: role.clone(),
                observation_id: observation_id.clone(),
            }),
            PlannedMember::Expected { role } => Ok(GroupMember::Expected {
                role: role.clone(),
                expected_json: expected_json(role)?,
            }),
        })
        .collect()
}

fn payloads(tx: &mut Transaction<'_>, group: &PlannedGroup) -> Result<ParticipantPayloads, Error> {
    let mut payloads = ParticipantPayloads::new();
    if !group.links.is_empty() {
        let links: Vec<accounting_kernel::v2::ObservationLink> = group
            .links
            .iter()
            .map(|link| accounting_kernel::v2::ObservationLink {
                line_index: link.line_index,
                observation_id: link.observation_id.clone(),
            })
            .collect();
        payloads.insert(OBSERVATION_IMPORT_ID, ParticipantPayload::new(links));
    }
    if let Some(refund) = &group.refund {
        let link = RefundLink {
            id: tx.allocate_id()?,
            line_index: refund.line_index,
            purchase_posting_id: refund.purchase_posting_id.clone(),
            amount_minor: refund.amount_minor,
        };
        payloads.insert(PARTICIPANT_ID, ParticipantPayload::new(vec![link]));
    }
    Ok(payloads)
}

fn expected_json(role: &str) -> Result<String, Error> {
    if !role_ok(role) {
        return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("slot_role"));
    }
    Ok(format!(r#"{{"slot":"{role}"}}"#))
}

fn role_ok(role: &str) -> bool {
    !role.is_empty()
        && role.len() <= 64
        && role
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn balances(postings: &[PlannedPosting]) -> bool {
    let mut nets: Vec<(&str, i64)> = Vec::new();
    for posting in postings {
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
