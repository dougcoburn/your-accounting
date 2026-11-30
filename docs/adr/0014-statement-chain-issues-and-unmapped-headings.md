# ADR 0014: Statement chain breaks are account issues in a mutable side table; unmapped extractor headings are warnings

Status: Proposed (2026-11-29, pending owner review)

## Context
Until now a statement whose opening balance did not equal the closing balance
of the account's previous stored statement was refused (`column=chain`).
Statements therefore had to arrive oldest first, a single missing month
blocked every later one, and a real mismatch could not be imported at all.

Separately, the PDF extractor stops a whole file (exit 3) when the statement
prints an account heading its map (`local/accounts.toml`) has no key for, for
example a savings share the owner never uses. The file's other accounts could
not be imported either.

## Decision

### 1. Chain breaks never block
A section imports whatever its chain looks like. A break is recorded as an
**account issue** on the financial account:

- `missing_statement`: the earlier statement ends before the day before the
  later one starts (a gap), and the balances differ. The gap period is
  stored.
- `balance_mismatch`: the periods are back to back and the balances differ.
- A gap whose balances tie, and overlapping periods, are not issues (as
  before).

The rule is unchanged: a statement's predecessor is the account's latest
stored statement with `period_end` before its `period_start`.

### 2. Every import rechecks the account's whole chain
Statements may be imported in any order. After each section commits, the
account's issues are recomputed from all its stored statements in period
order, so both neighbours of the new statement (previous and next) are
checked. To check the next neighbour the statement's opening is needed, so
it is stored too (`statement_openings`, printed or computed from the closing
and the transactions).

### 3. Two mutable side tables, not kernel ledger rows (migration 3)
`statement_openings` and `account_issues` are added by
`docs/schema-v2-migration-3.sql`, recorded in `schema_migrations` like
migration 2. They are **side tables**: no `commit_id`, no revision bump, not
part of the event log, and they reference `statements` and
`financial_accounts` only. They are written in their own short transaction
after the import commits (the same freeze check applies). If that write fails
the import stays committed and the next import of the account re-syncs.

- `statement_openings` is a cache of what the file printed: re-importing a
  statement rewrites its row.
- `account_issues` holds `kind`, both statements and their periods, the gap,
  both balances, the opening source, currency, `status`, `detected_at`,
  `closed_at` and `resolution_note`.

Triggers keep the issue history honest without making it append-only:
issues are never deleted; a closed issue (`cleared` or `resolved`) never
reopens or changes; the account, the statement pair and the detection time
are fixed; and a partial unique index allows one open issue per statement
pair. An open issue
whose amounts change (a corrected statement) is updated in place.

### 4. Cleared vs resolved: nothing is deleted
- **Cleared** (automatic): a recheck no longer finds that break (the missing
  statement arrived and the balances tie, or a corrected statement now ties).
  The row is kept with `status = cleared` and `closed_at`. Deleting it would
  lose the record that the chain was once broken and when it was fixed.
- **Resolved** (owner): `resolve_account_issue` (MCP) or the Resolve button on
  `ya serve`'s Accounts page, with a required note of 1 to 500 characters. A
  resolved break is not reopened while the same two statements show the same
  balances; if the balances change, a new open issue is recorded.

### 5. Unmapped headings are warnings
When the extractor reports an unmapped heading, ya re-runs it from a private
work directory (`<data>/tmp/extract-*`, removed after the run) whose
`local/accounts.toml` is a copy of the owner's map plus a placeholder key for
each unmapped heading (up to 16 per file). The owner's map is never written by
a scan or import, and the vendored extractor is unchanged. Sections with a
placeholder key are never mapped or imported; they are reported as file
warnings with the heading, transaction count and, when the extracted data
shows it, whether the section had zero activity (opening equals closing and
no transactions).

The owner chooses per heading:
- **map it**: `map_heading` (MCP) or the Extractor map page writes the entry
  to `<data>/local/accounts.toml`; the next scan shows the section;
- **ignore it**: `ignore_heading` stores it in the data directory's
  `registry.sqlite` (`ignored_headings`, shared by every entity, since the
  extractor map is per data directory too). Ignored headings are not
  reported again; `ignore: false` removes the row.

## Consequences
- Imports no longer fail with `column=chain`; scan and dry run show the
  breaks an import would record, and scan, import, `list_accounts` and
  `ya serve` show open issues.
- Statements imported before migration 3 have no stored opening, so a break
  after them is only found once they are re-imported (re-importing is a
  no-op for the ledger and fills the opening).
- Each unmapped heading costs one more extractor run on that PDF.
- `relocate` moves both side tables with the account (it follows foreign
  keys generically).

## Relation to ADR 0002
ADR 0002 makes the journal append-only and says review and settlement state
are derived from the event log, never updated in place. Account issues are
review state that is updated in place (`open` to `cleared` or `resolved`, and
an open issue's amounts). This is a deliberate exception, limited to a side
table that is not part of the event log, is not referenced by any kernel
ledger row, and can always be recomputed from the stored statements except
for the owner's resolutions, which are themselves never deleted or changed
once made. `statements` and `balance_assertions` keep their ADR 0002
no-update and no-delete triggers.
