# bankstmt — AGREED spec (rev 3.1)

Status: AGREED by Eng Leads; Doug decisions folded in (2026-10-31).
Source of truth: this file. Rev 4 (extended OFX as primary) is **withdrawn**;
extended `DOUG.` OFX is a later add-on (see §10).

This document describes structure only. It must never contain real statement
data (names, account numbers, amounts, descriptions). Use synthetic values.

## 1. Goal and scope

Deterministically extract bank/card statement PDFs (text layer, no OCR) into a
canonical JSON document, and export standard OFX 2.2 from that JSON.

Layouts (milestones):

| Milestone | Layout id | Status |
|---|---|---|
| M0 | scaffold | done |
| M1 | `chase.business_checking` | done (`m1-chase-business`) |
| M2 | `chase.consumer_checking` | done |
| M3 | `afcu.combined` (multi-account) | done (`m3-afcu`) |
| M4 | `chase.credit_card` + card OFX (Chase and AFCU Visa) | in progress (§4 Chase cards) |

Out of scope for v1: other banks, OCR, categorization.

## 2. Repo and privacy

- Local git repo at `/workspace/bank-statements`, no remote.
- Real inputs in gitignored `samples/` (dir 700, files 600). Real goldens and
  outputs in gitignored `local/`; default output dir `local/out/`.
- `reference/` (prior chatbot attempt) is gitignored, reference only: no
  imports, no copied code, never a golden.
- Guard (pre-commit + `make check`) blocks: `*.pdf`, `*.csv`, `*.ofx`, `*.qfx`
  outside `tests/fixtures/`; `samples/`, `local/`, `reference/`; Luhn-valid
  13–19 digit strings; `Account Number` / `Account Ending` patterns.
- Errors and logs name section + line index only. Line text only under `--debug`
  (never in CI). Account numbers appear as last 4 at most.
- Output written atomically: temp file (mode 600) in target dir, renamed only
  after every check passes. Failure writes nothing.
- Startup text-layer check: no text layer exits 3 (no OCR fallback).

## 3. Toolchain

`uv` + committed `uv.lock`, Python 3.12, `pdfplumber` and `pdfminer.six` pinned
exactly (a bump is a reviewed change; goldens may move). Dev: pytest, ruff,
mypy, reportlab, pinned `ofxtools`. Gate: `make check`.

## 4. Architecture

```
PDF -> words (pdfplumber, coords) -> lines (page, y, tolerance)
    -> layout detector (exactly one match, else exit 3)
    -> layout parser -> typed model -> layout reconciler
    -> canonical JSON  -> OFX 2.2 export (generated from JSON, never from PDF)
```

- Chase checking: sections bounded by `*start*<name>` / `*end*<name>` markers;
  names normalized by trimming trailing digits; registry maps name -> handler.
- Chase cards and AFCU: no markers; anchor on heading text by coordinates.
- Table columns from each table's header-word x positions, not hard-coded.
- A row starts with a date in the date column; a line starting in the
  description column with no date/amount is a continuation (kept verbatim in
  `description_lines`). Any other line in a transaction section is an error.
- Page header/footer lines inside a section are dropped only if they match a
  per-layout allowlist of patterns; any other leftover line exits 3. Sections may span pages ("..., Continued" / "(CONTINUED)").
- Trailing minus accepted only in amount/balance columns.
- Unknown marker, heading, summary row, block shape, or leftover line: exit 3.
  `--lenient` records them in `unparsed_sections` and still exits nonzero.
- Disclosure/message/rewards/APR-warning blocks: listed by name in
  `ignored_sections`. Any amount-bearing line in an unknown block fails.

### Dates

- Checking: `MM/DD` takes its year from the statement period; must fall inside
  the period (Dec->Jan handled).
- Chase cards: only "Date of Transaction" is printed, so `date` is that date
  (no `transaction_date`). Year chosen so `date` <= closing date; may be up to
  `CARD_DATE_LAG_DAYS` (62, shared with AFCU) before the opening date; earlier
  is a bad value and exits 3 (parser and JSON validation alike). The leading-description-date move does not apply to cards.
- AFCU: each block's dates must fall inside that block's own Statement Period.
  Never a hard-coded year.
- Leading description date (all checking layouts, business and consumer): a
  description whose first token is `MM/DD` moves it to `description_date`; the
  year is chosen so `description_date` <= posting `date` and no more than 60
  days before it, otherwise the token stays in the text. A description that is
  only `MM/DD` is not moved (description is never empty). `description_lines`
  stay verbatim; `description` (and so `transaction_id`) excludes the moved date.

### AFCU (`afcu.combined`)

- Split into account blocks on heading + "Statement Period".
- Classify each block by table/box shape, not by name:
  - deposit: post/effective date, description, optional check no., amount,
    running balance.
  - card: equation box (beginning − payments − credits + purchases + cash
    advances + other debits + interest = ending), payment/limit/APR box, activity.
  - loan: payment/limit/APR box, activity, no purchase equation.
  - unknown shape: exit 3.
- Account list comes from the summary tables. Each summary row must match
  exactly one block by longest unique heading prefix, and vice versa; else exit 3.
- M3: deposit blocks must reconcile fully. Card/loan blocks are always detected
  and cross-checked to the summary; they reconcile if the shape parser handles
  them, otherwise they go to `unparsed_sections` and the run exits nonzero.

M3 decisions (2026-10-31):
- `account_key`: headings print no number, so every block maps through
  `local/accounts.toml` entry `afcu:<heading>` (heading case-folded, whitespace
  collapsed) -> `{ key, last4?, bank_id? }`. Unmapped heading exits 3. The masked
  member number is never emitted.
- Pairing: page-1 summary rows <-> blocks by longest unique heading prefix,
  one-to-one; an orphan on either side exits 3. Each block's dates validate
  against its own Statement Period. AFCU prints no header period:
  `statement_period` = the block period shared by every block; any block whose
  period differs exits 3 (unseen shape). Card rows: `date` may be up to 62
  days before the period start (posting lag), never after the period end;
  deposit and loan rows must be inside the period. Page-1 summary values are
  cross-checks that must equal the block's own values (mismatch exits 2).
- Kinds: savings/checking = `deposit`, Visa = `card`, HELOC = `loan`. A block
  with zero rows still emits its account with `transactions: []` and reconciles
  beginning = ending.
- Summary keys, one constant per kind (`AFCU_DEPOSIT_SUMMARY_KEYS`,
  `AFCU_CARD_SUMMARY_KEYS`, `AFCU_LOAN_SUMMARY_KEYS`), listed by name in the
  parser and here before M3 merges:
  - deposit: `beginning_balance`, `ending_balance`, optional `dividends_period`,
    `dividends_ytd`.
  - card (`AFCU_CARD_SUMMARY_KEYS`): `beginning_balance`, `payments`,
    `other_credits`, `purchases`, `cash_advances`, `other_debits`,
    `interest_charge`, `ending_balance` (no `new_balance`; it duplicates
    `ending_balance`). Minimum payment, credit limit, due date and rates go to
    `terms`.
  - loan: `beginning_balance`, `ending_balance`, optional `interest_charge`,
    `principal_paid`.
- Direction: deposit rows with a trailing minus are `debit`, others `credit`;
  the block's section is `mixed`. Card and loan: payments and credits are
  `credit`; purchases, advances, interest and fees are `debit`. The signed sum
  must equal the block's balance movement (exit 2).
- Dividend/interest rows that are printed as rows are ordinary transactions.
  Period and YTD figures are summary keys only, never synthesized rows.
- Amounts: trailing minus per §4; a missing leading zero (`.00`, `.57`) parses
  as `0.00`, `0.57`; stored canonically with the leading zero.
- Wrapped rows: amount/balance may come from the continuation line only when
  that line has no date, its numbers sit in the amount/balance columns, and the
  dated line has none; amounts on both lines exit 3. Numbers inside the
  description column are never read as amounts.
- Loan reconciliation (running balance, beginning + activity = ending) is
  provisional: the only real HELOC month has no rows, so it is covered by
  synthetic tests only. `afcu.combined` months count toward verification, but
  the loan path stays labeled unverified until a real month with HELOC rows
  reconciles.

### Chase cards (`chase.credit_card`, M4)

M4 decisions (2026-10-31). Structure only; seen in two real October samples
(two products) plus the AFCU Visa block.

1. One layout for every Chase consumer card product. Products differ only in
   rewards/promo blocks (ignored by name) and in which summary rows print.
   Detector anchors: the summary box with "Opening/Closing Date", an
   "ACCOUNT ACTIVITY" heading, and the "Date of Transaction / Merchant Name or
   Transaction Description / $ Amount" table header. `product` from the
   printed card name, else the layout string. Headings print with doubled
   glyphs (bold overprint): the card layout dedupes overlapping chars
   (pdfplumber `dedupe_chars`) before anchoring; checking layouts are
   unchanged so their bytes don't move. "ACCOUNT ACTIVITY (CONTINUED)" and a
   repeated table header on later pages continue the activity.
2. Sections (closed, by printed heading; unknown heading exits 3):
   `payments_and_other_credits` (credit), `purchase` (debit), and provisional
   `fees_charged`, `interest_charged`, `cash_advances`, `balance_transfers`
   (debit). Row amounts print signed (credits with `-`); the sign must match
   the section direction, otherwise exit 3. Stored unsigned per §5.
   Summary keys (`CHASE_CARD_SUMMARY_KEYS`), aligned with AFCU where the meaning
   is the same: `beginning_balance` (Previous Balance), `payments_and_credits`
   (Chase prints one combined row; AFCU's `payments` + `other_credits` stay
   separate), `purchases`, `cash_advances`, `balance_transfers`,
   `fees` (Fees Charged; same name as checking), `interest_charge`,
   `ending_balance` (New Balance). Rows a product doesn't print are absent
   (one sample has no balance-transfer row); the absent-key rule (§6) applies.
   Roll-forward: beginning + purchases + cash_advances + balance_transfers +
   fees + interest_charge − payments_and_credits = ending; each key equals the
   sum of its section's rows (exit 2). Card balances are positive when owed;
   a credit balance is negative.
3. JSON stays unsigned amount + `direction`; credit = reduces the balance owed.
   OFX `TRNAMT` = +amount for credit, −amount for debit (purchases negative
   in CCSTMTRS). Same rule for AFCU Visa.
4. `LEDGERBAL/BALAMT` = −`ending_balance` (owed shows negative; a credit
   balance shows positive), `-0.00` normalized; `DTASOF` = period end. No
   `AVAILBAL` (available credit is a term, JSON-only).
5. TRNTYPE (cards, by section, never by description text): AFCU `payments`
   -> PAYMENT; AFCU `other_credits` and Chase `payments_and_other_credits`
   -> CREDIT (the combined Chase section can't tell a payment from a refund
   without guessing); purchases, cash advances, balance transfers, other
   debits -> DEBIT; fees -> FEE; interest -> INT. Revisit PAYMENT for Chase
   once a real card QFX shows how Chase types them.
   AFCU Visa prints one mixed `transactions` section, so its rows type by direction only: credits -> CREDIT, debits -> DEBIT (no PAYMENT).
6. `date` = printed Date of Transaction; no posting date is printed, so
   `transaction_date` is absent on Chase cards (AFCU Visa keeps its own rule).
   `transaction_id` unchanged.
7. APR table, credit limit, available credit, cash access line, minimum
   payment, payment due date and year-to-date fee/interest totals go to
   `terms` (flat string map), JSON-only, same as AFCU Visa. Rewards and promo
   blocks go to `ignored_sections`; no points in v1.
8. `account_key` = printed last 4 (§5 rule 1); no map entry required.
   `CCACCTFROM` carries `ACCTID` = `account_key` only, no `BANKID`, so cards
   never need `bank_id`; a `bank_id` on a card entry is ignored. Two cards on
   one statement with the same key still exit 3.
9. Until a card oracle exists, a card's gate is `validate` (reconcile +
   `transaction_id` recompute) plus OFX parse-back with `ofxtools`;
   `verify --oracle` is simply not run. Ask Doug for, per card and per
   statement window: Chase "Download account activity" CSV (has transaction
   and post dates) and QFX (to check Chase's TRNTYPE/sign conventions). Card
   CSV pairs our `date` with the CSV transaction-date column; QFX pairs on
   DTPOSTED. Names use the Chase prefix rule; unique pairs are advisory
   (§8). Either pairing rule is revised if the first real oracle disagrees.
   **First real card QFX finding (two cards, one statement each):** both are
   OFX 1.02 SGML `CCSTMTRS`; DTSTART/DTEND equal the statement opening/closing
   dates; TRNAMT sign equals our OFX convention (credit +, debit −) on every
   row and TRNAMT/TRNTYPE agree; row counts equal ours. DTPOSTED is the posting
   date, our `date` the printed transaction date: DTPOSTED − `date` ran 0..+3
   days. LEDGERBAL DTASOF is the download date (weeks after period end).
   **Ruling:** Chase card QFX verify pairs with a posting lag (see §8 "Card
   QFX"), `CARD_POST_LAG_DAYS = 5`. Future, optional and non-blocking: a
   stricter path pairing a Chase card activity CSV on its exact transaction
   date column (not implemented).
10. Unverified plan: `chase.credit_card` warns until 3 distinct reconciled
    months are in `verified.py` with local goldens; a month counts when every
    card statement for that month reconciles. The provisional sections
    (fees, interest, cash advances, balance transfers) stay labeled
    unverified (`CARD_PROVISIONAL_SECTIONS`) until a real month prints rows
    for them, like the HELOC path. Synthetic gates: page-split activity,
    doubled-glyph headings, Dec->Jan, credit balance, zero-activity month,
    missing balance-transfer row, wrong-sign row, unknown heading, plus §9
    mutations. Card OFX is tested on Chase and AFCU Visa together.
- Versions: new layout and card OFX ship as parser 0.3.0; no new JSON fields,
  schema stays 1.1.0.

## 5. Canonical JSON: `bank-statement/1.0.0`

Serialization: `sort_keys`, fixed separators, `ensure_ascii=False`, trailing
newline. No floats, timestamps, paths, or environment-dependent values.
Amounts are `Decimal` strings with exactly 2 decimals, always positive;
`direction` gives the sign.

```
{
  schema_version, parser_version, bank, layout,
  source: { sha256, pages },
  statement_period: { start, end },
  accounts: [
    {
      account: { product, kind: deposit|loan|card, account_key, number_last4? },
      period: { start, end },
      summary: { <per-layout enumerated snake_case keys>,
                 sections: [ { name, count, printed_total? } ] },
      transactions: [
        { index, transaction_id, section, date, description_date?, effective_date?,
          transaction_date?,
          check_number?, description, description_lines[], amount, direction,
          running_balance? }
      ],
      daily_balances?: [ { date, balance } ],
      fee_waiver?: { waived?, fee_amount? },
      terms?: { <string>: <string> }
    }
  ],
  ignored_sections: [ name ],
  unparsed_sections?: [ ... --lenient only ... ]
}
```

- Committed JSON Schema (draft 2020-12) at `schema/bank-statement-1.0.0.schema.json`;
  every output must validate against it (`bankstmt validate` and tests).
- `account.product` is the product name as printed in the PDF; if none is
  printed, the layout string.
- `summary` keys are a closed snake_case vocabulary per layout, listed in that
  layout's parser; an unlisted printed summary row exits 3. The published schema
  types names as strings matching `^[a-z][a-z0-9_]*$` (no `enum`, so later
  layouts are a minor bump); the closed per-layout `enum` lives only in the
  strict test schema. The schema-file test must fail, not skip, once M1 is tagged.
- Each layout has its own summary-key constant, even when names overlap.
  `chase.consumer_checking` (`CHASE_CONSUMER_SUMMARY_KEYS`) = the same nine
  names as business. Observed on a real consumer statement: `beginning_balance`,
  `deposits_and_additions`, `electronic_withdrawals`, `ending_balance`; the other
  five are provisional label mappings until a real month prints them (tests for
  them are labeled defensive). Consumer `summary.sections[]` has the single
  `transaction_detail` entry. `lowest_daily_balance` follows the
  min(beginning, daily) rule if ever printed.
- `date` is always the posting date the statement prints (AFCU card: the
  effective date, since no post date is printed). `transaction_date?` is a
  printed purchase/transaction date column when it differs from `date` (AFCU
  Visa only; Chase cards print one date, see §4 Chase cards). It is not in `transaction_id`. Adding it is a minor
  bump: `schema_version` 1.1.0 lands with M3 in
  `schema/bank-statement-1.1.0.schema.json`; the 1.0.0 file stays.
- `parser_version` (semver) bumps on any change to a layout's output bytes;
  `schema_version` changes only under the versioning rule. Current: parser
  0.2.0, schema 1.0.0.
- Internal `Section.direction` may be `credit`, `debit`, or `mixed` (consumer
  TRANSACTION DETAIL); not emitted in JSON; rows always carry their own direction.
- `chase.business` summary vocabulary (`CHASE_BUSINESS_SUMMARY_KEYS`):
  `beginning_balance`, `deposits_and_additions`, `checks_paid`,
  `atm_debit_card_withdrawals`, `electronic_withdrawals`, `other_withdrawals`,
  `fees`, `ending_balance`, `lowest_daily_balance`. Each activity key also
  appears as a `summary.sections[].name`.
  Typing: the `*_balance` keys use the signed balance pattern; the six activity
  totals use the unsigned amount pattern. `lowest_daily_balance` is
  informational (not in the roll-forward) and must equal
  min(`beginning_balance`, listed `daily_balances`) when those are present
  (days before the first posting carry the beginning balance). It lives only in
  `summary` and is absent (not null) when not printed. Printed negatives use a
  leading minus. Activity totals are stored unsigned; the printed sign must match
  the key's direction (minus on withdrawal keys, none on deposits) or exit 3.
  Only `*_balance` keys keep the printed sign. No field is ever `null`.
  `summary.sections[]` has one entry per printed transaction section, with
  `count` and `printed_total?` (amount string; absent if no Total line).
- Optional fields (`fee_waiver.waived`, `fee_waiver.fee_amount`, etc.) are
  omitted when not printed, never null-filled or inferred.
- `terms` is a flat string-to-string map until M3/M4 types it (minor bump).
  Validated with exactly pinned `jsonschema`. Transaction `amount` is a string
  matching `^\d+\.\d{2}$`; balances may be negative: `^-?\d+\.\d{2}$`. Never
  `number`. The published schema allows unknown fields (so minor additions don't
  break 1.0.x readers); the test gate validates our own output with
  `additionalProperties: false` applied recursively, so we never emit an
  undeclared field.
- Chase statements are one-element `accounts`.
- `direction`: `credit` = money in / payments and credits on a card or loan;
  `debit` = money out / purchases, fees, interest.
- Versioning: add a field = minor; rename/remove/change meaning, or change the
  FITID input rule = major. (Sole exception: the one-time pre-release change recorded under
  `transaction_id`.)

### `account_key`

1. A stable identifier printed on the statement and seen in a real sample
   (Chase: last 4).
2. Otherwise lookup in gitignored `local/accounts.toml` mapping
   `bank + heading` -> stable key. Missing account: exit 3 "add this account
   to local/accounts.toml". Tests ship their own map.
3. Two accounts with the same key on one statement: exit 3.

A rename is a config edit; FITIDs stay stable.

### `transaction_id` (= OFX FITID)

First 32 hex chars of sha256 over
`bank|layout|account_key|date|direction|amount|description|dup_seq`,
where `description` = description lines joined by single spaces with all
whitespace collapsed, and `dup_seq` = ordinal among otherwise-identical tuples
in statement order (0, 1, ...). Frozen in 1.0.0; golden ID tests fail on drift.
One-time pre-release exception (2026-10-31, M2): the leading-date move
(§4 Dates) changes `chase.business` IDs without a major bump. Justification:
no downstream consumer exists, no 1.0.0 output has been imported (M1 output
lived only in `local/out/` on the box), and `m1-chase-business` outputs are
superseded. This exception is closed: from the first downstream import, any
change to the ID inputs or their normalization is a major bump, no exceptions.

## 6. Reconciliation (every check fails hard, exit 2)

- Business checking: beginning + deposits − withdrawals = ending; each section's
  count and total equal its "Total" line and the summary row; summary ending
  instance count = transaction count; running balance by posting date equals
  every daily ending balance, date sets match, last = ending;
  `summary.lowest_daily_balance` (if printed) = min(beginning, daily balances);
  all lines consumed.
  An absent activity key counts as 0 in the roll-forward only if its section has
  no rows; rows with an absent key, or a nonzero key with no section rows, exit 2.
  `-0.00` is stored as `0.00`.
- Consumer checking: beginning + Σ signed = ending; each row's running balance =
  previous + amount; credit/debit sums equal summary totals.
- Card: previous − payments/credits + purchases + cash advances + balance
  transfers + fees + interest = new; each activity group equals its summary
  line; fees/interest equal the interest-charges totals. Sign flip explicit.
- AFCU per account: deposit as consumer checking + ending equals summary row;
  card via its equation box; loan beginning + activity = ending; each ending
  equals its summary row.

## 7. OFX 2.2 export

- Generated from the JSON. One STMTTRNRS per deposit account
  (`BANKMSGSRSV1`) or card (`CREDITCARDMSGSRSV1`). Loans (e.g. HELOC) are
  JSON-only in v1; `export --ofx` skips them and names each skipped account on
  stderr (exit 0). From M4, cards (Chase and AFCU Visa) export in `CREDITCARDMSGSRSV1`
  per §4 Chase cards items 3–5.
- `BANKID` (deposit accounts) comes only from the per-account `bank_id` field in
  gitignored `local/accounts.toml`, never from code or committed files. Missing
  `bank_id` on export exits 3, no default. Test fixtures use a placeholder.
  BANKID is export-only, not part of the JSON or `transaction_id`.
- `TRNAMT` = +amount for credit, −amount for debit (card purchases negative).
- `DTSERVER` = period end; no wall clock. `DTSTART`/`DTEND` = period.
  `LEDGERBAL` = ending balance, or −new balance for a card. `ACCTID` = `account_key`.
- `FITID` = `transaction_id`. `NAME` truncated to OFX limit, `MEMO` = full
  description (truncated to limit).
- TRNTYPE: checking CREDIT/DEBIT; cards per §4 Chase cards item 5. Card
  export is on from M4 for Chase cards and AFCU Visa; loans stay skipped.

## 8. CLI and exit codes

```
bankstmt extract FILE.pdf [-o OUT] [--lenient] [--debug]   # JSON to local/out/
bankstmt validate FILE.(pdf|json)   # pdf: extract+reconcile in memory; json: schema+reconcile
bankstmt export --ofx OUT.json
bankstmt verify --oracle FILE.(csv|qfx|ofx) [--account NAME]
```

Exit: 0 ok, 1 usage, 2 reconciliation/verify failure, 3 unsupported layout,
section, shape, account, or leftover line. Layouts not yet verified on 3 real
months print a stderr warning (output bytes unchanged). This applies to every
layout, business included. Registry: `src/bankstmt/verified.py`, statement
months as `YYYY-MM` only; goldens in gitignored `local/goldens/<layout>/`.
A layout's warning is removed only by a commit that adds its 3 reconciled
months there plus their local goldens.

JSON input (`validate`, `export`, `verify`): validation guarantees **internal
consistency only, not fidelity to the source PDF**. A JSON document is checked
against the schema, the closed per-layout summary vocabulary, reconciliation,
and a rebuild of every derived field; it is not compared with any PDF (source
sha256 binding is deferred). Additionally:
- `layout` must be one of the four production ids (`chase.business_checking`,
  `chase.consumer_checking`, `afcu.combined`, `chase.credit_card`); any other
  exits 3. Synthetic test layouts are registered only through a test-only
  in-process hook (`output._TEST_LAYOUTS`, via the `fixture_layouts` pytest
  fixture); no CLI flag, env var or config file reaches it.
- Every row `date` must sit in its account's window, inclusive: deposit and
  loan = the account period; card = [period start - `CARD_DATE_LAG_DAYS`,
  period end] (shared `within_card_lag`). Outside exits 3 with the field path
  and row index only. Only `date` is checked; `transaction_date` and
  `description_date` keep their layout rules.
- `verify` refuses any selected card account (with or without `--account`,
  including a single-account card document): exit 1, "card oracle not
  supported yet" — except a `chase.credit_card` card with a QFX/OFX oracle,
  which is verified (§8, card QFX).

### `verify --oracle`

- CSV (Python `csv` module) or QFX/OFX (pinned `ofxtools`).
- Only Posted rows / STMTTRN with DTPOSTED inside the statement period.
- Pair by posted date + signed amount (handles same-day duplicates); NAME must
  equal the start of our collapsed description, case-insensitive. CSV oracles
  whose text is a cleaned-up name (AFCU) use containment instead: the collapsed
  CSV text is contained in our collapsed description, case-insensitive. The
  rule is per oracle format, fixed in code, never guessed per row.
- Pairing is by date + signed amount only. When a (date, amount) pair is unique
  on both sides, a name mismatch is advisory: reported by row index with a
  count, exit unaffected. When several rows share a (date, amount), names
  disambiguate the pairing, and any row that can't be paired one-to-one by
  name exits 2. All oracle formats follow this rule. The containment/
  normalization rule may be revised after the masked AFCU diagnostic reports;
  the advisory rule does not depend on it.
- AFCU CSV: signed amount = Credit − Debit; both or neither filled exits 3;
  M/D/YYYY dates; row order ignored; non-Posted rows are counted and skipped.
- Coverage window (all oracles): statement period ∩ [oracle min date, oracle
  max date]. Rows of ours outside it are reported as "not covered", never paired
  or failed; inside it, every row must pair one-to-one (else exit 2). An empty
  window exits 2. The report prints the window and covered/not-covered counts.
- Card QFX (`chase.credit_card` documents with a .qfx/.ofx oracle only; any
  other card, e.g. AFCU Visa, or a card with a CSV oracle still exits 1 "card
  oracle not supported yet"; loans keep their refusal):
  - Edge: signed TRNAMT equals our signed amount and 0 ≤ DTPOSTED − `date` ≤
    `CARD_POST_LAG_DAYS` (5), inclusive.
  - Window: QFX DTSTART..DTEND. Our row is covered when `date` + 5 ≥ DTSTART
    and `date` ≤ DTEND; QFX rows with DTPOSTED in DTSTART..DTEND are in range.
    Any covered row left unpaired, or in-range QFX row left unused, exits 2.
  - Assignment: one-to-one maximum bipartite matching (Kuhn augmenting paths),
    our rows in (date, index) order, each trying candidates ranked by (name
    prefix mismatch, offset, FITID, QFX row index). Deterministic, and complete
    whenever a full pairing exists (naive greedy can strand a row).
  - Names (same rule as other oracles): a pair whose rows each had exactly one
    window+amount candidate (unique on both sides) may fail the prefix rule as
    an advisory (index + count, exit unaffected); a pair chosen where either row
    had several candidates must pass it, else exit 2 by row indices.
  - Report: window, counts, offset histogram (days:count only), and LEDGERBAL:
    if DTASOF ≠ period end, "ledger balance not comparable (as-of differs)",
    exit unaffected; if equal, BALAMT must equal −`ending_balance`, else exit 2.
- Chase checking CSV ("Download account activity", business or consumer):
  detected by the exact header `Details, Posting Date, Description, Amount,
  Type, Balance, Check or Slip #` (case-insensitive), ahead of the generic and
  AFCU readers. Each row may carry one trailing empty field; any other width,
  or an unparseable date/amount/balance, exits 3 with the row index only.
  Pairs Posting Date + signed Amount; names use the prefix rule (advisory when
  unique). Running-balance check: in file order (newest first) each row's
  Balance must equal the next row's Balance + its Amount; a break exits 2 by
  oracle row index. Checked only when every row has a Balance and there are at
  least 2 rows; the report says "running balance checked/not checked". The CSV
  has no BANKID, so a business account's `bank_id` stays unverified by it.
- Non-card QFX: LEDGERBAL/AVAILBAL ignored (download-date balances). Chase FITIDs are
  cross-reference only, never our IDs or match keys.
- Oracle account (last 4) must match the statement account; mismatch exits 2.
- Multi-account statements: one oracle covers one account (`--account` or the
  unique last-4 match); the report lists every other account as not covered.
  `--account` on a `loan` exits 1 (no OFX/oracle path in v1).
- Count mismatch, unpaired row on either side, or NAME mismatch exits 2,
  reported by row index. Report states which accounts were covered.
- Bonus gate; does not replace 3 real months.
- Mutation tests delete an interior oracle row (deleting the first or last row
  only narrows the coverage window), and one test asserts the window shrinks
  and is reported.

## 9. Tests and gates

- Synthetic fixtures only in the repo: coordinate word-list fixtures for parser
  logic and reportlab PDFs end-to-end, fake data. Cases include page-split
  sections, 3+ line wraps, two-date rows, Dec->Jan, out-of-period dates,
  $1M+ amounts, negative balances, empty months, unknown sections, wrong totals,
  AFCU accounts added/removed/renamed, continued blocks, unknown shapes,
  orphan summary rows.
- Mutation gates: change an amount, delete a row, duplicate a row, drop a
  trailing minus -> must fail. Same for oracle files.
- Detector gate: every real sample detected as exactly its layout; synthetic
  zero/multiple matches exit 3.
- Determinism: two processes with different `PYTHONHASHSEED` -> identical JSON
  and OFX bytes.
- OFX: parse back with `ofxtools`; Σ TRNAMT per account = balance change;
  FITIDs unique per file; same-day duplicates distinct; re-export gives identical
  ID set.
- Real samples: tests marked `local`, skipped when absent; goldens in `local/`.
- Milestone gate: layout's real sample detected, reconciled to the cent,
  byte-identical across runs, synthetic + mutation tests pass, `make check` green.
- "Supported" gate: reconciles on 3 real months.

## 10. Later add-on: extended `DOUG.` OFX (parked, not v1)

Generated from the JSON. Every `DOUG.` element is a pure addition placed last
in its parent; stripping them leaves valid OFX 2.2 that `ofxtools` parses.
Hand-written deterministic XML. Before building: spike whether `ofxtools`
tolerates `DOUG.` elements at each planned position; strip test and lossless
round-trip gates apply then.

## 11. Open with Doug

- More real months per layout (ideally Dec->Jan, checks, fees, interest; AFCU
  month with an account added/closed).
- Card scope for M4: confirmed in (2026-10-31).
- Card oracles: Chase card CSV + QFX per card per statement window (§4 Chase
  cards item 9).
