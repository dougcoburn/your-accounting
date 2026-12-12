# Recipes and matching: interface

**Status:** Slice 4 of the [recipe review-and-commit loop](../../design/recipe-review-loop-plan.md), plus Correct in slice 6 (U35). Context map: [bounded-contexts.md §3.4](../../design/bounded-contexts.md). Normative text: [ADR 0006](../../adr/0006-settlement-groups-clearing-and-matching.md), [ADR 0008](../../adr/0008-typed-ledger-accounts-and-single-journal.md), [ADR 0011](../../adr/0011-kernel-stages-only-events-and-lines.md).

## Purpose

Turn confirmed observations into a [ChangeSet](../../../GLOSSARY.md) and commit it. Match hints live on the recipe, not in the kernel. Suggestions are proposals. Nothing here reads a feed file or knows which screen called it.

**Code today:** `accounting-recipes`, module `src/v2/`. Pure rules are `contract`, `expand`, `suggest`, `review`, `paycheck`, and `replacement_of` in `correct`. Writers are `apply` (`commit_recipe`) and `correct` (`commit_correction`). The participant in `participant` inserts `refund_links`. The v1 `RecipeCompiler` on `JournalEntryDraft` is left in place and is not this path.

## Owned terms (15)

Recipe code (the recipe-code half of Recipe id), Match hint, Entity tag (as a hint), Refund link, Non-taxable fringe benefit, Investment income, Allocation (retired), ChangeSet, Recipe slot, Household contributions, Owner contributions, Owner distributions, Household gift, Transfer, Black-box outflow / Black-box inflow, and the non-taxable flag (category metadata). Full list: [TERM-INDEX](../TERM-INDEX.md).

## Published interface

Domain functions take plain values and return plain values. They do not open SQLite.

- `catalog()` / `contract(code)`: `transfer`, `card_payoff`, `card_purchase`, `refund`, `dividend_interest`, `recurring_bill`, `paycheck`. Version is `"1"`. A later version does not rewrite a stored event (AT-012). Each contract names its slots, window, participant cap, and amount tolerance (zero in this slice).
- `draft_flags(recipe_id, filled_roles, expected_roles, amounts)`: plain draft facts for the worklist. A missing required observation or expected-movement slot, and each stored expected role, counts as an expected slot (Blocked). A missing required category is an unfilled slot (Draft). A transfer or card payoff whose observation amounts do not net, and only when no expected slot remains, has a residual (Draft). An unknown recipe counts stored expected roles, and treats a one-sided amount as a residual when none are stored. No question flag lives here.
- `suggest(observations, statement_deltas)`: ranked proposals. Order does not depend on input order. An observation is in at most one suggestion. Rank is card payoff, transfer, card purchase, recurring bill, refund, dividend or interest. Why tokens are fixed strings (`amount`, `direction`, `window`, `account_kind`, `statement_balance`, `n_sum`, `purchase_link`). No source text. N-sum stops at 4 participants including the anchor. One outflow considers the nearest 12 inflows. A size that cannot be fully enumerated inside 256 combinations is not guessed.
- `expand_transfer`, `expand_card_payoff`, `expand_card_purchase`, `expand_recurring_bill`, `expand_dividend`, `expand_refund`: one confirmed occurrence becomes a ChangeSet. `card_payoff` posts like a transfer (credit the cash outflow, debit the card inflow) and may carry a statement-balance hint. A card purchase debits an expense category and credits the card. A refund credits the original expense and may stand alone. `period_nets` groups category lines by the effective date's month. `cohort_net` is the purchase minus its linked refunds. The link does not move the purchase's effective date (AT-017).
- `compile_paycheck` / `compile_paycheck_stub`: current-period gross-to-net. Earnings must sum to gross, gross minus taxes minus deductions must be net, and the deposit legs must sum to net. An unmapped label blocks the whole stub. Each non-zero destination line is its own group and balances with no clearing account, so a missing HSA does not hold its siblings (AT-019, AT-020, adapted). Earnings are the gross check. They are not posted again: wage credits on the destination lines are the gross. A deposit or deferral commits only when its account is in the books and exactly one uncontested inflow matches its amount, currency, and account inside 7 calendar days of the pay date. Otherwise that line, or the whole net group when any deposit leg misses, stays a draft expected slot and posts nothing. October tax still commits. Employer HSA credits non-taxable fringe income. Other employer-paid lines debit fringe expense and credit fringe income. Zero amounts are skipped. More than four positive deposit legs is `too_many_deposits`. A paper check with net pay and no deposit legs is `deposits_do_not_sum_to_net`.
- `commit_recipe(kernel, expected_revision, changeset)` and `stage_changeset(tx, changeset)`. The second one stages inside a transaction the caller already opened. Both register the recipe row when it is missing, write events with `recipe_instance_id` unset, and open each group draft or already reconciled. Paycheck groups share one new ULID on `settlement_groups.recipe_instance_id`. That id is not an ADR 0004 recipe instance.
- `replacement_of(changeset)` reads one reconciled group into plain replacement lines. A draft, a second group, or a link that does not name a line is refused before any database read.
- `commit_correction(kernel, expected_revision, CorrectionCommit { target_event_id, also_reverse, replacement })` (slice 6). It loads current events, asks the kernel planner, then in one transaction reverses the target and writes the replacement, retires `also_reverse`, dissolves every reconciled group those events belong to, and reconciles the replacement as a new group. A plan that leaves a dependent event or a live leg out writes nothing. The caller supplies `expected_revision` from `Kernel::revision`. `ya-app` `correct.rs` is that same operation for a page, a CLI command, or a later tool (`correct`, `void`, `restore`). `restore` returns `restore_disabled` and does not open a transaction. Void of an Unreviewed or Interpreted observation writes the tombstone and drops that observation from its draft. A Reconciled observation is refused (`void_reconciled`).
- `recipes_participant()` and `register_recipe_checks(kernel)`. `ya` passes the participant to `open_entity_with` and registers the two doctor checks on every open.

`fault_to_error` maps a domain code onto the kernel envelope. The token is that code. Amounts, labels, and descriptions are not copied.

## Match hints

| Recipe | Window | Participants | Extra hint |
|---|---:|---:|---|
| `transfer` | 3 days | 4 | |
| `card_payoff` | 3 days | 2 | statement balance, when the caller supplies a delta |
| `card_purchase` | 0 | 1 | |
| `refund` | 92 days to suggest a purchase link | 1 | the refund still commits alone |
| `dividend_interest` | 0 | 1 | |
| `recurring_bill` | 0 | 1 | |
| `paycheck` | 7 days from the pay date | 4 deposit legs | exact amount, one uncontested candidate |

Windows and caps are arguments on the contract, so they can change without a schema migration. Black-box accounts are not transfers, bills, or purchases in this slice. Perk credit is not in this slice. The payroll cross-check comparison is not in this slice: those rows are stored and are not posted.

## Consumed interfaces

Ledger core: events, lines, recipe registration, and the participant hook. Settlement: `draft_group` and `reconcile_group`. Observation import: `match_observations` and the observation-link payload. Paystub adapter: `PaycheckGrossToNet` and `CheckedStub`. This crate does not read statement files.

## Invariants

- INV-001: a reconciled group balances per currency, with no clearing residual to cancel across groups (AT-030).
- INV-006: a draft has members and no postings.
- INV-008: a draft that still has an expected slot is not reconciled.
- INV-015: linked refund amounts cannot exceed the purchase. `expand_refund` refuses the excess. The `refund_links` trigger is the backstop, and a lie rolls the commit back (AT-018). `recipes.refund_cap` reports a purchase whose current links exceed it.
- A posting belongs to at most one group (ADR 0006).
- Event `recipe_instance_id` stays the cross-entity half. This slice builds no half.
