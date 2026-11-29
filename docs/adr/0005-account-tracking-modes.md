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

## Amendment (2026-11-28, Doug): black-box categories; dividends
- The expense-like booking above stands (Doug, 2026-11-28, 9:10pm, superseding the earlier relays the same day). A black-box account has no tracking asset; it always reads zero.
- Money into a black-box account posts to **Black-box outflow** (an expense-type Category; "investment contribution" is a leaf under it). Money coming back posts to **Black-box inflow**, its own Category that offsets Black-box outflow. Black-box inflow is not labeled Contra-expense, which stays reserved for refunds, rebates and statement credits. Both are reported separately from regular spending (ADR 0013 §5).
- **Transfer** = a movement between two transparent accounts within one entity. A black-box movement is not a transfer.
- An untracked loan paid off whole (UX brief R-20) is a real expense, not a black-box outflow, and keeps its expense category.
- **Taxable brokerage dividends stay deferred** (Consequences above, unchanged). Month-1 dividends and interest in tax-advantaged accounts post Dr account (book basis) / Cr investment income on the event's effective date.
