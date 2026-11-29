# ADR 0008: Kernel is pure double-entry; categories are income/expense ledger accounts

Status: Accepted (2026-11-22, Doug; amended 2026-11-26, Doug; non-taxable flag 2026-11-28)
Amended: 2026-11-29 (owner): ledger kind `other_asset`, also for gift cards.

## Context
Spec v0.2 split the books in two: balance-sheet lines lived in `journal_postings`, while income and expense lived in a separate `allocations` table keyed to a `categories` tree. A purchase therefore never appeared in the journal as "debit expense, credit card liability", and the balance (Assets = Liabilities + Equity + Income - Expenses) could not be proved from postings alone. Doug expected ordinary double-entry in the kernel.

## Decision
The 2026-11-26 amendment below replaces the same-entity wording in the category, leaf-rule and INV-001 bullets. Where they differ, the amendment wins.

- Every ledger account has exactly one **account type**: asset, liability, equity, income, or expense (`ledger_accounts.account_type`, CHECK-constrained). Engine sub-kinds (cash, card, receivable, payable, clearing, opening equity, category) stay in `kind`.
- **Categories are income/expense ledger accounts.** They are per entity, hierarchical through `parent_id` (same entity, same type), and only leaf accounts receive postings. The `categories` table is removed.
- **Income and expense amounts are ordinary journal postings.** The `allocations` table is removed. A card purchase is a debit to a leaf expense account and a credit to the card's liability account.
- **Contra amounts** (refunds, rebates, card-perk statement credits, discounts) are opposite-side postings to the original income/expense account, so they reduce that category and are never income (GAAP; MAP decision 2026-11-19). No separate contra type.
- Tags attach to postings (`posting_tags`, replacing `allocation_tags`); `refund_links` link a refund posting to purchase posting(s).
- The leaf/same-entity rule moves from the allocation trigger to postings: a posting to an income/expense account must use a leaf account of the posting's entity.
- **Kernel invariant (INV-001, strengthened):** for every accounting event, sum(debits) = sum(credits) per (entity, currency) within `journal_postings` alone. The trial balance and A = L + Eq + (I - X) close from that one table.
- Unchanged: settlement exclusivity on posting lines (ADR 0006), per-entity databases (ADR 0004), and valuation snapshots outside the journal on non-cash assets only (ADR 0005).

## Consequences
- One table answers both "what happened to the bank/card" and "what did we spend on groceries"; P&L and balance sheet are views over postings.
- Category edits are ledger-account edits. Moving history between categories is a correction (reversal plus repost, ADR 0002), not a relabel. Re-parenting a category whose leaf has postings needs a migration rule (deferred).
- Schema delta against v0.2: drop `categories`, `allocations`, `allocation_tags`, `allocation_category_valid`; add `account_type`, `parent_id`, `posting_tags`, `posting_category_leaf`; repoint `refund_links`.

## Alternatives considered
- **Keep the v0.2 allocations model** (balance-sheet postings plus a separate P&L allocations table). Rejected: two sources of truth, and the balance cannot be proved from postings alone, so the kernel's central invariant would depend on cross-table reconciliation.
- **Categories as tags or metadata on postings to one generic expense account.** Rejected: category totals would not be ledger balances, and leaf/ownership rules would live outside the kernel.

## Amendment (2026-11-26, Doug): drop row-level entity_id
This follows ADR 0004's 2026-11-26 amendment: one database is one entity, so ledger accounts and postings carry no `entity_id`.

- **Categories:** still per entity, because each database is one entity. They are hierarchical through `parent_id` with the **same type** only. The "same entity" parent check is removed.
- **The leaf/same-entity rule becomes leaf-only.** A posting to an income/expense account must use a leaf account. There is no posting-entity check, because every ledger account in the database is the entity's.
- **INV-001:** for every accounting event, sum(debits) = sum(credits) **per currency** within `journal_postings` alone. The trial balance and A = L + Eq + (I - X) close per currency from that one table.
- **Schema:** this removes `ledger_accounts.entity_id`, `journal_postings.entity_id`, their foreign keys to `entity`, the `journal_postings_entity_valid` trigger and the entity term in `ledger_accounts_parent_valid`. `commits_seal`, the clearing-residual check, `trial_balance` and `doctor_unbalanced_events` group by currency without `entity_id`.

## Amendment (2026-11-28, Doug): home of the non-taxable flag
- Tax treatment (non-taxable income such as Household contributions or a Non-taxable fringe benefit; non-deductible expense such as the contributor's Household contribution) is **category metadata in the recipes context's category registry**. The **black-box** marker on Black-box outflow and Black-box inflow (ADR 0013 §5), which reports them separately from regular spending, lives in the same place. It is not a sixth Account type and not a kernel column, and the kernel never reads it. Its storage is specified when the registry is built.
- The fringe-benefit gross-up stays as decided: compensation plus an equal expense or transfer, one balanced pair inside the earner's own books (INV-001).

## Amendment (2026-11-29, owner, PR 91): ledger kind `other_asset`
- New asset sub-kind `other_asset`, which may back a financial account. Financial kinds `other_asset` and `gift_card` map to it and only to it.
- `fixed_asset` now backs `real_estate` and `vehicle` only (ADR 0005 amendment 2026-11-29). `cash` no longer backs `other_asset` or `gift_card`.
- Mapping (financial kind → ledger kind): checking, savings, cash, store_credit → `cash`; credit_card → `card`; loan, other_liability → `loan`; brokerage, retirement, hsa → `investment`; real_estate, vehicle → `fixed_asset`; gift_card, other_asset → `other_asset`.
- Schema migration 2 (`docs/schema-v2-migration-2.sql`) rebuilds `ledger_accounts` to widen its CHECKs; rows are copied unchanged. A migration-1 ledger account that backed a `gift_card` account with `cash`, or an `other_asset` account with `cash` or `fixed_asset` stays as it is.
