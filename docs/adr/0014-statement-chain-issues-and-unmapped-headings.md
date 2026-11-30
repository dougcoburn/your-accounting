# ADR 0014: Statement chain: derived openings, balance mismatches as account issues, coverage gaps as information; unmapped extractor headings are warnings

Status: Proposed (2026-11-29, pending owner review; amended 2026-11-29 with the owner's corrections: derived openings, the 7-day adjacency rule and coverage gaps)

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
A section imports whatever its chain looks like. The chain never refuses a
statement; it is reviewed after the import (sections 3 to 5).

### 2. Openings are derived, never stored
An account's opening balance is not a fixed fact. It is the opening of the
**earliest imported statement**, and it moves back by itself when an older
statement is imported. Every statement's opening is derived the same way:

    opening = current closing − net movement of that statement

- The closing is the statement's current `balance_assertions` row (an
  approved correction that supersedes it changes the derived opening too).
- The net movement (closing minus opening, in the closing's stored sign) is
  what the statement file showed. The import caches it in
  `statement_movements`, with `opening_source` `printed` (the file printed
  an opening; the roll-forward check already proved it equals closing minus
  activity) or `computed` (no opening printed). Re-importing the file
  rewrites the row. It is a cache of the file, never a balance.
- A statement without a cached movement (imported before this migration)
  gets `opening_source = derived`: the net of the account's stored
  statement transactions dated inside its period (posted date, else
  occurred date; statement-feed observations only, current amounts, voided
  rows excluded; inflow raises a held balance and lowers an owed one). So
  statements imported earlier take part in the chain without being
  re-imported. A file that lists a transaction dated outside its own period
  derives differently from what it printed; re-importing that file caches
  its exact movement.

Choice: the pre-release build stored each statement's opening
(`statement_openings`). That table is replaced by `statement_movements`
because a stored opening goes stale when the closing is corrected, and it
was treated as the account's opening truth. Caching the movement keeps the
file's exact activity (including a transaction the kernel already had from
another statement, which is not re-recorded) while the opening itself is
always computed from the closing.

### 3. Adjacent statements are validated; a balance mismatch is an account issue
A statement's predecessor is the account's latest stored statement with
`period_end` before its `period_start` (unchanged). The pair is **adjacent**
when the later `period_start` is at most **7 days** after the earlier
`period_end` (`period_start − period_end ≤ 7`; back to back is 1). Only an
adjacent pair is checked: if the later derived opening is not the earlier
closing it is a `balance_mismatch` **account issue**, which stays open until
a recheck ties it or the owner resolves it. Exactly 7 days is adjacent; 8 is
a coverage gap.

### 4. A longer gap is a coverage gap: information, not an issue
Statements further apart than 7 days are not a validation failure. The pair
is a **coverage gap**: the uncovered dates (`period_end + 1` to
`period_start − 1`) and the net movement still to account for there (later
derived opening minus earlier closing, which can be zero). It needs no
Resolve and disappears once statements fill it, in any order; a statement
inside the gap splits it into the remaining parts. The pre-release
`missing_statement` issue kind is gone: a gap is never an issue, and a
mismatch between adjacent statements is always `balance_mismatch`.

Choice: gaps are **computed on the fly**, never stored. They are a pure
function of the stored statements (one query per account plus the cached
movements), so there is nothing to keep in sync, no lifecycle, and nothing
for the owner to resolve. Import results report the gaps a section filled by
comparing the account's gaps before and after it.

### 5. Every import rechecks the account's whole chain
Statements may be imported in any order. After each section commits, its
movement is cached and the account's issues are recomputed from all its
stored statements in period order, so both neighbours of the new statement
(previous and next) are checked, and the gaps and the derived opening are
recomputed.

### 6. Two mutable side tables, not kernel ledger rows (migration 3)
`statement_movements` and `account_issues` are added by
`docs/schema-v2-migration-3.sql`, recorded in `schema_migrations` like
migration 2. They are **side tables**: no `commit_id`, no revision bump, not
part of the event log, and they reference `statements` and
`financial_accounts` only. They are written in their own short transaction
after the import commits (the same freeze check applies). If that write fails
the import stays committed and the next import of the account re-syncs.

- `statement_movements` is a cache of the file (section 2).
- `account_issues` holds balance mismatches only (`kind = balance_mismatch`,
  enforced, with a CHECK that the pair is at most 7 days apart): both
  statements and their periods, both balances, the opening source,
  currency, `status`, `detected_at`, `closed_at` and `resolution_note`.

Triggers keep the issue history honest without making it append-only:
issues are never deleted; a closed issue (`cleared` or `resolved`) never
reopens or changes; the account, the statement pair and the detection time
are fixed; and a partial unique index allows one open issue per statement
pair. An open issue whose amounts change (a corrected statement) is updated
in place.

A database a pre-release build of this branch upgraded (user_version 3 with
`statement_openings`) is repaired on open: both pre-release side tables are
dropped and the released ones created, then the next import re-syncs.
Only derived review state is lost, plus any resolution notes typed with that
build. Migration 3 was never on `main`.

### 7. Cleared vs resolved: nothing is deleted
- **Cleared** (automatic): a recheck no longer finds that mismatch (a
  corrected statement now ties, or another statement now sits between the
  two so they are no longer a pair). The row is kept with `status = cleared`
  and `closed_at`. Deleting it would lose the record that the chain was once
  broken and when it was fixed.
- **Resolved** (owner): `resolve_account_issue` (MCP) or the Resolve button on
  `ya serve`'s Accounts page, with a required note of 1 to 500 characters. A
  resolved mismatch is not reopened while the same two statements show the
  same balances; if the balances change, a new open issue is recorded.

### 8. Unmapped headings are warnings
When the extractor reports an unmapped heading, ya re-runs it from a private
work directory (`<data>/tmp/extract-*`, removed after the run) whose
`local/accounts.toml` is a copy of the owner's map plus a placeholder key for
each unmapped heading (up to 16 per file). The owner's map is never written by
a scan or import, and the vendored extractor is unchanged. Sections with a
placeholder key are never mapped or imported; they are reported as file
warnings with the heading, transaction count and, when the extracted data
shows it, whether the section had zero activity (opening equals closing and
no transactions).

Warning only, nothing written: the placeholder sections are read leniently
for the warning and then emptied (no rows; balances kept only when they read
cleanly) in the extracted JSON, in memory and in the cached
`<data>/extracted/` file, before the strict statement reader sees them.
Otherwise a row the importer refuses in an idle section (for example a zero
dividend, `column=amount`) failed the whole file, mapped sections included.

The owner chooses per heading:
- **map it**: `map_heading` (MCP) or the Extractor map page writes the entry
  to `<data>/local/accounts.toml`; the next scan shows the section;
- **ignore it**: `ignore_heading` stores it in the data directory's
  `registry.sqlite` (`ignored_headings`, shared by every entity, since the
  extractor map is per data directory too). Ignored headings are not
  reported again; `ignore: false` removes the row.

## Consequences
- Imports no longer fail with `column=chain`. Scan and dry run show, per
  section, the balance mismatch or coverage gap it would leave on either side
  (`chain`, with `reason`, `needs_resolve` and `records_issue`) and the
  account's gaps it would fill (`fills_coverage_gaps`). Import results show
  issues opened, cleared and open, `coverage_gaps`, `gaps_filled` and
  `account_opening`. `list_accounts` and `ya serve`'s Accounts page show open
  issues, coverage gaps (on the page a separate, informational section with
  no Resolve) and the derived opening balance. MCP tool output gives the
  opening's date and source only, not its amount: amounts go to the agent
  only where the owner has to act (a mismatch) or asked for them (a gap's
  movement to fill).
- Statements imported before migration 3 are part of the chain at once,
  through openings derived from their stored transactions; re-importing
  one replaces that with the file's own movement.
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
