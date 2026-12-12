# Read models: interface

**Status:** Slice 5 of the [recipe review-and-commit loop](../../design/recipe-review-loop-plan.md) (U34 worklist strip). This page is an index, not a spec. The states are [ADR 0006](../../adr/0006-recipe-owned-suggestion-only-matching.md) and [recipe-review-ux.md](../../design/recipe-review-ux.md) §5. Context map: [bounded-contexts.md §3.9](../../design/bounded-contexts.md).

## Purpose

Derive the worklist strip from observations, suggestions, and settlement groups. Nothing here writes. The same report is what `ya serve` renders and what a later MCP tool or CLI command can return.

**Code today:** classification is `accounting-kernel` `v2/review.rs` (plain values, no SQLite). The SQL read is `v2/contexts/import.rs` (`worklist_facts`). Draft flags are `accounting-recipes` `v2/review.rs` (`draft_flags`). The application operation is `ya-app` `worklist.rs` (`load`).

## Owned terms

Worklist, Review state, Interpreted sub-state. The report-only meaning of Net exchanged stays with FX and is not built here. Full list: [TERM-INDEX](../TERM-INDEX.md).

## Published interface

`load(kernel, hint_feed_ids, month) -> WorklistReport`. `month` is `YYYY-MM`. Any other string means every month. Hint-feed ids that are not ULIDs are ignored.

The population is every non-hint, non-corroborating observation, live and voided. Hint-feed rows are not in any count. Corroborating rows are not in any count.

Review state is Unreviewed, Interpreted, or Reconciled. Voided is not a review state. It stays on the strip so the counts add up.

Unreviewed splits into Suggested (the observation is in a computed suggestion) and Unassigned (it is in none). Suggestions are computed on the full unreviewed set, then the month filter is applied, so a pair that crosses a month still marks the in-month leg Suggested.

Interpreted has exactly one sub-state. Precedence is Blocked, then Needs answer, then Draft, then Ready. The four sum to Interpreted.

- **Blocked:** the group is missing its counterpart (a required observation or expected-movement slot, or a stored expected slot). Only that group is Blocked.
- **Needs answer:** a typed question on the group is unanswered. This slice stores no questions, so the application passes `unanswered_question: false` and the count is 0.
- **Draft:** a category slot is unfilled, or a transfer or card payoff has a residual that is not zero and no expected slot remains.
- **Ready:** complete, zero residual, not yet committed.

An observation in more than one draft shows the stricter sub-state. The tie breaks toward the lowest group id. Reconciled wins over a draft. Voided wins over everything. An Interpreted observation with no draft facts stays Draft, so the sum still holds.

The observation line is Unassigned + Suggested + Interpreted + Reconciled + Voided. The second line counts settlement groups, not observations: Suggested groups, Interpreted groups, Reconciled groups. `open_partial_groups` is the Blocked group count. `expected_slots` is the sum of expected slots on those groups. A group counts in a month when any member's occurred date is in that month. A group that has only an expected slot and no observation date counts only when no month is selected.

The as-of stamp is the latest commit sequence and its recorded-at, the `import_runs` count, and the recipe catalog version (`"1"`).

`load` returns `worklist` / `strip sums do not add up` when a count does not match the rows. The message carries no observation text.

`to_json` is the same report. Rows are `id`, `occurred_date`, `lane`, `substate`, `recipe_id`, `group_id`. No description, merchant, amount, or external id. `ya serve` publishes it at `GET /e/{slug}/worklist` and `GET /e/{slug}/worklist.json`.

`register_events` and `posting_origin` already exist. This slice is the strip, not the register screen.

## Invariants (index)

- The observation strip equals the population, on every verdict.
- Interpreted equals Draft + Needs answer + Blocked + Ready.
- `open_partial_groups` equals the Blocked group count. When that count is 0, `expected_slots` is 0.

## Out of scope

The review page (U37), the `worklist_counts` MCP tool, saved questions, statement deltas (U32), and any write. Correct and Void are U35 slice 6 commands in `ya-app` `correct.rs`. `worklist_counts` (unreviewed, interpreted, reconciled) stays as it is. Suggested and Unassigned are a split of unreviewed, so that older count still holds.

## Load

ADR 0006. recipe-review-ux.md §5. Views: `observation_review_state`, `register_events`, `posting_origin`, `settlement_group_current`.

**Do not load:** recipe UX layout, feed adapters, the closed-month definition.
