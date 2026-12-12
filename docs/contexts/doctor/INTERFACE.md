# Doctor: interface

**Status:** Accepted shape (ADR 0010 §6; [ADR 0016](../../adr/0016-source-evidence-context-docs-first.md)). Context map: [bounded-contexts.md §3.7 and §6](../../design/bounded-contexts.md). Normative text: KIS §3.12, §3.13, §5. Built in U21 (#76); the import checks came with U22 (#78).

## Purpose

The kernel owns one read-only runner and one finding shape. Each context contributes its own checks. The runner imports no context logic.

**Code today:** `accounting-kernel`, module `v2/doctor/` (`mod.rs` runner, `ledger.rs` the six ledger-core checks). Observation import registers its checks through `ObservationImport::register_doctor_checks`. Recipes registers `recipes.refund_cap` and `recipes.unsealed_rows` through `register_recipe_checks`.

## Owned terms (1)

**Health check**, the per-database level: the `doctor` that reads one entity database and checks its own invariants. The application-level **recipe check** half of the same glossary entry belongs to cross-entity recipes (bounded-contexts §3.5).

## Published interface

- `trait DoctorCheck { id, context, severity, scope, run(&Connection) -> [Finding] }`.
- `DoctorRunner::{ledger_core, register, run}`. Registration order is run order. `run` skips `registry`-scoped checks.
- `Kernel::register_doctor_check(check)` and `Kernel::doctor(expected_revision) -> DoctorReport { findings, exit_status, freeze }`.
- `Finding { check_id, severity, code, class, refs, ids }`. No amounts, names, memos or payloads.
- `Severity`: `bugcheck | import | warning | info`. `Scope`: `single_db | registry`. Check ids are `<context>.<name>`.
- `exit_status(findings)`: 1 when any finding is `bugcheck` or `import`, otherwise 0. Warnings and info never fail doctor.

## Checks on main

| Id | Context | Severity |
|---|---|---|
| `ledger.integrity`, `ledger.foreign_keys` | ledger-core | bugcheck |
| `ledger.unsealed_rows` (kernel tables only) | ledger-core | bugcheck |
| `ledger.unbalanced_events` | ledger-core | bugcheck |
| `ledger.superseded_drift` | ledger-core | bugcheck |
| `ledger.freeze` (active freeze) | ledger-core | bugcheck |
| `import.observation_double_consumed` | observation-import | bugcheck |
| `import.unsealed_rows` (context tables) | observation-import | bugcheck |
| `import.evidence_hash` | observation-import | bugcheck |
| `import.orphan_evidence` | observation-import | import |
| `import.hint_feed_posted` | observation-import | import |
| `recipes.refund_cap` | recipes | bugcheck |
| `recipes.unsealed_rows` | recipes | bugcheck |

`recipes.refund_cap` lists purchase posting ids whose current, non-superseded refund links exceed the purchase (INV-015). `recipes.unsealed_rows` reads `doctor_unsealed_rows` for `refund_links`. The application registers both on every entity open. A legal refund leaves them quiet.

**Planned, not built:** recipe check (U29, U31; `registry` scope), `doctor_fx_clearing_shape` and rate plausibility (FX unit), registry entry check (U36), tag seal checks (U34/U36).

**Source evidence and chain review: no doctor check exists.** Balance mismatches are account issues (ADR 0014), shown by `ya serve` and `ya mcp` and resolved by the owner. Coverage gaps are information computed on read. Whether either should also be a doctor finding is open (see ADR 0016, open items). Nothing in the doctor reads paystub evidence.

## Consumed interfaces

Ledger-core: the freeze (`record_write_freeze`, KIS §3.13) and the read-only connection. Contexts: their `DoctorCheck` implementations.

## Invariants

- Checks only read. They never repair a row and never clear a freeze.
- Only a `bugcheck` finding from a `single_db` check writes a freeze. `doctor` writes one freeze commit after a new bugcheck, when `expected_revision` is current and no freeze is already active. A missing or stale revision returns the findings and writes nothing.
- When several bugchecks fire, the freeze records the first in this order: integrity, foreign keys, unsealed rows, unbalanced events, superseded drift (U21 decision, 2026-11-27).
- `import` findings fail doctor and do not freeze.
- The application merges the kernel runner's report and the application runner's report (registry-scoped checks) into one report with one shape.

## Out of scope

Any context's rules (a context owns its check text and tests). Repairs. Clearing a freeze. Reports and screens. Feed, extractor or paystub checks, until a context registers them.

## Load

KIS §3.12, §3.13, §4.2, §5, §8.9, §8.10, §8.13. ADRs 0002, 0010 §6, 0011. Tables: `kernel_state`, `commits`, the doctor views.

**Do not load:** ADR 0012, ADR 0014, ADR 0015, GLOSSARY ingest terms.
