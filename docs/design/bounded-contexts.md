# Bounded contexts and context map

**Status:** Accepted with [ADR 0010](../adr/0010-bounded-contexts-small-agent-context.md) (Doug, 2026-11-26). Amended by [ADR 0011](../adr/0011-kernel-stages-only-events-and-lines.md) (Doug, 2026-11-26): the kernel stages only events and their lines; observation import, evidence, refund links and tags are context-owned (§3.1, §3.2, §3.4, §3.8, §4, §6.2). Amended by [ADR 0016](../adr/0016-source-evidence-context-docs-first.md) (Doug, 2026-12-04): a source-evidence context is carved out of observation import (§3.11, §3.2), and the interface pages exist under [`docs/contexts/`](../contexts/TERM-INDEX.md). Docs only. The normative sources are unchanged: [`KERNEL_INTERFACE_SPEC.md`](../KERNEL_INTERFACE_SPEC.md) ("KIS"), [`SPEC-v2-delta.md`](../SPEC-v2-delta.md) ("delta"), [`schema-v2.sql`](../schema-v2.sql), the ADRs, and [`GLOSSARY.md`](../../GLOSSARY.md). This page proposes how to cut them. It does not restate their rules.

**Principle (Doug, 2026-11-26):** smaller context = smarter agent work. When the glossary terms and independent concepts needed for a change get numerous, split the design with DDD into bounded contexts with small interfaces. An interface should be understandable without its implementation.

## 1. How to read this page

- §2 measures what a contributor loads today for each upcoming unit.
- §3 proposes the contexts, with each one's interface and load list.
- §4 is the context map. §5 covers split now versus later. §6 covers doctor. §7 is the first step. §8 lists what Doug decided.

Word counts come from `wc -w` on `main` at `24dee26`. Token figures are **estimates**. They use a rough rule of about 1.3 tokens per English word, and more for SQL. They were not measured.

## 2. Context-size audit

### 2.1 Document sizes (`main` at `24dee26`)

| Document | Lines | Words | Note |
|---|---:|---:|---|
| `docs/KERNEL_INTERFACE_SPEC.md` (v2 kernel) | 760 | 13,177 | 8,602 words at #25 (2026-11-25). §3.9 has 922 words, §4.1 913, §4.3 964, and §0 to §1 about 800 words of authority and scope recap. |
| `docs/schema-v2.sql` | 1,030 | 10,188 | 36 tables, 11 views |
| `docs/SPEC.md` (v0.2 base) | 447 | 4,901 | Superseded in part by the delta |
| `docs/adr/0009` FX Clearing | 232 | 4,575 | Larger than ADRs 0001–0003 and 0005–0008 together (3,145 words) |
| `docs/SPEC-v2-delta.md` | 223 | 4,276 | |
| `docs/MONTH1_IMPLEMENTATION_PLAN.md` | 187 | 4,285 | |
| `accounting-core/docs/KERNEL_INTERFACE_SPEC.md` (v1, legacy) | 756 | 4,832 | Same file name as the v2 spec, which is a mis-load risk |
| `GLOSSARY.md` | 204 | 2,947 | 57 entries. 773 words on 2026-11-20, 1,250 before #32, 2,211 after #32, 2,947 after #33. |
| `docs/design/MAP.md` | 106 | 2,664 | |
| `docs/adr/0004` cross-entity | 137 | 2,394 | 271 words before 2026-11-26 |
| `docs/adr/0007` layering | 63 | 1,055 | Three amendments stacked on the decision |
| ADRs 0001, 0002, 0003, 0005, 0006, 0008 | | 285 / 449 / 246 / 232 / 240 / 638 | |

The full normative set is about 48,000 words. That is about 65,000 tokens or more by estimate, before code.

### 2.2 What each unit must load today

This table counts what a contributor has to read to make the change correctly. Unit definitions are from [`MONTH1_IMPLEMENTATION_PLAN.md`](../MONTH1_IMPLEMENTATION_PLAN.md) (merged in #29). "ADR 0009 FX" is the post-month-1 FX unit. The counts are a reviewer's reading, not tool output.

| Unit | Change | Glossary terms | ADRs | KIS §s | Delta §s | Schema tables/views | Today (est., words) | Scoped (est., words) |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| U17 (done, #31) | Typed accounts and parties | ~12 | 4 (0003, 0004, 0005, 0008) | ~6 (§1, §3.1, §3.3, §4.1, §4.3, §8.15) | 4 (§2.1, §2.2, §4, §10) | ~7 | 30,000+ | ~5,000 |
| U18 | Append-only events, ULID and clock | ~8 | 3 (0002, 0004, 0007) | ~10 (§2, §2.2, §3.2–§3.4, §3.9, §4.1, §4.3, §8.6, §8.15) | 3 (§3 commit protocol, §7, §10) | ~5 | 30,000+ | ~5,000 |
| U19 | Commit validator | ~10 | 5–6 (0001, 0002, 0004, 0006, 0008, 0007) | 20+ (§2–§2.2, §3.2–§3.11, §4.1–§4.3, §5, §8.3–§8.8) | 4 | 15+ | 35,000+ | ~12,000 |
| U20 | Kernel acceptance (AT-033, AT-034, property test) | ~5 | 1 (0002) | ~4 (§2, §3.4, §3.11, §7) | 1 (§11) | ~4 | 30,000+ | ~3,500 |
| U21 | `doctor` v1 | ~6 | 3 (0002, 0004, 0007) | ~7 (§3.12, §3.13, §4.2, §5, §8.9, §8.10, §8.13) | 1 (§4 enforcement) | ~7 (kernel_state, commits, 4 doctor views, evidence) | 30,000+ | ~3,000 |
| U21, full §3.12 plus recipe and FX checks | as planned by Backend | ~20 | 5 (adds 0004, 0009 in full) | ~9 | 2 | ~12 | 40,000+ | n/a; split it (§6) |
| U22 | Observation store | ~9 | 2–3 (0002, 0007) | ~5 (§2.2, §3.5, §3.6, §4.1 import rows, §8.7) | 2 (§2.5, §3.4) | ~8 | 30,000+ | ~4,000 |
| U31 | Recipe acceptance and cross-entity check | ~15 | 5 (0001, 0004, 0006, 0007, 0008) | ~6 (§3.7–§3.9, §8.9, §8.14, §8.15) | 2 (§2.6, §11) | ~10 | 35,000+ | ~6,000 |
| U37 | Month-1 UI on the real app | ~12 | 3 (0003, 0006, 0007) | 3–5 today (§3, §4, for codes), 0 if U36 publishes an API page | 0 | 2 views | 20,000+ plus prototype PRs #20, #21, #23 (2,800 to 3,600 lines each) | ~3,000 plus one prototype |
| ADR 0009 FX | Single-currency accounts and FX Clearing | ~14 (8 FX terms plus currency, category, half terms) | 5 (0002, 0004, 0007, 0008, 0009) | ~7 (§1, §3.3, §3.4, §3.9, §3.12, §4.1, §4.3) | 2 (§2.3, §6) | ~6 | 35,000+ | ~7,000 |

Notes:

- **"Today"** assumes the usual brief, which points at whole files: GLOSSARY, KIS, delta, the schema and the cited ADRs. A careful contributor reads less. A new subagent with no prior context usually reads more, because nothing tells it what to skip.
- **"Scoped"** is the cited §s, the owned glossary slice, and the touched schema tables. Example for U21: KIS §3.12 (586 words), §3.13 (682), §4.2 (217), §5 (389), §8.9 (98) and §8.13 (196) come to about 2,200 words. Adding a glossary slice and the doctor views gives about 3,000 words. That is roughly 10× less than loading the whole set.
- **U19 stays large** even when scoped. It is the one place where every kernel invariant meets. That is a reason to keep the validator a single kernel-core module, with per-context rule functions registered into it (§3, FX). It is not a reason to split the kernel.
- **U31's definition is stale.** "Recipe and outbox acceptance pass, `doctor` pairing check" predates the ADR 0004 rewrite (#32), which withdrew the outbox and moved pairing to the application recipe check. The rewritten row should read "recipe acceptance, application recipe check".
- **All units were found** in the plan (U17 to U22, U31 and U37). ADR 0009 is on `main` (#33). There is no GitHub issue per unit. Issues #9 and #10 cover FX and multi-currency reporting at the backlog level.

## 3. Candidate bounded contexts

Each context gets a one-page `docs/contexts/<name>/INTERFACE.md` (§7). Below is what that page would hold. Operation names are the ones already in KIS §3.

### 3.0 Shared kernel (a small shared vocabulary, not a context)

- **Types:** `Money { amount_minor: positive int, currency: ISO 4217 }`; `Ulid`; `Revision` (`expected_revision`, `seq`); `CommitId`; dates (`effective_date` is the source-document date when present, else the occurred date, and assigns the period; amended 2026-11-28); the error envelope `{ code, class: user|import|bugcheck, refs, ids }` (KIS §4).
- **Terms (about 6):** Minor units, Commit, Dates (effective date, occurred date, recorded-at; one GLOSSARY entry since 2026-11-28), Accounting entity, Entity id, Append-only journal.
- **Load:** KIS §2 (revision protocol) and the §4 preamble. Delta §3 (commit protocol).
- **Rule:** keep it under about 10 terms. Anything added here costs every context.

### 3.1 Ledger core (kernel)

- **Purpose:** one entity database's books: reference rows, events and postings, corrections, the commit seal, the numbered invariants that are not owned below, and the write freeze.
- **Interface:** `open(path, clock, ids)`, `begin_transaction(expected_revision)`, `append_event(event, postings)` (event and lines only, ADR 0011), `correct(target, replacement)`, `commit()`, `record_write_freeze` / `clear_write_freeze`, and the kernel half of a recipe write (§3.9: an event carrying `recipe_instance_id` and counterpart fields, where an identical retry is a no-op). It also exposes a **validator rule hook**, so a context can add a per-event commit rule without editing core rules (FX uses this), and the **context participant hook** (decided, ADR 0011 option (i); normative in KIS §3.14). Participants are registered at `open`. `stage(tx, kernel-staged ids, payload)` runs after each `append_event`/`correct`, and `validate(tx, staged set)` runs at `commit` before the seal. Both use a `ContextTx` scoped to the participant's own tables. Context link rows therefore commit in the kernel's transaction.
- **Errors:** `Unbalanced`, `InsufficientPostings`, `NonLeafCategory`, `CategoryParentInvalid`, `LedgerKindMismatch`, `CurrencyMismatch`, the reversal and supersede family, `StaleRevision`, `MissingExpectedRevision`, `WriteLocked`, `CommitSealed`, `IdempotencyConflict`, `InvalidShape` (closed token list), the §4.2 bugchecks.
- **Owns terms:** Posting, Ledger account, Account type, Category, Superseded, Party, Party id, Tracking mode (Black-box account folded in, 2026-11-28; cash only, 2026-11-29), Fixed asset, Other asset, Contra-expense, Income, Valuation snapshot, Book basis, Unrealized gain/loss (moved from FX, 2026-11-28), Context participant, and since ADR 0014 Derived opening, Statement chain, Balance mismatch, Coverage gap (20 in all; [TERM-INDEX](../contexts/TERM-INDEX.md)).
- **Statement chain review (ADR 0014, as merged):** `account_chain`, `sync_account_issues`, `resolve_account_issue` and the side tables `statement_movements` and `account_issues` live in the kernel crate (`v2/chain.rs`). Source evidence supplies the statement closing and the file's net movement. Chain review reads `statements` and `balance_assertions`, which §3.3 lists. It stays in ledger core. The settlement module (U26) does not take it.
- **Interface page:** [`docs/contexts/ledger-core/INTERFACE.md`](../contexts/ledger-core/INTERFACE.md).
- **Load:** KIS §1, §2, §3.1–§3.4, §3.9, §3.11, §3.13, §4, §5, §8.4–§8.8, §8.14, §8.15. Delta §3 and §4. ADRs 0002, 0003, 0005, 0008. Tables: `entity`, `commits`, `kernel_state`, `parties`, `party_aliases`, `reference_renames`, `recipes`, `financial_accounts`, `ledger_accounts`, `accounting_events`, `event_counterpart_expectations`, `journal_postings`, `valuation_snapshots`. (`tags`, `posting_tags` and `refund_links` left the kernel with ADR 0011.)
- **Must NOT need to know:** tags, observation/evidence/refund links (ADR 0011), feed formats, match hints, suggestion ranking, the registry, other entity databases, rate sources, viewer-relative presentation, or screens.
- **Units:** U17 (done), U18, U19, U20, U35 (core part). Pure correction and void checks are `v2/correction.rs` (`plan_correction`, `plan_void`, `plan_restore`). `correct_event` remains the writer.

### 3.2 Observation import and evidence (context in the same entity DB; ADR 0011; narrowed by ADR 0016)

- **Purpose:** the store of **already-keyed** observations, their revisions (ADR 0012), voids, links to kernel events and lines by id, and evidence bytes. It reads no file and knows no feed or document format. Extraction, the statement JSON contract, heading maps, opening and coverage inputs and paystub parsing moved to §3.11.
- **Interface:** `ensure_feed`, `import_observations(ImportBatch)` (insert, identical no-op, or revision append), `link_observation` through the participant payload, `void_observation(observation_id, reason)`, `put_evidence(bytes) -> hash`, `link_evidence(document_id, event_id | observation_id)`, `hint_join(hint_feed_ids, window_days)` (read-only; not stored), `review_command_facts` (read-only standings, event lines, group legs, and drafts for Correct and Void). Not kernel operations (ADR 0011). This context is a registered participant (KIS §3.14). Page: [`docs/contexts/observation-import/INTERFACE.md`](../contexts/observation-import/INTERFACE.md).
- **Why evidence bytes live here, not in the application:** `import_runs.document_id` references `evidence_documents`, and the hash and orphan checks were already U22's. User-attached receipts use the same `put_evidence` / `link_evidence`.
- **Errors:** `ImportConflict` (the unique-key race only), `CorroborationMismatch`, `VoidedObservation`, `ObservationAlreadyVoided`, `ObservationMismatch`, `ObservationDoubleConsumed`, `OrphanEvidence`, `EvidenceHashMismatch`.
- **Owns terms (9):** Observation, Feed, Hint feed, Hint join, Evidence, Void, Origin, observation link, evidence (file) link. **Posted date** was listed here; #88 merged it into the shared Dates entry, so it is stored here but owned by §3.0 (ADR 0016). Hint feed is the application's `hint_feed_id` in `accounts.toml`; this context stores no column for it. Hint join is computed on read in `v2/contexts/import.rs` and is not stored.
- **Inbound ACL:** every feed adapter or document reader hands over keyed rows only. The Monarch adapter (U23) is one. The statement path is the single handoff from §3.11. Monarch vocabulary (Reviewed, Pending, `Id`) and statement vocabulary (headings, sections, label roles) stop at that line.
- **Load:** KIS §2.2, §3.5, §3.6, §3.14, §8.7, §8.16. ADRs 0007, 0011, 0012. Delta §2.5 and §3.4. Tables: `feeds`, `import_runs`, `observations`, `observation_revisions`, `observation_voids`, `posting_observations`, `cross_check_accounts`, `evidence_objects`, `evidence_documents`, `evidence_deletions`, `evidence_links`.
- **Must NOT need to know:** recipes, settlement, Monarch CSV columns, statement JSON, headings, paystubs or FX.
- **Units:** U22, U23 (adapter), U24.

### 3.3 Settlement and reconciliation (kernel-hosted module)

This context is not in the original candidate list. It is listed because U26, U32, U33 and U35 form a coherent cluster with their own terms.

- **Purpose:** settlement groups (draft, reconcile, dissolve), obligations and reimbursement claims, balance assertions and statements.
- **Interface (built):** `draft_group`, `redraft_group`, `reconcile_group`, `dissolve_group`. The kernel is the only writer. Obligation open/settle/forgive and `assert_balance(account, date, balance_minor)` remain U32. Code: `v2/settlement.rs`. Commit checks: `v2/validator.rs`. Observation reads the validator needs stay in `v2/contexts/import.rs`.
- **Errors:** `DraftHasPostings`, `ReconciledGroupEmpty`, `NonzeroClearingResidual`, `PostingAlreadySettled`, `InvalidGroupTransition`, `SettlementPostingNotCurrent`, `DissolveWithoutReversal`, `DissolveWithoutRepost`, `LegsNotRegrouped`, `RecipeIncomplete`, `ClaimAccountMismatch`, `ClaimSettlementExceedsOpen`, `TransitiveInvalid`, `ClosedMonthViolation`, `StatementNotAgreed`.
- **Owns terms:** Settlement group, Reimbursement claim, Write-off, Expected movement, In-flight item, Date offset, and the claim rules INV-021 to INV-023 (ADR 0013 §4, 2026-11-28: event-level attribution, completion only at zero, no orphan residual), settlement kinds (`payment`, `forgiveness`; `offset` deferred), plus the ~3-month review prompt (default action: reimburse; forgiveness is a secondary manual option that pre-fills the category by direction).
- **Load:** KIS §3.7, §3.8, §3.10, §8.3, §8.8, §8.10–§8.12. Delta §2.6 and §6. ADRs 0001 and 0006. Tables: `settlement_*`, `obligation*`, `statements`, `balance_assertions`.
- **Must NOT need to know:** feed formats, the registry, or FX rates. FX Clearing rows are never settlement legs (ADR 0009).
- **Note:** Settlement groups (U26) are built: draft, reconcile, and dissolve, with the commit validator (U19) enforcing exclusivity, a zero clearing residual, and draft groups that never post. Slice 6 Correct dissolves a reconciled group and reconciles the replacement through those calls. A void drops a draft member with `redraft_group`, or dissolves the draft when nothing remains. Obligations, balance assertions, and the closed-month definition are not built (U32). The closed-month check is a seam the validator calls; the default reports nothing closed. Statement chain review (ADR 0014) still reads `statements` and `balance_assertions` from ledger core (§3.1). Interface page: [settlement](../contexts/settlement/INTERFACE.md).

### 3.4 Recipes and matching (layer 2, `accounting-recipes` crate)

- **Purpose:** turn observations into ChangeSets. Own match hints and suggestion ranking.
- **Interface (built for the slice 4 subset, plus Correct in slice 6):** `catalog`, `suggest`, the expand functions, `compile_paycheck`, `commit_recipe` / `stage_changeset`, and `commit_correction`. A ChangeSet holds the kernel part (events and lines) plus context parts (observation links, refund links), each handed to its owning context. `commit_recipe` and `commit_correction` are application operations a web screen, MCP tool, or CLI command calls; they do not know which one called them. `ya-app` `correct.rs` wraps Correct, Void, and Restore for those callers. Restore writes nothing until U42. Refund links are owned here (ADR 0008 shape, INV-015 cap; ADR 0011). Recipes are a registered participant (KIS §3.14): the refund-link payload is staged by `stage` in the kernel's transaction. Code: `accounting-recipes/src/v2/`. The stored transfer code is `transfer`. `card_payoff` is a specialization of that transfer. Paycheck lines share `settlement_groups.recipe_instance_id` and are not ADR 0004 halves. Interface page: [recipes](../contexts/recipes/INTERFACE.md).
- **Errors:** `UnknownRecipe`, `RefundShapeInvalid`, `RefundCapExceeded` (owned here, ADR 0011), and the kernel's codes passed through unchanged (`RecipeIncomplete` and others).
- **Owns terms:** Recipe code, Match hint, Entity tag (as a hint), refund link, Non-taxable fringe benefit, Investment income, Allocation (retired), ChangeSet, Recipe slot, and since 2026-11-28 (ADR 0013): Household contributions, Owner contributions, Owner distributions, Household gift, Transfer, Black-box outflow / Black-box inflow, and the Non-taxable flag and black-box marker (category metadata). Forgiveness bookings by direction (ADR 0013 §3) are recipe shapes here, written as cross-entity halves through §3.5. Contributions are single-entity recipes, one in each entity's books, so they never reach §3.5. `card_payoff` is a specialization of `transfer`.
- **Load:** ADRs 0006, 0007, 0008 and 0011. KIS §3.3, for the ChangeSet shape only. Table `refund_links`. The §4.1 code list. Delta §11 (acceptance tests).
- **Must NOT need to know:** triggers, §4.3 storage mapping, the freeze, other databases.
- **Units:** U25, U27, U28, U30.

### 3.5 Cross-entity recipes (layer 3, application)

- **Purpose:** write and correct the two halves of a cross-entity recipe instance. Run the recipe check across the registry.
- **Interface:** `write_instance(instance_id, half_a, half_b)` (ordered writes, retries are idempotent), `correct_instance(...)` (always both halves), and `recipe_check(registry) -> [status]`. Status is one of: ok, counterpart not visible, missing half, orphaned for 7 days, duplicate, mismatched counterpart, or mismatched amount (per currency).
- **Owns terms:** Recipe-instance id, Counterpart entity id, Counterpart expectation, Intercompany account and half amount, Open / Completed claim instances (ADR 0013 §4; this context writes the Completed mark), Net settlement (ADR 0013 §4a; display-only in v1, commit deferred), and the recipe-check half of "Health check". The intercompany definition stays receivable/payable only (not widened, 2026-11-28). This context runs INV-024 (no distribution above the receiver's Investment in Dragonfly basis) before writing either half.
- **Load:** ADR 0004. KIS §3.9 (the kernel's published language for one half), §8.9, §8.14, §8.15. The glossary "How these relate" paragraph. Tables: `accounting_events` (instance columns), `event_counterpart_expectations`, `entity`, `parties`.
- **Upstream:** ledger core (§3.9), recipes, and the registry in the application shell.
- **Must NOT need to know:** storage triggers, the commit seal internals, or FX rates. Under ADR 0009, cross-half FX is booked inside the converting side's own half, so this context sees only same-currency halves.
- **Units:** U29, U31.

### 3.6 FX (post-month-1; ADR 0009)

- **Purpose:** single-currency ledger accounts, the one FX Clearing account, derived rates, rate plausibility, and per-currency reporting of FX groups.
- **Interface, kernel side:** an account-currency rule and the FX Clearing shape rule, registered through the ledger core's validator rule hook, plus a `doctor_fx_clearing_shape` check. Errors: `CurrencyMismatch` (owned by core), and `InvalidShape` tokens `fx_clearing` and `account_currency`.
- **Interface, application side:** `derived_rate(event) -> exact rational, displayed to 7 places`; `RateSource` port `(pair, date) -> reference rate and tolerance | no reference | needs a person`; and `plausibility(groups) -> findings`, which are information or warning only and always exit 0.
- **Owns terms:** Account currency, Logical category vs. category ledger account, FX Clearing account, FX group, Derived rate, Effective balance, Net exchanged, Realized exchange gain/loss, Rate plausibility check. (Unrealized gain/loss moved to ledger core and FX translation dropped, 2026-11-28.)
- **Load:** ADR 0009, plus the ledger-core interface page. Delta §2.3 and §6.
- **Must NOT need to know:** the registry internals, rate providers (behind the port), settlement groups, or feed formats. Observation `original_amount_minor` is just a feed fact.
- **ACL:** `RateSource` is the anti-corruption layer toward any external rate data, including a person's gut check.

### 3.7 Doctor and checks

See §6. The kernel owns the runner and the finding shape. Contexts contribute checks. Page: [`docs/contexts/doctor/INTERFACE.md`](../contexts/doctor/INTERFACE.md).

### 3.8 Application shell: registry, CLI and JSON API (layer 3)

- **Purpose:** the per-login registry of entity databases, opening databases, sequencing doctor runs (on app open, after a cross-entity commit, before a backup), the CLI (U36), and the local JSON API that U37 consumes.
- **Interface:** `registry.resolve(entity_id | party_id) -> db handle | not visible`, CLI commands (`init`, `import`, `worklist`, `apply-recipe`, `group`, `assert`, `reconcile`, `correct`, `void`, `doctor`, `--json`), and the JSON API (one page, published by U36).
- **Owns terms:** Registry, Visibility (viewer-relative presentation, ADR 0003), and tags (`tags`, `posting_tags`, tag renames; ADR 0011). Recipes and adapters supply tag hints; the application stores tags against posting ids.
- **Must NOT need to know:** triggers, invariants, or storage mapping. It calls context interfaces.

### 3.9 Read models and reporting (downstream, conformist)

- **Purpose:** the register and worklist (U34), the trial balance, per-currency month-end, and FX group listings. Page: [`docs/contexts/read-models/INTERFACE.md`](../contexts/read-models/INTERFACE.md).
- **Owns terms:** Worklist, Review state (derived per line), Interpreted sub-state (Draft, Needs answer, Blocked, Ready), plus (from ADR 0009) the report-only meaning of Net exchanged.
- **Built:** the worklist strip (observation counts, Interpreted sub-states, settlement-group counts, as-of stamp) and `GET /e/{slug}/worklist.json`. `register_events` and `posting_origin` already exist. The register screen is the later review page (U37).
- **Load:** schema views `register_events`, `observation_review_state`, `posting_origin`, `trial_balance`, `account_balances`, `settlement_group_current`, and later `fx_clearing_groups`.

### 3.10 UI (U37)

- **Purpose:** screens over the JSON API.
- **Owns terms:** Case (the review view of one settlement group; verdict states are sub-states of Interpreted; 2026-11-28).
- **Load:** the JSON API page, and the prototype decisions in [MAP](MAP.md) and the month-1 plan. It does **not** load the KIS, the schema or the ADRs. Error codes reach it as codes plus messages, which the shell maps.

### 3.11 Source evidence and document ingest (ADR 0016)

- **Purpose:** turn source documents into validated, privacy-safe structured facts before anything is keyed: bank-statement PDFs and the extracted statement JSON, paystub PDFs, and later property-management PDFs and transaction CSVs. It writes no ledger rows. Page: [`docs/contexts/source-evidence/INTERFACE.md`](../contexts/source-evidence/INTERFACE.md).
- **Interface:** one handoff, `ExtractedStatement` (with an optional `EvidenceDocument`) to observations and evidence puts. In code it is `import_statement_sections` in `statement-adapter`: `ensure_feed` and `import_observations` (§3.2), the section's closing, then after the commit the file's net movement and `sync_account_issues` (§3.1). Also: scan and preview, account binding `(bank, kind, key)`, heading maps (`map_heading`, `ignore_heading`, unmapped-heading warnings, ADR 0014 §8), and the paystub parser, label map and `PaycheckGrossToNet` (ADR 0015). Paystubs do not take the handoff: they stay in their own append-only store, outside every entity database, until U28.
- **Not exercised on main:** `ImportBatch.document_id` is `None` for statement imports, and nothing calls `put_evidence` for a statement PDF. `EvidenceDocument` is the reserved shape.
- **Owns terms (8):** Source evidence, Extracted statement, Heading map, Unmapped heading, Pass-through service (moved from §3.2), Paystub evidence, Label map, Current Period vs. YTD.
- **Code today:** `tools/bankstmt`, crates `statement-adapter` and `paystub-adapter`, and the application-shell files named on the page. The `statement-adapter` crate also holds the handoff, so the seam is a doc seam first. No crate split (ADR 0016).
- **Load:** ADR 0014 §1 and §8, ADR 0015, ADR 0012 "Statement feed (U45)", `tools/bankstmt/docs/output-contract.md`.
- **Must NOT need to know:** observation storage internals, kernel schema, openings and chain rules, recipes (until U28), settlement, FX, screens.
- **Units:** U45, U46, U47, U48, U49 (built); U50 and the U28 compiler (not built). See the plan.

## 4. Context map

```text
                     Shared kernel: Money, Ulid, Revision/Commit, dates, error envelope
                                         |
   [Monarch adapter] --ACL--> [Observation import & evidence] --links by event/line id (ADR 0011)--+
   [Source evidence: statements, paystubs] --ONE handoff--> [Observation import] and --closing, movement--> [Ledger core: chain review]
   [Application: tags] --------------------------------------links by line id------------------+
   [Recipes: refund links] ----------------------------------links by line id------------------+
                                                                                                v
   [Recipes & matching] --ChangeSet (customer/supplier)-->  [LEDGER CORE]  <--rule hook-- [FX kernel rules]
            ^                                                 ^      ^ (published language: KIS §3.9)
            |                                                 |      |
   [Cross-entity recipes] --uses--> [Application shell: registry, CLI, JSON API] --open host--> [UI]
            |                                                 |
            +-- recipe check ----+                            +-- runs --> [Doctor runner (kernel-owned)]
                                 v                                          ^ checks contributed by each context
                       [Read models & reporting] <--conformist-- views      |
   [FX app side] --ACL: RateSource port--> (rate data or a person)          +-- FX plausibility (app level)
   [Settlement & reconciliation]: kernel-hosted module, customer of ledger core, supplier to read models
```

| Relationship | Pattern | Why |
|---|---|---|
| Shared kernel to all Rust contexts | Shared kernel | Money, ids and the commit protocol are used everywhere. Keep it tiny. |
| Recipes to ledger core | Customer/supplier | Recipes emit ChangeSets. The kernel validates them and never interprets hints. |
| Monarch adapter to observation import | Anti-corruption layer | Feed vocabulary stops at the adapter (ADR 0007). |
| Source evidence to observation import and ledger core | Anti-corruption layer, one handoff (`ExtractedStatement` / `EvidenceDocument`) | Document and statement vocabulary stops at §3.11. Observation import sees keyed rows. Ledger core sees a closing and a movement. |
| Source evidence to recipes (paystub) | Customer/supplier | `PaycheckGrossToNet` is the supplier's published language. The paycheck compiler reads it. The payroll cross-check comparison is not built. |
| Observation import, recipes (refund links), application (tags) to ledger core | Customer/supplier; conformist to event and line ids | Context tables in the same entity DB reference events and lines by id; the kernel knows no link semantics (ADR 0011). They commit in the kernel's transaction through the participant hook (ADR 0011 option (i), KIS §3.14). |
| Cross-entity to ledger core | Published language (KIS §3.9) | One half is an ordinary event plus instance and counterpart fields. |
| FX to ledger core | Partnership through a rule hook | ADR 0009 rule 3 is a kernel invariant, but its text and tests live with FX. |
| FX to rate data | Anti-corruption layer (port) | The provider is expected to change. It may be a person. |
| Shell to UI | Open host service (JSON API) | The UI never sees SQL or kernel internals. |
| Read models to schema views | Conformist | Reports follow the kernel's shapes. |

## 5. Split now or later

**Decided (Doug, 2026-11-26): split the docs now and the code later, as kernel modules, not crates.** Two points from the analysis carry into that decision.

1. **The doctor seam is defined now, not after FX.** U21 is the next natural place to establish the runner and finding shape (§6). Waiting until after FX means U21 bakes the full §3.12 list into one function, and FX and recipes later edit it.
2. **Use module boundaries as U18 to U22 land, not crates.** New kernel code goes into `ledger`, `observations`, `settlement` and `doctor` modules from the start. Modules cost nothing and prevent a later refactor. Crate splits wait until the doctor and FX units have landed. One SQLite database per entity, with deferred cross-table foreign keys, means crates would mostly add friction now.

Evidence for doing the docs now:

- Every next kernel unit touches the 13,177-word KIS (§2.2).
- The scoped load is about 5 to 10 times smaller.
- The doc split is reversible, and it creates no merge conflict with code.

Evidence against splitting the KIS file itself now: U18 to U22 are about to cite it, and stable § anchors give most of the benefit for less churn. Revisit after U22.

## 6. Doctor: per-context checks under a kernel-owned runner

**Decided (Doug, 2026-11-26): doctor checks are per-context modules.** U21 builds the runner plus the six ledger-core checks only. It does not build the full §3.12 list in one unit. Warning and info findings never fail doctor.

### 6.1 Runner interface (kernel-owned)

```text
CheckId    "<context>.<name>", e.g. "ledger.unbalanced_events"
Severity   bugcheck | import | warning | info
Scope      single_db (kernel runner, read-only handle) | registry (application runner)
Check      { id, context, severity, scope, run(read_only_db) -> [Finding] }
Finding    { check_id, code (closed §4 code or context token), class, refs, ids }   // no amounts, names or memos
Report     { findings, exit_status }
```

- **Freeze policy stays in the kernel.** Only `bugcheck` findings from `single_db` checks trigger `record_write_freeze` (KIS §3.12, §3.13).
- **Exit status:** non-zero on `bugcheck` or `import` findings, which is today's §3.12 behaviour. `warning` and `info` never fail. That matches Doug's PR 33 answer for FX plausibility.
- **Two runners, one finding shape.** The kernel runner handles single-database read-only checks. The application runner handles checks that need the registry or a port. The application merges both into one report.
- **Context isolation.** A context registers checks with the runner. The runner does not import context logic.

### 6.2 KIS §3.12 checks, plus the checks already planned elsewhere, by context

| Check | Today in | Context | Scope | Severity | Lands in |
|---|---|---|---|---|---|
| `PRAGMA integrity_check` | KIS §3.12 | Ledger core (storage) | single_db | bugcheck | U21 |
| `PRAGMA foreign_key_check` | KIS §3.12 | Ledger core | single_db | bugcheck | U21 |
| `doctor_unsealed_rows`, kernel-table part | KIS §3.12 | Ledger core (commit seal) | single_db | bugcheck | U21 |
| `doctor_unbalanced_events` (INV-001) | KIS §3.12 | Ledger core | single_db | bugcheck | U21 |
| `doctor_superseded_drift` | KIS §3.12 | Ledger core (corrections) | single_db | bugcheck | U21 |
| Active write freeze | KIS §3.12, §3.13 | Ledger core (runner) | single_db | bugcheck | U21 |
| `doctor_observation_double_consumed` (INV-007) | KIS §3.12 | Observation import | single_db | bugcheck | U22 |
| `doctor_unsealed_rows`, context-table part (`observations`, `import_runs`, `observation_voids`, `posting_observations`, `evidence_links`, `evidence_deletions`; `refund_links`; `posting_tags`) | KIS §3.12 | Observation import; recipes; application (ADR 0011) | single_db | bugcheck | U22; U27; U34/U36 |
| Evidence bytes against stored hashes | KIS §3.12 | Observation import and evidence | single_db | bugcheck | U22, or the first evidence unit |
| Staged evidence with no committed row | KIS §3.12 | Observation import and evidence | single_db | import | U22, or the first evidence unit |
| Regrouping drift (none yet, §8.10) | KIS §8.10 | Settlement | single_db | bugcheck | U26 or U35 |
| Recipe check: counterpart not visible, missing half, orphaned for 7 days, duplicate, mismatched counterpart, mismatched amount | ADR 0004, GLOSSARY "Health check" | Cross-entity | registry | info, or warning for orphaned | U29 and U31 |
| `doctor_fx_clearing_shape` | ADR 0009 | FX (kernel side) | single_db | bugcheck (`DoctorDrift`) | FX unit |
| Rate plausibility | ADR 0009 | FX (application side, `RateSource`) | registry/port | warning or info, always exits 0 | FX unit |
| Registry entry points to a missing file or a mismatched `entity` row | ADR 0004 | Application shell | registry | warning | U36 |
| Statement chain: `balance_mismatch` issues, coverage gaps | ADR 0014 | Ledger core (chain review) | not a doctor check today; shown by `ya serve` and `ya mcp` | n/a | open (ADR 0016) |

U21's acceptance ("planted drift detected") applies unchanged to the six ledger-core rows. The KIS §3.12 table can gain a "context" column when §3.12 is next edited. No rule changes.

## 7. Cheapest first step (concrete)

1. **One PR, docs only, about a day of Architect time.** Add `docs/contexts/README.md`, which is the context map from §4 plus a term-to-context index. Add three interface pages, `docs/contexts/ledger-core/INTERFACE.md`, `docs/contexts/observation-import/INTERFACE.md` and `docs/contexts/doctor/INTERFACE.md`. Each is 1,000 words or less, uses the §3 template, and links § anchors.
2. **Commit to stable anchors.** Add one rule to KIS §0: "§ numbers are stable. Never renumber. New sections take the next free number."
3. **Use the unit brief template** ([`docs/process/unit-brief-template.md`](../process/unit-brief-template.md)) for U18 onward. The brief lists the interface page plus the exact §s, and says what not to load.
4. **Add a context column to the plan's unit table.** Fix the U31 wording (§2.2 notes).
5. **After U22:** move each context's glossary entries into its page, leaving a shared core plus an index in `GLOSSARY.md` (decided, §8). Then decide whether to split the KIS file.

**Status (ADR 0016):** step 1 is done for ledger-core, observation-import and doctor, plus source-evidence. [`docs/contexts/TERM-INDEX.md`](../contexts/TERM-INDEX.md) takes the place of `docs/contexts/README.md`. Steps 2 to 5 are not part of that PR.

## 8. Decided (Doug, 2026-11-26)

1. **Split the docs now and the code later.** The per-context interface pages and the context map start now. Kernel code goes into modules, not crates, as U18 to U22 land.
2. **U21 scope.** U21 builds the doctor check runner and registry interface, plus the six ledger-core checks in §6.2. Every other context adds its checks in its own unit, as in the "Lands in" column of §6.2. Warning and info findings never fail doctor.
3. **Glossary home.** After U22, context-owned terms move into their context pages. `GLOSSARY.md` keeps a small shared core plus an index.
4. **Delegation.** Architect defaults reversible choices and states them. Only one-way-door questions go to Doug, batched once per PR.
5. **Source-evidence split (Doug, 2026-12-04, relayed by Captain).** Carve source evidence out of observation import as a docs-first context ([ADR 0016](../adr/0016-source-evidence-context-docs-first.md)). No crate split. Recipes and settlement are not split.
