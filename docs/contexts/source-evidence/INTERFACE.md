# Source evidence: interface

**Status:** Accepted shape, carved out of observation import by [ADR 0016](../../adr/0016-source-evidence-context-docs-first.md) (Doug, 2026-12-04). Context map: [bounded-contexts.md §3.11](../../design/bounded-contexts.md). Normative text: [ADR 0014](../../adr/0014-statement-chain-issues-and-unmapped-headings.md) §1, §8, [ADR 0015](../../adr/0015-paystub-evidence.md), [ADR 0012](../../adr/0012-feed-revisions-and-identity.md) (statement feed). Usage: [LOCAL_SETUP](../../LOCAL_SETUP.md), [MCP](../../MCP.md).

## Purpose

Turn source documents into validated, privacy-safe structured facts: bank-statement PDFs, the extracted statement JSON, paystub PDFs, and later property-management PDFs and transaction CSVs. It owns everything that happens before a row is keyed. Feed and document vocabulary stops at the handoff below.

**Code today:**
- `tools/bankstmt`: the vendored Python extractor. `ya` runs `bankstmt extract <pdf> -o <data>/extracted/<name>.json`.
- `statement-adapter`: the strict JSON reader (`parse.rs`, `balance.rs`), `headings.rs`, `local.rs`, `preview.rs`, `unsupported.rs`. The same crate also holds the `import_statement_*` functions that make the handoff. No crate split (ADR 0016).
- `paystub-adapter`: parser, label map, checks. It has no kernel dependency.
- `ya-app` (application shell): `paystubs.rs` and `paystub_json.rs` (the store), `extractor_map.rs`, `intake.rs`, `routing.rs`.

## Owned terms (8)

Source evidence, Extracted statement (statement JSON contract), Heading map (map / ignore), Unmapped heading, Pass-through service, Paystub evidence, Label map, Current Period vs. YTD. See [GLOSSARY](../../../GLOSSARY.md) and [TERM-INDEX](../TERM-INDEX.md).

## Published interface

**The one handoff: `ExtractedStatement` (with an optional `EvidenceDocument`) to observations and evidence puts.** In code it is `import_statement_sections(kernel, ImportRequest { json, feed_id, feed_name, expected_revision, accounts: [AccountBinding] }, sections?)`. The names `ExtractedStatement` and `EvidenceDocument` are page-level names. The reader's types (`StatementDoc`, `ParsedAccount`) are crate-private. The calls it makes:

1. [observation-import](../observation-import/INTERFACE.md): `ensure_feed(kind = bankstmt_json)`, then `import_observations(ImportBatch)` with keyed `ObservationInput` rows. `put_evidence` and `link_evidence` are the evidence puts.
2. [ledger-core](../ledger-core/INTERFACE.md): the section's closing as `StatementClosing`, then after the commit `record_statement_movement` and `sync_account_issues` (ADR 0014 §6).

Not exercised on main: `ImportBatch.document_id` is `None` for statement imports, and nothing calls `put_evidence` for a statement PDF. `EvidenceDocument` (source bytes, sha256, kind) is the reserved shape for that. Paystubs do not take this handoff: ADR 0015 §5 keeps them in `<data>/paystubs.sqlite`, outside every entity database.

**Other operations**
- Extract and scan: `extract_statement_files`, `statement_sections`, `preview_statement_sections -> ImportPreview` (per-section chain effect and gaps it would fill, read from ledger-core).
- Account binding: `(bank, kind, key)` to one USD financial account. `key` is the last 4, else `account_key`. An unmapped or non-USD account fails the whole file and writes nothing.
- Heading maps: `UnmappedHeading { index, heading_ref, kind, product, period_start, period_end, transactions, zero_activity }` is a file warning. `map_heading` writes `<data>/local/accounts.toml`. `ignore_heading` writes `ignored_headings` in the data directory's `registry.sqlite`, which the application shell owns.
- Paystubs: `looks_like_paystub`, `parse_stubs`, `LabelMap` (owner file `<data>/local/paystub-labels.toml`, then the compiled-in generic default), `check_stub -> CheckedStub`, and `PaycheckGrossToNet`, the recipe input that U28 will consume.

## Consumed interfaces

Ledger-core and observation-import (above); the application shell (data directory, registry, entity routing); `pdftotext` (`YA_PDFTOTEXT`); `bankstmt` (`BANKSTMT_CMD`).

## Invariants (index)

- The statement reader is strict. It refuses a file naming the file index, section index and field, never a value.
- Closing roll-forward (ADR 0012 "Statement feed (U45)", as built in `balance.rs`): deposit closing is opening + credits − debits. Card or loan closing is the amount owed, opening − credits + debits, stored owed-positive. A pass-through section with no printed balances nets to zero.
- An unmapped heading never fails the file and never writes. The scan reruns the extractor in a private work directory with placeholder keys, then empties those sections before the strict reader sees them. The owner's map is never written by a scan or import.
- A chain break never blocks an import (ADR 0014 §1). Statements import in any order.
- Paystub checks use Current Period only. Year-to-date is carried for information and never checked.
- A stub is recipe-ready only when it adds up and every money label has a role. An unknown label warns and is never dropped.
- Paystub evidence is append-only. Identity is a hash of template, employer code, employee number, pay date and voucher. Same identity with new content appends a revision. Names and addresses are hashed or dropped. Roles are applied at read time.
- Real documents never enter the repo. Fixtures are synthetic. Nothing logs document text, descriptions or amounts.

## Out of scope

Storing observations, revisions, voids and links (observation import). Deriving openings, mismatches and gaps (ledger-core). Posting a paycheck, and which entity books it (recipes, U28). Doctor checks (none yet). Monarch CSV (its own adapter). Screens: `ya serve` and `ya mcp` are application-shell consumers of this interface.

**Not built:** U28 compiler, matching deposit legs to bank observations, the payroll cross-check comparison, a property-management transaction CSV parser, and statement PDFs as evidence. The extractor has one property-manager owner-statement layout, "built, unverified" per `tools/bankstmt/README.md`.

## Load

ADR 0014 §1, §8; ADR 0015; ADR 0012 "Statement feed (U45)"; `tools/bankstmt/docs/output-contract.md`; the synthetic fixtures under `fixtures/statements` and `fixtures/paystubs`.

**Do not load:** KIS beyond §3.6, ADR 0013, recipe-review-ux.md, FX.
