#!/usr/bin/env bash
# Smoke checks for docs/schema-v2.sql. SYNTHETIC data only (invented ids,
# accounts and amounts); never point this at a real database.
# Usage: docs/schema-v2-smoke.sh   (needs the sqlite3 CLI, >= 3.37)
set -euo pipefail
cd "$(dirname "$0")/.."
DB="$(mktemp -d)/smoke.sqlite"
trap 'rm -rf "$(dirname "$DB")"' EXIT
pass=0; fail=0
# Feed SQL on stdin (not as a command-line argument): on some sqlite3 CLIs
# (seen on macOS, SQLite 3.54.0) argument SQL plus -bail reports a foreign-key
# error instead of the constraint that actually rejected the statement.
run() { printf '%s\n%s\n' "PRAGMA foreign_keys=ON;" "$*" | sqlite3 -bail "$DB" 2>&1; }
ok() {   # ok NAME SQL
  if out=$(run "$2"); then echo "PASS  $1"; pass=$((pass+1)); else echo "FAIL  $1: $out"; fail=$((fail+1)); fi
}
rejects() {   # rejects NAME EXPECTED-ERROR-SUBSTRING SQL
  if out=$(run "$3"); then echo "FAIL  $1: was accepted"; fail=$((fail+1));
  elif grep -qF -- "$2" <<<"$out"; then echo "PASS  $1 -> ${out##*: }"; pass=$((pass+1));
  else echo "FAIL  $1: wrong error: $out"; fail=$((fail+1)); fi
}
equals() {   # equals NAME EXPECTED SQL
  out=$(run "$3" || true)
  if [[ "$out" == "$2" ]]; then echo "PASS  $1"; pass=$((pass+1)); else echo "FAIL  $1: got [$out] want [$2]"; fail=$((fail+1)); fi
}

sqlite3 -bail "$DB" < docs/schema-v2.sql && echo "PASS  schema loads (user_version $(sqlite3 "$DB" 'PRAGMA user_version'))"

# Synthetic ULIDs: 22-char prefix + 4-char suffix (Crockford base32).
P=01J0000000000000000000
T=2026-01-02T03:04:05Z

rejects "ids use Crockford base32 (L, O, I, U are invalid)" "CHECK constraint failed" "INSERT INTO parties(id,name,created_at) VALUES('${P}LOIU','Bad id','$T');"
ok "setup: entity, accounts, category tree (synthetic)" "
BEGIN;
INSERT INTO entity(id,party_id,name,created_at) VALUES('${P}ENT1','${P}PTY1','Synthetic Household','$T');
INSERT INTO parties(id,name,label,created_at) VALUES('${P}SHP1','Example Grocer','vendor','$T');
INSERT INTO recipes VALUES('card_purchase','1.0.0'),('correction','1.0.0');
INSERT INTO feeds VALUES('${P}FED1','monarch_csv','Synthetic feed');
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,last4,created_at) VALUES('${P}FAC1','Card','credit_card','USD','transparent','0000','$T');
INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}AC01','${P}FAC1','liability','card','Card','$T');
INSERT INTO ledger_accounts(id,account_type,kind,name,created_at) VALUES('${P}AX10','expense','category','Food','$T');
INSERT INTO ledger_accounts(id,account_type,kind,parent_id,name,created_at) VALUES('${P}AX11','expense','category','${P}AX10','Groceries','$T');
INSERT INTO ledger_accounts(id,account_type,kind,parent_id,name,created_at) VALUES('${P}AX12','expense','category','${P}AX10','Dining','$T');
INSERT INTO ledger_accounts(id,account_type,kind,name,created_at) VALUES('${P}AR01','asset','receivable','Claims receivable','$T');
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FAB1','Brokerage','brokerage','USD','transparent','$T');
INSERT INTO tags(id,name) VALUES('${P}TG01','synthetic-tag');
INSERT INTO evidence_objects(sha256,size_bytes,recorded_at) VALUES('$(printf 'b%.0s' {1..64})',10,'$T');
INSERT INTO evidence_documents(id,sha256,recorded_at) VALUES('${P}D0C1','$(printf 'b%.0s' {1..64})','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C001',0,1,'setup','smoke','$T');
COMMIT;"

ok "commit 2: import + card purchase reconciled, plus a synthetic claim, in one commit" "
BEGIN;
INSERT INTO observations(id,feed_id,external_id,financial_account_id,occurred_date,posted_date,direction,amount_minor,currency,row_hash,payload_json,commit_id,recorded_at)
  VALUES('${P}B001','${P}FED1','synthetic-1','${P}FAC1','2025-10-30','2025-11-01','outflow',4250,'USD','$(printf 'a%.0s' {1..64})','{\"synthetic\":true}','${P}C002','$T');
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV01','${P}C002','card_purchase','1.0.0','2025-10-30','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor,party_id) VALUES('${P}PS01','${P}EV01','${P}AX11','USD','debit',4250,'${P}SHP1');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS02','${P}EV01','${P}AC01','USD','credit',4250);
INSERT INTO posting_observations VALUES('${P}PS02','${P}B001');
INSERT INTO settlement_groups(id,recipe_id,recipe_version,commit_id,recorded_at) VALUES('${P}GRP1','card_purchase','1.0.0','${P}C002','$T');
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS11','${P}GRP1',1,'reconciled','${P}C002','$T');
INSERT INTO settlement_postings VALUES('${P}GRP1','${P}PS02','${P}C002');
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV0A','${P}C002','card_purchase','1.0.0','2025-10-30','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS0A','${P}EV0A','${P}AR01','USD','debit',1000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS0B','${P}EV0A','${P}AC01','USD','credit',1000);
INSERT INTO obligations(id,party_id,direction,ledger_account_id,currency,original_minor,opened_event_id,commit_id,recorded_at) VALUES('${P}0B01','${P}SHP1','receivable','${P}AR01','USD',1000,'${P}EV0A','${P}C002','$T');
INSERT INTO obligation_postings VALUES('${P}0B01','${P}PS0A');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C002',1,2,'interpret','smoke','$T');
COMMIT;"

equals "review state derived: reconciled" "reconciled" "SELECT review_state FROM observation_review_state WHERE observation_id='${P}B001';"

# --- append-only ---------------------------------------------------------------
rejects "UPDATE of an event fact is rejected" "only superseded_by may be set" "UPDATE accounting_events SET description='edited' WHERE id='${P}EV01';"
rejects "UPDATE of effective_date is rejected" "only superseded_by may be set" "UPDATE accounting_events SET effective_date='2025-10-31' WHERE id='${P}EV01';"
rejects "DELETE of an event is rejected" "accounting_events rows are never deleted" "DELETE FROM accounting_events WHERE id='${P}EV01';"
rejects "UPDATE of a posting is rejected" "never updated" "UPDATE journal_postings SET amount_minor=1 WHERE id='${P}PS01';"
rejects "DELETE of a posting is rejected" "never deleted" "DELETE FROM journal_postings WHERE id='${P}PS01';"
rejects "DELETE of an observation is rejected (void instead)" "void an observation" "DELETE FROM observations WHERE id='${P}B001';"
rejects "superseded_by without a reversal is rejected" "only superseded_by may be set" "UPDATE accounting_events SET superseded_by='${P}EV01' WHERE id='${P}EV01';"
rejects "posting added to a sealed event is rejected" "open commit" "INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PSX1','${P}EV01','${P}AX11','USD','debit',1);"

# --- correction: reversal + replacement, superseded_by set in the same commit ---
ok "commit 3: recategorize (reversal + replacement, flag set once, regroup)" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id) VALUES('${P}EV02','${P}C003','correction','1.0.0','2025-10-30','$T','${P}EV01');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS03','${P}EV02','${P}AX11','USD','credit',4250);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS04','${P}EV02','${P}AC01','USD','debit',4250);
UPDATE accounting_events SET superseded_by='${P}EV02' WHERE id='${P}EV01';
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV03','${P}C003','card_purchase','1.0.0','2025-10-30','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS05','${P}EV03','${P}AX12','USD','debit',4250);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS06','${P}EV03','${P}AC01','USD','credit',4250);
INSERT INTO posting_observations VALUES('${P}PS06','${P}B001');
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS12','${P}GRP1',2,'dissolved','${P}C003','$T');
INSERT INTO settlement_groups(id,recipe_id,recipe_version,commit_id,recorded_at) VALUES('${P}GRP2','card_purchase','1.0.0','${P}C003','$T');
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS21','${P}GRP2',1,'reconciled','${P}C003','$T');
INSERT INTO settlement_postings VALUES('${P}GRP2','${P}PS06','${P}C003');
INSERT INTO commits(id,expected_revision,seq,kind,actor,reason,recorded_at) VALUES('${P}C003',2,3,'correct','smoke','recategorize','$T');
COMMIT;"

rejects "superseded_by cannot be set a second time" "only superseded_by may be set" "UPDATE accounting_events SET superseded_by='${P}EV03' WHERE id='${P}EV01';"
rejects "superseded_by cannot be cleared" "only superseded_by may be set" "UPDATE accounting_events SET superseded_by=NULL WHERE id='${P}EV01';"
rejects "superseded_by cannot be set after the reversal's commit sealed" "only superseded_by may be set" "UPDATE accounting_events SET superseded_by='${P}EV02' WHERE id='${P}EV01';"
rejects "a reversal must flag its target in the same commit" "must be flagged superseded_by" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id) VALUES('${P}EV04','${P}C004','correction','1.0.0','2025-10-30','$T','${P}EV03');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS07','${P}EV04','${P}AX12','USD','credit',4250);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS08','${P}EV04','${P}AC01','USD','debit',4250);
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C004',3,4,'correct','smoke','$T');
COMMIT;"
rejects "a reversal of a reversal is rejected (AT-033 reverses the replacement)" "a reversal targets a current non-reversal event" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id) VALUES('${P}EV05','${P}C004','correction','1.0.0','2025-10-30','$T','${P}EV02');
COMMIT;"
rejects "a reversal must keep its target's effective date" "keeps its effective date" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id) VALUES('${P}EV05','${P}C004','correction','1.0.0','2025-11-15','$T','${P}EV03');
COMMIT;"

# --- commit validator backstop --------------------------------------------------
rejects "INV-001 unbalanced event is rejected and nothing persists (AT-013)" "INV-001" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV06','${P}C004','card_purchase','1.0.0','2025-10-31','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS09','${P}EV06','${P}AX11','USD','debit',1000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS10','${P}EV06','${P}AC01','USD','credit',999);
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C004',3,4,'interpret','smoke','$T');
COMMIT;"
equals "no partial state after the rejected commit" "0" "SELECT count(*) FROM accounting_events WHERE id='${P}EV06';"
rejects "INV-001 balances per currency: USD debit vs EUR credit is rejected" "INV-001: event does not balance per currency" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV0C','${P}C004','card_purchase','1.0.0','2025-10-31','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS1C','${P}EV0C','${P}AX11','USD','debit',1000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS1D','${P}EV0C','${P}AX12','EUR','credit',1000);
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C004',3,4,'interpret','smoke','$T');
COMMIT;"
rejects "a transaction that never writes its commits row fails at COMMIT" "FOREIGN KEY constraint failed" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV07','${P}C009','card_purchase','1.0.0','2025-10-31','$T');
COMMIT;"
rejects "stale revision is rejected (AT-032)" "AT-032" "INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C005',2,3,'interpret','smoke','$T');"
rejects "seq must equal expected_revision + 1" "CHECK constraint failed: seq = expected_revision + 1" "INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C005',3,5,'interpret','smoke','$T');"
rejects "INV-003 posting to a non-leaf category is rejected" "leaf category" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV08','${P}C004','card_purchase','1.0.0','2025-10-31','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS11','${P}EV08','${P}AX10','USD','debit',500);
COMMIT;"
rejects "INV-006 a draft group cannot hold postings" "INV-006" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV09','${P}C004','card_purchase','1.0.0','2025-10-31','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS12','${P}EV09','${P}AX11','USD','debit',500);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS13','${P}EV09','${P}AC01','USD','credit',500);
INSERT INTO settlement_groups(id,recipe_id,recipe_version,commit_id,recorded_at) VALUES('${P}GRP3','card_purchase','1.0.0','${P}C004','$T');
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS31','${P}GRP3',1,'draft','${P}C004','$T');
INSERT INTO settlement_postings VALUES('${P}GRP3','${P}PS13','${P}C004');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C004',3,4,'interpret','smoke','$T');
COMMIT;"
rejects "ADR 0006 a posting joins at most one group" "UNIQUE constraint failed: settlement_postings.posting_id" "
BEGIN;
INSERT INTO settlement_groups(id,recipe_id,recipe_version,commit_id,recorded_at) VALUES('${P}GRP4','card_purchase','1.0.0','${P}C004','$T');
INSERT INTO settlement_postings VALUES('${P}GRP4','${P}PS06','${P}C004');
COMMIT;"
rejects "ADR 0004 a second entity row is rejected" "UNIQUE constraint failed: entity.singleton" "INSERT INTO entity(id,party_id,name,created_at) VALUES('${P}ENT2','${P}PTY2','Other','$T');"
rejects "ADR 0003 entities have no visibility column" "no such column: visibility" "SELECT visibility FROM entity;"
rejects "ADR 0004 amendment: postings carry no row-level entity_id" "no such column: entity_id" "SELECT entity_id FROM journal_postings;"
rejects "ADR 0008 amendment: ledger accounts carry no row-level entity_id" "no such column: entity_id" "SELECT entity_id FROM ledger_accounts;"
rejects "money is integer minor units (STRICT rejects a float)" "cannot store REAL value in INTEGER column" "
BEGIN;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV10','${P}C004','card_purchase','1.0.0','2025-10-31','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS14','${P}EV10','${P}AX11','USD','debit',12.5);
COMMIT;"
rejects "ids must be ULIDs" "CHECK constraint failed" "INSERT INTO parties(id,name,created_at) VALUES('je_1','Bad id','$T');"
rejects "an observation binds a financial account or a cross-check account, not neither" "CHECK constraint failed" "
INSERT INTO observations(id,feed_id,external_id,occurred_date,direction,amount_minor,currency,row_hash,payload_json,commit_id,recorded_at)
  VALUES('${P}B00X','${P}FED1','synthetic-x','2025-10-30','outflow',100,'USD','$(printf 'b%.0s' {1..64})','{}','${P}C004','$T');"
rejects "observation natural key is unique (feed + external id + account)" "UNIQUE constraint failed: observations.feed_id, observations.external_id, observations.financial_account_id" "
BEGIN;
INSERT INTO observations(id,feed_id,external_id,financial_account_id,occurred_date,direction,amount_minor,currency,row_hash,payload_json,commit_id,recorded_at)
  VALUES('${P}B002','${P}FED1','synthetic-1','${P}FAC1','2025-10-30','outflow',4250,'USD','$(printf 'a%.0s' {1..64})','{}','${P}C004','$T');
COMMIT;"

equals "linked line origin is observed" "observed" "SELECT origin FROM posting_origin WHERE posting_id='${P}PS06';"
ok "a void tombstones the observation and leaves the linked event current" "
BEGIN;
INSERT INTO observation_voids(id,observation_id,reason,commit_id,recorded_at) VALUES('${P}V001','${P}B001','duplicate','${P}C004','$T');
SELECT CASE WHEN
  (SELECT origin FROM posting_origin WHERE posting_id='${P}PS06') = 'expected'
  AND (SELECT superseded_by FROM accounting_events WHERE id='${P}EV03') IS NULL
  AND (SELECT count(*) FROM accounting_events WHERE reverses_id IS NOT NULL) = 1
  AND NOT EXISTS (SELECT 1 FROM observation_review_state WHERE observation_id='${P}B001')
THEN 1 ELSE 1/0 END;
ROLLBACK;"
rejects "commit kind void is not a kernel kind" "CHECK constraint failed" "INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C0V0',3,4,'void','smoke','$T');"
rejects "ADR 0005 no valuation snapshot on a card account" "valuation snapshots only on non-cash asset accounts" "
BEGIN;
INSERT INTO valuation_snapshots(id,financial_account_id,as_of,value_minor,currency,source,commit_id,recorded_at) VALUES('${P}VS01','${P}FAC1','2025-10-31',100,'USD','manual','${P}C004','$T');
COMMIT;"
rejects "INV-008/AT-030 a reconciled group with a clearing residual is rejected" "nonzero clearing residual" "
BEGIN;
INSERT INTO ledger_accounts(id,account_type,kind,name,created_at) VALUES('${P}AC02','asset','clearing','Clearing','$T');
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV11','${P}C004','card_purchase','1.0.0','2025-10-31','$T');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS15','${P}EV11','${P}AC02','USD','debit',1000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS16','${P}EV11','${P}AC01','USD','credit',1000);
INSERT INTO settlement_groups(id,recipe_id,recipe_version,commit_id,recorded_at) VALUES('${P}GRP5','card_purchase','1.0.0','${P}C004','$T');
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS51','${P}GRP5',1,'reconciled','${P}C004','$T');
INSERT INTO settlement_postings VALUES('${P}GRP5','${P}PS15','${P}C004');
INSERT INTO settlement_postings VALUES('${P}GRP5','${P}PS16','${P}C004');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C004',3,4,'settle','smoke','$T');
COMMIT;"

# --- PR 19 fix 2: caller-supplied expected_revision (two writers saw revision 3)
ok "writer A (expected_revision 3, from the caller) commits revision 4" "
BEGIN IMMEDIATE;
INSERT INTO user_grants(id,user_id,role,commit_id,recorded_at) VALUES('${P}6G01','${P}H0M1','owner','${P}CA04','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CA04',3,4,'grant','writer-a','$T');
COMMIT;"
rejects "writer B (also saw revision 3) is rejected as stale (AT-032)" "AT-032: stale revision" "
BEGIN IMMEDIATE;
INSERT INTO user_grants(id,user_id,role,commit_id,recorded_at) VALUES('${P}6G02','${P}H0M2','viewer','${P}CB04','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CB04',3,4,'grant','writer-b','$T');
COMMIT;"
equals "writer B left nothing behind" "0" "SELECT count(*) FROM user_grants WHERE id='${P}6G02';"

# --- PR 19 Q3: dissolving a reconciled group must reverse (and repost) its legs
rejects "dissolving a reconciled group without reversing its legs is rejected" "must reverse all of its legs" "
BEGIN IMMEDIATE;
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS22','${P}GRP2',2,'dissolved','${P}C005','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C005',4,5,'correct','smoke','$T');
COMMIT;"
rejects "dissolving with a reversal but no repost of the observed leg is rejected" "must be reposted in the same commit" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id) VALUES('${P}EV12','${P}C005','correction','1.0.0','2025-10-30','$T','${P}EV03');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS17','${P}EV12','${P}AX12','USD','credit',4250);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS18','${P}EV12','${P}AC01','USD','debit',4250);
UPDATE accounting_events SET superseded_by='${P}EV12' WHERE id='${P}EV03';
INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS22','${P}GRP2',2,'dissolved','${P}C005','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C005',4,5,'correct','smoke','$T');
COMMIT;"

# --- PR 19 Q5: reference data is immutable; renames are appended
rejects "in-place rename of a party is rejected" "parties are immutable" "UPDATE parties SET name='Renamed' WHERE id='${P}SHP1';"
rejects "in-place rename of a ledger account is rejected" "ledger accounts are immutable" "UPDATE ledger_accounts SET name='Renamed' WHERE id='${P}AX11';"
ok "rename by appending to reference_renames" "INSERT INTO reference_renames(id,target_kind,target_id,name,recorded_at) VALUES('${P}RN01','party','${P}SHP1','Example Grocer Co','$T');"
equals "current name comes from the latest rename" "Example Grocer Co" "SELECT name FROM reference_current_names WHERE target_id='${P}SHP1';"
rejects "rename of a missing target is rejected" "rename target does not exist" "INSERT INTO reference_renames(id,target_kind,target_id,name,recorded_at) VALUES('${P}RN02','tag','${P}SHP1','x','$T');"

# --- PR 19 nit 3: every commit-scoped table rejects rows for a sealed commit (C001)
S=${P}C001
HB=$(printf 'b%.0s' {1..64}); HC=$(printf 'c%.0s' {1..64})
sealed() { rejects "sealed commit rejects a new $1 row" "commit already sealed" "$2"; }
sealed user_grants "INSERT INTO user_grants(id,user_id,role,commit_id,recorded_at) VALUES('${P}6G09','${P}H0M9','viewer','$S','$T');"
sealed accounting_events "INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at) VALUES('${P}EV99','$S','card_purchase','1.0.0','2025-10-31','$T');"
sealed evidence_deletions "INSERT INTO evidence_deletions(id,sha256,reason,commit_id,recorded_at) VALUES('${P}ED01','$HB','test','$S','$T');"
sealed evidence_links "INSERT INTO evidence_links(id,document_id,event_id,commit_id) VALUES('${P}E701','${P}D0C1','${P}EV01','$S');"
sealed import_runs "INSERT INTO import_runs(id,feed_id,importer_id,importer_version,commit_id,recorded_at) VALUES('${P}1R01','${P}FED1','monarch','0.1','$S','$T');"
sealed observations "INSERT INTO observations(id,feed_id,external_id,financial_account_id,occurred_date,direction,amount_minor,currency,row_hash,payload_json,commit_id,recorded_at) VALUES('${P}B009','${P}FED1','synthetic-9','${P}FAC1','2025-10-31','outflow',100,'USD','$HC','{}','$S','$T');"
sealed observation_revisions "INSERT INTO observation_revisions(id,observation_id,occurred_date,direction,amount_minor,currency,row_hash,payload_json,commit_id,recorded_at) VALUES('${P}RV09','${P}B001','2025-10-30','outflow',100,'USD','$HC','{}','$S','$T');"
sealed observation_voids "INSERT INTO observation_voids(id,observation_id,reason,commit_id,recorded_at) VALUES('${P}V009','${P}B001','duplicate','$S','$T');"
sealed settlement_groups "INSERT INTO settlement_groups(id,recipe_id,recipe_version,commit_id,recorded_at) VALUES('${P}GRP9','card_purchase','1.0.0','$S','$T');"
sealed settlement_group_states "INSERT INTO settlement_group_states(id,group_id,seq,state,commit_id,recorded_at) VALUES('${P}GS29','${P}GRP2',2,'dissolved','$S','$T');"
sealed settlement_postings "INSERT INTO settlement_postings VALUES('${P}GRP2','${P}PS05','$S');"
sealed obligations "INSERT INTO obligations(id,party_id,direction,ledger_account_id,currency,original_minor,opened_event_id,commit_id,recorded_at) VALUES('${P}0B09','${P}SHP1','receivable','${P}AR01','USD',100,'${P}EV0A','$S','$T');"
sealed obligation_settlements "INSERT INTO obligation_settlements(id,obligation_id,event_id,kind,amount_minor,commit_id,recorded_at) VALUES('${P}0S01','${P}0B01','${P}EV0A','payment',100,'$S','$T');"
sealed statements "INSERT INTO statements(id,financial_account_id,period_start,period_end,commit_id,recorded_at) VALUES('${P}ST01','${P}FAC1','2025-10-01','2025-10-31','$S','$T');"
sealed balance_assertions "INSERT INTO balance_assertions(id,financial_account_id,cutoff,balance_minor,currency,source,commit_id,recorded_at) VALUES('${P}BA01','${P}FAC1','2025-10-31',4250,'USD','manual','$S','$T');"
sealed valuation_snapshots "INSERT INTO valuation_snapshots(id,financial_account_id,as_of,value_minor,currency,source,commit_id,recorded_at) VALUES('${P}VS09','${P}FAB1','2025-10-31',100,'USD','manual','$S','$T');"
sealed journal_postings "INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS99','${P}EV01','${P}AX11','USD','debit',1);"
sealed posting_tags "INSERT INTO posting_tags VALUES('${P}PS01','${P}TG01');"
sealed posting_observations "INSERT INTO posting_observations VALUES('${P}PS02','${P}B001');"
sealed refund_links "INSERT INTO refund_links(id,refund_posting_id,purchase_posting_id,amount_minor) VALUES('${P}R701','${P}PS03','${P}PS01',100);"
sealed obligation_postings "INSERT INTO obligation_postings VALUES('${P}0B01','${P}PS01');"
sealed settlement_draft_participants "INSERT INTO settlement_draft_participants(id,group_state_id,role,expected_json) VALUES('${P}DP01','${P}GS11','expected','{}');"
sealed kernel_state "INSERT INTO kernel_state(id,state_key,active,code,commit_id,recorded_at) VALUES('${P}FRZ9','freeze',1,'UnsealedRows','$S','$T');"
equals "all 24 commit-scoped tables are covered by doctor_unsealed_rows" "24|24" "SELECT count(*), sum(instr((SELECT sql FROM sqlite_master WHERE name='doctor_unsealed_rows'), char(39)||t||char(39)) > 0) FROM (SELECT DISTINCT tbl_name AS t FROM sqlite_master WHERE type='trigger' AND name GLOB '*_open_commit');"

# --- read models ----------------------------------------------------------------
equals "register hides the superseded entry and its reversal" "${P}EV03
${P}EV0A" "SELECT id FROM register_events ORDER BY id;"
equals "audit keeps all events with lineage" "${P}EV01|${P}EV02
${P}EV02|
${P}EV03|
${P}EV0A|" "SELECT id, coalesce(superseded_by,'') FROM accounting_events ORDER BY id;"
equals "balances are the plain sum of all postings" "${P}AC01|5250
${P}AR01|1000
${P}AX11|0
${P}AX12|4250" "SELECT ledger_account_id, balance_minor FROM account_balances ORDER BY 1;"
equals "trial balance closes per currency (AT-034)" "0" "SELECT sum(net_debit_minor) FROM trial_balance WHERE currency='USD';"
equals "doctor views are clean" "0|0|0|0" "SELECT (SELECT count(*) FROM doctor_unbalanced_events),(SELECT count(*) FROM doctor_superseded_drift),(SELECT count(*) FROM doctor_observation_double_consumed),(SELECT count(*) FROM doctor_unsealed_rows);"
equals "integrity and foreign keys clean" "ok" "PRAGMA integrity_check; PRAGMA foreign_key_check;"

# --- U17: kernel_state freeze row, commits.kind includes freeze -----------------
ok "U17 freeze commit seals a kernel_state row" "
BEGIN;
INSERT INTO kernel_state(id,state_key,active,code,commit_id,recorded_at) VALUES('${P}FRZ1','freeze',1,'UnsealedRows','${P}CFR1','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CFR1',(SELECT coalesce(max(seq),0) FROM commits),(SELECT coalesce(max(seq),0) FROM commits)+1,'freeze','smoke','$T');
COMMIT;"
rejects "U17 kernel_state is append-only" "never updated" "UPDATE kernel_state SET active=0 WHERE id='${P}FRZ1';"
rejects "U17 kernel_state is never deleted" "never deleted" "DELETE FROM kernel_state WHERE id='${P}FRZ1';"
ok "U17 clear appends active=0 and leaves the prior row" "
BEGIN;
INSERT INTO kernel_state(id,state_key,active,code,commit_id,recorded_at) VALUES('${P}FRZ2','freeze',0,'UnsealedRows','${P}CFR2','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CFR2',(SELECT coalesce(max(seq),0) FROM commits),(SELECT coalesce(max(seq),0) FROM commits)+1,'freeze','smoke','$T');
COMMIT;"
equals "U17 latest freeze row is the clear" "0" "SELECT k.active FROM kernel_state k JOIN commits c ON c.id = k.commit_id WHERE k.state_key='freeze' ORDER BY c.seq DESC LIMIT 1;"
equals "U17 clear does not update the prior freeze row" "1" "SELECT active FROM kernel_state WHERE id='${P}FRZ1';"


# --- ADR 0004 rewrite: recipe halves (no outbox/inbox). Household half of a
# synthetic \$1,200.00 payment for Dragonfly (counterpart entity ${P}ENTD).
R=$(sqlite3 "$DB" "SELECT max(seq) FROM commits"); N=$((R+1))
rejects "ADR 0004 outbox and inbox tables are gone" "no such table: cross_entity_outbox" "SELECT 1 FROM cross_entity_outbox;"
ok "ADR 0004 a recipe half commits with its recipe fields and one expectation" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV20','${P}CR01','card_purchase','1.0.0','2026-01-01','$T','${P}RR01','${P}ENTD');
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV20','USD',120000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS20','${P}EV20','${P}AR01','USD','debit',120000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS21','${P}EV20','${P}AC01','USD','credit',120000);
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CR01',$R,$N,'cross_entity','smoke','$T');
COMMIT;"
R=$N; N=$((R+1))
rejects "ADR 0004 a second current half with the same recipe_instance_id is rejected" "UNIQUE constraint failed: accounting_events.recipe_instance_id" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV21','${P}CR02','card_purchase','1.0.0','2026-01-01','$T','${P}RR01','${P}ENTD');
COMMIT;"
rejects "ADR 0004 recipe fields are all-or-none" "CHECK constraint failed" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id) VALUES('${P}EV21','${P}CR02','card_purchase','1.0.0','2026-01-01','$T','${P}RR02');
COMMIT;"
rejects "ADR 0004 counterpart_entity_id cannot be this database's entity" "counterpart_entity_id must be another entity" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV21','${P}CR02','card_purchase','1.0.0','2026-01-01','$T','${P}RR02','${P}ENT1');
COMMIT;"
rejects "ADR 0004 a reversal carries no recipe fields" "CHECK constraint failed" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV22','${P}CR02','correction','1.0.0','2026-01-01','$T','${P}EV20','${P}RR01','${P}ENTD');
COMMIT;"
ok "ADR 0004 correcting a half: reversal without recipe fields, replacement keeps recipe_instance_id" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,reverses_id) VALUES('${P}EV22','${P}CR02','correction','1.0.0','2026-01-01','$T','${P}EV20');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS22','${P}EV22','${P}AR01','USD','credit',120000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS23','${P}EV22','${P}AC01','USD','debit',120000);
UPDATE accounting_events SET superseded_by='${P}EV22' WHERE id='${P}EV20';
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV23','${P}CR02','card_purchase','1.0.0','2026-01-01','$T','${P}RR01','${P}ENTD');
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV23','USD',110000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS24','${P}EV23','${P}AR01','USD','debit',110000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS25','${P}EV23','${P}AC01','USD','credit',110000);
INSERT INTO commits(id,expected_revision,seq,kind,actor,reason,recorded_at) VALUES('${P}CR02',$R,$N,'correct','smoke','amount fix','$T');
COMMIT;"
equals "ADR 0004 exactly one current half per recipe instance after the correction" "${P}EV23" "SELECT id FROM accounting_events WHERE recipe_instance_id='${P}RR01' AND superseded_by IS NULL;"
R=$N; N=$((R+1))
rejects "ADR 0004 a reversal carries no counterpart expectations" "belong to a recipe half" "
BEGIN IMMEDIATE;
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV22','USD',120000);
COMMIT;"
rejects "ADR 0004 expectations are commit-scoped through their event (sealed)" "commit already sealed" "INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV23','EUR',1);"
rejects "ADR 0004 a recipe half with no expectation is rejected at the seal" "needs at least one counterpart expectation" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV24','${P}CR03','card_purchase','1.0.0','2026-01-02','$T','${P}RR03','${P}ENTD');
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS26','${P}EV24','${P}AR01','USD','debit',500);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS27','${P}EV24','${P}AC01','USD','credit',500);
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CR03',$R,$N,'cross_entity','smoke','$T');
COMMIT;"
ok "ADR 0004 one half may expect two currencies (USD and EUR, balanced per currency)" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV25','${P}CR03','card_purchase','1.0.0','2026-01-02','$T','${P}RR04','${P}ENTD');
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV25','USD',50000);
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV25','EUR',30000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS28','${P}EV25','${P}AR01','USD','debit',50000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS29','${P}EV25','${P}AC01','USD','credit',50000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS2A','${P}EV25','${P}AR01','EUR','debit',30000);
INSERT INTO journal_postings(id,event_id,ledger_account_id,currency,side,amount_minor) VALUES('${P}PS2B','${P}EV25','${P}AX12','EUR','credit',30000);
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}CR03',$R,$N,'cross_entity','smoke','$T');
COMMIT;"
equals "ADR 0004 the two-currency half stored one expectation per currency" "EUR|30000
USD|50000" "SELECT currency, expected_amount_minor FROM event_counterpart_expectations WHERE event_id='${P}EV25' ORDER BY currency;"
R=$N; N=$((R+1))
rejects "ADR 0004 a duplicate currency on one half is rejected" "UNIQUE constraint failed: event_counterpart_expectations.event_id, event_counterpart_expectations.currency" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV26','${P}CR04','card_purchase','1.0.0','2026-01-02','$T','${P}RR05','${P}ENTD');
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV26','USD',100);
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV26','USD',200);
COMMIT;"
rejects "ADR 0004 a zero expected amount is rejected" "CHECK constraint failed" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV26','${P}CR04','card_purchase','1.0.0','2026-01-02','$T','${P}RR05','${P}ENTD');
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV26','USD',0);
COMMIT;"
rejects "ADR 0004 a negative expected amount is rejected" "CHECK constraint failed" "
BEGIN IMMEDIATE;
INSERT INTO accounting_events(id,commit_id,recipe_id,recipe_version,effective_date,recorded_at,recipe_instance_id,counterpart_entity_id) VALUES('${P}EV26','${P}CR04','card_purchase','1.0.0','2026-01-02','$T','${P}RR05','${P}ENTD');
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV26','USD',-5);
COMMIT;"
rejects "ADR 0004 expectations on a plain event are rejected" "belong to a recipe half" "
BEGIN IMMEDIATE;
INSERT INTO event_counterpart_expectations(event_id,currency,expected_amount_minor) VALUES('${P}EV0A','USD',100);
COMMIT;"

# --- Migration 2 (2026-11-29): other_asset ledger kind; black box is cash only
ok "migration 2: an other_asset account is backed by an other_asset ledger account" "
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FXT1','Other asset','other_asset','USD','transparent','$T');
INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GXT1','${P}FXT1','asset','other_asset','Other asset','$T');"
rejects "migration 2: other_asset is no longer a fixed_asset" "ledger kind does not match" "
INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GXT2','${P}FXT1','asset','fixed_asset','Other asset','$T');"
rejects "migration 2: other_asset is no longer cash" "ledger kind does not match" "
INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GXT3','${P}FXT1','asset','cash','Other asset','$T');"
ok "migration 2: a gift card is backed by an other_asset ledger account" "
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FGT1','Gift card','gift_card','USD','transparent','$T');
INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GGT1','${P}FGT1','asset','other_asset','Gift card','$T');"
rejects "migration 2: a gift card is no longer cash" "ledger kind does not match" "
INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GGT2','${P}FGT1','asset','cash','Gift card','$T');"
rejects "migration 2: other_asset is an asset kind" "CHECK constraint failed" "
INSERT INTO ledger_accounts(id,account_type,kind,name,created_at) VALUES('${P}GXT4','liability','other_asset','Wrong side','$T');"
rejects "migration 2: black box is for cash accounts only (brokerage)" "black box is for cash accounts only" "
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FBB1','Brokerage','brokerage','USD','black_box','$T');"
ok "migration 2: a black-box cash account is accepted" "
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FCB1','Cash','cash','USD','black_box','$T');"
M1="$(dirname "$DB")/m1.sqlite"
sqlite3 -bail "$M1" < accounting-core/crates/accounting-kernel/tests/fixtures/schema-v2-at-migration-1.sql
sqlite3 -bail "$M1" "PRAGMA foreign_keys=ON; INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FXM1','Old other','other_asset','USD','transparent','$T'); INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GXM1','${P}FXM1','asset','fixed_asset','Old other','$T'); INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FBM1','Old brokerage','brokerage','USD','black_box','$T'); INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FGM1','Old gift card','gift_card','USD','transparent','$T'); INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('${P}GGM1','${P}FGM1','asset','cash','Old gift card','$T');"
if { echo "PRAGMA foreign_keys=OFF; PRAGMA legacy_alter_table=ON; BEGIN;"; cat docs/schema-v2-migration-2.sql; echo "COMMIT; PRAGMA legacy_alter_table=OFF;"; } | sqlite3 -bail "$M1"; then
  echo "PASS  migration 2 applies to a migration-1 database"; pass=$((pass+1))
else echo "FAIL  migration 2 did not apply"; fail=$((fail+1)); fi
if { echo "PRAGMA foreign_keys=ON; BEGIN;"; cat docs/schema-v2-migration-3.sql; echo "COMMIT;"; } | sqlite3 -bail "$M1"; then
  echo "PASS  migration 3 applies after migration 2"; pass=$((pass+1))
else echo "FAIL  migration 3 did not apply"; fail=$((fail+1)); fi
schema_of() { sqlite3 "$1" "SELECT type, name, replace(sql, 'CREATE TABLE \"ledger_accounts\"', 'CREATE TABLE ledger_accounts') FROM sqlite_master ORDER BY type, name;"; }
FRESH="$(dirname "$DB")/fresh.sqlite"; sqlite3 -bail "$FRESH" < docs/schema-v2.sql
if [[ "$(schema_of "$M1")" == "$(schema_of "$FRESH")" ]]; then
  echo "PASS  migrations 2 and 3 leave the same schema as a fresh database"; pass=$((pass+1))
else echo "FAIL  migrated schema differs from docs/schema-v2.sql"; fail=$((fail+1)); fi
if [[ "$(sqlite3 "$M1" "PRAGMA user_version; SELECT count(*) FROM pragma_foreign_key_check; SELECT kind FROM ledger_accounts WHERE id='${P}GXM1'; SELECT tracking_mode FROM financial_accounts WHERE id='${P}FBM1'; SELECT kind FROM ledger_accounts WHERE id='${P}GGM1';")" == $'3\n0\nfixed_asset\nblack_box\ncash' ]]; then
  echo "PASS  migrations 2 and 3 keep migration-1 rows unchanged (user_version 3, no FK errors)"; pass=$((pass+1))
else echo "FAIL  migration 2 changed rows or version"; fail=$((fail+1)); fi

# --- Migration 3 (ADR 0014): statement movements and account issues, mutable side tables
ok "migration 3 setup: a checking account with three statements (synthetic)" "
BEGIN;
INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('${P}FCH3','Checking','checking','USD','transparent','$T');
INSERT INTO statements(id,financial_account_id,period_start,period_end,commit_id,recorded_at) VALUES('${P}S301','${P}FCH3','2026-08-01','2026-08-31','${P}C301','$T');
INSERT INTO statements(id,financial_account_id,period_start,period_end,commit_id,recorded_at) VALUES('${P}S302','${P}FCH3','2026-09-07','2026-10-06','${P}C301','$T');
INSERT INTO statements(id,financial_account_id,period_start,period_end,commit_id,recorded_at) VALUES('${P}S303','${P}FCH3','2026-10-15','2026-11-14','${P}C301','$T');
INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('${P}C301',(SELECT coalesce(max(seq),0) FROM commits),(SELECT coalesce(max(seq),0) FROM commits)+1,'import','smoke','$T');
COMMIT;"
ok "migration 3: a statement movement is cached and rewritten in place" "
INSERT INTO statement_movements(statement_id,movement_minor,opening_source,recorded_at) VALUES('${P}S302',500,'printed','$T');
UPDATE statement_movements SET movement_minor = 600 WHERE statement_id = '${P}S302';"
rejects "migration 3: a movement needs a stored statement" "FOREIGN KEY constraint failed" "INSERT INTO statement_movements(statement_id,movement_minor,opening_source,recorded_at) VALUES('${P}S3ZZ',1,'printed','$T');"
rejects "migration 3: a cached movement is printed or computed, never derived" "CHECK constraint failed" "INSERT INTO statement_movements(statement_id,movement_minor,opening_source,recorded_at) VALUES('${P}S301',1,'derived','$T');"
ok "migration 3: an open balance_mismatch issue between statements exactly 7 days apart" "INSERT INTO account_issues(id,financial_account_id,kind,prior_statement_id,statement_id,prior_period_end,period_start,prior_closing_minor,opening_minor,opening_source,currency,status,detected_at) VALUES('${P}K301','${P}FCH3','balance_mismatch','${P}S301','${P}S302','2026-08-31','2026-09-07',400,600,'derived','USD','open','$T');"
rejects "migration 3: statements 8 days apart are a coverage gap, never an issue" "CHECK constraint failed" "INSERT INTO account_issues(id,financial_account_id,kind,prior_statement_id,statement_id,prior_period_end,period_start,prior_closing_minor,opening_minor,opening_source,currency,status,detected_at) VALUES('${P}K304','${P}FCH3','balance_mismatch','${P}S302','${P}S303','2026-10-06','2026-10-14',400,600,'printed','USD','open','$T');"
rejects "migration 3: the pre-release missing_statement kind is gone" "CHECK constraint failed" "INSERT INTO account_issues(id,financial_account_id,kind,prior_statement_id,statement_id,prior_period_end,period_start,prior_closing_minor,opening_minor,opening_source,currency,status,detected_at) VALUES('${P}K305','${P}FCH3','missing_statement','${P}S301','${P}S302','2026-08-31','2026-09-07',400,600,'printed','USD','open','$T');"
rejects "migration 3: one open issue per statement pair" "UNIQUE constraint failed" "INSERT INTO account_issues(id,financial_account_id,kind,prior_statement_id,statement_id,prior_period_end,period_start,prior_closing_minor,opening_minor,opening_source,currency,status,detected_at) VALUES('${P}K302','${P}FCH3','balance_mismatch','${P}S301','${P}S302','2026-08-31','2026-09-07',400,600,'printed','USD','open','$T');"
rejects "migration 3: resolved needs a note" "CHECK constraint failed" "UPDATE account_issues SET status='resolved', closed_at='$T' WHERE id='${P}K301';"
ok "migration 3: the owner resolves an open issue with a note" "UPDATE account_issues SET status='resolved', closed_at='$T', resolution_note='corrected statement' WHERE id='${P}K301';"
rejects "migration 3: a resolved issue is never reopened" "never reopened or changed" "UPDATE account_issues SET status='open', closed_at=NULL, resolution_note=NULL WHERE id='${P}K301';"
rejects "migration 3: issues are never deleted" "never deleted" "DELETE FROM account_issues WHERE id='${P}K301';"

# --- PR 19 fix 1: a connection with foreign_keys OFF can leave an unsealed row; doctor finds it
if sqlite3 -bail "$DB" "PRAGMA foreign_keys=OFF;" "INSERT INTO user_grants(id,user_id,role,commit_id,recorded_at) VALUES('${P}6G0F','${P}H0MF','viewer','${P}CZZZ','$T');" 2>&1; then
  echo "PASS  with foreign_keys OFF an orphan commit-scoped row is accepted (why open() must assert the pragma)"; pass=$((pass+1))
else echo "FAIL  orphan insert with foreign_keys OFF unexpectedly failed"; fail=$((fail+1)); fi
equals "doctor_unsealed_rows reports the orphan" "user_grants|${P}CZZZ" "SELECT table_name, commit_id FROM doctor_unsealed_rows;"
equals "doctor PRAGMA foreign_key_check reports it too" "user_grants" "SELECT DISTINCT \"table\" FROM pragma_foreign_key_check;"

echo "---"; echo "passed=$pass failed=$fail"
[[ $fail -eq 0 ]]
