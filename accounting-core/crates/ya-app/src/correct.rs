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
use accounting_recipes::v2::{commit_correction, CorrectionCommit, CorrectionOutcome};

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
    commit_correction(kernel, expected_revision, request).map_err(kernel_app)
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
