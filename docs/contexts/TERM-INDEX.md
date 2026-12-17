# Term-to-context index

**Status:** Accepted with [ADR 0016](../adr/0016-source-evidence-context-docs-first.md). Definitions stay in [GLOSSARY.md](../../GLOSSARY.md), one per term. This index says which context owns each term, so a change loads one context page and only the glossary entries it needs. ADR 0010 decided item 3 (move definitions into the context pages after U22) is unchanged and not done here. This index is what `GLOSSARY.md` would keep after that move.

Context pages: [ledger-core](ledger-core/INTERFACE.md), [observation-import](observation-import/INTERFACE.md), [settlement](settlement/INTERFACE.md), [recipes](recipes/INTERFACE.md), [doctor](doctor/INTERFACE.md), [source-evidence](source-evidence/INTERFACE.md), [read-models](read-models/INTERFACE.md). Other contexts are in [bounded-contexts.md §3](../design/bounded-contexts.md) and get a page when their first unit is briefed.

## Owned terms per context, against the split trigger

The ADR 0010 trigger is **more than 25 owned terms** or too many independent concepts for one change. Counts are glossary entries, excluding retired entries, aliases and the parts of Dates. Measured on the glossary in this PR.

| Context | Owned terms | Over 25? |
|---|---:|---|
| shared kernel | 6 | no |
| ledger-core | 20 | no |
| observation-import | 12 | no |
| source-evidence | 8 | no |
| doctor | 1 | no |
| settlement and reconciliation | 7 | no |
| recipes and matching | 25 | no |
| cross-entity recipes | 9 | no |
| FX | 9 | no |
| application shell | 3 | no |
| read models | 5 | no |
| UI | 1 | no |

Observed before this PR: observation-import listed 8 terms yet carried the statement, opening, coverage, heading, paystub and surface concepts too, so the term count understated its load (ADR 0016). Ledger-core grew by four chain terms and now carries the highest count. Slice 12 adds Amazon order evidence and Inferred charge to observation-import (computed on read from stored evidence, like the Hint join) and Leg collapse to recipes, which is now at the trigger; Item rule and Uniform split are aliases inside Saved rule and Leg collapse, so they are not counted.

The ADR 0013 reimbursement slice keeps recipes and matching at 25 by splitting, not growing it: its four new terms (Inter-entity accounts, Cross-entity charge, Reimbursement settlement, Half spec) are owned by the cross-entity recipes context (bounded-contexts §3.5), which already owns claim instances and halves. Due-from / Due-to account is an alias inside Inter-entity accounts and is not counted.

## Index

Retired entries are kept so old references resolve.

| Term | Context | Note |
|---|---|---|
| Account currency | fx |  |
| Account type | ledger-core |  |
| Accounting entity | shared |  |
| Allocation | recipes | Retired 2026-11-22. |
| Append-only journal | shared |  |
| Balance mismatch (7-day adjacency) | ledger-core | New. An account issue. |
| Black-box outflow / Black-box inflow | recipes | Category metadata and recipe shape. |
| Book basis | ledger-core |  |
| Case | ui | UI only. |
| Category | ledger-core |  |
| ChangeSet | recipes | Plain commit value. Not a database row. |
| Commit | shared | Correct is reversal plus replacement, then dissolve and regroup, in one commit. |
| Context participant | ledger-core | The `stage` / `validate` hook (KIS §3.14). |
| Contra-expense | ledger-core | The posting pattern. |
| Counterpart entity id | cross-entity |  |
| Counterpart expectation | cross-entity | Table lives in the kernel database; the rule is cross-entity. |
| Coverage gap | ledger-core | New. Computed on read. |
| Current Period vs. YTD | source-evidence | New. |
| Date offset | settlement | Part of Dates; used in reconciliation. |
| Dates | shared | One entry. Its parts (Effective date, Occurred date, Posted date, Recorded-at, Date offset) have their own rows. |
| Derived opening | ledger-core | New. Code: `v2/chain.rs`. |
| Derived rate | fx |  |
| Effective balance | fx |  |
| Effective date | shared | Part of Dates. |
| Entity id | shared |  |
| Entity tag | recipes | A hint from adapters and recipes; tags themselves are shell. |
| Evidence | observation-import | Stored bytes and links. The document before handoff is Source evidence. |
| Evidence (file) link | observation-import | `evidence_links`. |
| Expected movement | settlement |  |
| Extracted statement | source-evidence | New. The statement JSON contract. |
| Feed | observation-import | The `feeds` row. A feed adapter or document reader is not this term. |
| Hint feed | observation-import | New. Role is `hint_feed_id` in `accounts.toml`, not a kernel column. |
| Hint join | observation-import | Computed on read in `v2/contexts/import.rs`. Not stored. |
| Split hint | observation-import | New. Computed on read with the Hint join (`match_splits` in `v2/contexts/import.rs`). Not stored. The review gate key declares one under a group's `"splits"`. |
| Explicit hint mapping | observation-import | New. `monarch_account` (with optional institution and kind) on a `[[hint_account]]` row in `accounts.toml`; resolved in `ya_app::hints` before the last 4. |
| Fixed asset | ledger-core | Ledger kind. |
| FX Clearing account | fx |  |
| FX group | fx |  |
| Heading map (map / ignore) | source-evidence | New. Storage of ignored headings is shell. |
| Health check | doctor | Per-database `doctor` level. The recipe-check half is cross-entity. |
| Household contributions | recipes | Single-entity recipe. |
| Household gift / Gift received — Household | recipes |  |
| In-flight item | settlement |  |
| Income | ledger-core |  |
| Intercompany account; half amount | cross-entity |  |
| Inter-entity accounts | cross-entity | New (ADR 0013 slice). Due from / Due to <Name> per entity pair; saved in recipe_defaults (recipe cross_entity) or found by name; unresolved refuses. Alias Due-from / Due-to account. |
| Cross-entity charge | cross-entity | New (ADR 0013 slice). cross_entity_charge: a line paid for another entity; a half in each entity opens a claim. |
| Reimbursement settlement | cross-entity | New (ADR 0013 slice). cross_entity_settlement: pays shared Open claims oldest first; a half in each entity. |
| Half spec | cross-entity | New (ADR 0013 slice). Evidence with the paying half; writes a missing other half. |
| Interpreted sub-state | read-models | Draft, Needs answer, Blocked, Ready. Not a new Review state. |
| Investment income | recipes |  |
| Label map | source-evidence | New. |
| Ledger account | ledger-core |  |
| Line | ledger-core | Alias of Posting. |
| Logical category vs. category ledger account | fx |  |
| Match hint | recipes |  |
| Minor units | shared |  |
| Net exchanged | fx | The report-only meaning sits with read-models. |
| Net settlement | cross-entity | Display-only in v1. |
| Non-taxable flag | recipes | Category metadata. |
| Non-taxable fringe benefit | recipes |  |
| Observation | observation-import |  |
| Observation link | observation-import | `posting_observations`. |
| Occurred date | shared | Part of Dates. Observation import stores it and does not own it. |
| Origin | observation-import | Derived from live observation links. |
| Other asset | ledger-core | Ledger kind. |
| Owner contributions | recipes | Single-entity recipe. |
| Owner distributions | recipes |  |
| Party | ledger-core |  |
| Party id | ledger-core |  |
| Pass-through service | source-evidence | Moved from observation-import (ADR 0016): the statement reader detects it. |
| Paystub evidence | source-evidence | New. Own store, not an entity database. |
| Posted date | shared | Part of Dates. Observation import stores it and does not own it (was listed there until ADR 0016). |
| Posting | ledger-core | Same as Line. |
| Rate plausibility check | fx |  |
| Realized exchange gain/loss | fx |  |
| Recipe id | recipes | Two meanings; the recipe code is this context. |
| Recipe slot | recipes | A role on a recipe contract. Draft members are those slots. |
| Recipe instance | cross-entity | Open / Completed claim instances. |
| Recorded-at | shared | Part of Dates. |
| Refund link | recipes | `refund_links`, INV-015 cap. |
| Registry | shell |  |
| Reimbursement claim | settlement | Claim rules INV-021 to INV-023. |
| Review state | read-models | Derived per line. Unreviewed splits into Suggested and Unassigned. Voided stays on the strip and is not a state. |
| Settlement group | settlement | Draft, reconcile, dissolve. Code: `v2/settlement.rs`. |
| Settlement kinds | settlement | `payment`, `forgiveness`; `offset` deferred. |
| Source evidence | source-evidence | New (ADR 0016). |
| Statement chain | ledger-core | New. Code: `v2/chain.rs`. |
| Superseded | ledger-core | `superseded_by`, set once. |
| Tag | shell | `tags`, `posting_tags`. |
| Tracking mode | ledger-core | Black-box account folded in. |
| Transaction date vs. posting date | shared | Retired 2026-11-28; merged into Dates. |
| Transfer | recipes |  |
| Unmapped heading | source-evidence | New. |
| Unrealized gain/loss | ledger-core | Moved from FX 2026-11-28. |
| Valuation snapshot | ledger-core |  |
| Visibility | shell | Viewer-relative presentation (ADR 0003). |
| Void | observation-import | Tombstone with reason. The review command voids Unreviewed or Interpreted and drops a draft member. Restore writes nothing until U42. |
| Tier (T1-T4) | read-models | New (slice 7). Evidence level of a suggestion from declared Match hints and saved rules; the review page shows it. |
| Commit run | read-models | New (slice 7). Select T1/T2 simple groups, read a summary, then Commit N; each group is its own commit. |
| Review gate | read-models | New (slice 9). ya review-gate: G0 to G8 against a counts-only ya-review-key/1 key; prints counts, key group ids and failure classes only. G5 checks cross-entity halves are paired (ADR 0013). |
| Recipe default | recipes | New (slice 7c). Saved per-entity choice for a recipe resolution field, such as a paycheck deferral account. |
| Resolution override | recipes | New (slice 7c). Review-page pick for an ambiguous resolution field before Commit; may be saved as the Recipe default. |
| Mortgage statement | observation-import | New (slice 11; PDF parsing for PHH & Mr. Cooper added). Evidence (media type application/vnd.ya.mortgage-statement) linked to one bank debit; parsed by ya_app::mortgage and ya_app::mortgage_pdf. |
| Leg (mortgage payment) | recipes | New (slice 11). One debit line of mortgage_payment; legs sum exactly to the debit. |
| Leg source | recipes | New (slice 11). override, evidence, monarch_hint, anticipated, in rank order. |
| Escrow disbursement | recipes | New (slice 11b). Paid out of escrow per the statement; its own balanced entry (expense debit, escrow asset credit) committed with the payment; marker evidence makes it post once. |
| Escrow asset account | recipes | New (slice 11b). The loan's Other asset account named for escrow: the default for the escrow leg and the disbursement credit. |
| Amazon order evidence | observation-import | New (slice 12). The Amazon Request Your Data export stored as evidence (media types application/vnd.ya.amazon-*+csv); parsed by ya_app::amazon. Refund Details is part of it. |
| Inferred charge | observation-import | New (slice 12). One shipment (Order ID + Ship Date) of the export; matched 1:1, n:1 or 1:n to Amazon card lines with a bounded search; ties refused. Computed on read. |
| Leg collapse | recipes | New (slice 12). Items sharing category and entity are one leg of amazon_order; alias Uniform split for a split whose legs all share them (never undeclared_split). |
| Item rule | recipes | New (slice 12). Alias inside Saved rule: ASIN, product regex, seller or department to entity and category, in registry.sqlite amazon_item_rules. |
| Anticipated leg | recipes | New (slice 11). From the loan's last statement, the remainder on principal; unresolved, never commits as is. |
| Saved rule | recipes | New (slice 8). Made from a committed group: recipe type, account, account + description regex or account-pair scope, category effect, hit count. Only pre-fills; never commits. When rules at the winning scope disagree the category picker lists their categories first (no pre-selection). |
| Description regex | recipes | New (slice 8b). Optional condition of a Saved rule: a validated, case-insensitive, linear-time regex matched in memory against the normalized description. Only the pattern is stored; never the text. |
| Worklist | read-models | Hint-feed and corroborating observations are not rows. Voided rows stay so the strip sums. |
| Write-off | settlement | Booking by direction is a cross-entity recipe shape. |

## Rules

- Each term keeps one definition, in GLOSSARY.md. A context page lists owned terms by name.
- A new term needs a row here in the same PR.
- Keep the shared kernel under about 10 terms. Anything added there costs every context.
- A term used by a context but owned by another is a dependency, not a second definition.
