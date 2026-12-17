//! Correct a committed recipe interpretation (U35, slice 6).
//!
//! `replacement_of` reads a ChangeSet and returns plain lines. `commit_correction`
//! loads the current events, asks the kernel planner whether the change set is
//! complete, then stages the reversal, the replacement, the dissolves, and the
//! new reconciled group in one transaction. It does not know which screen,
//! tool, or command built the set. Void and Restore are not recipe writes.

use accounting_kernel::v2::{
    is_ulid, lines_balance, plan_correction, review_command_facts, Code, Error, EventStanding,
    EvidenceTarget, Kernel, NewEvent, NewEvidence, NewPosting, ObservationLink, ParticipantPayload,
    ParticipantPayloads, PlanError, PostedLine, ReconcileGroup, ReconciledLegs, ReplacementDraft,
    Side, Transaction, OBSERVATION_IMPORT_ID,
};

use crate::v2::apply::fault_to_error;
use crate::v2::contract::{self, fault};
use crate::v2::expand::refund_within_cap;
use crate::v2::model::{ChangeSet, PlanState, PlannedGroup, RecipeFault};
use crate::v2::participant::{RefundLink, PARTICIPANT_ID};

/// What else one correction commit writes, in the same transaction: events
/// retired with no replacement of their own besides `also_reverse` (their
/// reconciled groups are dissolved), new groups appended after the
/// replacement (each reconciled, with no observation links), and evidence
/// markers linked to an observation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CorrectionExtras {
    pub retire_events: Vec<String>,
    pub append: Vec<PlannedGroup>,
    /// (marker bytes, filename, media type, observation id).
    pub markers: Vec<(Vec<u8>, String, String, String)>,
}

/// The current event that receives the replacement, the other current events
/// this commit only reverses, and the one reconciled group that replaces them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrectionCommit {
    pub target_event_id: String,
    pub also_reverse: Vec<String>,
    pub replacement: ChangeSet,
}

/// The rows one correction commit wrote. Ids only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrectionOutcome {
    pub replacement_event_id: String,
    pub group_id: String,
    pub dissolved_group_ids: Vec<String>,
    pub retired_event_ids: Vec<String>,
    pub seq: i64,
}

/// The replacement lines and observation links of a one-group reconciled
/// ChangeSet. A draft, a second group, or a link that does not name a line
/// is refused here, before any database read.
pub fn replacement_of(set: &ChangeSet) -> Result<ReplacementDraft, RecipeFault> {
    if set.groups.len() != 1 {
        return Err(fault("one_group"));
    }
    let group = &set.groups[0];
    if group.state != PlanState::Reconcile || !group.members.is_empty() {
        return Err(fault("one_group"));
    }
    if group.links.is_empty() {
        return Err(fault("observation_link"));
    }
    let mut observation_ids = Vec::with_capacity(group.links.len());
    for link in &group.links {
        if link.line_index >= group.postings.len() || !is_ulid(&link.observation_id) {
            return Err(fault("observation_link"));
        }
        observation_ids.push(link.observation_id.clone());
    }
    let mut lines = Vec::with_capacity(group.postings.len());
    for posting in &group.postings {
        if !is_ulid(&posting.ledger_account_id) || posting.amount_minor <= 0 {
            return Err(fault("posting"));
        }
        lines.push(PostedLine {
            ledger_account_id: posting.ledger_account_id.clone(),
            currency: posting.currency.clone(),
            side: posting.side,
            amount_minor: posting.amount_minor,
        });
    }
    if !lines_balance(&lines) {
        return Err(fault("unbalanced"));
    }
    Ok(ReplacementDraft {
        effective_date: group.effective_date.clone(),
        lines,
        observation_ids,
    })
}

/// Reverse `request.target_event_id`, write `request.replacement` in its place,
/// retire `also_reverse`, dissolve every reconciled group those events belong
/// to, and reconcile the replacement lines as a new group.
///
/// A plan that leaves a dependent event or a live leg out writes nothing.
/// The caller supplies `expected_revision` from `Kernel::revision`.
pub fn commit_correction(
    kernel: &mut Kernel,
    expected_revision: i64,
    request: &CorrectionCommit,
) -> Result<CorrectionOutcome, Error> {
    commit_correction_with(
        kernel,
        expected_revision,
        request,
        &CorrectionExtras::default(),
    )
}

/// `commit_correction` that also writes `extras` in the same transaction, so both or
/// neither are written.
pub fn commit_correction_with(
    kernel: &mut Kernel,
    expected_revision: i64,
    request: &CorrectionCommit,
    extras: &CorrectionExtras,
) -> Result<CorrectionOutcome, Error> {
    let draft = replacement_of(&request.replacement).map_err(fault_to_error)?;
    let recipe = contract::contract(request.replacement.recipe_id)
        .ok_or_else(|| Error::new(Code::UnknownRecipe, &[], vec![]).with_token("unknown_recipe"))?;
    if request.replacement.recipe_version != recipe.version {
        return Err(Error::new(Code::UnknownRecipe, &[], vec![]).with_token("recipe_version"));
    }
    check_instance(&request.replacement)?;
    if let Some(refund) = &request.replacement.groups[0].refund {
        if !refund_within_cap(
            refund.purchase_amount_minor,
            refund.already_linked_minor,
            refund.amount_minor,
        ) {
            return Err(Error::new(Code::RefundCapExceeded, &["INV-015"], vec![]));
        }
    }
    let mut named = vec![request.target_event_id.clone()];
    named.extend(request.also_reverse.iter().cloned());
    named.extend(extras.retire_events.iter().cloned());
    let facts = review_command_facts(kernel, &draft.observation_ids, &named)?;
    let (events, groups) = standings(&facts)?;
    let mut also: Vec<&str> = request.also_reverse.iter().map(String::as_str).collect();
    also.extend(extras.retire_events.iter().map(String::as_str));
    let plan = plan_correction(&events, &groups, &request.target_event_id, &also, &draft)
        .map_err(plan_error)?;
    let group = &request.replacement.groups[0];
    let set_recipe = (
        request.replacement.recipe_id,
        request.replacement.recipe_version,
    );
    let mut tx = kernel.begin_transaction(Some(expected_revision))?;
    if !group.links.is_empty() && !tx.participant_registered(OBSERVATION_IMPORT_ID) {
        return Err(
            Error::new(Code::InvalidShape, &[], vec![]).with_token("missing_observation_import")
        );
    }
    if group.refund.is_some() && !tx.participant_registered(PARTICIPANT_ID) {
        return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("missing_recipes"));
    }
    if !tx.recipe_is_registered(
        request.replacement.recipe_id,
        request.replacement.recipe_version,
    )? {
        tx.register_recipe(
            request.replacement.recipe_id,
            request.replacement.recipe_version,
        )?;
    }
    let instance = settlement_instance(&mut tx, &request.replacement)?;
    let (replacement_event_id, posting_ids) =
        stage_replacement(&mut tx, &request.replacement, group, &plan.target_event_id)?;
    for event_id in &plan.retire_event_ids {
        tx.correct_event(event_id, None)?;
    }
    for group_id in &plan.dissolve_group_ids {
        tx.dissolve_group(group_id)?;
    }
    let group_id = tx.reconcile_group(ReconcileGroup {
        group_id: None,
        id: None,
        recipe_id: request.replacement.recipe_id.to_string(),
        recipe_version: request.replacement.recipe_version.to_string(),
        recipe_instance_id: instance,
        posting_ids,
    })?;
    for group in &extras.append {
        if group.state != PlanState::Reconcile || !group.links.is_empty() {
            return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("extra_group"));
        }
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
                party_id: None,
            });
        }
        tx.append_event(NewEvent {
            id: None,
            recipe_id: set_recipe.0.to_string(),
            recipe_version: set_recipe.1.to_string(),
            effective_date: group.effective_date.clone(),
            description: group.description.clone(),
            postings,
            recipe_instance_id: None,
            counterpart_entity_id: None,
            expectations: Vec::new(),
        })?;
        tx.reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: set_recipe.0.to_string(),
            recipe_version: set_recipe.1.to_string(),
            recipe_instance_id: None,
            posting_ids,
        })?;
    }
    for (bytes, filename, media_type, observation_id) in &extras.markers {
        let record = tx.put_evidence(NewEvidence {
            bytes: bytes.clone(),
            filename: Some(filename.clone()),
            media_type: Some(media_type.clone()),
        })?;
        tx.link_evidence(
            &record.document_id,
            EvidenceTarget::Observation(observation_id.clone()),
        )?;
    }
    let sealed = tx.commit()?;
    if sealed.noop {
        return Err(Error::new(Code::ValidatorMissed, &["U35"], vec![]));
    }
    Ok(CorrectionOutcome {
        replacement_event_id,
        group_id,
        dissolved_group_ids: plan.dissolve_group_ids,
        retired_event_ids: plan.retire_event_ids,
        seq: sealed.seq,
    })
}

fn check_instance(set: &ChangeSet) -> Result<(), Error> {
    if set.recipe_id != contract::PAYCHECK && set.settlement_instance_id.is_some() {
        return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("settlement_instance"));
    }
    if let Some(id) = &set.settlement_instance_id {
        if !is_ulid(id) {
            return Err(
                Error::new(Code::InvalidShape, &[], vec![]).with_token("settlement_instance")
            );
        }
    }
    Ok(())
}

fn standings(
    facts: &accounting_kernel::v2::ReviewCommandFacts,
) -> Result<(Vec<EventStanding>, Vec<ReconciledLegs>), Error> {
    let mut events = Vec::with_capacity(facts.events.len());
    for event in &facts.events {
        let mut lines = Vec::with_capacity(event.lines.len());
        for line in &event.lines {
            lines.push(PostedLine {
                ledger_account_id: line.ledger_account_id.clone(),
                currency: line.currency.clone(),
                side: Side::parse(&line.side)?,
                amount_minor: line.amount_minor,
            });
        }
        events.push(EventStanding {
            event_id: event.event_id.clone(),
            is_reversal: event.is_reversal,
            superseded: event.superseded,
            effective_date: event.effective_date.clone(),
            lines,
            observation_ids: event.observation_ids.clone(),
            group_ids: event.group_ids.clone(),
        });
    }
    let groups = facts
        .groups
        .iter()
        .map(|group| ReconciledLegs {
            group_id: group.group_id.clone(),
            live_observation_ids: group.live_observation_ids.clone(),
            event_ids: group.event_ids.clone(),
        })
        .collect();
    Ok((events, groups))
}

fn plan_error(err: PlanError) -> Error {
    let refs: &[&str] = match err.fault {
        accounting_kernel::v2::CorrectionFault::NotCurrent
        | accounting_kernel::v2::CorrectionFault::DoesNotCancel => &["ADR 0002"],
        accounting_kernel::v2::CorrectionFault::Unbalanced => &["INV-001"],
        accounting_kernel::v2::CorrectionFault::InsufficientPostings => &["INV-002"],
        accounting_kernel::v2::CorrectionFault::TransitiveInvalid => &["INV-013"],
        accounting_kernel::v2::CorrectionFault::LegsNotRegrouped => &["ADR 0006"],
        accounting_kernel::v2::CorrectionFault::InvalidDate
        | accounting_kernel::v2::CorrectionFault::NothingToCorrect
        | accounting_kernel::v2::CorrectionFault::Shape => &[],
    };
    let code = match err.fault {
        accounting_kernel::v2::CorrectionFault::NotCurrent => Code::ReversalTargetInvalid,
        accounting_kernel::v2::CorrectionFault::DoesNotCancel => Code::ReversalDoesNotCancel,
        accounting_kernel::v2::CorrectionFault::Unbalanced => Code::Unbalanced,
        accounting_kernel::v2::CorrectionFault::InsufficientPostings => Code::InsufficientPostings,
        accounting_kernel::v2::CorrectionFault::TransitiveInvalid => Code::TransitiveInvalid,
        accounting_kernel::v2::CorrectionFault::LegsNotRegrouped => Code::LegsNotRegrouped,
        accounting_kernel::v2::CorrectionFault::InvalidDate => Code::InvalidDate,
        accounting_kernel::v2::CorrectionFault::NothingToCorrect
        | accounting_kernel::v2::CorrectionFault::Shape => Code::InvalidShape,
    };
    let error = Error::new(code, refs, err.ids);
    match err.fault.token() {
        Some(token) => error.with_token(token),
        None => error,
    }
}

fn settlement_instance(tx: &mut Transaction<'_>, set: &ChangeSet) -> Result<Option<String>, Error> {
    if set.recipe_id != contract::PAYCHECK {
        return Ok(None);
    }
    match &set.settlement_instance_id {
        Some(id) => Ok(Some(id.clone())),
        None => Ok(Some(tx.allocate_id()?)),
    }
}

fn stage_replacement(
    tx: &mut Transaction<'_>,
    set: &ChangeSet,
    group: &PlannedGroup,
    target_event_id: &str,
) -> Result<(String, Vec<String>), Error> {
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
            party_id: None,
        });
    }
    let payloads = payloads(tx, group)?;
    let replacement_id = tx
        .correct_event_with(
            target_event_id,
            Some(NewEvent {
                id: None,
                recipe_id: set.recipe_id.to_string(),
                recipe_version: set.recipe_version.to_string(),
                effective_date: group.effective_date.clone(),
                description: group.description.clone(),
                postings,
                recipe_instance_id: None,
                counterpart_entity_id: None,
                expectations: Vec::new(),
            }),
            payloads,
        )?
        .ok_or_else(|| Error::new(Code::InvalidShape, &[], vec![]).with_token("replacement"))?;
    Ok((replacement_id, posting_ids))
}

fn payloads(tx: &mut Transaction<'_>, group: &PlannedGroup) -> Result<ParticipantPayloads, Error> {
    let mut payloads = ParticipantPayloads::new();
    if !group.links.is_empty() {
        let links: Vec<ObservationLink> = group
            .links
            .iter()
            .map(|link| ObservationLink {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::model::{PlannedLink, PlannedPosting};

    fn posting(account: &str, side: Side, amount: i64) -> PlannedPosting {
        PlannedPosting {
            ledger_account_id: account.to_string(),
            currency: "USD".to_string(),
            side,
            amount_minor: amount,
            party_id: None,
        }
    }

    fn ulid(suffix: &str) -> String {
        format!("01ARZ3NDEKTSV4RRFFQ69G{suffix}")
    }

    #[test]
    fn a_transfer_changeset_is_a_replacement_and_a_draft_is_not() {
        let set = ChangeSet {
            recipe_id: contract::TRANSFER,
            recipe_version: contract::VERSION,
            settlement_instance_id: None,
            half: None,
            groups: vec![PlannedGroup {
                role: "transfer".to_string(),
                state: PlanState::Reconcile,
                effective_date: "2025-10-02".to_string(),
                description: "transfer".to_string(),
                postings: vec![
                    posting(&ulid("CHK1"), Side::Credit, 5_000),
                    posting(&ulid("SAV1"), Side::Debit, 5_000),
                ],
                links: vec![
                    PlannedLink {
                        line_index: 0,
                        observation_id: ulid("AB01"),
                    },
                    PlannedLink {
                        line_index: 1,
                        observation_id: ulid("AB02"),
                    },
                ],
                refund: None,
                members: Vec::new(),
            }],
        };
        let draft = replacement_of(&set).expect("replacement");
        assert_eq!(draft.observation_ids.len(), 2);
        assert!(lines_balance(&draft.lines));
        let mut draft_set = set;
        draft_set.groups[0].state = PlanState::Draft;
        assert_eq!(
            replacement_of(&draft_set).expect_err("draft").code,
            "one_group"
        );
    }
}
