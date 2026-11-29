# ADR 0005: Accounts have a tracking mode; non-cash asset accounts use valuation snapshots

Status: Proposed (revised 2026-11-20; amended 2026-11-28)

## Context
Some destinations (HSA, 401k, brokerage) can be tracked in full or treated as a sink.

## Decision
- A financial account is **transparent** (balance tracked; money in and out are transfers) or **black box** (money sent there is booked expense-like, e.g. "investment contribution"). Both are supported; the mode is chosen at account creation.
- Retirement deferrals (pre-tax 401k, Roth 401k, HSA) are transfers into transparent accounts of `investment` kind. Month 1: HSA is transparent.
- Investment accounts are owned by an entity, not entities themselves.
- **No gain/loss posting.** Market value is recorded as point-in-time **valuation snapshots** when available and compared against book basis (contributions + dividends - withdrawals). Unrealized gain/loss is computed for display, never journaled; only realized events are transactions. Valuation snapshots are allowed on non-cash asset accounts (investments, real estate such as the primary residence and rental, vehicles), where book basis is cost plus improvements or contributions. They are never allowed on cash, card, or loan/liability accounts, so those balance checks (INV-011) stay meaningful (widened from investment-only 2026-11-21).
- Switching modes later is a wizard that only appends commits (ADR 0002). **Deferred past month 1.**

## Consequences
Removes the risk of a plug absorbing unresolved expected items. Pre-tax vs Roth sub-accounts, holdings detail and taxable brokerage dividends are deferred.

## Amendment (2026-11-28, Doug): transfers, transfer-in and transfer-out; black-box accounts have no value; dividends
- **Transfer** = a movement between two transparent accounts within one entity.
- **A black-box account has no value at any time**; it always reads zero. There is no tracking asset and no ledger account for it (this corrects the first relay of this amendment). Money moving into it is a **transfer-out** cash flow and money coming back is a **transfer-in**, both recorded on the transparent account's side only. The treatment is symmetric.
- The balancing leg is a nominal flow category, not an asset: Dr **Transfers out (black-box)** (expense type) / Cr transparent account, or Dr transparent account / Cr **Transfers in (black-box)** (income type). Both carry the black-box flow flag and are excluded from income and expense totals (ADR 0013 §5). This refines "booked expense-like, e.g. investment contribution" above: that category becomes a leaf of Transfers out (black-box). A black-box inflow is not income and not contra-expense.
- An untracked loan paid off whole (UX brief R-20) is a real expense, not a black-box flow, and keeps its expense category.
- **Taxable brokerage dividends stay deferred** (Consequences above, unchanged). Month-1 dividends and interest in tax-advantaged accounts post Dr account (book basis) / Cr investment income on the event's effective date.
