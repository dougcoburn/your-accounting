-- Pre-release fixture: docs/schema-v2-migration-3.sql as it was on the PR 94
-- branch before the owner's corrections (stored openings, missing_statement
-- issues). Used only by the kernel test
-- a_prerelease_migration_3_database_is_repaired_on_open. Schema only, no rows.
-- =============================================================================
-- your-accounting kernel schema v2, migration 3 (2026-11-29)
-- =============================================================================
-- Upgrades a migration-2 database (PRAGMA user_version = 2) to the schema in
-- docs/schema-v2.sql (user_version 3). The kernel applies it on open, in one
-- transaction, after migration 2 when a database is older, then checks
-- PRAGMA foreign_key_check, sets user_version 3 and appends a
-- schema_migrations row. Only new tables: no existing row or table changes.
--
-- Adds two mutable side tables for the statement chain (ADR 0014): the
-- opening balance of each imported statement, and open, cleared or resolved
-- account issues (a missing statement or a balance mismatch between two
-- consecutive statements). Neither is a journal, posting, settlement or
-- observation table, so ADR 0002's append-only triggers do not apply; issues
-- are still never deleted.
-- Keep the statements below identical to docs/schema-v2.sql; the kernel test
-- migration_3_matches_the_fresh_schema compares the two.

-- Statement openings: the opening balance each imported statement printed
-- (or that was computed from its closing and transactions). The kernel keeps
-- only closings (balance_assertions); the opening is what the chain check
-- compares with the previous statement's closing, and it is needed again when
-- an earlier statement arrives later. A cache of the statement file, not a
-- fact: re-importing the file rewrites it (ADR 0014).
CREATE TABLE statement_openings (
    statement_id   TEXT PRIMARY KEY REFERENCES statements(id),
    opening_minor  INTEGER NOT NULL,
    opening_source TEXT NOT NULL CHECK (opening_source IN ('printed','computed')),
    recorded_at    TEXT NOT NULL CHECK (recorded_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z')
) STRICT;
-- Account issues: a break in an account's statement chain between two
-- consecutive statements (the earlier one's closing is not the later one's
-- opening). Review state, derived from statements and openings plus the
-- owner's resolution; a mutable side table, never a journal row (ADR 0014).
-- An issue is never deleted: it is 'open', 'cleared' (the chain ties again,
-- for example a missing statement was imported) or 'resolved' by the owner
-- with a note. Balances are signed like balance_assertions.balance_minor.
CREATE TABLE account_issues (
    id                   TEXT PRIMARY KEY CHECK (length(id) = 26 AND id NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    financial_account_id TEXT NOT NULL REFERENCES financial_accounts(id),
    kind                 TEXT NOT NULL CHECK (kind IN ('missing_statement','balance_mismatch')),
    prior_statement_id   TEXT NOT NULL REFERENCES statements(id),
    statement_id         TEXT NOT NULL REFERENCES statements(id),
    prior_period_end     TEXT NOT NULL CHECK (date(prior_period_end) IS prior_period_end),
    period_start         TEXT NOT NULL CHECK (date(period_start) IS period_start),
    gap_start            TEXT CHECK (gap_start IS NULL OR date(gap_start) IS gap_start),
    gap_end              TEXT CHECK (gap_end IS NULL OR date(gap_end) IS gap_end),
    prior_closing_minor  INTEGER NOT NULL,
    opening_minor        INTEGER NOT NULL,
    opening_source       TEXT NOT NULL CHECK (opening_source IN ('printed','computed')),
    currency             TEXT NOT NULL CHECK (length(currency) = 3 AND currency NOT GLOB '*[^A-Z]*'),
    status               TEXT NOT NULL CHECK (status IN ('open','cleared','resolved')),
    detected_at          TEXT NOT NULL CHECK (detected_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z'),
    closed_at            TEXT CHECK (closed_at IS NULL OR closed_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z'),
    resolution_note      TEXT CHECK (resolution_note IS NULL OR length(resolution_note) BETWEEN 1 AND 500),
    CHECK (prior_statement_id <> statement_id),
    CHECK (prior_period_end < period_start),
    CHECK ((gap_start IS NULL) = (gap_end IS NULL)),
    CHECK (gap_start IS NULL OR gap_start <= gap_end),
    CHECK ((kind = 'missing_statement') = (gap_start IS NOT NULL)),
    CHECK ((status = 'open') = (closed_at IS NULL)),
    CHECK ((status = 'resolved') = (resolution_note IS NOT NULL))
) STRICT;
CREATE INDEX account_issues_account ON account_issues(financial_account_id, status);
CREATE UNIQUE INDEX account_issues_one_open ON account_issues(prior_statement_id, statement_id) WHERE status = 'open';
CREATE TRIGGER account_issues_no_delete BEFORE DELETE ON account_issues
BEGIN SELECT RAISE(ABORT, 'ADR 0014: account issues are cleared or resolved, never deleted'); END;
CREATE TRIGGER account_issues_closed_stays_closed BEFORE UPDATE ON account_issues
WHEN OLD.status <> 'open'
BEGIN SELECT RAISE(ABORT, 'ADR 0014: a cleared or resolved issue is never reopened or changed'); END;
CREATE TRIGGER account_issues_identity_fixed BEFORE UPDATE ON account_issues
WHEN NEW.id IS NOT OLD.id OR NEW.financial_account_id IS NOT OLD.financial_account_id
  OR NEW.prior_statement_id IS NOT OLD.prior_statement_id OR NEW.statement_id IS NOT OLD.statement_id
  OR NEW.detected_at IS NOT OLD.detected_at
BEGIN SELECT RAISE(ABORT, 'ADR 0014: an issue keeps its account, statements and detection time'); END;

PRAGMA user_version = 3;
