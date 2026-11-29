# ADR 0013: Contributions are single-entity recipes; forgiveness by direction; net settlement is display-only in v1; black-box flows

Status: Accepted (Doug, 2026-11-28, relayed by Captain after the 2026-11-28 architecture review, findings 1, 2 and 7; addenda the same day: net-settlement commit deferred, forgiveness policy, forgiveness by direction, black-box correction)

## Context
PR #86 added two glossary terms: **Household contributions** (non-taxable income in Household) and **Owner contributions** (equity in a business entity such as Dragonfly). The review found that the contributing entity's side was undefined. Doug is an entity with books, so his outflow, or a paycheck share deposited into a Household account, had no recipe in his own books and would stay in his Worklist. The review also asked how a net settlement of claims running in both directions is booked without a clearing account.

This ADR amends ADRs 0001 and 0004 by reference; both carry a dated note pointing here.

## Decision

### 1. Household contributions are two single-entity recipes
- A contribution into Household is **not** an ADR 0004 cross-entity recipe. It has no `recipe_instance_id`, no `counterpart_entity_id`, no counterpart expectation, and the recipe check has no missing half to look for.
- **Household's recipe** (`household_contribution`): Dr receiving account / Cr Household contributions — <party>, one pair per deposit. The category is income flagged non-taxable (Doug considered equity and contra treatments and kept income).
- **The contributor's recipe**, when the contributor is an entity with books (Doug): Dr **Household contribution** (expense, flagged non-deductible) / Cr source account. For a paycheck direct-deposit share, the same debit is a line of the earner's `paycheck_gross_to_net` recipe in place of a net-pay deposit to an account the earner's books do not hold. Nothing posts into another entity's books (ADR 0004: an account's postings use only its owner's ledger accounts).
- A party without books (Esther) has only Household's recipe.
- Neither side posts to a receivable or payable account. If one does, the movement is a Reimbursement claim (ADR 0001), not a contribution.
- The ratio hint between parties' contributions (UX brief R-11) is a suggestion only and never a validation.

_Synthetic example_: Doug moves 500 from Checking D (Doug) to Checking A (Household). Doug's books: Dr Household contribution 500 / Cr Checking D 500. Household's books: Dr Checking A 500 / Cr Household contributions — Doug 500. Each event balances on its own (INV-001).

### 2. Owner contributions are two single-entity recipes
- A cash infusion from Household into Dragonfly is two single-entity recipes, with the same rules as section 1.
- **Household's recipe**: Dr **Investment in Dragonfly** (asset) / Cr source account. That asset carries Household's basis in Dragonfly. Dragonfly's business gains and losses stay in Dragonfly's books and never post to it. It is a non-cash asset, so ADR 0005 valuation snapshots may be recorded on it; the unrealized difference is display-only.
- **Dragonfly's recipe**: Dr receiving account / Cr Owner contributions (equity).
- **Forgiveness as capital contribution (ADR 0001)** is an Owner contribution. Because it closes a claim, both halves post to AR/AP, so it stays a cross-entity recipe: Household Dr Investment in Dragonfly / Cr AR / Dragonfly; Dragonfly Dr AP / Household / Cr Owner contributions. The AR/AP lines are its intercompany postings.
- **The intercompany definition is not widened.** Only `receivable`/`payable` postings for the counterpart count (ADR 0004). Equity and Investment-in lines never count, so a cash Owner contribution is invisible to the recipe check by design.

### 3. Forgiveness policy and booking by direction (addenda, Doug 2026-11-28)
- A claim not reimbursed within about **3 months** will most likely be forgiven as a gift to the other entity, per ADR 0001 forgiveness. The 3 months is a **review prompt**: the Open reimbursements panel flags claims older than about 3 months, asks the reviewer to forgive, keep open, or chase payment, and **suggests the category by direction** (table below). Nothing posts automatically; forgiveness is a new event the reviewer commits (ADR 0001, INV-012).
- Every forgiveness closes AR in the forgiving (creditor) entity and AP in the owing (debtor) entity, so it is a cross-entity recipe (ADR 0004): two halves, one `recipe_instance_id`, and the AR/AP lines are the intercompany postings. The intercompany definition is unchanged.
- Booking by direction (approved, Doug 2026-11-28). "Forgiver" holds the AR; "owing side" holds the AP.

| Direction (forgiver → owing side) | Treatment | Forgiver's half | Owing side's half |
|---|---|---|---|
| Doug or Household → Dragonfly | Owner contribution | Dr Investment in Dragonfly / Cr AR / Dragonfly | Dragonfly: Dr AP / <forgiver> / Cr Owner contributions (equity) |
| Dragonfly → Doug or Household | Owner distribution | Dragonfly: Dr Owner distributions (equity) / Cr AR / <owing side> | Dr AP / Dragonfly / Cr Investment in Dragonfly (return of basis) |
| Doug → Household | Household contribution | Doug: Dr Household contribution (non-deductible expense) / Cr AR / Household | Household: Dr AP / Doug / Cr Household contributions — Doug (non-taxable income) |
| Household → Doug | Household gift | Household: Dr Household gift (non-deductible expense) / Cr AR / Doug | Doug: Dr AP / Household / Cr Gift received — Household (non-taxable income) |

- **One-entity viewers.** A viewer who can see only one entity sees only that entity's half, with the other entity shown as a Party (ADR 0003). The recipe check reports the other half as "counterpart not visible", which is information, not a failure. _Synthetic_: Household forgives Dragonfly 300. A Dragonfly-only viewer sees "Dr AP / Household 300, Cr Owner contributions 300; counterparty: Household (party)" and no Household accounts. A Household-only viewer sees "Dr Investment in Dragonfly 300, Cr AR / Dragonfly 300; counterparty: Dragonfly (party)".
- Parties without books (Esther, Acme Corp) keep ADR 0001's rule: the user picks the treatment at decision time, and only the visible entity's half exists.

### 4. Net settlement: AR/AP halves, no clearing account (commit deferred; v1 is display-only)
- **v1 posts nothing** (addendum, Doug 2026-11-28). The app shows the proposed net settlement: both entities' AR/AP halves and the net remainder, as a preview only. Claims are settled in v1 only by reimbursement payments or forgiveness.
- The rest of this section is the design a **future** net-settlement commit must follow. It is not v1 scope.
- A net settlement is a cross-entity recipe per ADR 0004: two halves linked by one `recipe_instance_id`.
- Each half offsets the claims in its own books: Dr AP / <other entity>, Cr AR / <other entity> for the offset amount. No cash moves for the offset and no `clearing` ledger account is used. The net remainder is a normal reimbursement payment, either in the same instance or a later one.
- Normative conditions a future net-settlement commit must satisfy (numbered in the SPEC invariant series; **deferred, not v1**, and not enforced until that commit is built):
  - **INV-021 (claim-linked AR/AP rows).** Every posting on a `receivable` or `payable` ledger account carries the amount it opens, settles, offsets or writes off on one specific Reimbursement claim, and links to that claim and through it to the purchase item it reimburses. This holds on the payable side too: a payment made out of AP links each AP posting to the claim it pays. A payment or offset that touches several claims has one AR/AP posting per claim.
  - **INV-022 (completed net settlement zeroes the pair).** A net settlement that completes the reimbursements between two entities leaves each entity's AR/AP balance with that counterparty at exactly zero, per currency, once its halves commit.
  - **INV-023 (no orphan residual).** For each counterparty and currency, an entity's AR/AP balance equals the sum of the remaining amounts of its open claims with that counterparty. No residual (synthetic: 0.30) may carry from month to month disconnected from its claim.
- Enforcement placement when built (reversible default): INV-021 by the commit validator for the settlement and reconciliation context (U19 family); INV-022 by the cross-entity recipe writer before it writes and by the recipe check after; INV-023 as a `doctor` finding and a month-end check. The storage mapping is not decided here (see Open questions).

_Synthetic example_ (future commit; in v1 this is a preview only): Claim 1: Doug owes Household 100. Claim 2: Household owes Doug 40. Household's half: Dr AP / Doug 40 (claim 2), Cr AR / Doug 40 (claim 1). Doug's half mirrors it. A payment of 60 from Doug then settles claim 1's remaining 60. Afterwards both entities' AR/AP with each other are 0, and every AR/AP row names claim 1 or claim 2.

### 5. Black-box flows: no tracking asset (correction, Doug 2026-11-28)
This supersedes the first relay of decision D, which spoke of a "tracking asset".
- A black-box account has **no value at any time**; it always reads zero. It has no ledger account of its own, no balance and no valuation snapshot. Its `financial_accounts` row (tracking mode `black_box`) stays only as an identity for feeds and match hints.
- Money moving from a transparent account into a black-box account is a **transfer-out** cash flow; money coming back is a **transfer-in**. Both are recorded on the transparent account's side only. The treatment is symmetric, with no asset in either direction.
- **The non-cash leg (INV-001).** Every event still balances. The other leg is a per-entity nominal flow category, reusing the existing black-box category of ADR 0005 and the 2026-11-20 MAP answer (for example "investment contribution"), now split by direction:
  - **Transfers out (black-box)**: an expense-type Category. A transfer-out posts Dr Transfers out (black-box) / Cr transparent account.
  - **Transfers in (black-box)**: an income-type Category. A transfer-in posts Dr transparent account / Cr Transfers in (black-box).
  - Both are ordinary leaf categories (ADR 0008), one per entity and per currency (ADR 0009), with leaves allowed per black-box account (e.g. Transfers out (black-box) — Cash). They carry the category flag **black-box flow**, which excludes them from income and expense totals in reports. The flag lives with the non-taxable flag: category metadata in the recipes context, never read by the kernel (ADR 0008 amendment).
  - They are not balance-sheet accounts and are never reported as a value held. Their balance is only a period flow total.
- No balance-sheet account is added, and none is needed: income- and expense-type categories balance every event under INV-001 today. The one consequence is open question 4.
- _Synthetic_: Checking A sends 200 to Cash (black box) on day 4: Dr Transfers out (black-box) — Cash 200 / Cr Checking A 200. 50 comes back on day 20: Dr Checking A 50 / Cr Transfers in (black-box) — Cash 50. Cash reads 0 throughout.

## Consequences
- No new recipe-check status and no change to `event_counterpart_expectations`.
- Two new expense or asset categories per contributing pair (Household contribution, Investment in Dragonfly). Both are ordinary ledger accounts (ADR 0008).
- The UX shows both halves of any cross-entity recipe in its journal preview, and only one entity's pair for a contribution.
- `obligation_settlements` today links a claim to an **event**, not a posting, and has kinds `payment` and `forgiveness` only. INV-021 needs a posting-level link, and the offset needs a kind. Those schema changes wait for the deferred net-settlement commit; v1 needs neither.
- The Open reimbursements panel needs a claim age and a ~3-month forgiveness prompt that suggests the category by direction (§3).
- New categories: Owner distributions (equity, Dragonfly), Household gift (non-deductible expense, Household), Gift received — Household (non-taxable income, Doug), and Transfers out / Transfers in (black-box) per entity (§5).

## Open questions for Doug
Deferred with the net-settlement commit (not needed for v1; one-way doors when that work starts):
1. **Posting-level claim link.** Default proposal: add `posting_id` to `obligation_settlements` (one row per AR/AP posting) and record the opening AR/AP posting on `obligations`. This is a schema shape change on append-only tables.
2. **Offset kind.** Default proposal: add settlement kind `offset` beside `payment` and `forgiveness`, rather than recording an offset as a `payment`.

Needed now:
3. **Distribution above basis.** An Owner distribution credits the receiver's Investment in Dragonfly as a return of basis. If a forgiven claim from Dragonfly exceeds the receiver's basis, that asset would go negative. Default until Doug decides: the review prompt warns and does not propose the commit.
4. **Black-box flows reach equity at close (confirm, reversible).** The black-box flow categories (§5) are nominal accounts, so like every income or expense account their period totals reach equity only through closing (retained earnings per currency, still open in MAP). Confirm that a net outflow to a black box reducing equity at close is intended.

## Alternatives considered
- **Contributions as cross-entity recipes with equity or expense lines as intercompany.** Rejected: it widens the ADR 0004 intercompany definition and the recipe check for no gain, since nothing is owed back.
- **Household contributions as equity or contra-expense.** Considered by Doug; rejected. Household keeps non-taxable income.
- **Net settlement through a clearing account.** Rejected: an AP-against-AR offset balances on its own, and a clearing account would add a residual to police.
