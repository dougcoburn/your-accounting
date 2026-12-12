# Ledger core: interface

**Status:** Accepted shape (ADR 0010; split recorded in [ADR 0016](../../adr/0016-source-evidence-context-docs-first.md)). This page is an index, not a spec. The normative text stays in [KIS](../../KERNEL_INTERFACE_SPEC.md), the [delta](../../SPEC-v2-delta.md), [`schema-v2.sql`](../../schema-v2.sql) and the ADRs. Context map: [bounded-contexts.md §3.1](../../design/bounded-contexts.md).

## Purpose

One entity database's books: reference rows (entity, parties, financial and ledger accounts), append-only events and postings, corrections, the commit seal, the numbered invariants no other context owns, the write freeze, the participant hook, and statement chain review (derived openings, balance mismatches, coverage gaps).

**Code today:** crate `accounting-kernel`, module `v2` (`store.rs`, `validator.rs`, `chain.rs`, `participant.rs`, `doctor/`, `correction.rs`). Settlement groups are `v2/settlement.rs` ([settlement](../settlement/INTERFACE.md)). Modules, not crates (ADR 0010, ADR 0016). `v2/contexts/` sits inside the same crate but belongs to other contexts.

## Owned terms (20)

Posting (= Line), Ledger account, Account type, Category, Superseded, Party, Party id, Tracking mode, Fixed asset, Other asset, Contra-expense, Income, Valuation snapshot, Book basis, Unrealized gain/loss, Context participant, **Derived opening, Statement chain, Balance mismatch, Coverage gap** (ADR 0014). Shared-kernel terms (Minor units, Commit, Dates, Accounting entity, Entity id, Append-only journal) are used, not owned. Full list: [TERM-INDEX](../TERM-INDEX.md).

## Published interface

- **Write path** (KIS §3.1–§3.4, §3.9, §3.11): `open(path, clock, ids)`, `begin_transaction(expected_revision)`, `append_event(event, postings)` and `append_event_with` (payloads for participants), `correct_event` and `correct_event_with`, `commit`. Identical recipe retries are a no-op (§2.2). `commit` runs the commit validator before participant `validate` and before the `commits` row. `set_closed_month_check` installs the closed-month seam; the default reports nothing closed. U32 defines which months are closed.
- **Correction plan** (`v2/correction.rs`): `plan_correction`, `reversal_lines`, `plan_void`, `plan_restore`, `draft_without`. Plain values, no SQLite. `correct_event` remains the writer. `plan_restore` always refuses; Restore is U42.
- **Reference writes:** `create_entity`, `create_party`, `add_party_alias`, `create_financial_account`, `create_ledger_account`, `ensure_cross_check_account`, `register_recipe`, `rename`.
- **Participant hook** (KIS §3.14, ADR 0011): `ContextParticipant { stage, validate }` with a `ContextTx` that may only INSERT into its own tables.
- **Write freeze** (§3.13): `record_write_freeze`, `clear_write_freeze`. The runner and checks are on the [doctor page](../doctor/INTERFACE.md).
- **Statement chain review** (ADR 0014): `record_statement_closing`, `record_statement_movement`, `account_chain(account) -> AccountChain { statements, opening, gaps }`, `coverage_gaps`, `account_issues`, `sync_account_issues(account) -> IssueSync`, `resolve_account_issue(id, note)`.

## Where derivation lives

As merged, the chain code is in the kernel crate (`v2/chain.rs`), not in an adapter. [Source evidence](../source-evidence/INTERFACE.md) supplies the inputs only: the statement's closing (`balance_assertions`, `source = statement`) and the net movement its file showed. The rules:

- Opening is derived: `closing − net movement`, never stored. The account's opening is that of its earliest statement.
- A pair is adjacent when `period_start − period_end ≤ 7` days. An adjacent pair that does not tie is a `balance_mismatch` account issue. A wider gap is a coverage gap, computed on the fly and never stored.
- Every import rechecks the whole account chain, so statements may arrive in any order.
- `statement_movements` and `account_issues` (migration 3) are side tables: no `commit_id`, no revision bump, not in the event log. This is a stated exception to ADR 0002 (ADR 0014, "Relation to ADR 0002").

`statements` and `balance_assertions` are listed under settlement and reconciliation (bounded-contexts §3.3). Chain review only reads them. If the settlement module is built, it may take chain review with them.

## Consumed interfaces

- Injected `Clock` and `IdSource`.
- Registered participants: observation import (links), recipes (refund links), application (tags). The kernel knows no link semantics.
- Doctor checks registered by other contexts.
- Statement closing and movement from source evidence.

## Invariants (index)

- INV-001: every event balances per currency.
- ADR 0002: journal is append-only. `superseded_by` is set once, inside the reversing commit.
- An event and its participants' rows commit atomically (§3.14). A stage or validate error rolls back everything.
- Effective date assigns the period (Dates).
- Only a `bugcheck` finding from a single-database check freezes writes.
- Errors, findings and logs carry codes and ids, never amounts, names or memos.
- Chain review writes are not commits. If the side write fails, the import stays committed and the next import of the account re-syncs (ADR 0014 §6).

## Out of scope

Tags, observation, evidence and refund link semantics, feed and extractor formats, headings, paystubs, match hints, suggestion ranking, the registry, other entity databases, rate sources, viewer-relative presentation, screens. Settlement groups are the settlement module (§3.3; draft, reconcile, and dissolve are built). Obligations, claims, and `assert_balance` remain U32.

## Load

KIS §1, §2, §3.1–§3.4, §3.9, §3.11, §3.13, §3.14, §4, §5. Delta §3, §4. ADRs 0002, 0003, 0005, 0008, 0011. For chain review: ADR 0014 §2–§7. Tables: `entity`, `commits`, `kernel_state`, `parties`, `party_aliases`, `reference_renames`, `recipes`, `financial_accounts`, `ledger_accounts`, `accounting_events`, `event_counterpart_expectations`, `journal_postings`, `valuation_snapshots`, `statements`, `balance_assertions`, `statement_movements`, `account_issues`.

**Do not load:** ADR 0009, ADR 0012, ADR 0015, `tools/bankstmt`, [recipe-review-ux.md](../../design/recipe-review-ux.md).
