# Recipe review UX: from imported Observations to committed ledger transactions, no AI agent in the loop

Status: Proposal (PM), 2026-11-28. Nothing here changes a settled decision; where the input brief meets one, [section 3](#3-where-the-brief-meets-settled-decisions) says which way it is reconciled.
Inputs: the sanitized month-1 review brief (requirement IDs R-xx, A-xx, W-xx, P-xx, S/C/E-xx, quoted by ID below), GLOSSARY.md (including Household contributions and Owner contributions), [MAP](MAP.md), ADRs 0001-0012, the month-1 implementation plan (U07, U08, U34, U37, U43, U44).
Revision 2 (Architect review applied): items marked **Pending Doug** are open slots, not decisions.
Designer input: layouts, component sketches and interaction detail from the Frontend Engineer (acting as designer) are folded in by follow-up commit on this PR. Wireframes below are the PM's text sketches of behavior, not a visual design.
All examples are synthetic (Checking A, Card B, Brokerage C, Acme Corp, relative days).

## 1. Goals and non-goals

**Goals**
1. Doug resolves every imported row to a recipe and commits it in the app, with zero chat with an AI agent (brief S-1).
2. Every count, total and balance check is computed from state and always sums (P-5, P-7, W-4).
3. The UI teaches and enforces glossary vocabulary; settled terms are one click away and are never re-argued (P-2, P-3).
4. Matching only ever suggests (ADR 0006). Every Commit is a user action; saved rules only pre-fill (brief section 4 principle).
5. Primary workflows are easy to reach (PA-01, U43) and each interface serves the workflow it fits (PA-05, U44).
6. Buildable on the planned units: observation store (U22), recipes (U27/U28/U29/U31), match suggestions (U30), read model (U34), correct/void (U35), then the UI (U37).

**Non-goals**
- Polished visual design, reports, live bank feeds (MAP: out of scope). Tag report preview (R-23) is reduced to a filter with a total.
- Any auto-accept, auto-settle or auto-commit, even per rule.
- Re-deciding MAP/ADR items: no open-reason enum, occurred date decides the period, valuation snapshots are display-only, no committed clearing for missing counterparts, mode-switch wizard and party-to-entity conversion deferred.
- The statement extractor as a feed (MAP out of scope, paused). The UI only needs a feed-adapter seam; see [section 9](#9-dependencies-on-other-units-not-ux-decisions).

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
| **N3** | **Month close spine of five steps, each with its remaining count, a "Next: ..." button that always names the next unfinished step, plus palette (`g` then type) and inline links to Setup** | **2 (choose month, Import; it lands on Review)** | **3** | **1 ("Next")** | **Recommended: same minimums as tabs, but the order is the workflow and the remaining work is visible** |

Rule: any screen is at most two keystrokes from any other (palette), and a step's remaining count is its badge, so "what is left" is never a thing the user must remember. Setup screens are never primary; they open as a side drawer from the thing that needs them (an alias question opens Accounts focused on that account).

### 2.2 Interface-to-workflow map (U44, provisional)

Prototypes A, B and C are three **views over the same Worklist and the same detail panel**, not a pick-one. Selection and filter carry across views. This is a proposal for Doug's confirmation once B and C feedback is in (PA-06).

| View | Prototype | Workflow it serves | Where used |
|---|---|---|---|
| **Register** (dense table, sort, filter, multi-select) | A, spreadsheet | Scan a month, sort and filter, bulk Commit of T1/T2 simple groups, find Unassigned, review voids | Review default; Unassigned lane |
| **Triage** (one group at a time, next/previous, big journal preview, verdict keys) | B, card triage | Walk flagged groups (Blocked, Needs answer, Rule changed, T3) and Unassigned rows one by one | Review, "Triage selection" key `t` |
| **Journal** (committed events, lineage, audit toggle, Correct) | C, journal-first | Inspect what was committed, Correct, prove the books, trace a reversal pair, tag filter | Close step and any group's "View in Journal" |

All three read one derived read model (U34); none holds state of its own.

## 3. Where the brief meets settled decisions

| Brief item | Settled decision | Reconciliation in this proposal |
|---|---|---|
| W-4 states Accepted, Specified, Corrected | Review state (glossary), ADR 0006: "Open is a worklist, not an end state" | States stay Review state; brief states become flags/actions (H2). Commit moves Interpreted to Reconciled |
| W-5 accepted groups go back to "Specified" after a rule change | ADR 0002 append-only: nothing changes without a Commit | A committed group **stays Reconciled and unchanged** and gets a **Rule changed** flag with a before/after diff; only the user's re-Commit appends reversal plus replacement |
| S-2 "or explicitly open with a visible reason" | MAP: no open-with-a-reason end state, no open-reason enum | Open stays a to-do. The Close step may be **finished with open items listed** (MAP: paycheck tax and benefit lines may stay open in month 1) and each may carry a free-text **note** (S-3 allows notes). The note is not a state and is not an enum |
| R-06 net settlement with "clearing entries" | ADR 0001: a Reimbursement claim is settled only by a linked reimbursement or closed by a Write-off; ADR 0006: no committed clearing | **Not in v1.** v1 has lump allocation (R-06) and a display-only "net owed" per Division pair. A later offset recipe would need an ADR 0001 amendment; see answer to open question 7. The preview shows both Divisions' AR/AP halves ([4.4](#44-step-3-open-items)); build scope is **Pending Doug**, default not v1 |
| R-17 in-transit asset | MAP statement cutoff: occurred date decides period; in-flight items are the only allowed gap | **Not in v1** (default off in the brief). Two legs on occurred dates; in-flight items show on the Balance check in both directions (U32) |
| R-23 tag report preview | MAP: reports out of scope; ADR 0011: tags are application context | Tag chip on a group and a Journal filter with a count and total that never multiplies events (INV-016); no report preview in v1 |
| R-03 "registry" for recipe types and category labels | Glossary **Registry** = the map of entity ids to database files (ADR 0004) | The UI never says "registry" for names. Call the screens **Recipe types** and **Categories** (grouped under "Names") to avoid a second meaning of a settled term |
| Case, Proposal, Rule, Tier, Flag, Recurring pattern | Not in GLOSSARY.md | UI labels below are **proposed terms** (table in [section 10](#10-proposed-glossary-additions)); each needs a decision record before the UI ships them. Until then the UI says **settlement group** (glossary) and **Recipe** for the header over several groups. **Recipe instance** is used only for a cross-entity recipe whose halves share a `recipe_instance_id` (ADR 0004) |
| Brief section 9 lists "Registry" and "Division" | Glossary: Division is the user-facing synonym of Accounting entity | UI shows **Division** with an info chip that opens the **Accounting entity** definition |
| R-10 "no contributing-entity side" | Glossary **Household contributions**: one debit/credit pair per deposit; the contributing entity's side is not shown in the Household recipe | The Household group shows exactly that pair, using the glossary term and leaf name (Household contributions — <party>) verbatim. The UI does **not** lock the absence of a contributor side: the contributor's own single-entity recipe, in the contributor's books, is allowed and appears only as a **Related recipes** link. Owner contributions (owner equity in a business Division) are a different term and never offered for a Household deposit |
| R-16 source-document date as the date of the group | MAP: Occurred date decides the period; Posted date is evidence only | Matching, window, Offset and period use **Occurred date**; Posted date is evidence only. The header shows a **Source-document date** field; whether it is the group's date is **Pending Doug** |
| W-4 Open/Blocked as states | ADR 0006: unreviewed, interpreted (draft), reconciled | Sub-states of Interpreted (Draft, Needs answer, Blocked, Ready); Blocked belongs to the single settlement group missing its counterpart ([section 5](#5-states-as-the-user-sees-them)) |
| Nov test imports "November statements for all accounts" | MAP out of scope: statement extractor as a feed; month 1 uses manual offline extraction for accounts Monarch lacks | UI needs only a feed-adapter seam (ADR 0012 identity: feed id, external id, account). Which adapter feeds statement-only accounts is a dependency, not a UX call |

## 4. Screens and flows

### 4.1 Frame (all screens)

```
┌ Division: [All ▾]   Month: [2026-11 ▾]   As of: import #3 · rules v12        [?] Decisions & glossary  [⌘ Go to…] ┐
│ Observations 128 = Unassigned 4 · Suggested 31 · Interpreted 9 · Reconciled 80 · Voided 4                           │
│ Interpreted 9 = Draft 3 · Needs answer 2 · Blocked 3 · Ready 1   (sub-states; they always sum to Interpreted)       │
│ Flags (overlay, not summed): Rule changed 0 · Open claims 2 · Expected movements 1                                  │
│ Settlement groups 61 = Suggested 22 · Interpreted 9 · Reconciled 30      Statement-matched 3 of 5 accounts          │
├ 1 Import ✓ ─ 2 Review (44 left) ─ 3 Open items (3) ─ 4 Balance check (2 accounts) ─ 5 Close         [ Next: Review ▶ ] ┤
```

- The strip is computed, never typed (P-5, P-7). The first sum always equals imported Observations; each sub-state and flag chip filters Review when clicked.
- "As of" stamps the import revision and the rules version the suggestions were computed from. If either changes, a banner says "N suggestions changed" and lists them (W-4).
- **Decisions & glossary** is a drawer on every screen. Every term, recipe type and category has an info chip opening its glossary definition, decision date and source link (A-13, P-2).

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
  Feed: Monarch CSV   [Choose file]     Statement-only accounts: [Accounts from statements ▸]
  Result (re-import safe):  new 118 · unchanged 10 · revised 0 · skipped voids 4 (stay voided)
  Account flags:  ⚠ 2 accounts share identifier ••12 (Checking A, Card B)  [Resolve]   ⓘ Paystub destination looks like Checking A [Confirm / Not the same / Don't know yet]
```

Behaviour: import is idempotent (ADR 0012, C-7): the result shows new/unchanged/revised/voided-and-skipped, never silently adds. Collision and alias findings become typed forms (R-15) answered once and stored as an alias rule. Landing: after import the app opens Review.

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
- An Observation that two recipe types both suggest shows "Also suggested: <type>" and each suggestion is its own proposal; nothing is combined (R-02, no global matcher).
- Keys: `j/k` next/previous, `Enter` open detail, `c` Commit, `m` Make a rule, `x` Correct, `u` Undo, `t` triage selection, `/` search.

**Group detail (shared by all views)**

```
Recipe: Card payoff · card_payoff · Doug      2 settlement groups: G1 Interpreted · Ready    G2 Interpreted · Blocked
Group G2 (100)                                  Review state: Interpreted · Blocked   Tier T3   [Related recipes: 1]
Why: matched 2 hints: amount equal and opposite · Checking A → Card B (rule #4); inflow on Card B not found in window   ⓘ
Source-document date: day 3  [Pending Doug: whether a group's date is the source-document date]    Window: ±3 days (Occurred date)
Entity: Doug (default from Checking A) ⓘ
Group members (slots)
  Slot            Status        Observation              Account     Amount  Occurred  Posted (evidence)  Offset (Occurred)
  Payment out #2  Matched       "Payment"                Checking A    100   day 3     day 3               0
  Payment in  #2  Missing       Expected movement (own uncommitted group)   [Find in window ▾] [Show all]
Journal preview (this recipe's postings only; balanced)
  Entity  Ledger account   Debit   Credit  Party  Occurred date
  Doug    Card B (liab)     100            -      day 3
  Doug    Checking A        -       100    -      day 3
  Balanced per currency ✓   Residual 0   Statement balance 1,100: payments 1,100 = equal ✓ (partial / over shown if not)
Expected / missing: 1 (see slot)                   Open questions: none                    Related recipes: [Reimbursement · Acme Corp · Reconciled · 100]
Verdict log: (timestamp · who · from → to)         [ Commit (disabled: slot missing) ]  [ Resolve block ▸ ]  [ Correct ]  [ Make a rule ]  [ Clear recipe ]  [ Undo ]
```

- **Offsets and windows use Occurred date.** The Offset column is each member's Occurred date minus the group's earliest member Occurred date. **Posted date** is shown only as evidence and never drives matching or the Offset (MAP statement cutoff: Occurred date decides the period; Posted date explains in-flight items).

- **Group members (slots) answer PA-04**: the instant a recipe is applied to one Observation, every slot the group expects is listed as Matched, Suggested, Missing (an **Expected movement** in its own uncommitted group, never committed clearing) or Used elsewhere (link to the other group, kernel exclusivity, R-02).
- The journal preview shows only this recipe's postings (R-02) and is the first thing visible, not a tab (W-2).
- **Commit is per settlement group** and is enabled only when that group is Ready: every slot Matched, every question answered, zero residual. Otherwise the button names what is missing. A Blocked group does not stop its sibling groups from committing (MAP per-line reconciliation; ADR 0006).
- A paycheck shows one settlement group per line (net pay, deferral, employer-paid group collapsed, R-19); each line commits on its own. If the HSA receipt is missing, only that group is Blocked (or moves to its own draft group, ADR 0006); net pay still commits.
- Commit writes the group. For a cross-entity recipe it writes both halves, joined by `recipe_instance_id` (ADR 0004); see [4.9](#49-commit-correct-undo-and-errors).

**Triage (Prototype B)**: the same detail panel full width, one group, with `c`, `m`, `x`, `s` (skip, stays in place), `n/p`. A progress bar shows position in the selected set. Skipping never changes state.

**Recipe picker, clear, add category (PA-02, PA-03, R-01, R-03, R-08)**

```
Choose recipe type for: deposit, Checking A, 1,500, day 21           [Clear recipe]
  ● Household contributions  non-taxable income, one leaf per party; one debit/credit pair per deposit in Household's books   ⓘ
  ○ Reimbursement            settles a Reimbursement claim (open claims in Household: 1 · matches amount? no)  ⓘ
  ○ Contra-expense           refund, rebate or statement credit, credit to the original expense category       ⓘ
  ○ Owner contributions      owner equity in a business Division (not offered: Checking A is in Doug)
  Suggested order explains itself: "hint: deposit into a Household account from a party" — nothing preselected when two types both match.
Category (Household): [ Dining ▾ ]  [Clear category]
  type to filter · tree grouped by parent · [ + Add "Streaming" under  Subscriptions ▾ ]   (adds to Household's list; similar name "Streaming services" exists ⚠)
```

- **Clear recipe** returns the Observation to Unreviewed and drops its draft group (draft only). **Clear category** empties the category and the group stays Interpreted and uncommittable until set. On a Reconciled group both are a **Correct** (reversal plus replacement) with the diff shown, never an in-place clear.
- **Add category inline** needs a parent (only leaves take postings, ADR 0008: if the chosen parent already has postings the UI offers a sibling instead), adds to the group's own Division's list only (categories are per entity), checks a normalized-name collision, and selects the new category immediately.
- Pickers list one-line definitions from Recipe types and Categories. If a correction would mix purposes, the UI offers **Split into two groups (one recipe each)** (R-01). **Household contributions** and **Owner contributions** are never offered together: eligibility is by the account's Division kind, and each shows its glossary definition (R-08, R-10, R-12, P-3). The Household group shows only Household's pair, as the glossary defines it; the UI does not forbid the contributor's own single-entity recipe in the contributor's books (for example a transfer-out recipe), and the **Related recipes** strip links it when it exists.

### 4.4 Step 3: Open items

One screen, two lists, both reachable from the strip.

```
Open reimbursement claims                                                     Net owed per pair (display only)
  Claim  Direction             Opened  Amount  Paid  Open  Age  Linked purchases  Blocks commit?
  #1     Doug → Household      day 2   100     60    40    26d  2                 no
  #2     Household → Doug      day 5    40      0    40    23d  1                 no
  [ Allocate a payment ▸ ]  Payment 60 (any Household account)  →  #1: [60]  #2: [0]   Residual 0 ✓   [Commit allocation]
Expected movements (in their own uncommitted groups)
  HSA receipt for paycheck line, day 7 · Expected · [Create account] [Request statement] [Change recipe]
```

- Claims are Reimbursement claims linked to specific purchases; partial settlement is allowed and shown as Paid/Open (ADR 0001). **Write-off** opens a form where the user chooses the treatment (gift, capital contribution, and so on) and Commits it as a new event, not a rewrite (R-09, ADR 0001). The validator rejects over-settlement, forgiving a settled claim, settling a voided claim; the UI shows the rejection reason.
- **Allocate a payment** lists candidate deposits across **all accounts of the owed Division** (R-05), ranked by amount, date and party fit, deterministic. The user ticks the deposit and splits it across claims with a live residual; nothing is preselected.
- **Net settlement preview (display only).** For a Division pair the panel shows what an offset *would* post on **both** Divisions' books, so the reviewer can see both halves. Example with claims #1 (Doug owes Household, open 40 after a payment of 60) and #2 (Household owes Doug, 40): offset 40.

```
Net settlement preview — NOT committed, not v1 (default; Pending Doug)       halves joined by recipe_instance_id (ADR 0004)
  Doug's books:       Dr Payable to Household (claim #1)  40    Cr Receivable from Household (claim #2)  40
  Household's books:  Dr Payable to Doug (claim #2)       40    Cr Receivable from Doug (claim #1)       40
  Net after offset: 0 on both sides; no cash, no clearing account
```

  Both halves are AR/AP lines against known claims, so neither is a missing counterpart (ADR 0006). Committing an offset still needs the ADR 0001 amendment described in [section 8](#8-recommended-defaults-for-the-10-open-questions), question 7; until then the preview is the whole feature.
- Blocked and Expected items from Review also list here so one screen answers "what is still open".

### 4.5 Blocked resolution (R-13)

Blocked is shown on **the one settlement group that is missing its counterpart**. Its sibling groups, and the rest of a multi-line recipe, stay committable.

```
Blocked group: Transfer out of Checking A, 2,000, Occurred day 10 → Brokerage C. Expected: inflow on Brokerage C within ±3 days of the Occurred date. Not found.
 (a) Request the statement or feed for Brokerage C     creates a to-do and an import slot; stays Interpreted       [preview diff: none]
 (b) Create Brokerage C from statement data            opening balance + import statement lines; joins the recipe   [diff: adds inflow leg]
 (c) [ Book as expense (Black-box destination) ]   no account created      [diff: Dr Investment contribution / Cr Checking A]
Journal preview per choice shown side by side. A pass-through wallet (money in and out almost at once) can be marked "skip, not tracked" in (b)/(c), which creates no expected counterpart.
```

Blocked is a **sub-state of Interpreted** (ADR 0006), not a new Review state. The (c) button never uses the word contra-expense, which is reserved for refunds, rebates and statement credits. A future Reimbursement claim settlement does not block. Resolution (c) books the money as a Black-box destination (expense-like, such as an investment contribution) and creates no account; it never changes an existing account's Tracking mode, which stays with the deferred mode-switch wizard (ADR 0005).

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

### 4.7 Step 4: Balance check (W-8, C-6)

```
Account        Statement opening  + committed activity (occurred date) = computed closing   Statement closing  Difference  Explained by
Checking A      10,000             +   4,200                           = 14,200              14,100             100         In-flight: 1 item (occurred day 30, posted day 1) ✓
Brokerage C     10,000             +     500 + dividend 20             = book basis 10,520   market value 10,800  280         Display only: unrealized (Valuation snapshot) ✓
Loan D (statement-only)  listed separately: statement opening, closing, no feed rows
Unexplained: 0 accounts.   Voided rows in this window (candidates for a mismatch): 1 [Open Voided]
```

The occurred date decides the period; in-flight items are the only allowed gap (MAP statement cutoff). Unrealized change is never a Posting and there is no gain/loss button; recording market value means adding a Valuation snapshot (ADR 0005). Accounts known only from statements appear here.

### 4.8 Setup drawers: Accounts, Names, Rules and decisions

**Accounts**: per account the name (identifier is secondary text, never last-4 alone, R-15), Division and the **entity default** ("untagged rows belong to Household") (R-22), Tracking mode (set at creation only, deferred wizard), pass-through setting (R-13), aliases and collisions, **Accounts from statements** (create with opening balance and import statement lines, R-14), and for investment accounts Book basis, last Valuation snapshot and the unrealized residual with an "Add Valuation snapshot" action (R-18).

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

### 4.9 Commit, Correct, Undo and errors

- **Commit** (single): button on the group. **Commit run** (bulk): see answer to open question 4. Both name the group titles in the confirmation toast, not only numbers (P-1), update the strip immediately, and write a verdict log entry (timestamp, who, previous state).
- **Undo** before Commit is free (it only undoes a draft step). **Undo after Commit** is labeled "Undo (appends a reversal)" and is a Correct commit; the UI says so.
- **Correct** (including "fix a label") shows the journal preview as two columns, **Committed** (struck through) and **Replacement**, with "dated to the Observation's Occurred date, recorded-at = now". The reversal pair is hidden from the register as **Superseded** and visible with the audit toggle in the Journal view. A change that only reclassifies one category is one screen and one confirm; a change that alters an amount, account or date inside a reconciled period is rejected by the validator with the reason shown (MAP review answers).
- **Cross-entity Commit** writes one half per entity database. Progress shows "Doug half written, Household half pending". A failure leaves the group Interpreted with a **Retry** that reuses the same `recipe_instance_id`, and the retry is a no-op for the half already written (ADR 0004). **Counterpart not visible** is information, not an error.
- **Typed validator rejections** are shown as one line naming the rule (residual not zero, line already used in another active group with a link, settlement above open claim, correction would change a reconciled month-end balance) and never as a partial state; nothing is written on a rejection.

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
**Reimbursement claim**: Open → Partly paid (Open amount shown) → Settled, or Written off (separate Commit; the treatment is the user's choice).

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
| Viewer lacks access to the other Division | Other side shown as a Party with an "Books not visible to you" info chip; not a missing half (Q6) |
| Everything Reconciled and balanced | Close shows the checklist green, the counts, and a note for each open item |

## 7. Traceability: how every requirement is met

Screens: **Strip** = frame ([4.1](#41-frame-all-screens)); **Detail** = group detail ([4.3](#43-step-2-review-register-triage-and-journal-views)); **Picker** = recipe picker; **Open** = Open items ([4.4](#44-step-3-open-items)); **Blocked** ([4.5](#45-blocked-resolution-r-13)); **Split** ([4.6](#46-split-editor-r-21)); **Balance** ([4.7](#47-step-4-balance-check-w-8-c-6)); **Setup** ([4.8](#48-setup-drawers-accounts-names-rules-and-decisions)); **Journal** (Prototype C view). v1 = in the first build; "not v1" gives the reason.

### 7.1 R requirements

| ID | Screen | Behavior | Scope |
|---|---|---|---|
| R-01 | Picker, Detail | One recipe type per group; one-line purpose definition per type; a mixing correction offers **Split into two groups (one recipe each)** | v1 |
| R-02 | Detail | Journal preview scoped to this recipe's own postings; **Related recipes** strip (type, title, state, amount, link); candidates already in another active group are disabled with a link | v1 |
| R-03 | Setup (Names) | Recipe types and Categories lists feed every label; rename with impact preview; lint view of off-list labels. Screens are not called "registry" (glossary) | v1 |
| R-04 | Detail (`card_payoff`) | Out-legs and in-legs as slots, several payments in one group, compare to statement balance (equal, partial, over); no reimbursement slot exists in this type | v1; the statement comparison appears only when a statement balance is known |
| R-05 | Open, Detail (`reimbursement`) | Candidate deposits across all accounts of the owed Division, ranked by (payer party, payee Division, amount, window), deterministic; partial and N-to-1 allowed; user confirms | v1 |
| R-06 | Open | Open reimbursement claims panel (direction, from → to, opened, amount, age, linked purchases, "blocks commit? no"); lump **Allocate a payment** with live residual. Net settlement preview shows **both Divisions' AR/AP halves**, display only | Allocation and panel v1. Net settlement commit **not v1** (default; **Pending Doug**): ADR 0001 settles claims only by linked reimbursement or Write-off, so an offset needs an amendment |
| R-07 | Detail | One-step "X reimburses Y" buttons in both directions, named from the group's Divisions, create the claim halves without changing the recipe so it commits now | v1 |
| R-08 | Picker | Classification chosen explicitly with definitions inline; a deposit matching more than one type shows all, none preselected, with the "Why" line | v1 |
| R-09 | Open, Setup (Rules) | **Write-off** form (user picks treatment) commits as a new event; recurring patterns have Active/Ended with an end note; Ended patterns stop proposing and stop the "pattern missing" hint | v1 |
| R-10 | Picker, Detail (`household_contribution`) | Fixed two-row preview Dr receiving account / Cr Household contributions — <party> (one pair per deposit, glossary verbatim); the contributor's own single-entity recipe is not excluded and shows only as a Related recipes link; category tree parent "Household contributions" (non-taxable) with one leaf per party; chip "reports together with paycheck deposits and top-ups" | v1 |
| R-11 | Detail | Ratio line (Household contributions — <party> leaves) as a hint only ("found at different ratio"), checkbox **Different ratio, intended**; other side shown as a Party when not visible, not as a missing half | v1 |
| R-12 | Picker, Close | Transfer into a business Division asks "Owner contributions (equity) or loan, reimbursement, other?" and shows the consequence; Close has the monthly "Did any funding move from Household into a business Division?" check (found / none found) | v1 |
| R-13 | Blocked | **Only the settlement group missing its counterpart is Blocked** (sub-state of Interpreted); sibling groups still commit. Three resolutions with consequences and a journal-preview diff each, (c) labeled "Book as expense (Black-box destination)" with no contra-expense wording; future claim settlement never blocks; pass-through wallets skipped, no expected counterpart | v1; (b) depends on R-14 |
| R-14 | Setup (Accounts), Import | **Accounts from statements**: create with opening balance, import statement lines, then appears on Balance | v1 shell; the feed adapter that supplies statement lines is a dependency |
| R-15 | Import, Setup (Accounts) | Accounts identified by institution, name/type and feed id, never last-4 alone; name primary, identifier secondary; collisions and possible aliases asked once and stored as an alias rule | v1 |
| R-16 | Detail | Per-Observation table with **Occurred date**, **Posted date** (evidence only) and Offset measured on Occurred date; per-recipe-type window setting on Occurred date; header shows a **Source-document date** field. Whether that date is the group's date: **Pending Doug** | v1 table and window; header date pending |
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
| A-02 | Detail | Window matcher: equal and opposite amount, opposite accounts, window of N days; the **Offset** column shows the Occurred-date difference |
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
| A-14 | Open | Allocation tool with live residual |

### 7.3 W and P items (brief sections 2 and 5)

| ID | Screen | Behavior |
|---|---|---|
| W-1 | Register, Detail | Group title, type, Division, tier, member Observations, Why line, open questions, missing slots |
| W-2 | Detail | Balanced journal preview before every Commit |
| W-3 | Detail | **Commit** (the brief's Accept), **Correct**, **Make a rule** (the brief's Specify), plus the two one-click reimbursement buttons (R-07) |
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
| 1 | Navigation (U43) | **N3 month close spine** ([2.1](#21-navigation-options-u43-and-click-counts)): same click minimums as tabs (2 to review, 3 to commit a run, 1 to balance check) but the order is the workflow and the remaining work is a visible badge; palette for anything else; Setup opens as a drawer in context |
| 2 | Granularity of a case | **Count Observations; group by group.** The Worklist is defined over Observations, one group can be partly reconciled (per-line groups), and an Observation-level sum is the only one that cannot hide a leftover. Show group counts as the second line |
| 3 | Rule scope and visibility | Scope per rule: account, account pair, recipe type, global; default the narrowest that explains the verdict. A **Rules** list shows scope, condition, effect, source verdict, hit count, last used, on/off, version. Edit, disable and delete all run the impact preview and are logged |
| 4 | Bulk accept stays suggestion-only | The user **selects** (filter then "Select all N matching"), the app shows a summary (count by recipe type and Division, total amount, flags excluded) and the user clicks **Commit N**. Only T1 or T2, no open question, no flag, and a simple recipe type are selectable. Each group gets its own verdict log entry. Nothing commits without that click |
| 5 | Reopening after a rule change | Show the **Rule changed** flag per group; under about 25 groups list them inline with before/after. Above that, or more than 3 distinct effects, use a **batch view** grouped by (recipe type, Division, effect) with one representative diff per group and "Re-Commit group" with a summary. Committed groups stay Reconciled and unchanged until the user acts |
| 6 | Viewer-relative visibility | Render a Division the viewer cannot open as a **Party** with an "Books not visible to you" info chip. It never counts as Missing half (ADR 0004: counterpart not visible is information). Ratio hints say "other side not visible", not "not found". Month 1 is one user with one grant, so v1 builds the rendering rule and tests it on a fixture; the multi-user UI stays deferred (MAP) |
| 7 | Net settlement and clearing | **Not v1 by default; build scope Pending Doug.** The preview already shows both Divisions' AR/AP halves (display only). Represent it later as a two-half offset recipe that posts Dr payable / Cr receivable to the counterpart on each Division's books against two known claims (a complete group, zero residual, no clearing account, no missing counterpart). That conflicts with ADR 0001 as written, so it needs an ADR amendment first. Until then the net owed is display-only |
| 8 | Decision log home | **Project decisions** (GLOSSARY, ADRs, MAP) stay in the repo and the app ships a read-only index built from them. **Review answers** (alias confirmed, different ratio intended) are stored in the app as rule or decision rows. Minimum record for a settled term: term, definition, status (settled / proposed), decided by, decision date, source link, supersedes. The app never edits repo files; "Change the decision" writes a draft decision record file for the user to commit |
| 9 | What a correction commit looks like for "fix a label" | One screen: the group preview with the **Committed** postings struck through and the **Replacement**, "dated to the Observation's Occurred date, recorded-at = now", one confirm. The reversal pair is **Superseded** (hidden) and visible with the audit toggle. A display rename of a Category is a Names action with no Commit at all (confirm with the Architect that a ledger account name is not part of immutable history) |
| 10 | Telemetry for November | Local only, no network, **counts and timings, no row content**: per verdict (group id, verdict, from → to, timestamp, active seconds capped by idle), reversals (Undo after Commit and Correct), bulk run sizes, free-text field counts (S-3), rule hit and accepted-as-proposed counts (S-6). Exported as aggregate counts only to the private data directory, never the repo (privacy guards) |

## 9. Dependencies on other units (not UX decisions)

- **U22/U23 feed seam**: ADR 0012 identity is feed id, external id and account. Statement-only accounts in the November test need an adapter (Monarch CSV alone is the only planned adapter); the UI treats any feed identically.
- **U25/U30 recipe contract**: recipe types must declare slots (expected roles), Match hints, window and definition text so the picker, slots and Why line are generated, not hand-written.
- **U26 settlement exclusivity**: the "Used in" disabled state reads the kernel rule.
- **U32**: Balance check needs occurred-date reconciliation and in-flight explanation in both directions.
- **U34 read model**: Register, Triage and Journal views, derived flags, the strip sums, and the "as of" stamp come from one read model.
- **U35**: Correct, Void, regroup and Clear are commands the UI calls; Undo after Commit is a Correct.
- **U41/U42**: pending Observations and explicit Restore are specified, not built; the UI shows a disabled Restore until U42.
- **Rule storage**: saved rules, alias rules, recurring patterns and telemetry are application-context tables (ADR 0010/0011). Which database holds each is an Architect call; the UI does not depend on the answer.
- **Names**: ledger account rename semantics (Q9) is for the Architect.
- **U43/U44**: this document proposes N3 and the provisional interface map; both are confirmed or changed by the owner.

## 10. Proposed glossary additions

Used in the UI only after a decision record exists; until then wording falls back to "settlement group" and plain verbs. Date wording in the UI is **Occurred date** and **Posted date** only.

| Proposed term | Meaning | Avoid |
|---|---|---|
| Group (UI label for a settlement group) | The unit of work: Observations plus the postings that settle together under one recipe (glossary: settlement group) | "case", "recipe instance" for single-entity work |
| Recipe (header) | The recipe applied, shown over several groups when it has several lines such as a paycheck | "case" |
| Recipe instance | Existing term, kept for a cross-entity recipe whose halves, one per entity database, share a `recipe_instance_id` (ADR 0004) | using it for single-entity groups |
| Interpreted sub-states (Draft, Needs answer, Blocked, Ready) | Per settlement group refinement of Interpreted; Blocked only on the group missing its counterpart | new Review states, "Open" as an end state |
| Source-document date | Date printed on the supporting document (paystub pay date). Pending Doug whether it is a group's date | calling it Occurred date or Posted date |
| Suggestion | A computed, unsaved group from a recipe's Match hints; becomes Interpreted when the user uses it | "proposal that commits" |
| Tier (T1-T4) | Deterministic evidence level of a suggestion from declared hints and rules | "confidence" |
| Saved rule | A scoped condition and effect that pre-fills a suggestion; never commits | "auto-accept" |
| Rule changed (flag) | A rule or Names change would propose a different treatment | "Re-specified", "Reopened" |
| Recurring pattern (Active/Ended) | A repeating payment the user expects monthly; Ended stops the hint | calling it an Expected movement (that term is cross-account) |
| Unassigned | An Unreviewed Observation in no suggestion | "leftover" in the UI |

## 11. How the November test exercises the flows

The test imports the November statements and Observations, resolves every row in the app, then cross-checks outside the app. The app supports it with a **Test export** (aggregates only, written to the private data directory) and the telemetry in Q10.

### 11.1 Rehearse on the synthetic month first

Run the whole month on the synthetic fixtures before any real data, as a script a fresh reviewer can follow using only on-screen definitions.

| Brief fixture (synthetic) | Flow exercised | Pass signal |
|---|---|---|
| 1 Card payoff, two payments, one case | Detail slots, `card_payoff`, statement comparison | One group, two payments, "equal" shown, no reimbursement leg |
| 2 Paycheck with employer-paid benefits | Per-line groups, employer-paid group, fringe stamp; pay date day 7 as Source-document date (Pending Doug), Checking A Posted date day 6 shown as evidence only | Net pay matches bank row; employer-paid lines stay out of net pay; month may finish with tax lines open |
| 3 Lump reimbursement across Divisions | Open items, Allocate (60 to claim 1), residual 40, display-only net owed | Residual shown live; both claims remain open; no clearing posted |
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
| S-5 time and effort | Commit run for T1/T2, Triage for flags | Active seconds per group, reversals, share committed via runs; **proposed targets** to review after rehearsal: at least 60 percent of Observations committed via runs or one-click, reversal rate at most 10 percent; record baselines either way |
| S-6 saved rules reuse | Prior-month rules loaded as the starting set | Share of recurring-pattern groups committed with no Correct or Make a rule; proposed target at least 80 percent, reported with the number |
| C-1 row coverage | Test export lists each Observation with state and group | Exceptions classified |
| C-2 per-account net | Test export net by account by occurred date | In-flight items and pass-through wallets named |
| C-3 per-entity totals | Test export totals by Division and class, with the category mapping table kept outside the repo data | Differences in the five expected classes explained |
| C-4 Division attribution | Test export of Observations by Division, with reimbursement-button uses flagged | Each exception explained |
| C-5 open claims | Open items totals per Division pair | Equals the Monarch running balance, residual listed |
| C-6 statement balance | Balance screen | Residual explained per account |
| C-7 idempotence | Re-import the same files; re-run the export | New 0; same exception list |
| E-3 UX defect list | In-app "Note a UX problem" free-text counted under notes | Written up in the brief's style |

## 12. First build slice

1. U34 read model with the strip sums, flags and as-of stamp.
2. Detail panel with slots, journal preview and Commit (U07 plus U08 acceptance: clear recipe, clear category, inline add category, sibling gaps).
3. Register view with Unassigned lane, tiers and Commit run; frame with the spine (U43 answer N3).
4. Open items (claims, allocation, Blocked, Expected movement) and the Balance check.
5. Rules and Names with impact preview; Triage and Journal views over the same panel (U44 map).
6. Test export and local telemetry; synthetic month rehearsal.
