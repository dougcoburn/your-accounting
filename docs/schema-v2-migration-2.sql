-- =============================================================================
-- your-accounting kernel schema v2, migration 2 (2026-11-29)
-- =============================================================================
-- Upgrades a migration-1 database (PRAGMA user_version = 1) to the schema in
-- docs/schema-v2.sql (user_version 2). The kernel applies it on open, in one
-- transaction, with PRAGMA foreign_keys = OFF and legacy_alter_table = ON (the
-- SQLite "make other kinds of table schema changes" procedure), then checks
-- PRAGMA foreign_key_check, sets user_version 2 and appends a
-- schema_migrations row. Rows are copied unchanged: no data is rewritten.
--
-- 1. ledger_accounts gains kind 'other_asset' (asset; may back a financial
--    account). SQLite cannot change a CHECK in place, so the table is rebuilt
--    and its indexes and triggers are recreated byte for byte from
--    docs/schema-v2.sql.
-- 2. ledger_accounts_financial_kind: other_asset and gift_card ->
--    'other_asset' only; fixed_asset -> real_estate, vehicle; cash no longer
--    backs gift_card. Insert-only, so a migration-1 row that backed an
--    other_asset account with 'cash' or 'fixed_asset', or a gift_card account
--    with 'cash', stays.
-- 3. financial_accounts_black_box_cash: black box is for cash accounts only
--    (ADR 0005 amendment 2026-11-29). Insert-only, so an existing black-box
--    account of another kind stays readable.
-- Keep the statements below identical to docs/schema-v2.sql; the kernel test
-- migration_2_matches_the_fresh_schema compares the two.

CREATE TABLE ledger_accounts_m2 (
    id                   TEXT PRIMARY KEY CHECK (length(id) = 26 AND id NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*'),
    financial_account_id TEXT REFERENCES financial_accounts(id),
    account_type         TEXT NOT NULL CHECK (account_type IN ('asset','liability','equity','income','expense')),
    kind                 TEXT NOT NULL CHECK (kind IN ('cash','card','loan','investment','fixed_asset','other_asset','receivable','payable','clearing','opening_equity','equity','category')),
    parent_id            TEXT REFERENCES ledger_accounts(id),
    name                 TEXT NOT NULL CHECK (length(name) > 0),
    created_at           TEXT NOT NULL CHECK (created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*Z'),
    -- ADR 0008: categories are exactly the income/expense accounts
    CHECK ((kind = 'category') = (account_type IN ('income','expense'))),
    -- ADR 0008: only categories form a tree
    CHECK (parent_id IS NULL OR kind = 'category'),
    CHECK (parent_id IS NULL OR parent_id <> id),
    -- ADR 0008: kind is consistent with the account type
    CHECK (kind NOT IN ('cash','investment','fixed_asset','other_asset','receivable') OR account_type = 'asset'),
    CHECK (kind NOT IN ('card','loan','payable') OR account_type = 'liability'),
    CHECK (kind NOT IN ('opening_equity','equity') OR account_type = 'equity'),
    CHECK (kind <> 'clearing' OR account_type IN ('asset','liability')),
    -- ADR 0008: only balance-sheet account kinds are backed by a financial account
    CHECK (financial_account_id IS NULL OR kind IN ('cash','card','loan','investment','fixed_asset','other_asset'))
) STRICT;
INSERT INTO ledger_accounts_m2 (id, financial_account_id, account_type, kind, parent_id, name, created_at)
    SELECT id, financial_account_id, account_type, kind, parent_id, name, created_at FROM ledger_accounts;
DROP TABLE ledger_accounts;
ALTER TABLE ledger_accounts_m2 RENAME TO ledger_accounts;
CREATE INDEX ledger_accounts_children ON ledger_accounts(parent_id) WHERE parent_id IS NOT NULL;
CREATE INDEX ledger_accounts_financial ON ledger_accounts(financial_account_id) WHERE financial_account_id IS NOT NULL;

CREATE TRIGGER ledger_accounts_no_update BEFORE UPDATE ON ledger_accounts
BEGIN SELECT RAISE(ABORT, 'ADR 0008: ledger accounts are immutable; rename via reference_renames'); END;
CREATE TRIGGER ledger_accounts_no_delete BEFORE DELETE ON ledger_accounts
BEGIN SELECT RAISE(ABORT, 'ADR 0002: ledger accounts are never deleted'); END;
CREATE TRIGGER ledger_accounts_parent_valid BEFORE INSERT ON ledger_accounts
WHEN NEW.parent_id IS NOT NULL AND (
       (SELECT account_type FROM ledger_accounts WHERE id = NEW.parent_id) IS NOT NEW.account_type
    OR EXISTS (SELECT 1 FROM journal_postings WHERE ledger_account_id = NEW.parent_id))
BEGIN SELECT RAISE(ABORT, 'INV-003/ADR 0008: category parent must be a same-type category with no postings'); END;
CREATE TRIGGER ledger_accounts_financial_kind BEFORE INSERT ON ledger_accounts
WHEN NEW.financial_account_id IS NOT NULL AND NOT (
     (NEW.kind = 'cash'        AND (SELECT kind FROM financial_accounts WHERE id = NEW.financial_account_id) IN ('checking','savings','cash','store_credit'))
  OR (NEW.kind = 'card'        AND (SELECT kind FROM financial_accounts WHERE id = NEW.financial_account_id) = 'credit_card')
  OR (NEW.kind = 'loan'        AND (SELECT kind FROM financial_accounts WHERE id = NEW.financial_account_id) IN ('loan','other_liability'))
  OR (NEW.kind = 'investment'  AND (SELECT kind FROM financial_accounts WHERE id = NEW.financial_account_id) IN ('brokerage','retirement','hsa'))
  OR (NEW.kind = 'fixed_asset' AND (SELECT kind FROM financial_accounts WHERE id = NEW.financial_account_id) IN ('real_estate','vehicle'))
  OR (NEW.kind = 'other_asset' AND (SELECT kind FROM financial_accounts WHERE id = NEW.financial_account_id) IN ('gift_card','other_asset')))
BEGIN SELECT RAISE(ABORT, 'ADR 0008: ledger kind does not match the financial account kind'); END;
CREATE TRIGGER financial_accounts_black_box_cash BEFORE INSERT ON financial_accounts
WHEN NEW.tracking_mode = 'black_box' AND NEW.kind <> 'cash'
BEGIN SELECT RAISE(ABORT, 'ADR 0005: black box is for cash accounts only'); END;

PRAGMA user_version = 2;
