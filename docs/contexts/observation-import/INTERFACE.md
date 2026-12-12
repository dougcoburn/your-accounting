# Observation import: interface

**Status:** Accepted shape, narrowed by [ADR 0016](../../adr/0016-source-evidence-context-docs-first.md). Context map: [bounded-contexts.md §3.2](../../design/bounded-contexts.md). Normative text: KIS §3.5, §3.6, §3.14, [ADR 0011](../../adr/0011-kernel-stages-only-events-and-lines.md), [ADR 0012](../../adr/0012-feed-revisions-and-identity.md).

## Purpose

The store of **already-keyed** observations, their revisions, voids, links to kernel events and lines, and evidence bytes. It reads no file and knows no feed format. Whatever a feed or document looked like stops at the inbound ACL below.

**Code today:** `accounting-kernel`, module `v2/contexts/import.rs` and `observation.rs`, registered as a participant. Feed adapters (`monarch-adapter`, and `statement-adapter` for the statement feed) are separate crates that call this interface.

## Owned terms (8)

Observation, Feed, Hint feed, Evidence, Void, Origin, observation link (`posting_observations`), evidence (file) link (`evidence_links`).

**Hint feed** is a feed whose observations are suggestions. The role is `hint_feed_id` in the data directory's `accounts.toml`, not a column on `feeds`. This context does not read that file. The application passes the id into `worklist_counts` and into the doctor check below.

Not owned: **Posted date** and **Occurred date**. #88 merged them into the shared **Dates** entry. This context stores both as columns and uses them for in-flight display only. See [TERM-INDEX](../TERM-INDEX.md).

## Published interface

- `ensure_feed(NewFeed { id?, kind, name }) -> feed id`. Same id, kind and name stages nothing.
- `import_observations(ImportBatch { feed_id, importer_id, importer_version, document_id?, rows }) -> ImportOutcome { import_run_id?, inserted, revised, observation_ids }`. A row is an `ObservationInput`: `external_id`, one account binding (`financial_account_id`, or `cross_check_account_id` for a payroll cross-check row), `occurred_date`, `posted_date?`, `direction`, `amount_minor`, `currency`, `description`, `row_hash` (64 hex), `payload_json`.
- `observation_links(links)` payload for `append_event_with` and `correct_event_with`. A link names a line by position. `stage` inserts it and `validate` checks it.
- `void_observation(observation_id, reason)`, with `reason` one of `duplicate`, `extraction_error`, `other`.
- `put_evidence(NewEvidence { bytes, filename?, media_type? }) -> EvidenceRecord { hash, document_id }` and `link_evidence(document_id, Event(id) | Observation(id))`.
- Reads for others: observation review state and line origin (derived views), live observations per account, `worklist_counts(kernel, hint_feed_ids)`. The count is live rows in `observation_review_state` whose feed id is not in that list. An empty list counts every live row. Ids that are not ULIDs are ignored. The imported-transaction list is unchanged and still shows hint rows.
- Doctor checks (see [doctor](../doctor/INTERFACE.md)): `import.observation_double_consumed`, `import.unsealed_rows`, `import.evidence_hash`, `import.orphan_evidence`, `import.hint_feed_posted`. The hint-feed check is registered by the application when `accounts.toml` sets `hint_feed_id`. `open_entity` does not register it.
- Errors: `ImportConflict` (only the unique-key race), `CorroborationMismatch`, `VoidedObservation`, `ObservationAlreadyVoided`, `ObservationMismatch`, `ObservationDoubleConsumed`, `OrphanEvidence`, `EvidenceHashMismatch`.

## Inbound ACL (the only way rows arrive)

An adapter hands over keyed rows. Identity is `(feed_id, external_id, financial_account_id)`. The same identity and hash is a no-op. A different hash appends a row to `observation_revisions`, and the first snapshot stays. Feed kinds on main: `monarch_csv` and `bankstmt_json`.

The statement path is the [source-evidence handoff](../source-evidence/INTERFACE.md). It arrives here as one `ImportBatch`, plus an optional `put_evidence`. Monarch vocabulary (Reviewed, Pending, `Id`) and statement vocabulary (headings, sections, label roles) never pass this line.

## Consumed interfaces

Ledger-core: the participant hook (`ContextTx`, INSERT-only into this context's tables) and the shared types (ids, dates, minor units, error envelope).

## Invariants (index)

- INV-007: a live link points at an observation with no void tombstone, and an observation has at most one current live interpretation.
- INV-014: source facts stay. `observations` is append-only. Revisions append.
- A void tombstones the observation and ends its live links. It never reverses a kernel event. A line that loses its only live link reads Expected.
- A voided identity stays voided when the same row reappears. There is no auto-restore (U42 is the explicit restore, not built).
- The adapter decides absence. An ordinary Monarch upload only adds and updates and never voids. A complete-snapshot upload (explicit opt-in) voids rows it leaves out, and only where its pull covers ±7 days. Statement import never voids.
- Payroll cross-check rows are stored, never posted.
- This context posts no kernel events. Provisional events (U41) are not built.
- Errors name columns, ids and codes, not descriptions or amounts.

## Out of scope

Extraction, the statement JSON contract, heading maps, paystub parsing and label maps, Monarch columns (all [source evidence](../source-evidence/INTERFACE.md) or the adapter). Opening, chain and coverage derivation ([ledger-core](../ledger-core/INTERFACE.md)). Recipes, settlement, FX, tags, refund links.

## Load

KIS §2.2, §3.5, §3.6, §3.14, §8.7, §8.16. ADRs 0007 (adapter boundary), 0011, 0012. Delta §2.5, §3.4. Tables: `feeds`, `import_runs`, `observations`, `observation_revisions`, `observation_voids`, `posting_observations`, `cross_check_accounts`, `evidence_objects`, `evidence_documents`, `evidence_deletions`, `evidence_links`.

**Do not load:** ADR 0014, ADR 0015, `tools/bankstmt`, GLOSSARY entries for ingest terms.
