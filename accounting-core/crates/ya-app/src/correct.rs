//! Correct and Void for the review loop (U35, slice 6).
//!
//! One module for `ya serve`, and later for MCP, the CLI, and any other
//! screen. Nothing here reads a feed file or renders HTML.
//!
//! Correct is [`accounting_recipes::v2::commit_correction`]: reversal plus
//! replacement, then dissolve and regroup, in one commit. Void writes a
//! tombstone for an unreviewed or interpreted observation and drops that
//! observation from its draft. It does not reverse a kernel event. A
//! reconciled observation is refused; Correct is that path. Restore returns
//! `restore_disabled` and does not open a transaction (U42).

use accounting_kernel::v2::{
    draft_without, is_ulid, parse_review_place, parse_void_reason, plan_restore, plan_void,
    review_command_facts, DraftEdit, Error, GroupMember, Kernel,
};
use std::collections::{BTreeMap, BTreeSet};

use accounting_kernel::v2::MortgageEventRow;
use accounting_recipes::v2::{
    commit_correction_with, CorrectionCommit, CorrectionExtras, CorrectionOutcome,
};

use crate::mortgage;

use crate::error::AppError;

/// The tombstone one Void commit wrote. Ids only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoidOutcome {
    pub observation_id: String,
    pub reason: &'static str,
    pub dissolved_drafts: Vec<String>,
    pub redrafted_drafts: Vec<String>,
    pub seq: i64,
}

/// Void one observation. `reason` is `duplicate`, `extraction_error`, or `other`.
/// `expected_revision` is `Kernel::revision`. A refusal writes nothing.
pub fn void(
    kernel: &mut Kernel,
    expected_revision: i64,
    observation_id: &str,
    reason: &str,
) -> Result<VoidOutcome, AppError> {
    if !is_ulid(observation_id) {
        return Err(AppError::new("InvalidId", "code=InvalidId"));
    }
    let parsed = parse_void_reason(reason).ok_or_else(|| command_message("void_reason"))?;
    let facts =
        review_command_facts(kernel, &[observation_id.to_string()], &[]).map_err(kernel_app)?;
    let standing = facts
        .observations
        .iter()
        .find(|row| row.id == observation_id)
        .ok_or_else(|| command_message("UnknownTarget"))?;
    let place = parse_review_place(standing.voided, standing.review_state.as_deref())
        .map_err(|fault| command_message(fault.code()))?;
    plan_void(place, Some(parsed)).map_err(|fault| command_message(fault.code()))?;
    let mut dissolved = Vec::new();
    let mut redrafted = Vec::new();
    let mut tx = kernel
        .begin_transaction(Some(expected_revision))
        .map_err(kernel_app)?;
    for draft in &facts.drafts {
        let slots: Vec<Option<&str>> = draft
            .members
            .iter()
            .map(|member| member.observation_id.as_deref())
            .collect();
        let Some(edit) = draft_without(&slots, observation_id) else {
            continue;
        };
        match edit {
            DraftEdit::Dissolve => {
                tx.dissolve_group(&draft.group_id).map_err(kernel_app)?;
                dissolved.push(draft.group_id.clone());
            }
            DraftEdit::Redraft { keep } => {
                let mut members = Vec::with_capacity(keep.len());
                for index in keep {
                    members.push(member_of(&draft.members[index])?);
                }
                tx.redraft_group(&draft.group_id, members)
                    .map_err(kernel_app)?;
                redrafted.push(draft.group_id.clone());
            }
        }
    }
    tx.void_observation(observation_id, parsed.code())
        .map_err(kernel_app)?;
    let sealed = tx.commit().map_err(kernel_app)?;
    if sealed.noop {
        return Err(AppError::new("ValidatorMissed", "code=ValidatorMissed"));
    }
    Ok(VoidOutcome {
        observation_id: observation_id.to_string(),
        reason: parsed.code(),
        dissolved_drafts: dissolved,
        redrafted_drafts: redrafted,
        seq: sealed.seq,
    })
}

/// Restore is not built. This does not open a transaction and does not look
/// the observation up, so a call cannot change a tombstone or a live row.
pub fn restore(_kernel: &Kernel, _observation_id: &str) -> Result<(), AppError> {
    plan_restore().map_err(|fault| command_message(fault.code()))?;
    Ok(())
}

/// Correct a committed interpretation. The same function a page, a CLI
/// command, or a later MCP tool calls. A refused plan writes nothing.
pub fn correct(
    kernel: &mut Kernel,
    expected_revision: i64,
    request: &CorrectionCommit,
) -> Result<CorrectionOutcome, AppError> {
    let extras = mortgage_extras(kernel, request)?;
    commit_correction_with(kernel, expected_revision, request, &extras).map_err(kernel_app)
}

/// Escrow disbursements of a corrected mortgage payment (slice: reverse
/// escrow disbursements). In the same transaction as the correction, the
/// disbursement entries committed with the payment are reversed, which also
/// clears their deduplication markers (a marker counts only while its commit
/// holds a current disbursement entry). When the replacement is still a
/// mortgage payment, the disbursements its linked statement lists are posted
/// again with the replacement, skipping any another payment posted. A
/// replacement under another recipe leaves none. Pure planning over reads.
fn mortgage_extras(
    kernel: &Kernel,
    request: &CorrectionCommit,
) -> Result<CorrectionExtras, AppError> {
    use accounting_recipes::v2::{add_escrow_disbursements, EscrowDisbursementPart};
    let mut extras = CorrectionExtras::default();
    let (events, markers) = mortgage::mortgage_facts(kernel)?;
    let disbursements = mortgage::disbursements_of(&events, &request.target_event_id);
    let target = events
        .iter()
        .find(|e| e.event_id == request.target_event_id);
    let Some(target) = target.filter(|t| t.recipe_id == "mortgage_payment") else {
        return Ok(extras);
    };
    if target.description == mortgage::DISBURSEMENT_DESCRIPTION {
        return Ok(extras);
    }
    extras.retire_events = disbursements.iter().map(|d| d.event_id.clone()).collect();
    if request.replacement.recipe_id != "mortgage_payment" || disbursements.is_empty() {
        return Ok(extras);
    }
    let observations: Vec<String> = request
        .replacement
        .groups
        .iter()
        .flat_map(|g| g.links.iter().map(|l| l.observation_id.clone()))
        .collect();
    let (stored, _) = mortgage::stored(kernel)?;
    let Some(item) = stored.iter().find(|item| {
        item.observation_ids
            .iter()
            .any(|id| observations.contains(id))
    }) else {
        return Ok(extras);
    };
    let debit = item
        .observation_ids
        .iter()
        .find(|id| observations.contains(id))
        .cloned()
        .unwrap_or_default();
    let accounts = crate::paycheck::entity_accounts(kernel)?;
    let loans = mortgage::loans(&accounts);
    let loan = mortgage::loan_for(&loans, &item.statement.loan_last4)
        .map_err(|code| AppError::new(code, format!("code={code}")))?;
    // Markers of the disbursements reversed here no longer count.
    let own: BTreeSet<String> = markers
        .iter()
        .filter(|m| m.commit_id == target.commit_id)
        .map(|m| m.sha256.clone())
        .collect();
    let posted: BTreeSet<String> = mortgage::active_markers(&events, &markers)
        .into_iter()
        .filter(|sha| !own.contains(sha))
        .collect();
    let expense = crate::review::categories(kernel, "expense")?;
    let escrow_assets = mortgage::escrow_assets(&accounts);
    let none = crate::paycheck::Choices::new();
    let slots = mortgage::slot_choices(
        &expense,
        &escrow_assets,
        &["property_tax", "hazard_insurance"],
        mortgage::escrow_default(&escrow_assets, loan).as_deref(),
        &none,
        &none,
    );
    let slot = |name: &str| {
        slots
            .iter()
            .find(|c| c.slot == name)
            .and_then(|c| c.value.clone())
    };
    let defaults: BTreeMap<String, String> = ["property_tax", "hazard_insurance"]
        .iter()
        .filter_map(|name| slot(name).map(|v| (name.to_string(), v)))
        .collect();
    let escrow = slot("escrow").filter(|id| escrow_assets.iter().any(|(asset, _)| asset == id));
    let reversed: Vec<MortgageEventRow> = disbursements.iter().map(|d| (*d).clone()).collect();
    let plan = mortgage::repost_plan(
        &loan.id,
        &item.statement.escrow_disbursements,
        &posted,
        &reversed,
        &defaults,
        escrow.as_deref(),
    )
    .map_err(|code| AppError::new(code, format!("code={code}")))?;
    let currency = request.replacement.groups[0]
        .postings
        .first()
        .map(|p| p.currency.clone())
        .unwrap_or_else(|| "USD".to_string());
    let parts: Vec<EscrowDisbursementPart> = plan
        .iter()
        .map(|d| EscrowDisbursementPart {
            date: d.date.clone(),
            expense_account_id: d.expense_account_id.clone(),
            escrow_account_id: d.escrow_account_id.clone(),
            currency: currency.clone(),
            amount_minor: d.amount_minor,
        })
        .collect();
    if parts.is_empty() {
        return Ok(extras);
    }
    let base = accounting_recipes::v2::ChangeSet {
        recipe_id: request.replacement.recipe_id,
        recipe_version: request.replacement.recipe_version,
        settlement_instance_id: None,
        groups: Vec::new(),
        half: None,
    };
    let with =
        add_escrow_disbursements(base, &parts).map_err(|_| AppError::new("shape", "code=shape"))?;
    extras.append = with.groups;
    extras.markers = plan
        .iter()
        .map(|d| {
            (
                d.marker.clone(),
                "escrow-disbursement".to_string(),
                mortgage::DISBURSEMENT_MEDIA_TYPE.to_string(),
                debit.clone(),
            )
        })
        .collect();
    Ok(extras)
}

fn member_of(row: &accounting_kernel::v2::DraftMemberRow) -> Result<GroupMember, AppError> {
    if let Some(observation_id) = &row.observation_id {
        return Ok(GroupMember::Observation {
            role: row.role.clone(),
            observation_id: observation_id.clone(),
        });
    }
    let Some(expected_json) = &row.expected_json else {
        return Err(command_message("draft_participant"));
    };
    Ok(GroupMember::Expected {
        role: row.role.clone(),
        expected_json: expected_json.clone(),
    })
}

fn command_message(code: &'static str) -> AppError {
    let kernel = match code {
        "void_reason" | "void_reconciled" | "not_reviewable" | "restore_disabled"
        | "draft_participant" => "InvalidShape",
        other => other,
    };
    AppError::new(code, format!("code={kernel}"))
}

fn kernel_app(err: Error) -> AppError {
    let code = err.token.unwrap_or_else(|| err.code.as_str());
    AppError::new(code, format!("code={}", err.code.as_str()))
}
