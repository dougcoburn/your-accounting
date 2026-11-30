-- =============================================================================
-- your-accounting kernel schema v2, migration 3 (2026-11-29)
-- =============================================================================
-- Upgrades a migration-2 database (PRAGMA user_version = 2) to the schema in
-- docs/schema-v2.sql (user_version 3). The kernel applies it on open, in one
-- transaction, after migration 2 when a database is older, then checks
-- PRAGMA foreign_key_check, sets user_version 3 and appends a
-- schema_migrations row. Only new tables: no existing row or table changes.
--
-- Adds two mutable side tables for the statement chain (ADR 0014): the net
-- movement each imported statement file showed (a cache; openings are always
-- derived from the current closing, never stored), and open, cleared or
-- resolved account issues (a balance mismatch between two adjacent
-- statements, at most 7 days apart). Coverage gaps (statements further apart)
-- are computed on the fly and not stored. Neither table is a journal,
-- posting, settlement or observation table, so ADR 0002's append-only
-- triggers do not apply; issues are still never deleted.
--
-- A database a pre-release build of this migration upgraded (user_version 3
-- with the earlier statement_openings table) is repaired on open: the kernel
-- drops that build's two side tables (derived review state, plus any
-- resolution notes typed with that build) and runs the statements below
-- again. Nothing in the event log changes.
-- Keep the statements below identical to docs/schema-v2.sql; the kernel test
-- migration_3_matches_the_fresh_schema compares the two.

-- Statement movements: the net balance movement (closing minus opening, in
-- the closing's stored sign) each imported statement's own file showed, and
-- whether its opening was printed or computed from the closing and the
-- transactions. A cache of the statement file, not a fact: re-importing the
-- file rewrites it. No opening is stored anywhere: a statement's opening is
-- always derived as its CURRENT closing (balance_assertions) minus this
-- movement, or, for a statement without a row here, minus the net of the
-- stored statement transactions dated in its period. The account's opening balance is the
-- derived opening of its earliest statement, so it moves back by itself when
-- an older statement is imported (ADR 0014).
CREATE TABLE statement_movements (
    statement_id   TEXT PRIMARY KEY REFERENCES statements(id),
    movement_minor INTEGER NOT NULL,
    opening_source TEXT NOT NULL CHECK (opening_source IN ('printed','computed')),
    recorded_at    TEXT NOT NULL CHECK (recorded_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z')
) STRICT;
-- Account issues: a balance mismatch between two ADJACENT statements of one
-- account (the later one starts within 7 days of the earlier one's end, and
-- its derived opening is not the earlier closing). A longer gap is not an
-- issue: it is a coverage gap, computed on the fly and never stored.
-- Review state plus the owner's resolution; a mutable side table, never a
-- journal row (ADR 0014). An issue is never deleted: it is 'open', 'cleared'
-- (the pair ties again, or is no longer an adjacent pair) or 'resolved' by
-- the owner with a note. Balances are signed like balance_assertions.balance_minor;
-- opening_source 'derived' means the opening came from the stored transactions.
CREATE TABLE account_issues (
    id                   TEXT PRIMARY KEY CHECK (length(id) = 26 AND id NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    financial_account_id TEXT NOT NULL REFERENCES financial_accounts(id),
    kind                 TEXT NOT NULL CHECK (kind IN ('balance_mismatch')),
    prior_statement_id   TEXT NOT NULL REFERENCES statements(id),
    statement_id         TEXT NOT NULL REFERENCES statements(id),
    prior_period_end     TEXT NOT NULL CHECK (date(prior_period_end) IS prior_period_end),
    period_start         TEXT NOT NULL CHECK (date(period_start) IS period_start),
    prior_closing_minor  INTEGER NOT NULL,
    opening_minor        INTEGER NOT NULL,
    opening_source       TEXT NOT NULL CHECK (opening_source IN ('printed','computed','derived')),
    currency             TEXT NOT NULL CHECK (length(currency) = 3 AND currency NOT GLOB '*[^A-Z]*'),
    status               TEXT NOT NULL CHECK (status IN ('open','cleared','resolved')),
    detected_at          TEXT NOT NULL CHECK (detected_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z'),
    closed_at            TEXT CHECK (closed_at IS NULL OR closed_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z'),
    resolution_note      TEXT CHECK (resolution_note IS NULL OR length(resolution_note) BETWEEN 1 AND 500),
    CHECK (prior_statement_id <> statement_id),
    CHECK (prior_period_end < period_start),
    CHECK (julianday(period_start) - julianday(prior_period_end) <= 7),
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
