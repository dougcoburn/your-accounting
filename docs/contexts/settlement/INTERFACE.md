# Settlement groups: interface

**Status:** Built for the review loop (U26, with the commit validator U19). This page is an index, not a spec. The normative text stays in [KIS](../../KERNEL_INTERFACE_SPEC.md) §3.7, §3.10, §3.11, the [delta](../../SPEC-v2-delta.md) §2.6 and §6, [`schema-v2.sql`](../../schema-v2.sql), and [ADR 0006](../../adr/0006-recipe-owned-suggestion-only-matching.md). Context map: [bounded-contexts.md §3.3](../../design/bounded-contexts.md).

## Purpose

Draft, reconcile, and dissolve a settlement group inside the kernel's write transaction. The kernel is the only writer of settlement rows. This module is not a context participant.

**Code today:** `accounting-kernel` `v2/settlement.rs`. The commit validator is `v2/validator.rs`. Observation reads it needs (`observed_legs`, `observation_links_any`) stay in `v2/contexts/import.rs`.

## Owned terms

Settlement group, Expected movement, In-flight item, Date offset, Reimbursement claim, Write-off, Settlement kinds. Full list: [TERM-INDEX](../TERM-INDEX.md).

## Published interface

- `draft_group(DraftGroup) -> group id`. Inserts the group and its first `draft` state, plus one member per role. A member is an observation or an expected slot, never both. A draft holds no postings (INV-006).
- `redraft_group(group_id, members)`. Appends another `draft` state. Draft may repeat. A reconciled or dissolved group may not.
- `reconcile_group(ReconcileGroup) -> group id`. Moves a draft to `reconciled`, or opens a group whose first state is `reconciled`. Links the named current postings. Does not create events, postings, or a clearing account.
- `dissolve_group(group_id)`. Appends `dissolved`. A draft needs no reversal. A reconciled group must, in the same commit, reverse every leg, repost every non-voided observed leg, and put each reposted leg in a new reconciled group. `correct_event` does the reversal and the repost. Dissolve does not. Review Correct (U35 slice 6) uses this call and `reconcile_group`. It adds no settlement write. A void that drops the last draft member uses `dissolve_group` too. A void that leaves other members uses `redraft_group`.
- `commit` runs the validator before participant `validate` and before the `commits` row. A condition the seal would raise is returned here as the user-correctable code. If the seal then raises one of those, the result is `ValidatorMissed`.

A role is a short code: ASCII letters, digits, `_`, and `-`, length 1–64. `expected_json` must be valid JSON of at most 512 characters. Errors carry codes and ids. They do not carry the JSON, a description, or an amount.

The recipe contract names the roles. A draft's members are those slots. Reconcile returns `RecipeIncomplete` (INV-008) while any member is an expected slot, or an observation member is not linked to one of the group's postings. A group opened already reconciled has no members: it is complete when it has postings and every clearing account in the group nets to zero. A missing counterpart stays a draft and posts nothing (AT-004). Residuals are per group, per currency, on `ledger_accounts.kind = 'clearing'` only. They do not cancel across groups (AT-030). `fx_clearing` is not this account (ADR 0009).

`set_closed_month_check` on the kernel installs the closed-month seam. The default reports nothing closed. U32 defines closed as: every balance assertion with cutoff on or after the commit's earliest effective date, on every financial account the commit posts to, recomputes to the same `balance_minor`. This slice does not recompute that. The seam is called only when the commit has events. Its error ids are event ids.

## Invariants (index)

- INV-006: a draft never holds postings.
- INV-008 / AT-030: a reconciled group has a zero clearing residual, per currency and clearing account, inside that group.
- ADR 0006: a posting belongs to at most one group, ever. Dissolving does not reuse the old lines.
- A correction of a posting in a reconciled group that this commit does not dissolve is `TransitiveInvalid` (INV-013). The same code covers a correction of an event that opens a claim, or settles one, when this commit does not write the replacement claim or settlement row.
- A `balance_assertions` row in this commit whose currency is not the financial account's is `CurrencyMismatch` (INV-005). There is no `assert_balance` write yet (U32).

## Out of scope

Obligations and claims (open, settle, forgive), `assert_balance`, the closed-month definition, FX clearing, recipe catalogs, match suggestions, and the regrouping doctor view (KIS §8.10). Feed formats and observation storage. The kernel does not insert a journal row to fill a missing side.

## Load

KIS §3.7, §3.10, §3.11, §8.3, §8.8, §8.10. Delta §2.6 and §6. ADR 0006. Tables: `settlement_groups`, `settlement_group_states`, `settlement_draft_participants`, `settlement_postings`. View: `settlement_group_current`.

**Do not load:** ADR 0009, recipe UX, feed adapters.
