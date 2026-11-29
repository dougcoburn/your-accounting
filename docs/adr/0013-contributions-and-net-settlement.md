# ADR 0013: Contributions are single-entity recipes; forgiveness by direction; open recipe instances are the reimbursement list; net settlement is display-only in v1; black-box categories

Status: Accepted (Doug, 2026-11-28, relayed by Captain after the 2026-11-28 architecture review, findings 1, 2 and 7; addenda the same day: net-settlement commit deferred, forgiveness policy, forgiveness by direction, black-box booking, reimbursement model)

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
- **Reimbursement is the expected path; forgiveness is never automatic** (Doug 2026-11-28, 9:40pm). After about **3 months** unreimbursed, the Open reimbursements panel shows a **review prompt** whose default suggested action is **reimburse** (record or chase the payment), with keep open beside it. Forgiving the claim (ADR 0001) is a rare, secondary manual option the reviewer has to choose; it is not a suggested outcome. If the reviewer chooses it, the prompt pre-fills the category by direction (table below). Nothing posts automatically; forgiveness is a new event the reviewer commits (ADR 0001, INV-012).
- Every forgiveness closes AR in the forgiving (creditor) entity and AP in the owing (debtor) entity, so it is a cross-entity recipe (ADR 0004): two halves, one `recipe_instance_id`, and the AR/AP lines are the intercompany postings. The intercompany definition is unchanged.
- Booking by direction (approved, Doug 2026-11-28). "Forgiver" holds the AR; "owing side" holds the AP.

| Direction (forgiver → owing side) | Treatment | Forgiver's half | Owing side's half |
|---|---|---|---|
| Doug or Household → Dragonfly | Owner contribution | Dr Investment in Dragonfly / Cr AR / Dragonfly | Dragonfly: Dr AP / <forgiver> / Cr Owner contributions (equity) |
| Dragonfly → Doug or Household | Owner distribution, option (a) or (b) below | Dragonfly: Dr Owner distributions (equity) / Cr AR / <owing side> | Dr AP / Dragonfly / Cr Investment in Dragonfly (return of basis) |
| Doug → Household | Household contribution | Doug: Dr Household contribution (non-deductible expense) / Cr AR / Household | Household: Dr AP / Doug / Cr Household contributions — Doug (non-taxable income) |
| Household → Doug | Household gift | Household: Dr Household gift (non-deductible expense) / Cr AR / Doug | Doug: Dr AP / Household / Cr Gift received — Household (non-taxable income) |

- **Dragonfly forgiving a claim on an owner offers two options** (Doug 2026-11-28, 9:40pm):
  - **(a) Owner distribution only:** the row above, nothing else.
  - **(b) Equal treatment of owners:** the same forgiveness, booked as that owner's distribution (row above), **plus** separate matching distribution event(s) to the other owner(s), so that owners are treated equally. Each matching payout is its own event pair, written as two single-entity recipes like a cash Owner contribution (§2): Dragonfly Dr Owner distributions / Cr <Dragonfly account>; the receiving owner Dr <its account> / Cr Investment in Dragonfly. The amounts match the forgiven balance **per ownership share**. The docs do not define Dragonfly's owners or their shares; where those shares come from is a reversible open item (Open questions), not a blocker.
  - Every distribution in (a) or (b) is subject to INV-024.
- **INV-024 (no distribution above basis; application-layer validation, not kernel-enforced).** A forgiveness or distribution that credits a receiver's Investment in Dragonfly must not take that account below zero, per currency. The cross-entity recipe writer checks the receiver's balance before writing either half and refuses the whole recipe (proposed code `DistributionExceedsBasis`). There is no excess-income line and no partial booking: the UI blocks with an explanation (receiver's basis, requested amount, shortfall) instead of warning.
- **One-entity viewers.** A viewer who can see only one entity sees only that entity's half, with the other entity shown as a Party (ADR 0003). The recipe check reports the other half as "counterpart not visible", which is information, not a failure. _Synthetic_: Household forgives Dragonfly 300. A Dragonfly-only viewer sees "Dr AP / Household 300, Cr Owner contributions 300; counterparty: Household (party)" and no Household accounts. A Household-only viewer sees "Dr Investment in Dragonfly 300, Cr AR / Dragonfly 300; counterparty: Dragonfly (party)".
- Parties without books (Esther, Acme Corp) keep ADR 0001's rule: the user picks the treatment at decision time, and only the visible entity's half exists.

### 4. Reimbursement model: open recipe instances (Doug 2026-11-28, 9:49–9:54pm)
- **Halves commit immediately.** Each half of a cross-entity recipe commits in its own entity database as soon as it is written, as today (ADR 0004).
- **The instance stays Open until it nets to zero.** A cross-entity recipe instance whose halves open AR/AP (a **claim instance**, e.g. "Household pays Dragonfly's insurance") stays **Open**, with no time limit, until each entity's AR/AP attributed to that instance nets to exactly zero per currency. Only then can it be marked **Completed**.
- **Open recipe instances are the unreimbursed list.** There is no separate claims list. The Open reimbursements panel lists Open claim instances.
- **The claim link stays at event and recipe-instance level** (no posting-level link). A claim (`obligations`) is opened by an event of the instance (`opened_event_id`); a settlement event (payment, forgiveness, or later offset) names the claim(s) and amounts it settles in `obligation_settlements` rows, which link to events. A settlement event's own two halves are still paired by their own recipe-instance id for the missing-counterpart check (ADR 0004); which instance(s) they complete is recorded by those settlement rows.
- Normative rules (SPEC invariant series):
  - **INV-021 (event-level claim attribution).** Every event that posts to a `receivable` or `payable` ledger account either opens claim(s) of a claim instance or settles claim(s) through `obligation_settlements` rows. For each counterparty and currency, the event's net AR/AP equals the sum of the amounts it opens or settles, so all of its AR/AP is attributed to specific claim instances.
  - **INV-022 (completion only at zero).** A claim instance can be marked Completed only when, in each entity, the AR/AP attributed to it nets to exactly zero per currency. There is no time limit, and no automatic completion or write-off.
  - **INV-023 (no orphan residual).** For each counterparty and currency, an entity's AR/AP balance equals the sum of the attributed nets of its Open claim instances. No residual (synthetic: 0.30) may exist outside an Open instance.
- Enforcement (reversible default): INV-021 by the settlement and reconciliation context at commit (U19 family); INV-022 by the application when marking Completed; INV-023 as a `doctor` finding. The Completed mark is an append-only row written by the cross-entity recipes context; its table is specified with the build.
- **Health check.** An Open instance is not a missing half and has no 7-day warning: the orphaned-for-7-days rule (ADR 0004) applies only to missing halves.
- **Settlement kinds:** `payment` and `forgiveness` (v1), and **`offset`**: decided, deferred with the net-settlement commit, not v1.

_Synthetic example_ (v1): Household pays 120 of Dragonfly's insurance (instance R1, Open). Dragonfly later repays 70, a payment event whose `obligation_settlements` row names R1's claim for 70; R1 stays Open with 50 attributed. A second payment of 50 brings R1 to zero in both entities, and R1 can be marked Completed.

### 4a. Net settlement (target model; commit deferred, v1 is display-only)
- **v1 posts nothing.** The app shows a proposed net settlement as a preview only. In v1, claim instances complete only by payments or forgiveness.
- **Target model:** a single net-settlement event, one half per entity paired by its own recipe-instance id, can complete **several** Open claim instances at once. For each instance it adds that instance's missing expected row, funded by cash and/or by offsetting claims in the other direction (what A owes B covers part of what B owes A). The offset portion posts Dr AP / <other entity>, Cr AR / <other entity> in each entity's books, with no clearing account; any cash portion is an ordinary payment line. Each completed instance gets `obligation_settlements` rows of kind `payment` (cash) or `offset`. INV-021 to INV-023 apply unchanged.

_Synthetic example_ (target model; preview only in v1): instance R1, Doug owes Household 100; instance R2, Household owes Doug 40. One net-settlement event: 40 of R1 is offset against R2 (Dr AP / Cr AR in each entity, kind `offset`) and Doug pays 60 cash (kind `payment`). R1 and R2 both net to zero and can be marked Completed.

### 5. Black-box accounts: expense-like booking (Doug 2026-11-28, 9:10pm; supersedes the earlier relays of decision D)
- Black-box accounts keep ADR 0005's **expense-like booking**. A black-box account has no tracking asset and no ledger account of its own; it always reads zero.
- Money sent into a black-box account posts to **Black-box outflow**, an expense-type Category: Dr Black-box outflow / Cr transparent account.
- Money coming back posts to **Black-box inflow**, its own Category that offsets Black-box outflow: Dr transparent account / Cr Black-box inflow. It behaves like an offset but is **not** a Contra-expense; that term stays reserved for refunds, rebates and statement credits.
- Both are their own categories and are **reported separately from regular spending** (decided). Every event balances under INV-001 with these categories as the non-cash leg.
- "Transfer" keeps its meaning: a movement between two transparent accounts within one entity. A movement to or from a black-box account is not a transfer.
- _Synthetic_: Checking A sends 200 to Cash (black box) on day 4: Dr Black-box outflow 200 / Cr Checking A 200. 50 comes back on day 20: Dr Checking A 50 / Cr Black-box inflow 50. Cash reads 0 throughout.

## Consequences
- No new recipe-check status and no change to `event_counterpart_expectations`.
- Two new expense or asset categories per contributing pair (Household contribution, Investment in Dragonfly). Both are ordinary ledger accounts (ADR 0008).
- The UX shows both halves of any cross-entity recipe in its journal preview, and only one entity's pair for a contribution.
- `obligation_settlements` keeps its event-level link (no posting-level link). The `offset` kind is added with the deferred net-settlement commit; v1 needs only `payment` and `forgiveness`. A Completed mark for claim instances is new (§4).
- The Open reimbursements panel lists Open claim instances (§4) and needs an instance age and a ~3-month review prompt whose default action is reimburse; forgiveness is a secondary manual option that pre-fills the category by direction and, from Dragonfly, offers options (a) and (b) (§3). INV-024 blocks distributions above basis.
- New categories: Owner distributions (equity, Dragonfly), Household gift (non-deductible expense, Household), Gift received — Household (non-taxable income, Doug), and Black-box outflow / Black-box inflow per entity (§5).

## Open questions for Doug
Only one, reversible and not a blocker:
1. **Owner-share source.** Option (b) matches the forgiven balance per ownership share, but the docs do not define Dragonfly's owners or their shares. Where the shares are recorded (for example an entity setting in the registry, or derived from Owner contributions) is open; until then option (b) asks the reviewer for the matching amounts.

Decided and removed: the posting-level claim link (dropped; the link stays event- and instance-level) and the `offset` kind (decided, deferred with the net-settlement commit).

## Alternatives considered
- **Contributions as cross-entity recipes with equity or expense lines as intercompany.** Rejected: it widens the ADR 0004 intercompany definition and the recipe check for no gain, since nothing is owed back.
- **Household contributions as equity or contra-expense.** Considered by Doug; rejected. Household keeps non-taxable income.
- **Net settlement through a clearing account.** Rejected: an AP-against-AR offset balances on its own, and a clearing account would add a residual to police.
