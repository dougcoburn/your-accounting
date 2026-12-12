//! Correction and void rules for the review commands (U35, slice 6).
//!
//! These functions take plain values and return plain values. They do not
//! open SQLite. The import context loads the rows. The application stages
//! the reversal, the replacement, and the tombstone.
//!
//! Correct is a reversal plus a replacement in one commit. The reversal uses
//! the target's effective date and cancels its lines. Every reconciled group
//! the reversed events belong to is dissolved, and every non-voided
//! observation in those groups is on the replacement. A dependent event or
//! group left out is rejected (INV-013, AT-023). Correcting a correction
//! targets the current replacement, never the reversal (AT-033).
//!
//! Void writes a tombstone and does not reverse a kernel event. It applies
//! to an unreviewed or interpreted observation. A reconciled observation is
//! corrected, not voided. Restore writes nothing until U42.

use std::collections::{BTreeMap, BTreeSet};

use crate::v2::types::Side;

/// One journal line the correction rules see. No memo and no description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedLine {
    pub ledger_account_id: String,
    pub currency: String,
    pub side: Side,
    pub amount_minor: i64,
}

/// A current or named event, with the live observations and reconciled groups
/// its lines belong to. A voided observation is not in `observation_ids`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventStanding {
    pub event_id: String,
    pub is_reversal: bool,
    pub superseded: bool,
    pub effective_date: String,
    pub lines: Vec<PostedLine>,
    pub observation_ids: Vec<String>,
    pub group_ids: Vec<String>,
}

/// Live observations and current events of one reconciled group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledLegs {
    pub group_id: String,
    pub live_observation_ids: Vec<String>,
    pub event_ids: Vec<String>,
}

/// The replacement the caller wants written. Its effective date may differ
/// from the target. `observation_ids` are the legs it will link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementDraft {
    pub effective_date: String,
    pub lines: Vec<PostedLine>,
    pub observation_ids: Vec<String>,
}

/// What one successful correction will stage. The kernel builds the reversal
/// rows; these lines are the check that the cancel is exact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorrectionPlan {
    pub target_event_id: String,
    pub reversal_effective_date: String,
    pub reversal_lines: Vec<PostedLine>,
    pub retire_event_ids: Vec<String>,
    pub dissolve_group_ids: Vec<String>,
}

/// Why a correction plan was refused. `ids` are event, group, or observation
/// ids. Amounts and descriptions are not included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanError {
    pub fault: CorrectionFault,
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionFault {
    NotCurrent,
    DoesNotCancel,
    Unbalanced,
    InsufficientPostings,
    TransitiveInvalid,
    LegsNotRegrouped,
    InvalidDate,
    NothingToCorrect,
    Shape,
}

impl CorrectionFault {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotCurrent => "ReversalTargetInvalid",
            Self::DoesNotCancel => "ReversalDoesNotCancel",
            Self::Unbalanced => "Unbalanced",
            Self::InsufficientPostings => "InsufficientPostings",
            Self::TransitiveInvalid => "TransitiveInvalid",
            Self::LegsNotRegrouped => "LegsNotRegrouped",
            Self::InvalidDate => "InvalidDate",
            Self::NothingToCorrect => "InvalidShape",
            Self::Shape => "InvalidShape",
        }
    }

    /// Set on `InvalidShape`. Other faults carry their code and no token.
    pub fn token(self) -> Option<&'static str> {
        match self {
            Self::NothingToCorrect => Some("nothing_to_correct"),
            Self::Shape => Some("observation_link"),
            _ => None,
        }
    }
}

/// Closed set from kernel spec §3.5. Anything else is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoidReason {
    Duplicate,
    ExtractionError,
    Other,
}

impl VoidReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate",
            Self::ExtractionError => "extraction_error",
            Self::Other => "other",
        }
    }
}

pub fn parse_void_reason(value: &str) -> Option<VoidReason> {
    match value {
        "duplicate" => Some(VoidReason::Duplicate),
        "extraction_error" => Some(VoidReason::ExtractionError),
        "other" => Some(VoidReason::Other),
        _ => None,
    }
}

/// Where an observation sits for a review command. Voided is not a review state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewPlace {
    Unreviewed,
    Interpreted,
    Reconciled,
    Voided,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFault {
    AlreadyVoided,
    BadReason,
    ReconciledNeedsCorrect,
    NotReviewable,
    RestoreDisabled,
    UnknownObservation,
}

impl CommandFault {
    pub fn code(self) -> &'static str {
        match self {
            Self::AlreadyVoided => "ObservationAlreadyVoided",
            Self::BadReason => "void_reason",
            Self::ReconciledNeedsCorrect => "void_reconciled",
            Self::NotReviewable => "not_reviewable",
            Self::RestoreDisabled => "restore_disabled",
            Self::UnknownObservation => "UnknownTarget",
        }
    }
}

/// `None` when the observation is missing from the review view and is not voided
/// (a corroborating row). That row is not a review command.
pub fn parse_review_place(
    voided: bool,
    review_state: Option<&str>,
) -> Result<ReviewPlace, CommandFault> {
    if voided {
        return Ok(ReviewPlace::Voided);
    }
    match review_state {
        Some("unreviewed") => Ok(ReviewPlace::Unreviewed),
        Some("interpreted") => Ok(ReviewPlace::Interpreted),
        Some("reconciled") => Ok(ReviewPlace::Reconciled),
        _ => Err(CommandFault::NotReviewable),
    }
}

/// Void an unreviewed or interpreted observation. A reconciled observation
/// stays; Correct is the path that replaces it. A voided observation stays voided.
pub fn plan_void(
    place: ReviewPlace,
    reason: Option<VoidReason>,
) -> Result<VoidReason, CommandFault> {
    match place {
        ReviewPlace::Reconciled => return Err(CommandFault::ReconciledNeedsCorrect),
        ReviewPlace::Voided => return Err(CommandFault::AlreadyVoided),
        ReviewPlace::Unreviewed | ReviewPlace::Interpreted => {}
    }
    reason.ok_or(CommandFault::BadReason)
}

/// Restore is U42. This function is the whole rule: it writes nothing.
pub fn plan_restore() -> Result<(), CommandFault> {
    Err(CommandFault::RestoreDisabled)
}

/// What a void does to a draft that currently names the observation.
/// `None` means the observation is not a member, so the draft is left alone.
/// An expected slot (no observation id) is kept. An empty remainder dissolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftEdit {
    Dissolve,
    Redraft { keep: Vec<usize> },
}

pub fn draft_without(
    member_observation_ids: &[Option<&str>],
    observation_id: &str,
) -> Option<DraftEdit> {
    let present = member_observation_ids
        .iter()
        .any(|id| id.as_deref() == Some(observation_id));
    if !present {
        return None;
    }
    let keep: Vec<usize> = member_observation_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| id.as_deref() != Some(observation_id))
        .map(|(index, _)| index)
        .collect();
    if keep.is_empty() {
        Some(DraftEdit::Dissolve)
    } else {
        Some(DraftEdit::Redraft { keep })
    }
}

/// Opposite side, same account, currency, and amount, in the same order.
pub fn reversal_lines(lines: &[PostedLine]) -> Vec<PostedLine> {
    lines
        .iter()
        .map(|line| PostedLine {
            ledger_account_id: line.ledger_account_id.clone(),
            currency: line.currency.clone(),
            side: opposite(line.side),
            amount_minor: line.amount_minor,
        })
        .collect()
}

/// Exact cancel, account by account and currency by currency. Order does not
/// matter. A non-positive amount does not cancel.
pub fn reversal_cancels(original: &[PostedLine], reversal: &[PostedLine]) -> bool {
    let (Some(original), Some(reversal)) = (bucket(original), bucket(reversal)) else {
        return false;
    };
    if original.len() != reversal.len() {
        return false;
    }
    original.iter().all(|(key, amount)| {
        let flipped = (key.0.clone(), key.1.clone(), flip_side(key.2));
        reversal.get(&flipped) == Some(amount)
    })
}

/// At least two lines, every amount positive, and each currency nets to zero.
pub fn lines_balance(lines: &[PostedLine]) -> bool {
    if lines.len() < 2 {
        return false;
    }
    let mut nets: BTreeMap<String, i64> = BTreeMap::new();
    for line in lines {
        if !line_ok(line) {
            return false;
        }
        let signed = match line.side {
            Side::Debit => line.amount_minor,
            Side::Credit => -line.amount_minor,
        };
        let entry = nets.entry(line.currency.clone()).or_insert(0);
        match entry.checked_add(signed) {
            Some(next) => *entry = next,
            None => return false,
        }
    }
    nets.values().all(|net| *net == 0)
}

/// Plan one correction. `also_reverse` retires those current events with no
/// replacement of their own; their live observations must be on `replacement`.
/// The target receives the replacement. A reconciled group touched by the
/// change set is dissolved. A current event or reconciled group that the
/// replacement still depends on, and that this plan does not include, is
/// `TransitiveInvalid`.
pub fn plan_correction(
    events: &[EventStanding],
    groups: &[ReconciledLegs],
    target_event_id: &str,
    also_reverse: &[&str],
    replacement: &ReplacementDraft,
) -> Result<CorrectionPlan, PlanError> {
    let target = require_current(events, target_event_id)?;
    if target.group_ids.is_empty() {
        return Err(plan_err(CorrectionFault::NothingToCorrect, target_event_id));
    }
    let reversal = reversal_lines(&target.lines);
    if !reversal_cancels(&target.lines, &reversal) {
        return Err(plan_err(CorrectionFault::DoesNotCancel, target_event_id));
    }
    let mut seen = BTreeSet::new();
    seen.insert(target_event_id);
    let mut retire = Vec::new();
    for id in also_reverse {
        if !seen.insert(id) {
            return Err(plan_err(CorrectionFault::NotCurrent, id));
        }
        require_current(events, id)?;
        retire.push((*id).to_string());
    }
    retire.sort();
    if replacement.lines.len() < 2 {
        return Err(plan_err(
            CorrectionFault::InsufficientPostings,
            target_event_id,
        ));
    }
    if !lines_balance(&replacement.lines) {
        return Err(plan_err(CorrectionFault::Unbalanced, target_event_id));
    }
    if !date_shape(&replacement.effective_date) {
        return Err(plan_err(CorrectionFault::InvalidDate, target_event_id));
    }
    let change: BTreeSet<&str> = seen;
    let dissolve = dissolve_set(events, groups, &change);
    check_coverage(events, groups, &change, &dissolve, replacement)?;
    Ok(CorrectionPlan {
        target_event_id: target_event_id.to_string(),
        reversal_effective_date: target.effective_date.clone(),
        reversal_lines: reversal,
        retire_event_ids: retire,
        dissolve_group_ids: dissolve.into_iter().collect(),
    })
}

fn require_current<'a>(
    events: &'a [EventStanding],
    id: &str,
) -> Result<&'a EventStanding, PlanError> {
    let event = events
        .iter()
        .find(|event| event.event_id == id)
        .ok_or_else(|| plan_err(CorrectionFault::NotCurrent, id))?;
    if event.is_reversal || event.superseded {
        return Err(plan_err(CorrectionFault::NotCurrent, id));
    }
    if event.lines.len() < 2 {
        return Err(plan_err(CorrectionFault::InsufficientPostings, id));
    }
    if event.lines.iter().any(|line| !line_ok(line)) {
        return Err(plan_err(CorrectionFault::DoesNotCancel, id));
    }
    Ok(event)
}

fn dissolve_set(
    events: &[EventStanding],
    groups: &[ReconciledLegs],
    change: &BTreeSet<&str>,
) -> BTreeSet<String> {
    let mut dissolve = BTreeSet::new();
    for event in events {
        if change.contains(event.event_id.as_str()) {
            dissolve.extend(event.group_ids.iter().cloned());
        }
    }
    for group in groups {
        if group
            .event_ids
            .iter()
            .any(|id| change.contains(id.as_str()))
        {
            dissolve.insert(group.group_id.clone());
        }
    }
    dissolve
}

fn check_coverage(
    events: &[EventStanding],
    groups: &[ReconciledLegs],
    change: &BTreeSet<&str>,
    dissolve: &BTreeSet<String>,
    replacement: &ReplacementDraft,
) -> Result<(), PlanError> {
    let mut linked = BTreeSet::new();
    for id in &replacement.observation_ids {
        if !linked.insert(id.as_str()) {
            return Err(plan_err(CorrectionFault::Shape, id));
        }
    }
    for group_id in dissolve {
        let group = groups
            .iter()
            .find(|group| &group.group_id == group_id)
            .ok_or_else(|| plan_err(CorrectionFault::TransitiveInvalid, group_id))?;
        for observation_id in &group.live_observation_ids {
            if !linked.contains(observation_id.as_str()) {
                return Err(plan_err(CorrectionFault::LegsNotRegrouped, observation_id));
            }
        }
        for event_id in &group.event_ids {
            if !change.contains(event_id.as_str()) {
                return Err(plan_err(CorrectionFault::TransitiveInvalid, event_id));
            }
        }
    }
    for event in events {
        if !change.contains(event.event_id.as_str()) {
            continue;
        }
        for observation_id in &event.observation_ids {
            if !linked.contains(observation_id.as_str()) {
                return Err(plan_err(CorrectionFault::LegsNotRegrouped, observation_id));
            }
        }
    }
    for observation_id in &replacement.observation_ids {
        for event in events {
            if event.is_reversal || event.superseded {
                continue;
            }
            let names_it = event.observation_ids.iter().any(|id| id == observation_id);
            if names_it && !change.contains(event.event_id.as_str()) {
                return Err(plan_err(
                    CorrectionFault::TransitiveInvalid,
                    &event.event_id,
                ));
            }
        }
        for group in groups {
            let names_it = group
                .live_observation_ids
                .iter()
                .any(|id| id == observation_id);
            if names_it && !dissolve.contains(&group.group_id) {
                return Err(plan_err(
                    CorrectionFault::TransitiveInvalid,
                    &group.group_id,
                ));
            }
        }
    }
    Ok(())
}

fn plan_err(fault: CorrectionFault, id: &str) -> PlanError {
    PlanError {
        fault,
        ids: vec![id.to_string()],
    }
}

fn opposite(side: Side) -> Side {
    match side {
        Side::Debit => Side::Credit,
        Side::Credit => Side::Debit,
    }
}

fn side_key(side: Side) -> u8 {
    match side {
        Side::Debit => 0,
        Side::Credit => 1,
    }
}

fn flip_side(side: u8) -> u8 {
    1 - side
}

fn line_ok(line: &PostedLine) -> bool {
    line.amount_minor > 0 && line.currency.len() == 3 && !line.ledger_account_id.is_empty()
}

fn date_shape(date: &str) -> bool {
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
}

fn bucket(lines: &[PostedLine]) -> Option<BTreeMap<(String, String, u8), i64>> {
    let mut sums = BTreeMap::new();
    for line in lines {
        if !line_ok(line) {
            return None;
        }
        let key = (
            line.ledger_account_id.clone(),
            line.currency.clone(),
            side_key(line.side),
        );
        let entry = sums.entry(key).or_insert(0i64);
        *entry = i64::checked_add(*entry, line.amount_minor)?;
    }
    Some(sums)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(account: &str, side: Side, amount: i64) -> PostedLine {
        PostedLine {
            ledger_account_id: account.to_string(),
            currency: "USD".to_string(),
            side,
            amount_minor: amount,
        }
    }

    fn pair() -> Vec<PostedLine> {
        vec![
            line("expense", Side::Debit, 100),
            line("card", Side::Credit, 100),
        ]
    }

    fn standing(
        id: &str,
        lines: Vec<PostedLine>,
        observations: &[&str],
        groups: &[&str],
    ) -> EventStanding {
        EventStanding {
            event_id: id.to_string(),
            is_reversal: false,
            superseded: false,
            effective_date: "2025-10-02".to_string(),
            lines,
            observation_ids: observations.iter().map(|id| (*id).to_string()).collect(),
            group_ids: groups.iter().map(|id| (*id).to_string()).collect(),
        }
    }

    fn legs(group: &str, observations: &[&str], events: &[&str]) -> ReconciledLegs {
        ReconciledLegs {
            group_id: group.to_string(),
            live_observation_ids: observations.iter().map(|id| (*id).to_string()).collect(),
            event_ids: events.iter().map(|id| (*id).to_string()).collect(),
        }
    }

    fn replacement(observations: &[&str], lines: Vec<PostedLine>) -> ReplacementDraft {
        ReplacementDraft {
            effective_date: "2025-10-03".to_string(),
            lines,
            observation_ids: observations.iter().map(|id| (*id).to_string()).collect(),
        }
    }

    #[test]
    fn reversal_flips_each_side_and_cancels_account_by_account() {
        let original = pair();
        let reversal = reversal_lines(&original);
        assert_eq!(reversal[0].side, Side::Credit);
        assert_eq!(reversal[1].side, Side::Debit);
        assert!(reversal_cancels(&original, &reversal));
        let mut short = reversal.clone();
        short.pop();
        assert!(!reversal_cancels(&original, &short));
        let mut wrong = reversal.clone();
        wrong[0].amount_minor = 90;
        assert!(!reversal_cancels(&original, &wrong));
        assert!(lines_balance(&original));
        assert!(!lines_balance(&original[..1]));
    }

    #[test]
    fn a_reconciled_purchase_can_join_another_observation() {
        let events = vec![standing("bill", pair(), &["checking"], &["g-bill"])];
        let groups = vec![legs("g-bill", &["checking"], &["bill"])];
        let next = replacement(
            &["checking", "savings"],
            vec![
                line("checking", Side::Credit, 100),
                line("savings", Side::Debit, 100),
            ],
        );
        let plan = plan_correction(&events, &groups, "bill", &[], &next).expect("plan");
        assert_eq!(plan.reversal_effective_date, "2025-10-02");
        assert_eq!(plan.dissolve_group_ids, vec!["g-bill".to_string()]);
        assert!(plan.retire_event_ids.is_empty());
        assert!(reversal_cancels(&events[0].lines, &plan.reversal_lines));
    }

    #[test]
    fn a_dependent_event_left_out_is_transitive_invalid() {
        let events = vec![
            standing("bill", pair(), &["checking"], &["g-bill"]),
            standing(
                "dividend",
                vec![
                    line("savings", Side::Debit, 100),
                    line("income", Side::Credit, 100),
                ],
                &["savings"],
                &["g-div"],
            ),
        ];
        let groups = vec![
            legs("g-bill", &["checking"], &["bill"]),
            legs("g-div", &["savings"], &["dividend"]),
        ];
        let next = replacement(
            &["checking", "savings"],
            vec![
                line("checking", Side::Credit, 100),
                line("savings", Side::Debit, 100),
            ],
        );
        let err = plan_correction(&events, &groups, "bill", &[], &next).expect_err("partial");
        assert_eq!(err.fault, CorrectionFault::TransitiveInvalid);
        assert_eq!(err.ids, vec!["dividend".to_string()]);

        let plan = plan_correction(&events, &groups, "bill", &["dividend"], &next).expect("both");
        assert_eq!(plan.retire_event_ids, vec!["dividend".to_string()]);
        assert_eq!(
            plan.dissolve_group_ids,
            vec!["g-bill".to_string(), "g-div".to_string()]
        );
    }

    #[test]
    fn a_live_leg_left_off_the_replacement_is_not_regrouped() {
        let events = vec![standing("bill", pair(), &["checking"], &["g-bill"])];
        let groups = vec![legs("g-bill", &["checking", "fee"], &["bill"])];
        let next = replacement(
            &["checking"],
            vec![
                line("expense", Side::Debit, 100),
                line("card", Side::Credit, 100),
            ],
        );
        let err = plan_correction(&events, &groups, "bill", &[], &next).expect_err("leg");
        assert_eq!(err.fault, CorrectionFault::LegsNotRegrouped);
        assert_eq!(err.ids, vec!["fee".to_string()]);
    }

    #[test]
    fn a_reversal_and_a_superseded_event_are_not_current() {
        let mut reversal = standing("rev", pair(), &[], &["g1"]);
        reversal.is_reversal = true;
        let mut old = standing("old", pair(), &["obs"], &["g1"]);
        old.superseded = true;
        let current = standing("next", pair(), &["obs"], &["g2"]);
        let groups = vec![legs("g2", &["obs"], &["next"])];
        let next = replacement(
            &["obs"],
            vec![
                line("dining", Side::Debit, 100),
                line("card", Side::Credit, 100),
            ],
        );
        assert_eq!(
            plan_correction(&[reversal], &groups, "rev", &[], &next)
                .expect_err("reversal")
                .fault,
            CorrectionFault::NotCurrent
        );
        assert_eq!(
            plan_correction(&[old], &groups, "old", &[], &next)
                .expect_err("superseded")
                .fault,
            CorrectionFault::NotCurrent
        );
        assert!(plan_correction(&[current], &groups, "next", &[], &next).is_ok());
    }

    #[test]
    fn an_event_with_no_group_and_a_bad_replacement_are_refused() {
        let loose = standing("loose", pair(), &["obs"], &[]);
        let next = replacement(
            &["obs"],
            vec![
                line("dining", Side::Debit, 100),
                line("card", Side::Credit, 100),
            ],
        );
        assert_eq!(
            plan_correction(std::slice::from_ref(&loose), &[], "loose", &[], &next)
                .expect_err("no group")
                .fault,
            CorrectionFault::NothingToCorrect
        );
        let grouped = standing("buy", pair(), &["obs"], &["g1"]);
        let groups = vec![legs("g1", &["obs"], &["buy"])];
        let mut unbalanced = next.clone();
        unbalanced.lines[0].amount_minor = 40;
        assert_eq!(
            plan_correction(
                std::slice::from_ref(&grouped),
                &groups,
                "buy",
                &[],
                &unbalanced
            )
            .expect_err("unbalanced")
            .fault,
            CorrectionFault::Unbalanced
        );
        let mut dated = next.clone();
        dated.effective_date = "October".to_string();
        assert_eq!(
            plan_correction(std::slice::from_ref(&grouped), &groups, "buy", &[], &dated)
                .expect_err("date")
                .fault,
            CorrectionFault::InvalidDate
        );
        let mut doubled = next;
        doubled.observation_ids.push("obs".to_string());
        assert_eq!(
            plan_correction(&[grouped], &groups, "buy", &[], &doubled)
                .expect_err("dup")
                .fault,
            CorrectionFault::Shape
        );
    }

    #[test]
    fn void_takes_a_closed_reason_and_restore_is_disabled() {
        assert_eq!(
            plan_void(ReviewPlace::Unreviewed, parse_void_reason("duplicate")).expect("void"),
            VoidReason::Duplicate
        );
        assert_eq!(
            plan_void(
                ReviewPlace::Interpreted,
                parse_void_reason("extraction_error")
            )
            .expect("draft"),
            VoidReason::ExtractionError
        );
        assert_eq!(
            plan_void(ReviewPlace::Reconciled, parse_void_reason("other")).expect_err("reconciled"),
            CommandFault::ReconciledNeedsCorrect
        );
        assert_eq!(
            plan_void(ReviewPlace::Voided, parse_void_reason("other")).expect_err("again"),
            CommandFault::AlreadyVoided
        );
        assert_eq!(
            plan_void(ReviewPlace::Unreviewed, None).expect_err("reason"),
            CommandFault::BadReason
        );
        assert!(parse_void_reason("because").is_none());
        assert_eq!(
            plan_restore().expect_err("restore"),
            CommandFault::RestoreDisabled
        );
        assert_eq!(
            parse_review_place(true, None).expect("voided"),
            ReviewPlace::Voided
        );
        assert_eq!(
            parse_review_place(false, None).expect_err("corroborating"),
            CommandFault::NotReviewable
        );
    }

    #[test]
    fn a_voided_member_leaves_the_draft_or_dissolves_it() {
        let both = [Some("b"), Some("c")];
        assert_eq!(
            draft_without(&both, "b"),
            Some(DraftEdit::Redraft { keep: vec![1] })
        );
        let alone = [Some("d")];
        assert_eq!(draft_without(&alone, "d"), Some(DraftEdit::Dissolve));
        let with_slot = [Some("b"), None];
        assert_eq!(
            draft_without(&with_slot, "b"),
            Some(DraftEdit::Redraft { keep: vec![1] })
        );
        assert_eq!(draft_without(&both, "missing"), None);
    }
}
