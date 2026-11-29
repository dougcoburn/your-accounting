# Recipe review UX: from imported Observations to committed ledger transactions, no AI agent in the loop

Status: Proposal (PM), 2026-11-28. Nothing here changes a settled decision; where the input brief meets one, [section 3](#3-where-the-brief-meets-settled-decisions) says which way it is reconciled.
Inputs: the sanitized month-1 review brief (requirement IDs R-xx, A-xx, W-xx, P-xx, S/C/E-xx, quoted by ID below), GLOSSARY.md (including Household contributions and Owner contributions), [MAP](MAP.md), ADRs 0001-0013, the month-1 implementation plan (U07, U08, U34, U37, U43, U44).

## Ready for review (r8)

**Decided (Doug, 2026-11-28 unless noted):**
- Settlement group header label is **Source-document date**; event date is the Source-document date if present, else the Occurred date; offsets are measured against Occurred date (confirmed through the Architect round).
- The November test imports **all accounts from statements** (statement extractor unpaused, one parser per institution format, validated on October); no hand-entered statement endings. The import-source seam stays so other feeds can plug in later.
- **Net settlement (R-06):** v1 ships the display-only net-owed preview only (both Divisions' AR/AP halves per claim); the commit is deferred, and its target model is ADR 0013 §4a (settlement kind `offset` decided, deferred with it). NS-1 to NS-5 are the acceptance criteria for the post-v1 commit; NS-3 and NS-4 are INV-022 and INV-023 (ADR 0013 §4).
- **Open instances and the 3-month review prompt (ADR 0013 §3, §4; #88):** the Open items panel lists **Open recipe instances**, which are the unreimbursed list; an instance can be marked **Completed** only when its AR/AP nets to zero in each Division (INV-022). After 3 months (Doug's number) an Open instance shows a review prompt whose default action is **Reimburse**; **Forgive** is a rare manual option, booked by direction (ADR 0013 §3 table) and blocked above basis (INV-024). Nothing posts automatically (4.4, FG-1 to FG-10).
- **Navigation and views (U43, U44), provisional:** the five-step month-close spine with a `Ctrl+K` command palette, and A = Register, B = Triage, C = Journal over one worklist; revisit if it feels clunky (2.3).
- **S-5 and S-6 targets as guideposts, not hard pass/fail**, provisional over the first two months of real use, then revisited (11.2).

**Still open:**
1. **Void without Restore (Pending Doug):** ship Void with the Restore control disabled until U42, as the default, or pull U42 earlier (4.9).

**Resolved since r8:** the debtor's-half treatment of a forgiven claim and the one-Division view of it are decided in ADR 0013 §3 (#88); the MAP out-of-scope line for the statement extractor is updated (#88, #89: the statement feed is U45 and in scope).

**How to read this document:** section 2 is the challenge to the brief and the navigation and view decisions; sections 4 to 6 are the screens, flows, states and edge cases; section 7 maps every requirement to a screen and behavior; section 8 gives defaults for the ten open questions; section 11 is the November test. Anything labeled **PM interpretation** is not Doug's wording.

**Revision log**
- r1 (2026-11-28): PM proposal.
- r2: Architect review applied (contributor side not locked, Occurred date wording, sub-states of Interpreted, Black-box button label, both-halves previews, glossary terms from PR #86).
- r3: Frontend Engineer (designer) input folded in; PM decisions on the settlement group label and the read-only contributor link.
- r4: Source-document date decided (Doug, 2026-11-28).
- r5: Doug's decisions of 2026-11-28 applied: (1) the November test imports **all accounts from statements** and hand-entered statement endings are removed from the plan; (2) the Source-document date rule is confirmed through the Architect round; (3) net settlement (R-06) acceptance criteria and states are added, with build scope still open.
- r6: Doug's decisions of 2026-11-28 applied: (1) net-settlement build scope decided, v1 ships the display-only net-owed preview only and the commit plus its ADR 0001 amendment are deferred; NS-1 to NS-5 are kept as the acceptance criteria for the post-v1 commit; (2) new Forgive (write-off) flow and claim aging in the Open reimbursement claims panel (4.4, FG-1 to FG-10).
- r7: Doug's answer to the navigation and interface-map question (2026-11-28) applied: the A/B/C map (U44) and the five-step month-close spine with a Ctrl+K command palette (U43) are decided, provisional; design note added that layout and navigation must stay easy to revise (2.3).
- r9 (2026-11-28): aligned with #88 (ADR 0013): Open instances panel and Mark Completed (INV-022), forgiveness by direction with Reimburse as the default and INV-024, NS-3/NS-4 cross-referenced to INV-022/INV-023, `offset` kind deferred, stale MAP and Architect items closed.
- r8 (final, for Doug's review): S-5 and S-6 targets decided as guideposts (not hard pass/fail), provisional over the first two months of real use; the designer's layouts re-checked (no newer version than the one folded in at r3); stale Pending Doug markers removed except Void without Restore; a Ready for review summary added at the top; the Architect open item is listed in the summary and in 9.

## 1. Goals and non-goals

**Goals**
1. Doug resolves every imported row to a recipe and commits it in the app, with zero chat with an AI agent (brief S-1).
2. Every count, total and balance check is computed from state and always sums (P-5, P-7, W-4).
3. The UI teaches and enforces glossary vocabulary; settled terms are one click away and are never re-argued (P-2, P-3).
4. Matching only ever suggests (ADR 0006). Every Commit is a user action; saved rules only pre-fill (brief section 4 principle).
5. Primary workflows are easy to reach (PA-01, U43) and each interface serves the workflow it fits (PA-05, U44). Both choices are **Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)**; see the revisability note in [2.3](#23-design-note-layout-and-navigation-stay-easy-to-revise).
   - Keyboard-first on the spine: any step is at most two keystrokes away, verdicts act only on the selected row (P-1), and focus is always visible (designer input).
   - Accessibility is in scope for v1 of this UI (focus order, grid semantics, live announcements), even though visual polish is not (designer input; details in 4.1).
6. Buildable on the planned units: observation store (U22), recipes (U27/U28/U29/U31), match suggestions (U30), read model (U34), correct/void (U35), then the UI (U37).

**Non-goals**
- Polished visual design, reports, live bank feeds (MAP: out of scope). Tag report preview (R-23) is reduced to a filter with a total.
- Any auto-accept, auto-settle or auto-commit, even per rule.
- Re-deciding MAP/ADR items: no open-reason enum, occurred date decides the period, valuation snapshots are display-only, no committed clearing for missing counterparts, mode-switch wizard and party-to-entity conversion deferred.
- Committing a net settlement (**Decided by Doug 2026-11-28**: deferred; target model ADR 0013 §4a, settlement kind `offset` deferred with it; v1 ships the display-only net-owed preview only, with both Divisions' AR/AP halves per claim).
- A sixth spine step: Commit is an action inside Review and Open items, not a stage (designer input, agreed).
- The contributor-side recipe flow for Household contributions (post-v1). v1 has only a **read-only Related recipes link** to the contributor's own single-entity recipe, shown **only when the viewer has access to the contributor's Division**; nothing is written from it and its absence is never a missing counterpart.
- Building the statement parsers themselves (separate units, one parser per institution format). The UI needs only the **import-source seam** (feed id, external id, account) so statements are the November source and other feeds can plug in later; see [section 9](#9-dependencies-on-other-units-not-ux-decisions).

## 2. Challenge to the brief's UX-shape hypothesis

The brief proposes one Worklist queue of "cases" with a counter strip, keyboard review, a detail panel, decision surfaces attached to cases and six cross-cutting panels. The loop is right. Five parts need changing.

| # | Brief hypothesis | Problem | Recommendation |
|---|---|---|---|
| H1 | The unit is a **case** (one proposed recipe instance) and counts are of cases | A case is not a Glossary term, and its lines reconcile separately (MAP: paycheck lines settle on their own), so one case can be partly reconciled and partly blocked. Case counts hide Unassigned rows by construction | Count **Observations** (the Worklist is defined over them) and show **settlement groups** as the unit of work, under a **Recipe** header for multi-line recipes such as a paycheck. "Recipe instance" is reserved for a cross-entity recipe whose halves share a `recipe_instance_id` (ADR 0004); single-entity work is never called a recipe instance. Headline: Unassigned + Suggested + Interpreted + Reconciled + Voided = every imported Observation. Group counts are a second line, derived the same way |
| H2 | Case states: Open, Specified, Corrected, Blocked, Accepted | Five new states duplicate the glossary **Review state** and invite the "Open is an end state" mistake MAP removed | Keep the ADR 0006 Review state (Unreviewed, Interpreted, Reconciled) as the only state. Brief states Open, Blocked and Accepted become **sub-states of Interpreted** (Draft, Needs answer, Blocked, Ready) or Reconciled, per settlement group; Specified and Corrected become the **Rule changed** flag or **actions** (Commit, Correct, Make a rule). **Blocked applies only to the settlement group missing its counterpart**, never to sibling groups of the same recipe. See [section 5](#5-states-as-the-user-sees-them) |
| H3 | Queue sorted by **confidence** (high/medium/low) | A deterministic matcher has no probability. A fake confidence number invites rubber-stamping | Replace with an evidence **tier** computed from declared Match hints: T1 saved rule and all hints, T2 all hints, T3 some hints, T4 no suggestion (Unassigned). The "Why" line names the hints that matched |
| H4 | Unassigned is a separate cross-cutting panel | It is the failure the first month actually hit (W-7, R-24). A panel can be skipped | Unassigned is a **lane inside Review** and a chip in the always-visible strip; the month cannot be closed while it is non-zero |
| H5 | Six cross-cutting panels beside the queue | That is PA-01 again: many places, no order | A **Month close spine** of five steps (Import, Review, Open items, Balance check, Close) with a persistent strip and a go-to-anything palette. Setup (Accounts, Names, Rules and decisions) is secondary and reached from inline links in context |

Kept from the brief as is: previewed balanced journal before every Commit (W-2, the most valued element), decision surfaces attached to the group (Blocked, split editor, one-step reimbursement), keyboard-first review, typed inline forms instead of questions (A-07), impact preview before any rule change (P-4).

### 2.1 Navigation options (U43) and click counts

Happy path measured: import a month, reach the review queue, commit a run of simple groups, reach the balance check. Counts are minimum clicks from app open.

| Option | Shape | Import to review | Commit a bulk run (select matching, Commit, confirm) | To balance check | Verdict |
|---|---|---|---|---|---|
| N1 | Top tabs for each screen (Import, Review, Unassigned, Reimbursements, Rules, Accounts, Balance, Journal) | 2 | 3 | 1 | Eight peers, no order; the user must know what is left |
| N2 | Left sidebar, same eight items | 2 | 3 | 1 | Same, plus width cost on the register |
| **N3** (**Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)**) | **Month close spine of five steps, each with its remaining count, a "Next: ..." button that always names the next unfinished step, plus palette (`g` then type) and inline links to Setup** | **2 (choose month, Import; it lands on Review)** | **3** | **1 ("Next")** | **Decided by Doug 2026-11-28 (provisional): same minimums as tabs, but the order is the workflow and the remaining work is visible** |

Rule: any screen is at most two keystrokes from any other (palette), and a step's remaining count is its badge, so "what is left" is never a thing the user must remember. Setup screens are never primary; they open as a side drawer from the thing that needs them (an alias question opens Accounts focused on that account).

**Palette and step keys (designer).** `g` then type, or `Ctrl+K`, opens the palette. Direct jumps: `g i` Import, `g w` Review (Register), `g t` Triage, `g j` Journal, `g o` Open items, `g b` Balance check, `g c` Close, `g d` Decisions & glossary, `g a` Accounts, `g n` Names, `g r` Rules. **Next: <step>** always names the next unfinished step: Review while Unassigned is above 0; Open items while there are open claims, Expected movements or Blocked groups to look at; then Balance check; then Close.

### 2.2 Interface-to-workflow map (U44; **Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)**)

Prototypes A, B and C are three **views over the same Worklist and the same detail panel**, not a pick-one. Selection and filter carry across views. Doug answered yes for now on 2026-11-28 (PA-06): A = Register, B = Triage, C = Journal over one worklist. It is provisional and is revisited if it feels clunky.

| View | Prototype | Workflow it serves | Where used |
|---|---|---|---|
| **Register** (dense table, sort, filter, multi-select) | A, spreadsheet | Scan a month, sort and filter, bulk Commit of T1/T2 simple groups, find Unassigned, review voids | Review default; Unassigned lane |
| **Triage** (one group at a time, next/previous, big journal preview, verdict keys) | B, card triage | Walk flagged groups (Blocked, Needs answer, Rule changed, T3) and Unassigned rows one by one | Review, "Triage selection" key `t` |
| **Journal** (committed events, lineage, audit toggle, Correct) | C, journal-first | Inspect what was committed, Correct, prove the books, trace a reversal pair, tag filter | Close step and any group's "View in Journal" |

All three read one derived read model (U34); none holds state of its own.

Designer notes per view: the Register is a dense `role="grid"` with multi-select and `/` search (default Review view); Triage uses the same detail panel full width with `n/p` or `]/[`, and `s` skips without changing state; the Journal is entered from Close or from "View in Journal" on a Reconciled row.

### 2.3 Design note: layout and navigation stay easy to revise

Because the spine, the palette and the A/B/C map are provisional, the build must keep them cheap to change:
- **Views are thin layers over one worklist.** Register, Triage and Journal read the same derived read model (U34) and the same group detail panel; none owns state, filters or selection. Adding, merging or dropping a view must not change a flow, a count or a verdict.
- **Navigation is configuration, not flow logic.** The step list, step order, badge sources, the **Next** rule, the palette entries and the `g` keys are one declarative nav config. Screens and flows refer to a destination by id (for example `review`, `open-items`), never by tab position or URL shape, so replacing the spine with tabs or a sidebar (N1, N2) is a config and shell change.
- **Verdicts, counts and the strip do not depend on layout.** They come from state, so a re-layout cannot change what is counted or committed.
- **Keyboard map is data too.** Shortcuts are registered per view from one table (listed under `?`), so a clunky key is changed in one place.
- **Revisit trigger:** if the November rehearsal shows the spine or the view split feels clunky (extra clicks, views rarely used), revise the config and the map; the telemetry in Q10 gives the counts.

## 3. Where the brief meets settled decisions

| Brief item | Settled decision | Reconciliation in this proposal |
|---|---|---|
| W-4 states Accepted, Specified, Corrected | Review state (glossary), ADR 0006: "Open is a worklist, not an end state" | States stay Review state; brief states become flags/actions (H2). Commit moves Interpreted to Reconciled |
| W-5 accepted groups go back to "Specified" after a rule change | ADR 0002 append-only: nothing changes without a Commit | A committed group **stays Reconciled and unchanged** and gets a **Rule changed** flag with a before/after diff; only the user's re-Commit appends reversal plus replacement |
| S-2 "or explicitly open with a visible reason" | MAP: no open-with-a-reason end state, no open-reason enum | Open stays a to-do. The Close step may be **finished with open items listed** (MAP: paycheck tax and benefit lines may stay open in month 1) and each may carry a free-text **note** (S-3 allows notes). The note is not a state and is not an enum |
| R-06 net settlement with "clearing entries" | ADR 0001 as amended by ADR 0013: a claim is settled by a payment or a forgiveness (settlement kinds `payment`, `forgiveness`; `offset` decided and deferred); ADR 0006: no committed clearing | **Not in v1.** v1 has lump Apply a payment (R-06) and a display-only "net owed" per Division pair. **Decided by Doug 2026-11-28:** v1 ships the display-only preview only; the commit and its ADR 0001 amendment are deferred (post-v1). The preview shows both Divisions' AR/AP halves per claim ([4.4](#44-step-3-open-items)); see answer to open question 7 |
| R-17 in-transit asset | MAP statement cutoff: occurred date decides period; in-flight items are the only allowed gap | **Not in v1** (default off in the brief). Two legs on occurred dates; in-flight items show on the Balance check in both directions (U32) |
| R-23 tag report preview | MAP: reports out of scope; ADR 0011: tags are application context | Tag chip on a group and a Journal filter with a count and total that never multiplies events (INV-016); no report preview in v1 |
| R-03 "registry" for recipe types and category labels | Glossary **Registry** = the map of entity ids to database files (ADR 0004) | The UI never says "registry" for names. Call the screens **Recipe types** and **Categories** (grouped under "Names") to avoid a second meaning of a settled term |
| Case, Proposal, Rule, Tier, Flag, Recurring pattern | Not in GLOSSARY.md | UI labels below are **proposed terms** (table in [section 10](#10-proposed-glossary-additions)); each needs a decision record before the UI ships them. Until then the UI says **settlement group** (glossary) and **Recipe** for the header over several groups. **Recipe instance** is used only for a cross-entity recipe whose halves share a `recipe_instance_id` (ADR 0004) |
| Brief section 9 lists "Registry" and "Division" | Glossary: Division is the user-facing synonym of Accounting entity | UI shows **Division** with an info chip that opens the **Accounting entity** definition |
| Net settlement vs reimbursement previews | Brief R-06 is net settlement (not v1); brief R-07 is the one-step "X reimburses Y" action (v1) | **Both-halves AR/AP previews** (both Divisions' postings, joined by `recipe_instance_id`) apply to the R-07 reimbursement preview and to Apply a payment in v1, and to the R-06 net settlement preview, which is display-only and not v1 ([4.4](#44-step-3-open-items)). The Architect's both-halves item is net settlement (R-06); R-07 is only the reimbursement preview |
| "Allocate a payment", "Commit allocation" | Glossary: **Allocation** is retired (_Avoid_: allocation; say posting) | The UI says **Apply a payment** (designer input); the brief's R-06 and A-14 "allocation" wording is not used |
| Sort key and Offset anchor | MAP: Occurred date decides the period; Posted date is evidence | Register sort uses **Occurred date** (the designer draft sorted by source-document date). **Decided (Doug, 2026-11-28):** the settlement group header label is **Source-document date**; the group's event date is its Source-document date if present, else its Occurred date; offsets are measured against Occurred date. The rule is **confirmed through the Architect round**. **PM interpretation, not Doug's words, kept only because an anchor is still needed:** the header event date and the Offset column need one date per group, so for a multi-member group with no source document (card payoff, transfers) the anchor is the earliest member's Occurred date (Doug's rule says only "Occurred date"). Single-member groups and groups with a Source-document date never use it |
| Flags vs sub-states (designer draft) | ADR 0006 states; Architect item 3 | The designer draft listed Blocked and Needs answer as derived flags and withdrew "Ready". This document keeps them as **sub-states of Interpreted** (Draft, Needs answer, Blocked, Ready), per settlement group, so counts sum; Rule changed and the health-check items stay flags |
| R-10 "no contributing-entity side" | Glossary **Household contributions**: one debit/credit pair per deposit; the contributing entity's side is not shown in the Household recipe | The Household group shows exactly that pair, using the glossary term and leaf name (Household contributions — <party>) verbatim. The UI does **not** lock the absence of a contributor side: the contributor's own single-entity recipe, in the contributor's books, is allowed and appears only as a read-only **Related recipes** link, shown only when the viewer has access to the contributor's Division; the contributor-side recipe flow is post-v1. Owner contributions (owner equity in a business Division) are a different term and never offered for a Household deposit |
| R-16 source-document date as the date of the group | MAP: Occurred date decides the period; Posted date is evidence only | Matching, window, Offset and period use **Occurred date**; Posted date is evidence only. The header shows a **Source-document date** field (label decided, Doug, 2026-11-28); the group's event date is the Source-document date if present, else the Occurred date |
| W-4 Open/Blocked as states | ADR 0006: unreviewed, interpreted (draft), reconciled | Sub-states of Interpreted (Draft, Needs answer, Blocked, Ready); Blocked belongs to the single settlement group missing its counterpart ([section 5](#5-states-as-the-user-sees-them)) |
| Nov test imports "November statements for all accounts" | MAP out of scope: statement extractor as a feed; month 1 used manual offline extraction for accounts Monarch lacks | **Decided by Doug 2026-11-28:** the statement extractor is unpaused (one parser per institution format, validated on October) and **November imports all accounts from statements**. The earlier default (Monarch CSV plus manually entered statement endings) is withdrawn; no screen asks the user to type a statement opening or closing balance. The UI keeps the import-source seam (ADR 0012 identity: feed id, external id, account) so other feeds can plug in later. MAP now records this (#88, #89: the statement feed is U45 and in scope; only statements saved as Evidence stay out of scope) |

## 4. Screens and flows

### 4.1 Frame (all screens)

```
┌ Division: [All ▾]   Month: [2026-11 ▾]   As of: import #3 · rules v12        [?] Decisions & glossary  [⌘ Go to…] ┐
│ Observations 128 = Unassigned 4 · Suggested 31 · Interpreted 9 · Reconciled 80 · Voided 4                           │
│ Interpreted 9 = Draft 3 · Needs answer 2 · Blocked 3 · Ready 1   (sub-states; they always sum to Interpreted)       │
│ Flags (overlay, not summed): Rule changed 0 · Open instances 2 · Expected movements 1                                  │
│ Settlement groups 61 = Suggested 22 · Interpreted 9 · Reconciled 30      Statement-matched 3 of 5 accounts          │
├ 1 Import ✓ ─ 2 Review (44 left) ─ 3 Open items (3) ─ 4 Balance check (2 accounts) ─ 5 Close         [ Next: Review ▶ ] ┤
```

- The strip is a `role="status"` live region. It is computed, never typed (P-5, P-7). The first sum always equals imported Observations; each sub-state and flag chip filters Review when clicked.
- "As of" stamps the import revision and the rules version the suggestions were computed from. If either changes, a banner says "N suggestions changed" and lists them (W-4).
- **Decisions & glossary** is a drawer on every screen. Every term, recipe type and category has an info chip opening its glossary definition, decision date and source link (A-13, P-2).
- **Accessibility (designer).** The Register is `role="grid"` with roving tabindex, `aria-selected`, `aria-sort` (and `aria-rowindex` once virtualized): one tab stop, arrows move cells, `Enter` opens detail, `Esc` returns to the row. Focus order: skip links (list, detail, Next), strip, filters, grid, detail, verdicts, Next. Drawers and dialogs trap focus and return it to the originating row. Announcements: polite for verdicts and count changes (debounced, only when changed); assertive for a blocked Commit or a validator rejection. No color-only state (glyph plus word, "Balanced" or "Out of balance by 40.00", diffs with `+`/`-`). The journal preview is a real table with Dr/Cr headers and tabular numerals. Single-key shortcuts are listed under `?`, disabled inside inputs, and can be turned off. `x` always opens a dialog for Void. Targets at least 24 px, a 2 px focus ring, reduced motion honored; at 200% zoom the detail stacks under the list.
- **Density (designer).** Budget to confirm on the U40 counts-only dry run: the brief's first month is about 55 groups of about 54 Observations; plan for up to about 600 Observations and 200 group rows per month and stress 2,000. Compact 28 px rows by default, comfortable 40 px, no virtualization below about 300 rows. Previews and totals use exact integer minor units, no floats. Matchers run once per import and after a saved rule, with bounded N-sum (ADR 0006). Toasts, errors and telemetry carry counts, row numbers and field names, never row content.

```mermaid
flowchart LR
  I[1 Import] --> R[2 Review]
  R -->|Blocked / Expected movement / claims| O[3 Open items]
  R -->|Unassigned lane empty| B[4 Balance check]
  O --> B
  B --> C[5 Close]
  R -. inline link .-> S[Setup drawer: Accounts, Names, Rules and decisions]
  B -. voided candidates .-> R
```

### 4.2 Step 1: Import

```
Import month 2026-11
  Source: Statements (one parser per institution format)   [Choose files]     Other feeds plug into the same import-source seam
  Parsed: Checking A · Card B · Brokerage C · Loan D     Unrecognised format: [none]     Opening and closing balances come from the statements, never typed
  Result (re-import safe):  new 118 · unchanged 10 · revised 0 · skipped voids 4 (stay voided)
  Account flags:  ⚠ 2 accounts share identifier ••12 (Checking A, Card B)  [Resolve]   ⓘ Paystub destination looks like Checking A [Confirm / Not the same / Don't know yet]
```

Behaviour: import is idempotent (ADR 0012, C-7): the result shows new/unchanged/revised/voided-and-skipped, never silently adds. Collision and alias findings become typed forms (R-15) answered once and stored as an alias rule. Landing: after import the app opens Review.

| Import state (designer) | Behaviour |
|---|---|
| Empty | "No Observations yet. Import a month." One primary button; the strip shows `—`, not `0` |
| Loading | "Parsed 40 of 54", then "Finding suggestions"; verdict keys disabled until matching finishes |
| Partial | "No rows for: Brokerage C" with a link to Accounts; groups that expect that account show Blocked |
| Error | "Row 17: date not recognised" (row number and field name only, never the row); parsed rows stay usable |
| Revised row | A revision (ADR 0012) marks the member "changed"; Review lists "N suggestions changed since this import" |

Account display is name primary, identifier secondary; never last-4 alone (R-15). A statement-sourced Observation may carry no imported category hint, so type suggestions rest on account types, description patterns and saved rules; an unrecognised statement format is reported by file name and parser, never by row content.

### 4.3 Step 2: Review (Register, Triage, Journal views)

**Register (Prototype A)**

```
Lanes: [ Queue 40 ] [ Unassigned 4 ] [ Voided 4 ]     Filters: state ▾ entity ▾ type ▾ tier ▾ flag ▾ account ▾   Search
 ☐ │ Occurred │ Group (title · recipe type · Division)             │ Obs │ Amount │ Tier │ State                  │ Flags
 ☐ │ day 3    │ Card payoff 1 · card_payoff · Doug                  │ 2   │ 1,000  │ T1   │ Suggested              │
 ☐ │ day 3    │ Card payoff 2 · card_payoff · Doug                  │ 1   │   100  │ T3   │ Interpreted · Blocked  │
 ☐ │ day 7    │ Paycheck net pay · paycheck_gross_to_net · Doug     │ 1   │ 3,500  │ T2   │ Interpreted · Ready    │
 ☐ │ day 7    │ Paycheck tax lines · paycheck_gross_to_net · Doug   │ 4   │ 1,000  │ T2   │ Interpreted · Needs answer │
 ☐ │ day 10   │ Transfer out · internal_transfer · Doug             │ 1   │ 2,000  │ T3   │ Interpreted · Blocked  │
 [ Select all 12 matching T1 + simple type ]  [ Commit 12… ]   [ Triage selection (t) ]
```

- Rows are **Observations grouped by settlement group**; expand to see members. Sorting is deterministic: tier, Occurred date, recipe type, lowest Observation id (ADR 0006 stable tie-break).
- Groups of one multi-line recipe (the paycheck) sit under one **Recipe** header; each group has its own state, so a Blocked group never holds back its siblings.
- An **Observation view** toggle (`v`) flattens to one row per Observation, which is how the reviewer checks that the strip sums and finds a leftover. **Origin** (Observed / Expected) is a filter and a badge on expanded members, not a Review state.
- Register keys: `j/k` or arrows move, `Shift`+arrows extend, `Space` toggles selection, `Home`/`End`, `Enter` opens detail, `c` Commit (or the Commit-run dialog when many are selected), `m` Make a rule, `x` Correct (or Void on an Unassigned row), `u` Undo, `t` triage the selection, `/` search, `f` then a letter for a filter, `]` / `[` jump to the next row that needs attention (skips complete T1/T2 Suggested and Reconciled), `?` help, `Esc` clears.
- An Observation that two recipe types both suggest shows "Also suggested: <type>" and each suggestion is its own proposal; nothing is combined (R-02, no global matcher).

**Group detail (shared by all views)**

```
Recipe: Card payoff · card_payoff · Doug      2 settlement groups: G1 Interpreted · Ready    G2 Interpreted · Blocked
Group G2 (100)                                  Review state: Interpreted · Blocked   Tier T3   [Related recipes: 1]
Why: matched 2 hints: amount equal and opposite · Checking A → Card B (rule #4); inflow on Card B not found in window   ⓘ
Source-document date: — (none)   Event date: day 3 (Occurred date; no source document)    Window: ±3 days (Occurred date)
Entity: Doug (default from Checking A) ⓘ
Group members (slots)
  Slot            Status        Observation              Account     Amount  Occurred  Posted (evidence)  Offset (Occurred)
  Payment out #2  Matched       "Payment"                Checking A    100   day 3     day 3               0
  Payment in  #2  Missing       Expected movement (own uncommitted group)   [Find in window ▾] [Show all]
Journal preview (this settlement group's postings only; balanced)
  Entity  Ledger account   Debit   Credit  Party  Occurred date
  Doug    Card B (liab)     100            -      day 3
  Doug    Checking A        -       100    -      day 3
  Balanced per currency ✓   Residual 0   Statement balance 1,100: payments 1,100 = equal ✓ (partial / over shown if not)
Expected / missing: 1 (see slot)                   Open questions: none                    Related recipes: [Reimbursement · Acme Corp · Reconciled · 100]
Verdict log: (timestamp · who · from → to)         [ Commit (disabled: slot missing) ]  [ Resolve block ▸ ]  [ Correct ]  [ Make a rule ]  [ Clear recipe ]  [ Undo ]
```

- **Offsets and windows use Occurred date.** The Offset column is each member's Occurred date minus the group's **event date**, which is its Source-document date if present, else its Occurred date (Doug, 2026-11-28). **PM interpretation, not Doug's words, kept only because the Offset needs one anchor per group:** for a multi-member group with no source document the anchor is the earliest member's Occurred date; groups with a Source-document date and single-member groups never use it. **Posted date** is shown only as evidence and never drives matching or the Offset (MAP statement cutoff: Occurred date decides the period; Posted date explains in-flight items).

**Per-line example (fixture 2, paycheck; designer).** The deferral line is missing, so only that settlement group is Blocked.

```
Paycheck, Acme Corp · paycheck_gross_to_net · Doug     (Recipe header; 5 settlement groups)      Tier T2
Why: matched 4 hints: party Acme Corp · amount window · account Checking A · pay-date rule    [i]
Source-document date: day 7 (event date; decided, Doug, 2026-11-28)     Window: ±3 days (on Occurred date)     Division: Doug (default from Checking A) [i]
Group members (slots)
  Slot                 Status     Observation       Account      Amount  Occurred  Posted (evidence)  Offset
  Net pay              Matched    deposit           Checking A   3,500   day 7     day 6               0
  Tax withheld         Matched    (paystub line)    —            1,000   day 7     —                   0
  Retirement deferral  Missing    Expected movement Brokerage C    500   day 7     —                   0
                        ↳ own uncommitted group, Origin Expected. This settlement group is Blocked. Sibling groups are not blocked.  [Find in window ▾] [Resolutions…]
  Employer health      Matched    (paystub line)    —              400   day 7     —                   0
Journal preview (this settlement group's postings only; the other groups are listed beneath)
  Division  Ledger account                    Dr        Cr        Party      Occurred
  Doug      Checking A (asset)             3,500.00                Acme Corp  day 7
  Doug      Tax expense (Category)         1,000.00                           day 7
  Doug      Health insurance expense         400.00                           day 7
  Doug      Wages (Category, Income)                  5,000.00     Acme Corp  day 7
  Doug      Non-taxable fringe benefit comp.            400.00     Acme Corp  day 7
  Groups: net pay, tax, employer-paid: Ready · retirement deferral: Blocked (own uncommitted group, Expected movement)
  [v] Employer-paid group     fringe confirmed: not yet   [Confirm fringe]
Open questions: Confirm fringe treatment   [Confirm] [Don't know yet]
[ Commit ready groups (3) ]  [ Resolutions for deferral ]  [ Make a rule ]  [ Correct ]  [ Clear recipe ]  [ Undo ]
```

How the kernel stages the deferral line outside the paystub's committed lines is the recipe contract (U25/U28, ADR 0006); the UI only guarantees that a Blocked group never holds back a complete one.

- **Group members (slots) answer PA-04**: the instant a recipe is applied to one Observation, every slot the group expects is listed as Matched, Suggested, Missing (an **Expected movement** in its own uncommitted group, never committed clearing) or Used elsewhere (link to the other group, kernel exclusivity, R-02).
- The journal preview shows only this settlement group's postings (R-02) and is the first thing visible, not a tab (W-2).
- **Commit is per settlement group** and is enabled only when that group is Ready: every slot Matched, every question answered, zero residual. Otherwise the button names what is missing. A Blocked group does not stop its sibling groups from committing (MAP per-line reconciliation; ADR 0006).
- A paycheck shows one settlement group per line (net pay, deferral, employer-paid group collapsed, R-19); each line commits on its own. If the HSA receipt is missing, only that group is Blocked (or moves to its own draft group, ADR 0006); net pay still commits.
- Commit writes the group. For a cross-entity recipe it writes both halves, joined by `recipe_instance_id` (ADR 0004); see [4.9](#49-commit-correct-undo-and-errors).
- **Commit (the brief's Accept)** writes the journal for the Ready settlement groups of the selection; nothing commits until this click (ADR 0006). A one-click "use suggestion and Commit" of a T1/T2 simple group records two verdicts (Suggested to Interpreted, then Interpreted to Reconciled).
- **What stops a group's Commit** (each is a link to the fix): recipe type missing; a required field empty (Category, Division, Party for a claim); a required typed question unanswered; the group does not balance per currency per Division; the group is incomplete (Blocked, resolutions on this group); a member is Pending (ADR 0012, U41: only posted entries are eligible); a member is used in another active group; an unacknowledged Observation revision. **What does not stop it**: an open Reimbursement claim, an unmet ratio hint (R-11), a health-check "counterpart not visible", and other settlement groups of the same recipe.
- **Make a rule (the brief's Specify)**: `m` opens a typed form ([4.8](#48-setup-drawers-accounts-names-rules-and-decisions)). A rule only pre-fills; it never commits.
- **Correct sub-actions** (`x` then a letter): `t` change recipe type (one-line purpose definitions; mixing purposes offers **Split into two groups (one recipe each)**, R-01); `g` Category combobox with **Add category inline** (PA-03) and **Clear category** (PA-02); `r` Clear recipe (a draft returns to Unreviewed; after Commit it is a reversal, and a cross-entity `recipe_instance_id` is retired, ADR 0004); `d` change Division (preview both halves when cross-entity); `$` split editor; `p` change participants (candidates ranked by Match hints, plus "pick any Observation"); `1` / `2` one-step reimbursement.
- **One-step "X reimburses Y" (R-07).** Buttons in both directions, named from the two Divisions, create the Reimbursement claim without otherwise changing the recipe, so Ready groups commit now and settlement arrives later. The journal preview **shows both Divisions' AR/AP halves**, joined by `recipe_instance_id` (ADR 0004): for example Household Dr expense / Cr Payable to Doug, and Doug Dr Receivable from Household / Cr the already-posted payment. If the other Division is not visible to the viewer, that half is shown as a Party with "Books not visible to you" (information, not a missing half).

**Triage (Prototype B)**: the same detail panel full width, one group or Unassigned row at a time, with `c`, `m`, `x`, `s` (skip, stays in place), `n/p` or `]/[`. A progress bar shows position in the selected set. Skipping never changes state.

**Recipe picker, clear, add category (PA-02, PA-03, R-01, R-03, R-08)**

```
Choose recipe type for: deposit, Checking A, 1,500, day 21           [Clear recipe]
  ● Household contributions  non-taxable income, one leaf per party; one debit/credit pair per deposit in Household's books   ⓘ
  ○ Reimbursement            settles a Reimbursement claim (open claims in Household: 1 · matches amount? no)  ⓘ
  ○ Contra-expense           refund, rebate or statement credit, credit to the original expense category       ⓘ
  ○ Owner contributions      owner equity in a business Division (disabled with reason: the destination is Household)
  Related in Doug (read-only link, shown only if you have access to Doug; v1): contributor-side recipe, if one exists
  Suggested order explains itself: "hint: deposit into a Household account from a party" — nothing preselected when two types both match.
Category (Household): [ Dining ▾ ]  [Clear category]
  type to filter · tree grouped by parent · [ + Add "Streaming" under  Subscriptions ▾ ]   (adds to Household's list; similar name "Streaming services" exists ⚠)
```

- **Clear recipe** returns the Observation to Unreviewed and drops its draft group (draft only). **Clear category** empties the category and the group stays Interpreted and uncommittable until set. On a Reconciled group both are a **Correct** (reversal plus replacement) with the diff shown, never an in-place clear.
- **Add category inline** needs a parent (only leaves take postings, ADR 0008: if the chosen parent already has postings the UI offers a sibling instead), adds to the group's own Division's list only (categories are per entity), checks a normalized-name collision, and selects the new category immediately.
- Pickers list one-line definitions from Recipe types and Categories. If a correction would mix purposes, the UI offers **Split into two groups (one recipe each)** (R-01). **Household contributions** and **Owner contributions** are never offered together: eligibility is by the account's Division kind, and each shows its glossary definition (R-08, R-10, R-12, P-3). The Household group shows only Household's pair, as the glossary defines it. The UI does not say the contributor has no books-side of their own: when the viewer has access to the contributor's Division, a read-only **Related in <Division>** link shows that Division's own single-entity recipe for the source outflow, if one exists. In v1 it is a link only, never a missing counterpart and never a Blocked reason; the contributor-side recipe flow is post-v1.

### 4.4 Step 3: Open items

One screen, two lists, both reachable from the strip.

```
Open instances (the unreimbursed list)   Filter: [All Open] [Review > 3 mo (1)] [Completed]      Net owed per pair (display only)
  Instance  Direction          Occurred  Amount  Paid  Open  Age   Linked purchases  State                Blocks commit?
  R1        Doug → Household   day 2     100     60    40    26d   2                 Open (partly paid)   no
  R2        Household → Doug   day 5      40      0    40    23d   1                 Open                 no
  R3        Doug → Household   day -70    30      0    30    98d   1                 ⚑ Review > 3 mo      no     [ Reimburse ▸ ]  [ Keep open ]  More ▾ (Forgive…)
  [ Apply a payment ▸ ]  (the term "allocation" is retired)   [ Mark Completed ] (enabled only on an instance at 0.00 in each Division)
Expected movements (in their own uncommitted groups)
  HSA receipt for paycheck line, day 7 · Expected · [Create account] [Request statement] [Change recipe]
```

- **Open instances (ADR 0013 §4).** Each recipe half commits immediately. A cross-entity claim instance (`recipe_instance_id`) stays **Open**, with no time limit, until the AR/AP attributed to it nets to exactly zero in each Division; there is no separate claims list. The claims inside an instance are Reimbursement claims linked at event level (ADR 0001, INV-021). An Open instance is not a missing half and never gets the 7-day orphan warning (ADR 0004).
- **Mark Completed** is enabled only when the instance is at 0.00 in each Division, per currency (INV-022); otherwise it is disabled with the open amount as the reason. It is a user action, never automatic, and writes an append-only Completed mark. An AR/AP balance outside any Open instance is a `doctor` finding (INV-023), shown on Close.
- **Instance age (PM interpretation):** age is measured from the instance's **Occurred date**, which for an instance linked to several purchases is the earliest linked purchase's Occurred date (never Posted date). Age is computed from state and shown on every Open instance.
- **3-month review prompt:** an Open instance older than the review threshold is flagged **Review > 3 mo**. The 3-month number is Doug's (Decided, Doug, 2026-11-28); that it is a **setting with default 3 months** is a PM interpretation. The prompt's default suggested action is **Reimburse** (Apply a payment, or note to chase it), with **Keep open** beside it; **Forgive** is behind More, a rare manual option. The flag never blocks a Commit, never posts anything and never completes an instance; it adds a count chip and a filter on this panel and a line on Close.

**Instance states (as the user sees them)**

| State | Meaning |
|---|---|
| Open | Claim instance with AR/AP not yet at zero in each Division; a partly paid instance shows Paid and Open amounts |
| Review > 3 mo (flag on Open) | Still Open and older than the threshold; the prompt suggests **Reimburse** first |
| Completed | AR/AP for the instance is 0.00 in each Division (by payments and/or forgiveness) and the user marked it Completed (INV-022) |

**Forgive (rare, manual; ADR 0013 §3).** Reimbursement is the expected path. Forgive is allowed on any Open instance (`f` on the selected instance, or More ▾), but it is never suggested as the outcome and never automatic. It uses the existing `forgiveness` settlement kind (ADR 0001), as a new cross-entity event the user commits. The category is **pre-filled by direction** from the ADR 0013 §3 table:

| Direction (forgiver → owing side) | Pre-filled treatment |
|---|---|
| Doug or Household → Dragonfly | Owner contribution |
| Dragonfly → Doug or Household | Owner distribution: (a) alone, or (b) plus matching distributions to the other owner(s) per ownership share |
| Doug → Household | Household contribution |
| Household → Doug | Household gift (Doug's half: Gift received — Household) |

```
Forgive R3 — Doug owes Household; Household forgives (Household → Doug)    (default action on this prompt is Reimburse)
  Open amount 30.00     Forgive [ 30.00 ]  (default: the whole open amount; at most the open amount)
  Treatment (pre-filled by direction, ADR 0013 §3):   Household gift
  Preview — both Divisions' halves, joined by recipe_instance_id (ADR 0004):
    Household (forgiver): Dr Household gift (non-deductible) 30.00   Cr Receivable from Doug (R3) 30.00
    Doug (owing):         Dr Payable to Household (R3) 30.00   Cr Gift received — Household (non-taxable) 30.00
  After: R3 at 0.00 in both Divisions → [ Mark Completed ] becomes available.  Not a reimbursement, not Contra-expense.
  Confirm: [ ] I am closing this without payment            [Cancel]  [Forgive]
```

- **Cross-entity effect.** A forgiveness is its own cross-entity recipe: two halves, one per Division's database, with retry and health-check behavior as in ADR 0004. A viewer who sees only one Division sees only that half, with the other Division as a Party ("Books not visible to you"); the health check reports counterpart not visible as information (ADR 0013 §3).
- **INV-024 basis block.** A forgiveness or distribution that would take the receiver's Investment in Dragonfly below zero is **blocked**, not warned: the confirm step shows the receiver's basis, the requested amount and the shortfall, and nothing is written (proposed code `DistributionExceedsBasis`). Option (b) asks for the matching amounts until the ownership-share source is decided (ADR 0013, open item).
- **Acceptance criteria for the review prompt and Forgive:**
  - **FG-1** The Review > 3 mo flag is computed from state only: instance Open and age above the threshold; Completed instances are never flagged.
  - **FG-2** The prompt's default suggested action is Reimburse, with Keep open beside it; Forgive is offered on every Open instance only as a secondary manual option.
  - **FG-3** Forgive uses the existing `forgiveness` settlement kind; no new settlement kind, no new ledger kind.
  - **FG-4** A confirmation step is required: it shows the instance, open amount, forgiven amount, the treatment pre-filled by direction (ADR 0013 §3; changeable, for parties without books chosen by the user per ADR 0001), the both-halves preview and the "closing without payment" acknowledgement.
  - **FG-5** The validator's rejections are shown as one typed line: forgiving an already-zero instance, a voided claim, an amount above the open amount, or a distribution above basis (INV-024). Nothing is written on rejection.
  - **FG-6** Commit writes both halves with one `recipe_instance_id`; a failed half leaves the instance Open with Retry, and a missing half is reported by the health check (ADR 0004).
  - **FG-7** Forgiving the whole open amount brings the instance to 0.00; it stays listed until the user marks it Completed (INV-022), then moves to Completed with treatment and date.
  - **FG-8** Each Forgive is a Commit with a verdict log entry (who, when, previous state). Undo after Commit is "Undo (appends a reversal)", a Correct, and the instance is Open again (and flagged again if it still qualifies).
  - **FG-9** Nothing forgives, reimburses or completes automatically; the prompt only informs, and an Open instance never blocks a Commit.
  - **FG-10** The review threshold is a setting (default 3 months, PM interpretation that it is configurable) in Setup; changing it shows an impact preview ("N instances would be flagged, M would clear") and is logged.
- Partial settlement is allowed and shown as Paid/Open per instance (ADR 0001). The validator rejects over-settlement, forgiving a settled claim and settling a voided claim; the UI shows the rejection reason.
- **Apply a payment** lists candidate deposits across **all accounts of the owed Division** (R-05), ranked by party, amount, window and date fit, deterministic; nothing is preselected. The user confirms the deposit and splits it across claims with a live residual (fixture 3):

```
Apply 60.00 (Doug → Household, occurred day 18)
  R1 Doug owes Household, open 100.00     apply [ 60.00 ]    residual 40.00 (R1 stays Open)
  R2 Household owes Doug, open  40.00     (opposite direction; not eligible for this payment)
  Payment 60.00 − applied 60.00 = 0.00  OK
  Journal preview — both Divisions' halves (same rule as R-07), joined by recipe_instance_id (ADR 0004):
    Household:  Dr Household's account 60.00   Cr Receivable from Doug (R1) 60.00
    Doug:       Dr Payable to Household (R1) 60.00   Cr Doug's paying account 60.00
                                                                              [Cancel]  [Commit]
```

  Amounts are exact decimal text parsed to minor units; `Alt+R` fills the claim's remaining open amount. Commit is blocked if the applied total differs from the payment (a remainder goes to another recipe, never an unlabelled plug), if an amount exceeds the claim's open amount, or if the claim is voided or already settled (ADR 0001).
- **Net settlement preview (brief R-06): v1 ships this display-only preview only; the commit is deferred (Decided by Doug 2026-11-28; target model ADR 0013 §4a, settlement kind `offset` decided and deferred with it).** Doug will not use the commit until the books catch up to December 2026. For a Division pair the panel shows what an offset *would* post on **both** Divisions' books, so the reviewer can see both halves. (This is the Architect's both-halves item; the v1 reimbursement previews above are R-07 and Apply a payment.) Example with instances R1 (Doug owes Household, open 40 after a payment of 60) and R2 (Household owes Doug, 40): offset 40.

```
Net settlement preview — display only; commit deferred post-v1 (Decided by Doug 2026-11-28)   halves joined by recipe_instance_id (ADR 0004)
  Doug's books:       Dr Payable to Household (R1)  40    Cr Receivable from Household (R2)  40
  Household's books:  Dr Payable to Doug (R2)       40    Cr Receivable from Doug (R1)       40
  Net after offset: 0 on both sides; no cash, no clearing account
```

  Both halves are AR/AP lines against known claims, so neither is a missing counterpart (ADR 0006). Committing it is the ADR 0013 §4a target model (one event completing several Open instances, with cash and/or `offset` rows); that commit is deferred, so the preview is the whole v1 feature (see [section 8](#8-recommended-defaults-for-the-10-open-questions), question 7). In v1 the preview still shows **both Divisions' AR/AP halves, one pair of rows per claim**, each row naming its claim.

  **Net settlement acceptance criteria — for the post-v1 commit (constraints settled, Doug via Captain, 2026-11-28; the v1 preview must already satisfy NS-1, NS-2 and NS-5 in what it displays):**
  - **NS-1** Each Division's books carry its own AR/AP halves; **no clearing account** on either side.
  - **NS-2** Every AR/AP row links to its **specific claim** and its amount equals the amount applied to that claim; a row with no claim link, or a mismatched amount, is rejected (shown as a typed one-line reason).
  - **NS-3** is **INV-022** (completion only at zero, ADR 0013 §4), applied to each instance the net settlement completes.
  - **NS-4** is **INV-023** (no orphan residual, ADR 0013 §4): an offset that would leave AR/AP outside an Open instance is not a completing net settlement and is not offered as one.
  - **NS-5** The two halves are one cross-entity recipe joined by `recipe_instance_id` (ADR 0004); a missing half is reported by the health check, not hidden.

  | Net settlement state (as the user sees it) | Meaning |
  |---|---|
  | Preview only | Display-only net owed and the both-halves preview; nothing writable (**v1, decided**) |
  | Complete offset (post-v1) | NS-1 to NS-5 all met: each covered instance is at 0.00 in both Divisions (INV-022) |
  | Not completing | The offset would leave an orphan residual (NS-4, INV-023) or a row without a claim link (NS-2); the preview says which and the action is unavailable |

  Build scope is **Decided by Doug 2026-11-28**: display-only net-owed preview in v1; the commit (ADR 0013 §4a, `offset` kind) comes later.
- Blocked and Expected items from Review also list here so one screen answers "what is still open".
- Keys: `g o` opens Open items; `j/k` move instances; `Enter` expands linked purchases. **Forgive** is never Contra-expense and never called a refund or a reimbursement.

### 4.5 Blocked resolution (R-13)

Blocked is shown on **the one settlement group that is missing its counterpart**. Its sibling groups, and the rest of a multi-line recipe, stay committable.

```
Blocked group: Transfer out of Checking A, 2,000, Occurred day 10 → Brokerage C. Expected: inflow on Brokerage C within ±3 days of the Occurred date. Not found.
 (a) Request the statement or feed for Brokerage C     creates a to-do and an import slot; stays Interpreted       [preview diff: none]
 (b) Create Brokerage C from statement data            opening balance + import statement lines; joins the recipe   [diff: adds inflow leg]
 (c) [ Book as expense (Black-box destination) ]   no account created      [diff: Dr Investment contribution / Cr Checking A]
Match hints tried: amount equal, opposite sign, account Brokerage C, window ±3 days on Occurred date: none. Journal preview per choice shown side by side. A pass-through wallet (money in and out almost at once) can be marked "skip, not tracked" in (b)/(c), which creates no expected counterpart.
```

Blocked is a **sub-state of Interpreted** (ADR 0006), not a new Review state. The (c) button never uses the word contra-expense, which is reserved for refunds, rebates and statement credits. A future Reimbursement claim settlement does not block. Resolution (c) books the money as a Black-box destination (expense-like, such as an investment contribution) and creates no account; it never changes an existing account's Tracking mode, which stays with the deferred mode-switch wizard (ADR 0005).

Details (designer): keys `1` `2` `3` pick a resolution, `Enter` applies, `Esc` goes back. (c) is disabled when Brokerage C already exists as Transparent, with the reason "Switching Tracking mode needs the mode-switch wizard (deferred, ADR 0005)". (a) leaves the group Blocked on purpose; (b) or (c) can complete it. If a later import finds the missing leg the UI says "Found: Brokerage C +2,000.00, Occurred day 11. Join this group?" as a suggestion the user confirms.

### 4.6 Split editor (R-21)

```
Card B charge, 150, day 12 · Household (default from Card B)
  Line  Category (Household)   Division        Amount
  1     Category 1 ▾           Household ▾      100
  2     Category 2 ▾           Household ▾       50
  Remainder 0 ✓ (lines must equal the charge)    A line whose Division differs from the default asks once: "Create a Reimbursement claim?" [Yes: Household reimburses Doug / No]
  Later refunds appear as notes and do not reduce the charge until the credit posts.
```

v1 is a manual editor with an exact remainder check. Ranking candidate orders from an external order export needs a feed adapter and is not in v1.

Keys (designer): `Tab` between cells, `Enter` adds a line, `Alt+Delete` removes one, `Alt+R` puts the remainder into the focused line, `Ctrl+Enter` confirms. Two selected Observations may sum to one order. Blocks Commit: remainder not exactly 0, a line with no leaf Category, a Division with no ledger accounts.

### 4.7 Step 4: Balance check (W-8, C-6)

```
Account        Statement opening  + committed activity (occurred date) = computed closing   Statement closing  Difference  Explained by
Checking A      10,000             +   4,200                           = 14,200              14,100             100         In-flight: 1 item (occurred day 30, posted day 1) ✓
Brokerage C     10,000             +     500 + dividend 20             = book basis 10,520   market value 10,800  280         Display only: unrealized (Valuation snapshot) ✓
Loan D (statement-only)  listed separately: statement opening, closing, no feed rows
Unexplained: 0 accounts.   Voided rows in this window (candidates for a mismatch): 1 [Open Voided]
```

The occurred date decides the period; in-flight items are the only allowed gap (MAP statement cutoff). Unrealized change is never a Posting and there is no gain/loss button; recording market value means adding a Valuation snapshot (ADR 0005). Accounts known only from statements appear here.

Keys (designer): `j/k` move accounts, `Enter` expands In-flight items, `g v` opens Voided candidates (Restore stays disabled until U42, and the control says so). Next names Close once every difference is explained or explicitly listed as unexplained.

### 4.8 Setup drawers: Accounts, Names, Rules and decisions

**Accounts**: per account the name (identifier is secondary text, never last-4 alone, R-15), Division and the **entity default** ("untagged rows belong to Household") (R-22), Tracking mode (set at creation only, deferred wizard), pass-through setting (R-13), aliases and collisions, **Accounts from statements** (create an account from its parsed statement: the opening balance and lines come from the statement, never typed; R-14), and for investment accounts Book basis, last Valuation snapshot and the unrealized residual with an "Add Valuation snapshot" action (R-18).

**Names**: **Recipe types** and **Categories** lists (R-03). A rename shows an **impact preview**: how many Reconciled groups display the name and whether any Posting changes (a display rename changes none; a merge or re-parent reposts and flags **Rule changed**). A **lint view** lists labels that differ from the list (P-3).

**Rules and decisions** (A-05, P-2, P-4):

```
Rule #4  scope: account pair (Checking A ↔ Card B)   when: opposite amounts within window   then: recipe card_payoff, Division Doug   [on ▾]
         created from verdict #212 · hits 9 · last used day 28 · v1
         Impact if changed: would change 3 groups, 2 already Reconciled (they keep their Commit; they get "Rule changed")  [Preview] [Apply]
```

- **Scope** is chosen when the rule is made, narrowest first: this account, this account pair, this recipe type, global. The default is the narrowest scope that explains the verdict; widening is one chip and re-runs the impact preview.
- Disable, edit and delete are all rule changes and go through the same impact preview. Every rule change is logged with who, when and which verdict it came from.
- A rule only changes what is **proposed**. It never commits.
- **Settings:** the Open-instance review threshold (default 3 months, PM interpretation that it is configurable; the number is Doug's) lives here and changes only through an impact preview.
- Typed forms (A-07, P-6) all offer explicit options and **Don't know yet**, which leaves the group open and does not block its siblings: same account? (R-15); Division default for this account (R-22); type for this pattern; ratio ok? (hint only, R-11); expected counterpart? (leads to [4.5](#45-blocked-resolution-r-13)); loan tracked or not (R-20); confirm fringe (R-19); reimbursement direction (R-07). Impact preview wording: "changes N, M already Reconciled (they keep their Commit and get Rule changed)"; under about 25 groups (or at most 3 distinct effects) list them inline, above that open a batch view grouped by (recipe type, Division, effect) with "Commit replacement for this group" and a summary.

### 4.9 Commit, Correct, Undo and errors

- **Commit** (single): button on the group. **Commit run** (bulk): see answer to open question 4. Both name the group titles in the confirmation toast, not only numbers (P-1), update the strip immediately, and write a verdict log entry (timestamp, who, previous state).
- **Undo** before Commit is free (it only undoes a draft step). **Undo after Commit** is labeled "Undo (appends a reversal)" and is a Correct commit; the UI says so.
- **Correct** (including "fix a label") shows the journal preview as two columns, **Committed** (struck through) and **Replacement**, with "dated to the Observation's Occurred date, recorded-at = now". The reversal pair is hidden from the register as **Superseded** and visible with the audit toggle in the Journal view. A change that only reclassifies one category is one screen and one confirm; a change that alters an amount, account or date inside a reconciled period is rejected by the validator with the reason shown (MAP review answers).
- **Cross-entity Commit** writes one half per entity database. Progress shows "Doug half written, Household half pending". A failure leaves the group Interpreted with a **Retry** that reuses the same `recipe_instance_id`, and the retry is a no-op for the half already written (ADR 0004). **Counterpart not visible** is information, not an error.
- **Typed validator rejections** are shown as one line naming the rule (residual not zero, line already used in another active group with a link, settlement above open claim, correction would change a reconciled month-end balance) and never as a partial state; nothing is written on a rejection.
- **Commit** is enabled per settlement group; the **Commit run** dialog lists eligible groups by recipe type and Division, totals, and excluded rows with reasons (Blocked group, Needs answer, stale revision, not T1/T2 simple). A complete group of a paycheck whose sibling is Blocked is eligible on its own if the reviewer selected it.
- **Retry** on a failed cross-entity Commit reuses the same `recipe_instance_id`: an identical payload is a no-op and a different payload is an `IdempotencyConflict` (ADR 0004). A missing half older than 7 days is Orphaned, with an offer to reverse.
- **StaleRevision** (expected revision, AT-032): "Data changed since you opened this. Nothing was written." The user re-checks; there is never a silent Commit.
- **Void** is reason plus confirm and writes a tombstone; Restore is U42 and shown disabled with that reason. Shipping Void without Restore is the default; **Pending Doug** whether U42 is pulled earlier.
- **Pending** Observations (ADR 0012, U41) are visible and cannot be in a Commit group; the UI says so.

### 4.10 Step 5: Close (designer input)

```
Close November 2026
  Observations 54 = Unassigned 0 · Suggested 0 · Interpreted 2 (notes on 2 paycheck tax lines) · Reconciled 50 · Voided 2   ✓ sum
  Unassigned 0 ✓    Balance check: 0 unexplained ✓    Open instances: 2 (1 review > 3 mo; do not block)    Expected movements: 0
  Owner contributions self-check: no funding moved from Household into a business Division this month  (R-12)
  Open items with notes:  Tax withheld, paycheck day 7 — "paystub line, waiting on statement"  (a note, not a state)
  [ Finish month ]     disabled while Unassigned > 0 or any Balance check difference is neither explained nor listed as unexplained
```

- Close is a checklist over state already computed elsewhere; **Finish writes no journal of its own**.
- Open (Interpreted) groups do not disable Finish; they are listed with a free-text note, never an enum or an end state (MAP: month 1 may finish with paycheck tax and benefit lines open).
- The Owner contributions self-check reports found or none found and links to the groups when found (R-12). Owner contributions and Household contributions are never offered for the wrong Division.
- `g c` jumps here; **Next** names Close only when Unassigned is 0 and the Balance check has nothing unaddressed.

## 5. States as the user sees them

**Observation (Review state, glossary)**

| Label | Meaning (glossary) | Notes |
|---|---|---|
| Unreviewed | No recipe chosen | Split in the strip into **Suggested** (in a proposal) and **Unassigned** (in none) |
| Interpreted | Draft: recipe chosen, group not yet complete | Shown with one **sub-state** per settlement group, see below |
| Reconciled | Settlement group complete and committed | |
| Voided | Not a Review state; leaves the Worklist | Voided drawer, tombstone, same-looking re-import stays voided; Restore is a separate explicit action (U42, specified, not built) |
| Statement-matched (badge) | Agrees with a statement; separate concept | Never shown as a Review state |
| In-flight (badge) | Occurred and posted dates on opposite sides of a cutoff | Explains a Balance check gap |

```mermaid
stateDiagram-v2
  [*] --> Unreviewed
  Unreviewed --> Interpreted: Use suggestion / choose recipe
  Interpreted --> Unreviewed: Clear recipe
  Interpreted --> Reconciled: Commit (group complete)
  Reconciled --> Reconciled: Correct (reversal + replacement, same Occurred date)
  Unreviewed --> Voided: Void with reason
  Interpreted --> Voided: Void with reason
```

"Use & commit" is one click for T1/T2 simple groups but records two verdicts, so the log keeps Interpreted and Reconciled as separate user actions.

**Sub-states of Interpreted (per settlement group; exactly one is shown, precedence top to bottom; they sum to the Interpreted count)**

| Sub-state | Appears when | What the user can do |
|---|---|---|
| Blocked | This settlement group expects an Observation in another account and none is found. Only this group is blocked; sibling groups are unaffected | Three resolutions ([4.5](#45-blocked-resolution-r-13)) |
| Needs answer | A typed question on this group is unanswered (alias, Division, ratio, loan tracked, fringe confirm) | Answer, or "Don't know yet" (stays open) |
| Draft | Recipe chosen, group incomplete for another reason (slot unfilled, residual not zero) | Fill slots, resolve residual |
| Ready | Group complete, zero residual, not yet committed | Commit |

Mapping of the brief's case states: Open = Unreviewed; Specified = Interpreted (Draft or Ready, prefilled by a rule); Corrected (pending confirm) = Interpreted with a changed draft; Blocked = Interpreted · Blocked; Accepted = Reconciled. Nothing new is added to the ADR 0006 states.

**Flags (derived, overlay, never summed into the state counts)**

| Flag | Appears when | What the user can do |
|---|---|---|
| Rule changed | A rule or Names change would propose a different treatment than the current draft or Commit | See diff; Commit the replacement or keep (Reconciled groups keep their Commit until the user acts) |
| Counterpart not visible / Missing half / Orphaned 7 days | Health check (ADR 0004), cross-entity groups | Information / Retry / offered reversal |
| Recurring pattern missing | An Active recurring pattern has no Observation this month | Information only; never blocks; Mark Ended |

**Group (settlement group)**: shown as Suggested (computed, nothing stored), Interpreted or Reconciled. A multi-line recipe such as a paycheck shows one **Recipe** header over its groups, e.g. "Paycheck: 3 of 5 groups Reconciled"; each group has its own state.
**Settlement group** states: Draft (residual shown, with its Expected movement) → Ready (complete, Commit enabled) → Committed. A group never commits incomplete, and clearing is never committed for a missing counterpart.
**Claim instance** (Open recipe instance, ADR 0013 §4): Open (Paid/Open amounts shown) → Completed, which the user marks only when its AR/AP is 0.00 in each Division (INV-022), whether reached by payments or by a Forgive Commit pre-filled by direction; an Open instance older than the review threshold carries the Review > 3 mo flag ([4.4](#44-step-3-open-items)).

## 6. Empty, error and edge states

| Situation | UI behavior |
|---|---|
| Fresh import, no suggestions at all | Review shows Unassigned lane full, with "Make a rule from your first Commit" hint; nothing is hidden |
| No suggestion for a row (T4) | Unassigned lane; actions: pick recipe, **create new recipe from this row**, Void with reason (R-24) |
| Unassigned is non-zero at Close | Close step disabled; links to the lane. Open (Interpreted) items do not disable it; they are listed with their notes |
| Two recipe types claim one row | Both listed as separate suggestions, none preselected, "Also suggested" on each |
| Row already in another active settlement group | Candidate shown disabled as "Used in <group title>" with link (R-02) |
| Deposit looks like a Reimbursement | Both Reimbursement and Household contributions shown with their definitions; the user chooses (R-08) |
| Re-import of the same files | "new 0 · unchanged N"; strip unchanged (C-7) |
| Same-looking row reappears after Void | Stays voided; shown in the Voided drawer; Restore is a separate action (R-25, ADR 0012) |
| Statement missing for a Blocked account | Resolution (a) creates the to-do and an import slot; the Balance check lists that account as "no statement" |
| Rule change touches many Reconciled groups | Batch view ([section 8](#8-recommended-defaults-for-the-10-open-questions), Q5) |
| Validator rejection | Typed one-line reason, nothing written, group state unchanged |
| Cross-entity half fails | Group stays Interpreted with Retry; health check shows Missing half; 7 days later Orphaned with offered reversal |
| Contributor outflow for a Household deposit | A read-only **Related in <Division>** link shows only when the viewer has access to the contributor's Division; empty or absent is never a missing counterpart and never Blocks the Household group (v1) |
| StaleRevision or an Observation revision | Banner and diff; Commit disabled until the user re-checks; nothing written |
| Pending member in a group | Commit disabled for that group: "Pending: wait for the post, or leave open" |
| Viewer lacks access to the other Division | Other side shown as a Party with an "Books not visible to you" info chip; not a missing half (Q6) |
| Everything Reconciled and balanced | Close shows the checklist green, the counts, and a note for each open item |

## 7. Traceability: how every requirement is met

Screens: **Strip** = frame ([4.1](#41-frame-all-screens)); **Detail** = group detail ([4.3](#43-step-2-review-register-triage-and-journal-views)); **Picker** = recipe picker; **Open** = Open items ([4.4](#44-step-3-open-items)); **Blocked** ([4.5](#45-blocked-resolution-r-13)); **Split** ([4.6](#46-split-editor-r-21)); **Balance** ([4.7](#47-step-4-balance-check-w-8-c-6)); **Setup** ([4.8](#48-setup-drawers-accounts-names-rules-and-decisions)); **Journal** (Prototype C view). v1 = in the first build; "not v1" gives the reason.

### 7.1 R requirements

| ID | Screen | Behavior | Scope |
|---|---|---|---|
| R-01 | Picker, Detail | One recipe type per group; one-line purpose definition per type; a mixing correction offers **Split into two groups (one recipe each)** | v1 |
| R-02 | Detail | Journal preview scoped to this settlement group's own postings; **Related recipes** strip (type, title, state, amount, link); candidates already in another active group are disabled with a link | v1 |
| R-03 | Setup (Names) | Recipe types and Categories lists feed every label; rename with impact preview; lint view of off-list labels. Screens are not called "registry" (glossary) | v1 |
| R-04 | Detail (`card_payoff`) | Out-legs and in-legs as slots, several payments in one group, compare to statement balance (equal, partial, over); no reimbursement slot exists in this type | v1; the statement comparison appears only when a statement balance is known |
| R-05 | Open, Detail (`reimbursement`) | Candidate deposits across all accounts of the owed Division, ranked by (payer party, payee Division, amount, window), deterministic; partial and N-to-1 allowed; user confirms | v1 |
| R-06 | Open | **Open instances panel**: the Open recipe instances are the unreimbursed list (direction, from → to, opened, amount, age, linked purchases, "blocks commit? no"); **Mark Completed** only at 0.00 in each Division (INV-022); lump **Apply a payment** with live residual (the term "allocation" is retired). Net settlement preview shows **both Divisions' AR/AP halves**, display only, with acceptance criteria NS-1 to NS-5 ([4.4](#44-step-3-open-items)) | Panel and Apply a payment v1. Net settlement commit **deferred post-v1 (Decided by Doug 2026-11-28)**; v1 ships the display-only preview with both AR/AP halves per claim; the target model is ADR 0013 §4a and settlement kind `offset` is decided and deferred with it. Instance age and the Review > 3 mo prompt appear in this panel (FG-1) |
| R-07 | Detail | One-step "X reimburses Y" buttons in both directions, named from the group's Divisions, create the claim halves without changing the recipe so it commits now. The journal preview shows **both Divisions' AR/AP halves** (joined by `recipe_instance_id`), as does Apply a payment. Net settlement is R-06, not R-07 | v1 |
| R-08 | Picker | Classification chosen explicitly with definitions inline; a deposit matching more than one type shows all, none preselected, with the "Why" line | v1 |
| R-09 | Open, Setup (Rules) | **Forgive** (rare, manual; existing `forgiveness` settlement kind): Reimburse is the default on the 3-month review prompt, which never auto-posts; Forgive has a confirmation step with the treatment pre-filled by direction (ADR 0013 §3), both halves, commits as a new event, blocked above basis (INV-024); acceptance criteria FG-1 to FG-10 in 4.4; recurring patterns have Active/Ended with an end note; Ended patterns stop proposing and stop the "pattern missing" hint | v1 |
| R-10 | Picker, Detail (`household_contribution`) | Fixed two-row preview Dr receiving account / Cr Household contributions — <party> (one pair per deposit, glossary verbatim); the contributor's own single-entity recipe is not excluded: v1 shows only a **read-only Related in <Division> link, only when the viewer has access to the contributor's Division**; the contributor-side recipe flow is **post-v1**; category tree parent "Household contributions" (non-taxable) with one leaf per party; chip "reports together with paycheck deposits and top-ups" | v1 |
| R-11 | Detail | Ratio line (Household contributions — <party> leaves) as a hint only ("found at different ratio"), checkbox **Different ratio, intended**; other side shown as a Party when not visible, not as a missing half | v1 |
| R-12 | Picker, Close | Transfer into a business Division asks "Owner contributions (equity) or loan, reimbursement, other?" and shows the consequence; Close has the monthly "Did any funding move from Household into a business Division?" check (found / none found) | v1 |
| R-13 | Blocked | **Only the settlement group missing its counterpart is Blocked** (sub-state of Interpreted); sibling groups still commit. Three resolutions with consequences and a journal-preview diff each, (c) labeled "Book as expense (Black-box destination)" with no contra-expense wording; future claim settlement never blocks; pass-through wallets skipped, no expected counterpart | v1; (b) depends on R-14 |
| R-14 | Setup (Accounts), Import | **Accounts from statements**: create an account from its parsed statement (opening balance and lines come from the statement, never hand-entered), then it appears on Balance. **Decided by Doug 2026-11-28:** November imports all accounts from statements | v1; depends on the statement parsers (one per institution format) behind the import-source seam |
| R-15 | Import, Setup (Accounts) | Accounts identified by institution, name/type and feed id, never last-4 alone; name primary, identifier secondary; collisions and possible aliases asked once and stored as an alias rule | v1 |
| R-16 | Detail | Per-Observation table with **Occurred date**, **Posted date** (evidence only) and Offset measured on Occurred date; per-recipe-type window setting on Occurred date; header shows the **Source-document date** (label and rule decided, Doug, 2026-11-28): event date = Source-document date if present, else Occurred date; the earliest-member fallback for multi-member groups without a source document is a **PM interpretation** | v1 |
| R-17 | Balance | In-transit asset | **Not v1**: default off in the brief, and no MAP/ADR treatment exists; legs post on occurred dates and in-flight items show on Balance both directions |
| R-18 | Setup (Accounts), Balance | Book basis, last Valuation snapshot, unrealized residual (display only); "Add Valuation snapshot"; no gain/loss entry control anywhere | v1 |
| R-19 | Detail (`paycheck_gross_to_net`) | Collapsible **employer-paid** group, per-line settlement groups, net pay equals the bank Observation, fringe treatment confirmed once with a stamp | v1 (month-1 allows tax and benefit lines to stay open) |
| R-20 | Detail | "Loan payment: tracked (split) / not tracked (expense)"; default not tracked when no loan account exists, with a one-line explanation | v1 |
| R-21 | Split | Manual split editor, per-line category and Division, exact remainder check, default-override prompt for a claim, refunds as notes | v1 manual. Ranking candidates from an external order export **not v1**: needs a feed adapter |
| R-22 | Setup (Accounts), Detail | Entity default per account visible and editable; shown on the group as "Division: Household (default from account)"; plain expenses stay in one Division | v1 |
| R-23 | Detail, Journal | Tags (application context, ADR 0011) travel with postings; a Journal tag filter shows count and total once per event | v1 filter. Report preview **not v1** (reports out of scope) |
| R-24 | Strip, Review (Unassigned lane), Close | Always-visible Unassigned count; lane with pick recipe / new recipe from row / Void with reason; Close disabled while non-zero | v1 |
| R-25 | Review (Voided drawer), Balance | Void with a required reason is a tombstone (ADR 0012); same-looking re-import stays voided; Restore is a separate explicit action; Balance lists voided rows in the window as candidates | v1 Void; Restore and candidates follow U42 |

### 7.2 A requirements (agent replacements)

| ID | Screen | Behavior |
|---|---|---|
| A-01 | Review | Each recipe type runs its own Match hints and produces Suggested groups; queue ordered by tier then date; no global matcher (ADR 0006) |
| A-02 | Detail | Window matcher: equal and opposite amount, opposite accounts, window of N days; the **Offset** column shows each member's Occurred date minus the group's event date (Source-document date if present, else Occurred date; Doug, 2026-11-28); multi-member groups with no source document use the earliest member's Occurred date (**PM interpretation**) |
| A-03 | Picker | Ranked recipe-type suggestions from imported category hint, account types and rules; user chooses from the Recipe types list with definitions |
| A-04 | Detail | "Why" line templated from the hints that matched and the rule id (no free text) |
| A-05 | Setup (Rules) | Saved rules with scope, impact preview ("changes N, M already Reconciled"), reopen list; a rule only pre-fills |
| A-06 | Setup (Names), Strip | Rename impact preview; affected groups get **Rule changed** with a diff |
| A-07 | Detail | One typed form per question kind with explicit options and **Don't know yet**; answers stored as rules or decisions with a narrowest-scope default |
| A-08 | Strip | Computed counts that always sum; filter chips |
| A-09 | Review (Register) | **Commit run** of an explicit selection with a summary; see Q4 |
| A-10 | Split | Manual split editor in v1; order-export ranking later |
| A-11 | Strip, Review | Unassigned lane |
| A-12 | Balance | Per-account opening + activity = closing with explained residual |
| A-13 | Frame | Decisions & glossary drawer; info chip on every term |
| A-14 | Open | **Apply a payment** tool with live residual (the brief's "allocation" wording is retired in the glossary) |

### 7.3 W and P items (brief sections 2 and 5)

| ID | Screen | Behavior |
|---|---|---|
| PA-01 (U43) | Frame, Palette | Month-close spine of five steps with remaining-count badges, **Next: <step>**, `Ctrl+K` palette and `g` keys; any screen at most two keystrokes away. **Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)**; nav is one declarative config (2.3) |
| PA-05, PA-06 (U44) | Register, Triage, Journal | A = Register, B = Triage, C = Journal as thin views over one worklist and one detail panel (2.2). **Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)** |
| W-1 | Register, Detail | Group title, type, Division, tier, member Observations, Why line, open questions, missing slots |
| W-2 | Detail | Balanced journal preview before every Commit |
| W-3 | Detail | **Commit** (the brief's Accept), **Correct**, **Make a rule** (the brief's Specify), plus the two one-click reimbursement buttons (R-07); Commit is enabled per settlement group |
| W-4 | Strip | Computed counts that sum; as-of stamp |
| W-5 | Detail, Setup | **Rule changed** flag with before/after; the Commit stands until the user re-Commits |
| W-6 | Register, Triage | Next/previous, filter by state and flag, tier ordering, keyboard |
| W-7 | Strip, Review | Unassigned lane and Close gate |
| W-8 | Balance | Statement balance check; statement-only accounts listed separately |
| P-1 | Detail, Triage | Verdicts are button presses on the selected group; verdict log with timestamp, who, previous state; one-step Undo; toast names the group title |
| P-2 | Frame | Decisions & glossary drawer; contradicting a recorded decision shows it and asks "Change the decision (creates a new decision record) or keep it?" |
| P-3 | Setup (Names) | Single lists, rename with impact, lint view |
| P-4 | Setup (Rules), Detail | Impact preview before any rule change; **Rule changed** carries reason and diff; batch re-Commit |
| P-5 | Strip | Counts computed from state, never typed |
| P-6 | Detail | Typed inline forms with explicit options and Don't know yet |
| P-7 | Everywhere | Every count, total and balance read from state; no hand-kept summary |

## 8. Recommended defaults for the 10 open questions

| # | Question | Recommended default and rationale |
|---|---|---|
| 1 | Navigation (U43) | **Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)**: **N3 month close spine** ([2.1](#21-navigation-options-u43-and-click-counts)): same click minimums as tabs (2 to review, 3 to commit a run, 1 to balance check) but the order is the workflow and the remaining work is a visible badge; palette for anything else; Setup opens as a drawer in context |
| 2 | Granularity of a case | **Count Observations; group by group.** The Worklist is defined over Observations, one group can be partly reconciled (per-line groups), and an Observation-level sum is the only one that cannot hide a leftover. Show group counts as the second line |
| 3 | Rule scope and visibility | Scope per rule: account, account pair, recipe type, global; default the narrowest that explains the verdict. A **Rules** list shows scope, condition, effect, source verdict, hit count, last used, on/off, version. Edit, disable and delete all run the impact preview and are logged |
| 4 | Bulk accept stays suggestion-only | The user **selects** (filter then "Select all N matching"), the app shows a summary (count by recipe type and Division, total amount, flags excluded) and the user clicks **Commit N**. Only T1 or T2, no open question, no flag, and a simple recipe type are selectable. Each group gets its own verdict log entry. Nothing commits without that click |
| 5 | Reopening after a rule change | Show the **Rule changed** flag per group; under about 25 groups list them inline with before/after. Above that, or more than 3 distinct effects, use a **batch view** grouped by (recipe type, Division, effect) with one representative diff per group and "Re-Commit group" with a summary. Committed groups stay Reconciled and unchanged until the user acts |
| 6 | Viewer-relative visibility | Render a Division the viewer cannot open as a **Party** with an "Books not visible to you" info chip. It never counts as Missing half (ADR 0004: counterpart not visible is information). Ratio hints say "other side not visible", not "not found". Month 1 is one user with one grant, so v1 builds the rendering rule and tests it on a fixture; the multi-user UI stays deferred (MAP) |
| 7 | Net settlement and clearing (brief R-06) | **Decided by Doug 2026-11-28: v1 ships the display-only net-owed preview only; the commit is deferred (target model ADR 0013 §4a).** The preview already shows both Divisions' AR/AP halves (display only), and the settled constraints are the acceptance criteria NS-1 to NS-5 in 4.4 for the post-v1 commit: no clearing account, each AR/AP row linked to its claim with a matching amount, a completing net settlement zeroes each Division's AR/AP against the counterparty, and no orphan residual carries over. When it is built, one net-settlement event (two halves) completes one or more Open instances, posting Dr payable / Cr receivable to the counterpart on each Division's books for the offset part and an ordinary payment line for any cash (no clearing account, no missing counterpart). ADR 0013 §4a now records this as the target model (settlement kind `offset`, decided and deferred); NS-3 and NS-4 are INV-022 and INV-023. Until it is built the net owed is display-only (decided) |
| 8 | Decision log home | **Project decisions** (GLOSSARY, ADRs, MAP) stay in the repo and the app ships a read-only index built from them. **Review answers** (alias confirmed, different ratio intended) are stored in the app as rule or decision rows. Minimum record for a settled term: term, definition, status (settled / proposed), decided by, decision date, source link, supersedes. The app never edits repo files; "Change the decision" writes a draft decision record file for the user to commit |
| 9 | What a correction commit looks like for "fix a label" | One screen: the group preview with the **Committed** postings struck through and the **Replacement**, "dated to the Observation's Occurred date, recorded-at = now", one confirm. The reversal pair is **Superseded** (hidden) and visible with the audit toggle. A display rename of a Category is a Names action with no Commit at all (confirm with the Architect that a ledger account name is not part of immutable history) |
| 10 | Telemetry for November | Local only, no network, **counts and timings, no row content**: per verdict (group id, verdict, from → to, timestamp, active seconds capped by idle), reversals (Undo after Commit and Correct), bulk run sizes, free-text field counts (S-3), rule hit and accepted-as-proposed counts (S-6). Exported as aggregate counts only to the private data directory, never the repo (privacy guards) |

## 9. Dependencies on other units (not UX decisions)

- **U22/U23 import-source seam and statement parsers**: ADR 0012 identity is feed id, external id and account. **Decided by Doug 2026-11-28:** the statement extractor is unpaused, one parser per institution format validated on October, and November imports all accounts from statements. The Monarch CSV adapter (U23) is no longer the November source; the UI treats any source identically and the seam stays so other feeds can plug in later.
- **U25/U30 recipe contract**: recipe types must declare slots (expected roles), Match hints, window and definition text so the picker, slots and Why line are generated, not hand-written.
- **U26 settlement exclusivity**: the "Used in" disabled state reads the kernel rule.
- **Forgive counterpart**: decided in ADR 0013 §3 (#88): both halves are booked by direction, and a one-Division viewer sees only its own half with the other Division as a Party.
- **U25/U28 paystub staging**: how a Blocked deferral group's lines are staged relative to the paystub's committed lines is the recipe contract; the UI relies only on per-settlement-group Commit.
- **U32**: Balance check needs occurred-date reconciliation and in-flight explanation in both directions.
- **U34 read model**: Register, Triage and Journal views, derived flags, the strip sums, and the "as of" stamp come from one read model.
- **U35**: Correct, Void, regroup and Clear are commands the UI calls; Undo after Commit is a Correct.
- **U41/U42**: pending Observations and explicit Restore are specified, not built; the UI shows a disabled Restore until U42.
- **Rule storage**: saved rules, alias rules, recurring patterns and telemetry are application-context tables (ADR 0010/0011). Which database holds each is an Architect call; the UI does not depend on the answer.
- **Names**: ledger account rename semantics (Q9) is for the Architect.
- **U43/U44**: N3 with the `Ctrl+K` palette and the A/B/C interface map are **Decided by Doug 2026-11-28 (provisional; revisit if it feels clunky)**; layout and navigation stay revisable per [2.3](#23-design-note-layout-and-navigation-stay-easy-to-revise).

## 10. Proposed glossary additions

Used in the UI only after a decision record exists; until then wording falls back to "settlement group" and plain verbs. Date wording in the UI is **Occurred date** and **Posted date** only.

| Proposed term | Meaning | Avoid |
|---|---|---|
| Group (UI label for a settlement group) | The unit of work: Observations plus the postings that settle together under one recipe (glossary: settlement group) | "case", "recipe instance" for single-entity work |
| Recipe (header) | The recipe applied, shown over several groups when it has several lines such as a paycheck | "case" |
| Recipe instance | Existing term, kept for a cross-entity recipe whose halves, one per entity database, share a `recipe_instance_id` (ADR 0004) | using it for single-entity groups |
| Interpreted sub-states (Draft, Needs answer, Blocked, Ready) | Per settlement group refinement of Interpreted; Blocked only on the group missing its counterpart | new Review states, "Open" as an end state |
| Open instance, Review > 3 mo, Forgive, Mark Completed | **Open instance**: a cross-entity claim instance whose AR/AP is not yet 0.00 in each Division; the Open instances are the unreimbursed list (ADR 0013 §4). **Review > 3 mo**: an Open instance older than the review threshold, measured from its Occurred date (PM interpretation); the default action is Reimburse. **Forgive**: rare manual use of the existing `forgiveness` settlement kind, booked by direction (ADR 0013 §3). **Mark Completed**: allowed only at 0.00 in each Division (INV-022) | "write-off", "expire", "auto-close", "bad debt", "claims panel" |
| Source-document date | Date printed on the supporting document (paystub pay date). **Decided (Doug, 2026-11-28; confirmed through the Architect round):** it is the settlement group header label, and the event date is the Source-document date if present, else the Occurred date; offsets are measured against Occurred date | calling it Occurred date or Posted date |
| Suggestion | A computed, unsaved group from a recipe's Match hints; becomes Interpreted when the user uses it | "proposal that commits" |
| Tier (T1-T4) | Deterministic evidence level of a suggestion from declared hints and rules | "confidence" |
| Saved rule | A scoped condition and effect that pre-fills a suggestion; never commits | "auto-accept" |
| Rule changed (flag) | A rule or Names change would propose a different treatment | "Re-specified", "Reopened" |
| Recurring pattern (Active/Ended) | A repeating payment the user expects monthly; Ended stops the hint | calling it an Expected movement (that term is cross-account) |
| Unassigned | An Unreviewed Observation in no suggestion | "leftover" in the UI |

## 11. How the November test exercises the flows

The test imports **all November accounts from statements** (Decided by Doug 2026-11-28; no hand-entered statement endings), resolves every row in the app, then cross-checks outside the app. The app supports it with a **Test export** (aggregates only, written to the private data directory) and the telemetry in Q10.

### 11.1 Rehearse on the synthetic month first

Run the whole month on the synthetic fixtures before any real data, as a script a fresh reviewer can follow using only on-screen definitions.

| Brief fixture (synthetic) | Flow exercised | Pass signal |
|---|---|---|
| 1 Card payoff, two payments, one case | Detail slots, `card_payoff`, statement comparison | One group, two payments, "equal" shown, no reimbursement leg |
| 2 Paycheck with employer-paid benefits | Per-line groups, employer-paid group, fringe stamp; pay date day 7 as Source-document date (the event date, Doug, 2026-11-28), Checking A Posted date day 6 shown as evidence only | Net pay matches bank row; employer-paid lines stay out of net pay; month may finish with tax lines open |
| 3 Lump reimbursement across Divisions | Open items, Apply a payment (60 to R1), residual 40, both Divisions' halves previewed, display-only net owed | Residual shown live; both instances remain Open (Mark Completed disabled); no clearing posted |
| 4 Household contributions | Picker, fixed two-row preview, ratio hint, "Different ratio, intended" | One pair per deposit; hint never blocks |
| 5 Blocked transfer | Blocked, three resolutions, preview diffs | Each resolution yields the expected diff; Blocked clears only through one |
| 6 Split charge | Split editor, entity default beats a "personal" guess | Remainder 0; no claim prompt |
| 7 Retirement | Three separate groups (three recipes), no cross-display | Contribution, conversion, dividends never share a group |
| 8 Account collision | Import findings, alias form asked once | Answer stored, not asked again; names primary |
| 9 Leftover monthly payment | Unassigned lane, new recipe from row, later mark Ended | Close disabled until placed; Ended stops proposing |

### 11.2 Success criteria to flow

| Criterion | Flow that exercises it | Recorded by |
|---|---|---|
| S-1 zero chat | Whole month through Import → Review → Open items → Balance → Close | Session log has no agent turns; agent used only after the fact to inspect |
| S-2 every Observation Reconciled, Voided or open; counts sum | Strip invariant; Unassigned gate at Close; open items listed with notes | Strip sum check at every verdict (telemetry asserts it) |
| S-3 free text limited | Only Category names, void reasons, notes are text fields; everything else is a choice | Free-text field counter |
| S-4 vocabulary | Picker definitions, info chips, Decisions & glossary drawer | Spot check by a fresh reviewer on contributions, reimbursements, contra-expense, card payoff |
| S-5 time and effort | Commit run for T1/T2, Triage for flags | Active seconds per group, reversals, share committed via runs. **Decided by Doug 2026-11-28 as guideposts, not hard pass/fail:** about 60 percent or more of Observations committed via runs or one click, and reversals about 10 percent or fewer. Falling short is information, and a result such as 65 percent can be called a success while leaving room to improve. Provisional over the first two months of real use, then revisited |
| S-6 saved rules reuse | Prior-month rules loaded as the starting set | Share of recurring-pattern groups committed with no Correct or Make a rule, always reported with the number. **Decided by Doug 2026-11-28 as a guidepost, not hard pass/fail:** about 80 percent or more; provisional over the first two months of real use, then revisited |
| C-1 row coverage | Test export lists each Observation with state and group | Exceptions classified |
| C-2 per-account net | Test export net by account by occurred date | In-flight items and pass-through wallets named |
| C-3 per-entity totals | Test export totals by Division and class, with the category mapping table kept outside the repo data | Differences in the five expected classes explained |
| C-4 Division attribution | Test export of Observations by Division, with reimbursement-button uses flagged | Each exception explained |
| C-5 open claims | Open items totals per Division pair | Equals the Monarch running balance, residual listed |
| C-6 statement balance | Balance screen | Residual explained per account |
| C-7 idempotence | Re-import the same files; re-run the export | New 0; same exception list |
| E-3 UX defect list | In-app "Note a UX problem" free-text counted under notes | Written up in the brief's style |

### 11.3 Keyboard walkthrough of the November test (designer input)

For a fresh reviewer using only on-screen definitions. Rehearse on the synthetic month first (11.1).

1. **Import** (`g i`). Choose the feed. Read the result line (new / unchanged / revised / skipped voids). Answer the fixture-8 collision form once. Land on Review. Spot-check that the strip sums and that no toast carries row content.
2. **Review, Register** (`g w`). Filter T1 plus simple types, "Select all matching", read the Commit-run summary, **Commit N**. Then `]` through flagged rows. Paycheck (fixture 2): confirm fringe, Commit the Ready groups, use resolutions only on the Blocked deferral group; sibling groups must stay committable. Card payoff (fixture 1): two payments, "equal" to the statement, no reimbursement leg, no Acme Corp on that recipe. Retirement (fixture 7): contribution, conversion and dividends are three recipes, no cross-display.
3. **Triage** (`t`) through Blocked, Needs answer and Unassigned; `s` skip changes nothing. Household contributions (fixture 4): the picker uses the PR #86 terms, a two-row Household preview, the ratio hint does not block, "Different ratio, intended"; the Related in <Division> link is read-only. Split (fixture 6): the default Household wins, no claim prompt, remainder 0. Leftover (fixture 9): Unassigned lane, new recipe from the row; later mark Ended.
4. **Open items** (`g o`). Apply 60.00 to R1 (fixture 3): residual 40, R1 stays Open, both Divisions' halves shown, no clearing posted. Blocked transfer (fixture 5): three resolutions with `1` `2` `3`, (c) carries no contra-expense wording; pick one and check the preview diff.
5. **Balance check** (`g b`). Per account, Occurred-date activity, In-flight items explain gaps, the Valuation snapshot residual is display-only, voided candidates listed (`g v`).
6. **Close** (`g c`). Finish stays disabled while Unassigned is above 0. Open paycheck lines, if any, are listed with notes. Vocabulary spot check (S-4): Household contributions, Owner contributions, Reimbursement claim, Contra-expense, card payoff each match their info-chip definition.
7. **Re-import** the same files (C-7): new 0. Telemetry (Q10) stays local aggregates.

Keyboard-only pass (S-5 baseline): complete steps 2 to 6 without a mouse using the `g` jumps, `j/k`, `c`, `m`, `t`, `?`; record a verdict reversal if one happens.

## 12. First build slice

1. U34 read model with the strip sums, flags and as-of stamp.
2. Detail panel with slots, journal preview and Commit (U07 plus U08 acceptance: clear recipe, clear category, inline add category, sibling gaps).
3. Register view with Unassigned lane, tiers and Commit run; frame with the spine (U43 answer N3, decided provisional).
4. Open items (Open instances, Apply a payment, Blocked, Expected movement) and the Balance check.
5. Rules and Names with impact preview; Triage and Journal views over the same panel (U44 map, decided provisional).
6. Test export and local telemetry; synthetic month rehearsal.
