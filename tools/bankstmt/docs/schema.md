# `bank-statement/1.x` reference

Field reference for the canonical JSON and how it maps to OFX 2.2. The design
contract is [`spec.md`](spec.md) §4, §5 and §7; the machine-readable schemas
are `schema/bank-statement-1.0.0.schema.json` and, from M3,
`schema/bank-statement-1.1.0.schema.json` (JSON Schema draft 2020-12), and
implementation notes are in [`output-contract.md`](output-contract.md). If this
page disagrees with the spec or the schema file, they win; please fix this page.

All values below are **synthetic**.

## Conventions

- **Amounts** are strings matching `^\d+\.\d{2}$`, always positive;
  `direction` carries the sign. **Balances** (beginning, ending, running,
  daily) are signed strings matching `^-?\d+\.\d{2}$`. No JSON numbers for
  money anywhere.
- **Dates** are `YYYY-MM-DD`.
- **Serialization:** sorted keys, 2-space indent, UTF-8 (`ensure_ascii=False`),
  trailing newline. No timestamps, paths, or environment values.
- **Optional fields** (marked `?`) are omitted when they do not apply or are
  not printed. No field is ever `null`.
- **Unknown fields:** the published schema allows them, so a 1.x reader
  accepts files from a later minor version. Our own tests validate our output
  with unknown fields forbidden.

## Versions

| `schema_version` | Lands with | Change |
|---|---|---|
| `1.0.0` | M1 | initial |
| `1.1.0` | M3 (AFCU) | adds optional `transaction.transaction_date` |

Both schema files stay committed and unchanged. Each pins `schema_version`,
so a document validates only against the file its own `schema_version` names;
`bankstmt validate` picks that file automatically. A consumer that ignores
unknown fields can still read 1.1.0 data with 1.0.0 logic. `parser_version`
(semver) bumps whenever a layout's output bytes change; `schema_version`
changes only under the versioning rule.

Contributor note: output emits the version in `output.EMIT_SCHEMA_VERSION`
(currently `1.0.0`). It flips to `1.1.0` in the same change that first emits
`transaction_date`, never earlier or later.

## Top level

| Field | Type | Notes |
|---|---|---|
| `schema_version` | string | `"1.0.0"` or `"1.1.0"`, see [Versions](#versions) |
| `parser_version` | string | bankstmt version that produced the file |
| `bank` | string | `chase`, `afcu` |
| `layout` | string | layout id, e.g. `chase.business_checking` |
| `source.sha256` | string | hex sha256 of the input PDF |
| `source.pages` | integer | page count |
| `statement_period.start`, `.end` | date | period printed on the statement |
| `accounts` | array | one element for Chase; one per account block for AFCU |
| `ignored_sections` | array of string | disclosure/message/rewards blocks skipped by name |
| `unparsed_sections?` | array | `--lenient` only; a file containing it came from a failed run |

## `accounts[]`

| Field | Type | Notes |
|---|---|---|
| `account.product` | string | product name as printed; falls back to the layout id when none is printed |
| `account.kind` | `deposit` \| `loan` \| `card` | classified by table shape, not name (AFCU: savings/checking `deposit`, Visa `card`, HELOC `loan`) |
| `account.account_key` | string | stable key; see below |
| `account.number_last4?` | string | last 4 digits only: printed (Chase) or the optional `last4` from the account map (AFCU) |
| `period.start`, `.end` | date | this account's period; for AFCU each block's period must equal the statement period (a differing period exits 3) |
| `summary` | object | the statement's summary figures; keys come from a closed snake_case vocabulary per layout; an unknown printed summary row exits 3 |
| `summary.sections?` | array of `{name, count, printed_total?}` | one per printed transaction section; `printed_total` is from its "Total" line and is omitted if none is printed |
| `transactions` | array | in statement order; `[]` for an account with no activity, which must reconcile beginning = ending |
| `daily_balances?` | array of `{date, balance}` | when printed |
| `fee_waiver?` | `{waived?, fee_amount?}` | when printed; sub-fields not printed are omitted. The lowest daily balance lives only in `summary` |
| `terms?` | object of string → string | card/loan terms as printed (payment, limit, rates); typed fields may come in M3/M4 as a minor bump |

### `account_key`

1. A stable identifier printed on the statement (Chase: last 4).
2. Otherwise the `key` from gitignored `local/accounts.toml`. AFCU headings
   print no number, so every AFCU block maps through entry `afcu:<heading>`
   (heading case-folded, whitespace collapsed). Missing entry exits 3. The
   masked member number is never emitted.
3. Two accounts with the same key on one statement exit 3.

AFCU blocks pair one-to-one with the page-1 summary rows by longest unique
heading prefix; an orphan on either side exits 3. Page-1 summary values are
cross-checks that must equal the block's own values (exit 2).

### Summary vocabulary: `chase.business_checking`

| Key | Pattern | Role |
|---|---|---|
| `beginning_balance` | signed balance | roll-forward start |
| `deposits_and_additions` | unsigned amount | activity (credit); also a `sections[].name` |
| `checks_paid` | unsigned amount | activity (debit); also a `sections[].name` |
| `atm_debit_card_withdrawals` | unsigned amount | activity (debit); also a `sections[].name` |
| `electronic_withdrawals` | unsigned amount | activity (debit); also a `sections[].name` |
| `other_withdrawals` | unsigned amount | activity (debit); also a `sections[].name` |
| `fees` | unsigned amount | activity (debit); also a `sections[].name` |
| `ending_balance` | signed balance | roll-forward end |
| `lowest_daily_balance` | signed balance | informational, omitted when not printed; not in the roll-forward |

Roll-forward: `ending_balance` = `beginning_balance` + `deposits_and_additions`
− `checks_paid` − `atm_debit_card_withdrawals` − `electronic_withdrawals`
− `other_withdrawals` − `fees`. When printed, `lowest_daily_balance` must equal
min(`beginning_balance`, listed daily balances), since days before the first
posting carry the beginning balance (exit 2 on mismatch).

Summary keys the statement does not print are omitted. An omitted activity key
counts as 0 only when its section has no rows; a section with rows but no
summary key, or a nonzero key with no rows, exits 2. A printed `-0.00` is
stored as `0.00`. Activity totals are
stored unsigned: Chase prints withdrawal totals with a leading minus, and the
key gives the direction. A printed sign that does not match the key (a minus on
`deposits_and_additions`, or a nonzero withdrawal total without one) exits 3.
The three balance keys keep the sign as printed. Zero-valued rows are not yet
seen in a real statement, so their handling is provisional.

### Summary vocabulary: `chase.consumer_checking`

`CHASE_CONSUMER_SUMMARY_KEYS` uses the same nine names and patterns as
business. `beginning_balance`, `deposits_and_additions`,
`electronic_withdrawals` and `ending_balance` are observed on a real
statement; the other five are provisional label mappings until a real month
prints them. `summary.sections[]` has one entry, `transaction_detail`, whose
rows carry their own `direction`.

### Summary vocabulary: `afcu.combined`

One constant per account kind. Names ending in `_balance` are signed
balances; every other key is an unsigned amount.

| Kind | Constant | Keys |
|---|---|---|
| deposit | `AFCU_DEPOSIT_SUMMARY_KEYS` | `beginning_balance`, `ending_balance`, optional `dividends_period`, `dividends_ytd` |
| card | `AFCU_CARD_SUMMARY_KEYS` | one key per equation-box term, plus `new_balance`; names are listed here when the parser lands |
| loan | `AFCU_LOAN_SUMMARY_KEYS` | `beginning_balance`, `ending_balance`, optional `interest_charge`, `principal_paid` |

Card minimum payment, credit limit, due date and rates go to `terms`.
Term values are the raw printed strings, unparsed and untyped (for example a date stays in its
printed `MM/DD/YY` form and an amount keeps its `$` and commas); only the key names are fixed.
On Chase cards `payment_due_date` and `minimum_payment_due` are required (a printed trailing colon
on the label is accepted); a statement missing either fails extraction with exit 3.
Dividend or interest lines printed as rows are ordinary transactions; period
and YTD figures are summary keys only and never become rows. For every AFCU
account, the signed sum of its transactions must equal its balance movement
(exit 2).

## `transactions[]`

| Field | Type | Notes |
|---|---|---|
| `index` | integer | 0-based position within the account |
| `transaction_id` | string | 32 hex; becomes OFX `FITID` |
| `section` | string | normalized section name, e.g. `deposits_and_additions` |
| `date` | date | posting date as printed (AFCU card: the effective date, since no post date is printed) |
| `description_date?` | date | leading `MM/DD` moved out of a checking description, see below |
| `effective_date?` | date | AFCU effective date, when printed alongside a post date |
| `transaction_date?` | date | **1.1.0.** Printed purchase/transaction date column when it differs from `date` (AFCU Visa; Chase cards in M4). Not part of `transaction_id` |
| `check_number?` | string | |
| `description` | string | description lines joined by single spaces, whitespace collapsed |
| `description_lines` | array of string | lines exactly as printed (lossless) |
| `amount` | string | positive, 2 decimals |
| `direction` | `credit` \| `debit` | see below |
| `running_balance?` | string | when the statement prints one |

### Leading description date (checking layouts)

When a checking description starts with `MM/DD`, that token moves to
`description_date`. Its year is chosen so it falls on or before `date` and no
more than 60 days earlier; otherwise the token stays in the text. A
description that is only `MM/DD` is never moved. `description_lines` stay
verbatim; `description` (and so `transaction_id`) excludes the moved date.

### `direction`

| Account kind | `credit` | `debit` |
|---|---|---|
| deposit | money in (deposits, transfers in, refunds, dividends) | money out (withdrawals, checks, fees); AFCU: rows printed with a trailing minus |
| card | payments, returns, credits | purchases, cash advances, fees, interest |
| loan | payments, credits | advances, fees, interest |

### `transaction_id`

First 32 hex characters of sha256 over

```
bank|layout|account_key|date|direction|amount|description|dup_seq
```

where `dup_seq` is the 0-based ordinal among otherwise-identical tuples in
statement order. Changing these inputs or the `description` normalization is
a major version. `transaction_date` and BANKID are not inputs.

One recorded pre-release exception: the M2 leading-date move changed
`chase.business_checking` IDs without a major bump, because no output had been
imported anywhere. That exception is closed; from the first downstream
import, any change to the ID inputs is a major bump.

## Example (synthetic)

```json
{
  "accounts": [
    {
      "account": {
        "account_key": "1234",
        "kind": "deposit",
        "number_last4": "1234",
        "product": "Example Business Checking"
      },
      "period": { "end": "2026-01-31", "start": "2026-01-01" },
      "summary": {
        "beginning_balance": "2000.00",
        "ending_balance": "3457.83",
        "sections": [
          { "count": 1, "name": "deposits_and_additions", "printed_total": "1500.00" },
          { "count": 1, "name": "electronic_withdrawals", "printed_total": "42.17" }
        ]
      },
      "transactions": [
        {
          "amount": "1500.00",
          "date": "2026-01-05",
          "description": "ACME CO PAYROLL INV 1001",
          "description_lines": ["ACME CO PAYROLL INV 1001"],
          "direction": "credit",
          "index": 0,
          "section": "deposits_and_additions",
          "transaction_id": "6c4649416d2b5e0320fccd4e906afa5b"
        },
        {
          "amount": "42.17",
          "date": "2026-01-07",
          "description": "CARD PURCHASE 01/06 EXAMPLE HARDWARE ANYTOWN UT",
          "description_lines": ["CARD PURCHASE 01/06 EXAMPLE HARDWARE", "ANYTOWN UT"],
          "direction": "debit",
          "index": 1,
          "section": "electronic_withdrawals",
          "transaction_id": "0d3b1f30ec08478ffb1ababc6a018a4d"
        }
      ]
    }
  ],
  "bank": "chase",
  "ignored_sections": [],
  "layout": "chase.business_checking",
  "parser_version": "0.2.0",
  "schema_version": "1.0.0",
  "source": { "pages": 2, "sha256": "<sha256 of the PDF>" },
  "statement_period": { "end": "2026-01-31", "start": "2026-01-01" }
}
```

The summary keys shown are an example; the exact per-layout vocabulary lives
in `docs/spec.md` §5 and the parser constants.

## JSON to OFX 2.2

`bankstmt export --ofx` builds OFX from the JSON only.

| OFX | From |
|---|---|
| message set | `kind: deposit` → `BANKMSGSRSV1`; `kind: card` → `CREDITCARDMSGSRSV1` (from M4); `kind: loan` → not exported in v1 |
| one `STMTTRNRS` | per exported account |
| `DTSERVER`, `DTASOF` | `statement_period.end` (no wall clock) |
| `TRNUID` | first 32 hex of sha256(`source.sha256|account_key`) |
| `BANKID` | deposit accounts only: per-account `bank_id` from gitignored `local/accounts.toml`; missing on export exits 3 "add bank_id for this account". No default, never in code, committed files, the JSON, or `transaction_id` |
| `ACCTID` | `account.account_key` |
| `DTSTART` / `DTEND` | `period.start` / `period.end` |
| `LEDGERBAL` | deposit: ending balance; card: −(new balance) |
| `STMTTRN.FITID` | `transaction_id` |
| `STMTTRN.DTPOSTED` | `date` |
| `STMTTRN.TRNAMT` | `credit` → `+amount`; `debit` → `−amount` (card purchases negative) |
| `STMTTRN.TRNTYPE` | section name containing `fee` → `FEE`, `interest` → `INT`, otherwise `CREDIT`/`DEBIT` by `direction`. Card `PAYMENT` arrives with M4 |
| `STMTTRN.NAME` | `description`, truncated to the OFX limit |
| `STMTTRN.MEMO` | `description`, truncated to the OFX limit |
| `STMTTRN.CHECKNUM` | `check_number`, when present |

Skipped accounts: `export --ofx` skips loans (v1) and AFCU Visa (until M4,
so card export lands once for Chase and AFCU cards together), names each
skipped account on stderr, and exits 0.

Not exported to OFX in v1: loans, `transaction_date`, `daily_balances`, `fee_waiver`, `terms`,
`description_lines`, `ignored_sections`, `unparsed_sections`. They stay in the
JSON. An extended `DOUG.`-prefixed OFX carrying these is a later add-on
(spec §10).

Gates on every export: `ofxtools` parses it back, Σ `TRNAMT` per account equals
the balance change, FITIDs are unique per file, and bytes are identical across
runs.
