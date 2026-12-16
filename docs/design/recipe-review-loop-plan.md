# Recipe review-and-commit loop: thin-slice plan (October 2025 first)

Status: Plan, design first (2026-12-06; updated 2026-12-07). Scope and acceptance criteria are folded in from the Product Manager's scope message and from Doug's rulings of 2026-12-06 and 2026-12-07 (relayed by Captain). This page changes no ADR, MAP entry or glossary term. It orders existing units and adds acceptance criteria. Context map: [bounded-contexts.md](bounded-contexts.md); unit rows: [MONTH1_IMPLEMENTATION_PLAN.md](../MONTH1_IMPLEMENTATION_PLAN.md).

## 1. The milestone

An agent imports a window of months through `ya mcp`. The app suggests recipes and bundles Observations into settlement groups, using Monarch category and entity tags as **hints only** (ADR 0012; matching only suggests, ADR 0006). Doug checks the suggestions and commits in the `ya serve` review page. October 2025 comes first, checked against the recipe-review answer key. November onward must be faster each month.

**Who moves a row.** Every Commit, Void and Correct is a user action in `ya serve` (recipe-review-ux goal 4 and non-goals: no auto-commit, even per rule; MAP: agent approval and MCP auth are deferred past month 1). The agent imports and reads counts. It never suggests-and-applies, commits or voids.

**Workflow note (Doug, 2026-12-07).** "New recipes come through chat" is not a product feature and means nothing in the your-accounting code. When Doug hits a new edge case, he talks it over with Captain in chat to decide whether an existing recipe should change or a new one is needed. Any change that results ships as a normal PR that Doug merges. Paystub label maps and statement heading maps stay as already designed (ADR 0015 and the existing `ya serve` and `ya mcp` tools).

**One amendment to read with the UX doc.** [recipe-review-ux.md](recipe-review-ux.md) goal 1 and S-1 say "zero chat with an AI agent". In this slice the agent is for import and for read-only counts. S-1 still holds for the review itself: no agent turn is needed between opening the page and the last Commit.

## 2. Baseline, checked against `origin/main` f30781d

| Claim | Result |
|---|---|
| `ya mcp` and `ya serve` share `service`, `accounts`, `routing`, `intake` | True. Both import them (`mcp.rs`, `web.rs`); `lib.rs` lists them. |
| `monarch-adapter` is a library and `ya-app` does not use it | True. `ya-app` depends only on `accounting-kernel`, `paystub-adapter`, `statement-adapter`. The adapter exposes `import_monarch_csv` and `add_observations`. |
| `accounting-recipes` is built on v1 kernel types | True. It uses `LedgerStore`, `JournalEntryDraft`, and its own `accounting-recipes-v1.sql`. It is reference code, not a base. |
| Settlement code is not built | True. No `draft_group`, `reconcile_group` or `dissolve_group` exists. The v2 schema has `settlement_groups`, `settlement_group_states`, `settlement_draft_participants` and `settlement_postings`, and the doctor's unsealed-rows check already lists them, so U26 needs no new tables. |
| U19, U25, U26, U27, U28, U30, U32, U34, U35, U36, U37 not built | True per the plan table and code. U49 (paystub parser) is built; the U28 compiler is not. |
| `observation_review_state` view | It lists every live observation, including a payroll cross-check row, as `unreviewed`. It has no notion of a hint-only feed, so the U34 read model must exclude hint rows. |

## 3. The ordered slice

Item 0 is already underway. U19 is the critical path: items 3 to 6 wait on it. Item 9's fixtures are needed from item 1.

| # | Item | Units (part in the slice) | Done when |
|---|---|---|---|
| 0 | **Read-only observation list in `ya serve`** for verifying imports. Doug approved it as a thin slice of U34 (Captain, 2026-12-06). **Already underway**, owned by Full-stack in a separate code PR; this plan does not touch it. Item 5 extends it. | U34 (thin slice) | Imported Observations are listable and countable per account and month, read-only |
| 1 | **Monarch as a hint feed.** `ya-app` depends on `monarch-adapter`; feed kind `monarch_csv` (already allowed by the schema); MCP `import_monarch_hints` and a `ya serve` upload; a Monarch-account to account mapping (the form from #84). Hint rows are Observations of a hint feed: they never post and are never Worklist rows. The aligned synthetic pair (section 8) lands here. | U23 (reuse) | Synthetic Monarch CSV imports; re-import adds 0; no hint row appears in any Worklist count |
| 2 | **Hint join** in observation import: a Monarch row joins a statement Observation on the mapped account, equal amount and direction, and Occurred date within a window (section 5). | new, observation-import | Joined, unjoined and unhinted counts; ties flagged, never guessed |
| 3 | **Commit validator and settlement groups.** Atomic group commit with expected revision, exclusivity, zero residual per group, draft groups never post. Extends `append_event_with`, `correct_event_with`, `commit_inner` and the §3.14 participant hook. | U19, U26 | AT-013, AT-032, AT-004, AT-030, INV-006 green |
| 4 | **Recipe contract and recipes.** In order: U25 contract (slots, match hints, window, definition text, versioning, `recipe_instance_id`); U27 subset (own-account transfer, card payoff, card purchase to category, refund as Contra-expense, dividend/interest, recurring bill); U30 deterministic suggestions and bounded N-sum; then **U28 paycheck** (section 6). Port from `accounting-recipes` only what is reused, onto the v2 store. | U25, U27, U30, U28 | AT-003, AT-017, AT-018, AT-019/020 (adapted), stable-order tests |
| 5 | **Worklist read model.** Derived Review state with the Interpreted sub-states (Draft, Needs answer, Blocked, Ready), Suggested/Unassigned split, strip sums that always add up, as-of stamp. JSON beside the `ya serve` pages. | U34 | Strip sums asserted on every verdict |
| 6 | **Correct and Void, minimum.** Correct is reversal plus replacement; Void takes a reason and writes a tombstone; Restore stays disabled until U42. | U35 (part) | AT-022, AT-023 for the slice's recipes |
| 7 | **Review page** (section 4). | U37 (part), U36 (service functions shared by `serve` and `mcp`) | Synthetic October reviewed and committed with links and forms only |
| 8 | **Minimal saved rules**: create from a committed group, narrowest scope, hit counts. May slip without blocking the gate; it carries the month-over-month guidepost. | new, application context | A November group is proposed T1 from an October rule |
| 9 | **Gate command** `ya review-gate` (section 8). | new | Runs in CI on the synthetic key; runs privately on the real key |
| 10 | **MCP boundary**: add read-only `worklist_counts` only. | MCP | Test asserts `ya mcp` exposes no tool that suggests, applies, commits or voids |

**Not in the slice from U36:** `apply-recipe`, `group`, `assert`, `reconcile`, `correct`, `void` and `doctor` subcommands. The loop uses the page; item 7 builds the shared service functions instead. `ya doctor` is the one subcommand the gate needs (G4).

**U19's closed-month check.** Nothing closes in this slice (the Close screen is out of scope) and the kernel has no closed-month marker, only the `ClosedMonthViolation` code. Ship the check's interface and a test seam; define "closed" with the Close and balance-check work (U32).

## 4. The smallest review page in `ya serve`

Server-rendered, links and forms only, no JavaScript (default for this slice; JS is not used by `ya serve` today). Keyboard shortcuts, the palette and live regions come later; each control is a link or a button so it is keyboard-reachable by default.

- **`/review?entity=…&month=…`**: the strip (counts by Review state and sub-state that sum, plus Voided, plus `open_partial_groups`), the Register (UX 4.3, view A) with the Unassigned lane, a Next-step link, and per-row tier, recipe type, Division, state and flags.
- **Group detail**: the Why line (hints that matched), slots (Matched, Suggested, Missing as an Expected movement in its own uncommitted group, UX 4.3), the balanced journal preview for that settlement group first, then **Commit** for that group, **Clear recipe**, **Clear category**, **Add category inline**, **Void** with reason.
- **Commit run**: filter T1/T2 simple groups, select, a summary page (count by recipe type and Division, totals, excluded rows with reasons), then **Commit N**. Two steps, two POSTs, no script. Nothing commits without that click.
- **Out:** Triage, Journal view, palette, key map, Open items, Balance check, Close, Setup drawers beyond the existing Accounts page.
- POSTs reuse the existing cross-site guard (`App::origin_ok`).

## 5. Monarch hints, the join, and U30

**Hint feed.** A Monarch row is a hint: `category`, `e-*` tags, `Reviewed`, `Pending`, raw columns (the adapter keeps all columns in the payload). Tags map to Divisions at import only (MAP, Monarch import rule). `Reviewed` never reconciles anything (ADR 0012).

**Where the hint role lives (default, reversible):** the feed's record in the application's per-data-directory config, beside the statement `feed_id` in `accounts.toml`. The U34 read model and the gate exclude hint feeds. No kernel schema change. If this proves insufficient (for example an entity restore losing the role), the fallback is a schema migration 4 `feeds` column, which is a one-way door and gets an ADR 0012 amendment at that point. Doctor-level backstop: no posting may link a hint-feed Observation.

**The join (G0 and U30 both use it).**
1. Candidates: same mapped financial account, same direction, equal `amount_minor`, Occurred dates within ±3 days (default, reversible; set for posting lag, which MAP leaves undefined for Monarch Date).
2. Order candidate pairs by (absolute day difference, Monarch row ref, statement Observation id) and assign one-to-one in that order. This is deterministic.
3. A component is **ambiguous** when more than one assignment is possible for the same amount, direction and account within the window (two identical charges, for example). It is never guessed: the pair is reported as `ambiguous`, not `matched`. If every Monarch row in the tie set is in the same key group (or all ungrouped), the key's `ambiguous_ok` flag lets the gate accept it, because every assignment gives the same recipe and Division.
4. **Split hints.** Monarch rows the one-to-one join left with no candidate, two or more on the same account, direction, Occurred date and payee (Merchant, lowercase, single spaces, compared in memory only), whose amounts sum exactly to one statement line with no Monarch candidate (same account and direction, inside the window), match that line as a split. Exact 1:1 wins because only leftovers are offered. All the rows of that account, date and payee are one candidate and no subset is tried, so a partial sum never matches. Components are assigned as in step 3: only a unique assignment matches, otherwise the split is an ambiguous tie. On review the line is one card purchase (or recurring bill) with one anticipated leg per row and a category pick per leg.
5. Counts reported: matched (a split is one), unmatched Monarch rows, statement lines with no Monarch row, ambiguous, split lines.

**How hints feed U30.** Hints add evidence; they do not set the tier alone. A Monarch category nominates a recipe type through a local mapping (the owner's real category names stay out of the repo; the synthetic key uses invented names) and pre-fills the Category on a card purchase. A tag that matches the account owner restates ownership; a differing tag marks a cross-entity purchase, which is deferred (section 11). Tiers follow the decided rule (UX H3): T1 saved rule and all hints, T2 all hints, T3 some hints, T4 none. A category alone is at most T3 unless a saved rule names it. Every group the app proposes still needs a Commit.

**Statements carry no category** (UX 4.2). In November the same recipes propose from account types, description patterns and saved rules; the October hint mapping is what the rules were learned from. Monarch hints are optional input, not a dependency.

## 6. U28 paycheck: placement and decided shape

**Placement (Doug, 2026-12-06):** paychecks must commit for October to pass, so U28 is in item 4, after U25, U27 and U30 and behind U19/U26. Paystub-to-group matching comes with it. The MAP month-1 allowance for open paycheck tax and benefit lines does not apply to October.

**Decided inputs for the U28 contract** (nothing here is new):
- The paystub is the source of truth (ADR 0012, ADR 0015). Input is `PaycheckGrossToNet` from `paystubs.sqlite`, Current Period only; Year To Date is informational (ADR 0015).
- A full gross-to-net split: every earning, tax, deduction and employer-paid line becomes a line in the recipe (MAP, Paycheck scope). Each line reconciles in its own settlement group (MAP; ADR 0006), so a Blocked group does not hold back its siblings.
- Pre-tax and Roth are separate ledger accounts (MAP, 2026-11-22).
- The employer HSA contribution is its own draft group until its counterpart exists (ADR 0006; plan U28).
- Effective date is the pay date, the source-document date. The deposit's Occurred date is evidence and may fall in the next month (GLOSSARY "Dates").
- The deposit legs' Current Period amounts sum to net pay across the three deposit accounts; each leg matches a statement Observation by account, amount and date window, and the net-pay group's members are those legs (ADR 0015 §7, the `deposits_do_not_sum_to_net` check).
- **Unmapped label rule (new product rule):** a stub with an unmapped label is not recipe-ready (ADR 0015: `recipe_input` exists only when every money label has a role). It blocks that paycheck's commit until the label is mapped once through the label map (`map_paystub_label`). The mapping then applies to every later stub with no re-import.
- **Expected-slot groups** (employer HSA, a deferral into an account not in the books) follow the existing expected-movement rule: the group commits when its counterpart statement Observation exists, and otherwise stays Interpreted and Blocked with an Expected movement. It is counted in `open_partial_groups`, not as a failure.

**Not in U28 for this slice:** the Monarch payroll cross-check comparison (the plan's U28 row). Payroll-tracking rows are hint rows here; the comparison is the next unit after the gate.

**November:** the gate needs paycheck commit for November too, so U28 is not optional later.

## 7. Cross-month groups

Some groups complete only with Observations from another month. This uses existing concepts only.

- **Import window.** The slice imports at least September to November 2025 (statements and Monarch hints), more as needed. A pair that straddles the October boundary is then complete and commits as one group; its Occurred-date window crosses the boundary, and the group's date follows UX 4.3 (Source-document date, else the Occurred date, with the earliest member as the anchor for a group with no source document). The gate counts **October-dated members only**; other months are imported but not gated.
- **Partial groups.** When the other member is outside the window, the October side is the one **Blocked** settlement group, with its missing slot as an **Expected movement** in its own uncommitted group (ADR 0006, GLOSSARY "Expected movement"). That is not a gate failure. The gate reports `open_partial_groups` and `expected_slots` (counts).
- **No committed clearing** (ADR 0006): the October half does not commit without its counterpart, except by the existing resolutions (UX 4.5: book to a Black-box destination, or create the account from statement data) or where the recipe has an optional link. A refund may commit standalone as a Contra-expense and link its purchase later (MAP, refund linkage).
- **Completion is an append.** When a later import supplies the missing leg, the UI offers "Found … Join this group?" as a suggestion (UX 4.5). Doug's Commit is a new commit, never a rewrite of October's commits (ADR 0002). **G8** checks it.
- **Age.** ADR 0013's about-3-month review prompt applies to Open claim instances. Claims are out of scope here, and the docs define no age flag for other Expected movements; this slice adds none and reports only counts.
- **Open for U32:** a Blocked October group with an Expected slot is an explained difference at the balance check, and a late completion changes October's effective-dated totals (MAP: corrections in a reconciled month must not change its reconciled balances). Decide how when U32 defines "closed".

## 8. Acceptance criteria

Final. The PM's scope and acceptance criteria are folded in and checked against the code and decided docs above; any later PM change replaces this section.

**Where the key lives.** It is not defined in repo docs. It is Captain's October 2025 recipe review, built from the Monarch CSV: 199 Monarch rows, 198 in 47 proposed recipes, 1 ungrouped. It exists only in Doug's private data. Bots never read it. Captain runs the real gate and reports counts only.

**Counts-only key schema** (`ya-review-key/1`, JSON with `"_synthetic": true` in CI):
```
{ "schema": "ya-review-key/1", "month": "2025-10",
  "totals": { "monarch_rows": 0, "grouped_rows": 0, "ungrouped_rows": 0,
              "groups": 0, "expected_unmatched_rows": 0,
              "statement_lines": 0 },
  "groups": [ { "id": "g01", "recipe": "card_payoff", "division": "<entity slug>",
                "rows": ["<row ref>", ...], "deferred": false,
                "partial": null, "ambiguous_ok": false,
                "splits": [["<row ref>", "<row ref>", ...]] } ],
  "rows":   [ { "ref": "<row ref>", "expected_unmatched": null } ],
  "ungrouped": [ { "ref": "<row ref>", "expect": "unassigned" } ] }
```
- `row ref` is the first 16 hex characters of SHA-256 of `ya-review-key/1`, a NUL byte, then the Monarch `Id` value. No descriptions, amounts or merchants appear in a key.
- `expected_unmatched` is `null`, `pending`, `outside_period` or `no_statement` (an account with no statement feed, such as a payroll-tracking account). Confirmed 2026-12-07.
- `partial` is `null`, or `{ "direction": "prior" | "later" | "both", "slots": n }` for a group with members outside October.
- `expect` for an ungrouped row is `unassigned` or `voided`.
- `deferred: true` marks reimbursement, contribution and loan groups.
- `splits` is optional (absent or `null` means none, so keys written before it stay valid). Each entry lists two or more of the group's own row refs that together are one statement line (a Split hint); no ref is in two entries.

**Output is counts only.** The command prints counts, the key's group ids (ordinals such as `g17`) for failing groups, and a failure class. It never prints a row ref, amount, description or merchant (default, reversible).

**Gate (all must pass; scoped to October-dated members):**

- **G0 Correspondence.** Using the join in section 5: matched rows, unmatched Monarch rows, statement lines with no Monarch row, ambiguous. Pass: 0 unmatched in each direction except rows the key flags `expected_unmatched`, and 0 ambiguous except `ambiguous_ok`. A split hint is one matched statement line (`split_lines`; its Monarch rows are `split_rows`), and it must be declared under the group's `splits` with exactly the same rows: a split the books found that the key does not declare is `undeclared_split`, a declared one the books did not find is `split_mismatch` (both counted in `split_mismatch`). G1 also reports `split_rows`. Slice 11: G0 also compares each split with the recipe legs on its statement line (the committed debit lines, else a linked mortgage statement) and counts `split_recipe_agree`, `split_recipe_mismatch` (failure class `split_recipe_mismatch`) and `split_recipe_none`; the Monarch split only confirms the recipe.
- **G1 Imported.** Live October statement Observations equal the key's `statement_lines`, and imported October hint rows equal `monarch_rows`. Counts for the other window months are reported, not gated.
- **G2 Groups committed.** A key group is **satisfied** when the statement lines matching its Monarch rows are exactly the October-dated members of one settlement group with the key's recipe type and Division, and that group is committed (or, for a `partial` group, committed or Interpreted and Blocked with exactly `slots` Expected movements). Required recipe types: transfer, card payoff, card purchase, refund, dividend/interest, recurring bill, **paycheck**. For a paycheck, the stub's deposit legs are members of one paycheck instance and every group the stub requires is committed, except expected-slot groups per section 6. Committed groups with no key match = 0. A key group whose rows split or merge differently against statement lines is a **correspondence mismatch** (reported under G0), not a recipe failure.
- **G3 Every Observation placed.** Unassigned = 0. Each other October Observation is Reconciled, Voided (key-listed), or Interpreted in a deferred type or as a partial group. Deferred groups (reimbursement, contribution, loan) need only be **identified** with the key's recipe type, member set and Division, not committed. The deferred count equals the key's. The key's one ungrouped row reconciles with the Unassigned or Voided count it expects.
- **G4 Books sound.** Unbalanced events = 0. `doctor` exits 0 with no bugcheck or import finding. Open statement-chain issues equal the key's (expected 0 after Doug's resolve).
- **G5 Cross-entity halves paired.** Every committed cross-entity half (ADR 0013: `cross_entity_charge`, `cross_entity_settlement`) has its counterpart half, the halves agree on the inter-entity amount, every due line is attributed to the claims it opens or settles, and the counterpart is a registered entity. Findings fail by `<entity>/<claim instance>` and class: `missing_half`, `expectation_mismatch`, `unknown_counterpart`, `claims_unattributed`. Counts `cross_entity_halves` and `open_claims` are reported. G2 fails a key group whose half is missing its counterpart (`counterpart_half_missing`), and a key `reimbursement` group is satisfied by a committed cross-entity half.
- **G6 Idempotence.** Re-importing the same files and the same CSV adds 0 live Observations and changes no count.
- **G7 Reversals.** Every Correct after Commit is a balanced reversal pair hidden as Superseded. The reversal count is reported.
- **G8 Append-only across months.** After the next month's import, October's committed events (ids, lines, amounts, effective dates) are unchanged and the `commits` log only grew: 0 changed October events. Groups completed by the later import (as new commits) and groups still open are reported.
- **Reported metric:** `open_partial_groups` and `expected_slots` (counts, not a pass criterion).

**Guideposts (reported, never failing).** Suggestion accuracy at T1/T2 per recipe type (key groups whose exact member set, recipe type and Division were suggested), one-click share, Corrects per 100 groups, median active seconds per group. For November, one-click share and median seconds should improve on October's. Reported alongside S-5 and S-6 (about 60% via runs or one click, 10% or fewer reversals, about 80% of recurring-pattern groups with no Correct or Make a rule). All provisional for the first two months (Doug, 2026-11-28).

**Synthetic CI pair.** `monarch-synth` gets an aligned mode (default seed unchanged, so today's 200-row October fixture and its coverage table stay as they are). It emits one invented ledger of events as both a Monarch CSV and statement JSON (schema 1.1.0), with an `# synthetic` marker, for September to November, plus one synthetic key. It must exercise:
- a Monarch row with no statement line, and a statement line with no Monarch row (both unmatched directions), and a `pending` and an `outside_period` expected-unmatched row;
- an ambiguous tie set, one flagged `ambiguous_ok` and one not;
- one group whose other member is in the prior month (a card payoff paid on the last day of September and credited in early October) and one whose other member is in the later month (an October transfer out and a November inflow); a refund that commits standalone and links an earlier-month purchase later;
- a paystub with three deposit legs and every label mapped, and one with an unmapped label that blocks until mapped;
- a deferred reimbursement group, and the key's one ungrouped row.

CI runs the gate on the October import, then imports November and re-runs G8.

## 9. Decisions (reversible defaults)

1. October books come from statements; Monarch rows are hints (ADR 0012 item 3; Doug's 2026-12-06 relay). MAP's Destination and the U23 and U40 rows still say Monarch rows are Observations. This page supersedes that wording for the slice and does not edit MAP.
2. Hint role in the app's feed record, no kernel migration (section 5).
3. Join window ±3 days; ties flagged, never guessed.
4. The review page uses no JavaScript.
5. Void carries a reason and Restore is disabled until U42 (UX 4.9 default). Correct is the fix path. The UX "Pending Doug" item 1 stays open only for the timing of U42.
6. The gate prints key group ordinals, never row refs.
7. The paycheck's expected-slot rule is the existing ADR 0006 rule (section 6).
8. `ya mcp` gets only `worklist_counts` in this slice. Existing import, heading-map and paystub-label tools stay as already designed (ADR 0015, [MCP.md](../MCP.md)). Recipe changes ship as ordinary PRs that Doug merges (section 1). This plan adds no chat path that writes a recipe or a map.

## 10. Settled items

There are no open questions for Doug. The workflow note is in section 1.

**Confirmed (2026-12-07):**
- The answer-key schema in section 8 is the schema the gate uses.
- `no_statement` is a valid `expected_unmatched` reason.
- The September and November statements for the import window are available. Captain will supply the Monarch-account mapping before the real run. Neither the key nor the mapping is in the repo, and bots never read private data. Back up `local-data` to a directory outside the checkout before the first real commit ([LOCAL_SETUP.md](../LOCAL_SETUP.md)).

**Noticed, not changed:** the recipe-review-ux Forgive wording needs a re-read before the claims slice (ADR 0013 changed it); ADR 0014 and 0015 still say Proposed; no age flag exists for non-claim Expected movements.

## 11. Out of scope

Reimbursement claims, Forgive, net-owed preview, and any cross-entity recipe or pairing (U29, U31); contribution recipes; the split editor; saved-rule edit, disable and impact-preview UI; Triage and Journal views, the palette and shortcut keys; Balance check and Close screens (U32, U33); valuation snapshots; the mode-switch wizard; order-export matching; Void Restore (U42) and provisional events (U41); FX; multi-user visibility; the Monarch payroll cross-check comparison; any agent tool that moves a row; any change to an ADR or MAP decision.

## 12. One-way doors

None needs an ADR today. One would, if reached: the hint role as a `feeds` column (migration 4, section 5). It is recorded here so it is not decided by accident.
