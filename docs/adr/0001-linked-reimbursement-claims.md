# ADR 0001: Reimbursements are claims linked to specific purchases

Status: Proposed (revised 2026-11-20 after Eng Leads review; amended 2026-11-28 by ADR 0013)

## Context
Doug pays for things on behalf of other entities and parties (Dragonfly, Acme Corp, others). In Monarch he faked this with e-* tags and watched a running balance return to zero. That shows whether he is repaid in total, not which purchases were repaid.

## Decision
- Every expense paid on behalf of another entity or party creates a **reimbursement claim**: a v0.2 `obligation` (no new table) in a receivable/payable ledger account, linked to the specific purchase posting(s) (ADR 0008: no allocations table).
- A reimbursement payment settles one or more linked claims. **Partial settlement is allowed**; the remainder stays open until paid or **forgiven/written off**.
- When forgiving, the user chooses the treatment (gift, capital contribution, etc.) at decision time; the system does not fix it.
- **One pattern for everything**: Acme Corp, Dragonfly, any party or entity.
- The receivable balance equals Monarch's running e-* balance (named month-1 acceptance check), but every dollar is traceable to a purchase.
- e-* tags are import hints for the Monarch adapter only.
- Across two entities (see ADR 0004), each side holds its own claim; a partial settlement or forgiveness must be mirrored on the counterpart side as its own cross-entity recipe: two halves, written by the application and linked by a recipe-instance id (ADR 0004, rewritten 2026-11-26).

## Validator must reject
Settlement above the open claim amount; forgiving an already-settled claim; settling a voided claim.

## Consequences
Claims are linked at review time (more structure than a running balance). Enables aging, write-offs and "what's still owed" per purchase. Matching is a recipe concern (ADR 0006).

## Amendment (2026-11-28, Doug): owner contribution and net settlement (ADR 0013)
- Forgiving a claim as a **capital contribution** is an **Owner contribution** (GLOSSARY). Household debits Investment in Dragonfly and Dragonfly credits Owner contributions (equity); both sides close the claim on AR/AP, so it stays a cross-entity recipe (ADR 0013 §2).
- A claim may also be settled by a **net settlement** offset (Dr AP, Cr AR, no cash, no clearing account; ADR 0013 §3).
- Every AR/AP posting carries the amount it applies to one specific claim and links to that claim, including payments out of AP (INV-021). A completed net settlement leaves each entity's AR/AP with that counterparty at zero per currency (INV-022). No residual carries from month to month disconnected from its claim (INV-023).
- Settlement matches entity to entity: a reimbursement deposit into any account of the owed entity may settle the claim (UX brief R-05); this is a recipe match hint (ADR 0006), not a kernel rule.
