//! v2 kernel surface: typed ledger accounts, parties, append-only events, and doctor.
//!
//! `append_event` stages one current event and its postings. Context rows that
//! reference them are staged by registered participants in the same transaction
//! (kernel spec §3.14). `recorded_at` and kernel-allocated ids come from the
//! clock and id source injected at `open`. An identical recipe retry returns
//! the existing event id and stages nothing. `correct_event` writes the
//! reversal, sets `superseded_by` once, then writes the replacement, then asks
//! each participant to re-link. `commit` runs the commit validator (U19) before
//! participant `validate` and before the `commits` row. Settlement groups
//! (U26) are drafted, reconciled, and dissolved in that same transaction.
//! `doctor` runs the ledger-core checks and any checks a context registered.
//! It does not repair rows and it does not clear a freeze.

mod chain;
mod claims;
mod contexts;
mod correction;
mod doctor;
mod error;
mod participant;
mod review;
mod settlement;
mod sqlmap;
mod store;
mod types;
mod validator;

pub use chain::{
    date_gap, days_apart, is_adjacent, AccountChain, AccountIssue, ChainStatement, CoverageGap,
    DerivedOpening, IssueSync, NextStatement, StatementMovement, ADJACENT_DAYS,
};
pub use claims::{
    claim_facts, ClaimFacts, ClaimRow, ClaimSettlementKind, ClaimSettlementRow, HalfFact, HalfLine,
    NewClaimSettlement, NewObligation,
};
pub use contexts::{
    evidence_bytes, evidence_documents, hint_join, hint_leg_facts, match_observations,
    match_splits, mortgage_event_facts, normalize_payee, observation_descriptions,
    observation_links, recipe_instance_ids, register_hint_feed_check, review_command_facts,
    review_gate_facts, worklist_counts, worklist_facts, AmbiguousHintTie, DraftGroupFact,
    DraftMemberRow, DraftParticipant, EventFact, EventLineFact, EvidenceDocument, EvidenceRecord,
    EvidenceTarget, GateEventLine, GateGroupRow, GateHintRow, GroupLegFact, HintFeedPostingCheck,
    HintJoin, HintJoinCounts, HintLegFact, ImportBatch, ImportOutcome, JoinedHint, MarkerLinkRow,
    MatchObservation, MortgageEventRow, NewEvidence, NewFeed, ObservationImport, ObservationInput,
    ObservationLink, ObservationStanding, ReconciledGroupRow, ReconciledLink, ReviewCommandFacts,
    ReviewGateFacts, SplitHintMatch, SplitHintRow, SplitOutcome, SplitStatementRow, WorklistCounts,
    WorklistFacts, WorklistObservation, WorklistStamp, CHECK_DOUBLE_CONSUMED, CHECK_EVIDENCE_HASH,
    CHECK_HINT_FEED_POSTED, CHECK_ORPHAN_EVIDENCE, CHECK_UNSEALED as CHECK_IMPORT_UNSEALED,
    HINT_JOIN_WINDOW_DAYS, OBSERVATION_IMPORT_ID,
};
pub use correction::{
    draft_without, lines_balance, parse_review_place, parse_void_reason, plan_correction,
    plan_restore, plan_void, reversal_cancels, reversal_lines, CommandFault, CorrectionFault,
    CorrectionPlan, DraftEdit, EventStanding, PlanError, PostedLine, ReconciledLegs,
    ReplacementDraft, ReviewPlace, VoidReason,
};
pub use doctor::{
    exit_status, DoctorCheck, DoctorRunner, Finding, Scope, Severity, CHECK_FOREIGN_KEYS,
    CHECK_FREEZE, CHECK_INTEGRITY, CHECK_SUPERSEDED_DRIFT, CHECK_UNBALANCED, CHECK_UNSEALED,
};
pub use error::{Class, Code, Error};
pub use participant::{
    CommitStagedSet, ContextParticipant, ContextTx, KernelStaged, ParticipantPayload,
    ParticipantPayloads, StageOp, StageOutcome, StagedContextRow, StagedKernelEvent,
};
pub use review::{
    group_strip, parse_review_state, place, stricter, substate, tally, GroupFacts, GroupStrip,
    InterpretedSubState, ObservationFacts, ReviewState, StripCounts, StripPlace, WindowedGroup,
};
pub use settlement::{DraftGroup, GroupMember, ReconcileGroup};
pub use store::{
    CommitInfo, CommitResult, CounterpartExpectation, DoctorReport, EntityRow, FinancialAccountRow,
    FreezeOutcome, Kernel, LedgerAccountRow, LiveObservation, NewEntity, NewEvent,
    NewFinancialAccount, NewLedgerAccount, NewParty, NewPosting, ObservationFact,
    ObservationListRow, ObservationMonthCount, ObservationPage, PartyRow, PriorClosing,
    StatementClosing, StoredObservation, Subject, Transaction, SCHEMA_VERSION,
};
pub use types::{
    is_ulid, AccountType, Clock, FinancialKind, FixedClock, IdSource, LedgerKind, PartyLabel,
    ReferenceKind, SequenceIds, Side, TrackingMode,
};
pub use validator::{ClosedMonthCheck, MonthsOpen};

#[cfg(test)]
mod tests;
