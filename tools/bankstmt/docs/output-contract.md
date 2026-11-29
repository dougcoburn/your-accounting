# Output contract: `bank-statement/1.0.0`

Implements docs/spec.md §5 and §7. Schema (draft 2020-12):
`schema/bank-statement-1.0.0.schema.json` (field rules: docs/schema.md; no field is ever `null`, optional values are absent). It allows unknown
fields (adding a field is a minor bump); tests also validate against a strict
derived variant (`additionalProperties: false` everywhere) that is not published.

## Canonical values

- **amount** (transactions, summary lines, `fee_amount`): positive magnitude,
  string `^\d+\.\d{2}$` — plain digits, no sign/exponent/separators, exactly 2
  decimals. Sub-cent values are rejected, never rounded. `direction` gives the sign.
- **balance** (`beginning_balance`, `ending_balance`, `daily_balances[].balance`,
  `running_balance`, `lowest_daily_balance`): signed string `^-?\d+\.\d{2}$`,
  never `-0.00`. For a card, `ending_balance` is the new balance owed (positive).
- **dates**: ISO `YYYY-MM-DD`.
- **description**: `description_lines` joined by single spaces, then all
  whitespace runs (Python `str.split()`, Unicode whitespace) collapsed to one
  space and trimmed. Case and punctuation preserved.
- Serialization: `json.dumps(sort_keys=True, ensure_ascii=False, indent=2)` plus
  a trailing newline. No floats, timestamps, paths.

## `transaction_id` (= OFX FITID), frozen

    sha256("bank|layout|account_key|date|direction|amount|description|dup_seq")[:32]

UTF-8, lowercase hex. `amount` and `description` in the canonical forms above;
`dup_seq` = 0-based count of earlier transactions in the same account with the
same `(date, direction, amount, description)`, in statement order. Golden:
`fakebank|fakebank.checking|9999|2026-09-02|credit|100.00|Synthetic|0` →
`94e9153cde4ddcc1b505d84f6a394ceb`.

## OFX 2.2

XML, from JSON only. `DTSERVER`/`DTASOF` = period end, `DTSTART`/`DTEND` =
period; `TRNUID` = sha256(`source.sha256|account_key`)[:32]; `BANKID` is the per-account
`bank_id` in gitignored `local/accounts.toml` (`[accounts."<bank>:<account_key>"]`); missing exits 3. `ACCTID` = `account_key`.
TRNTYPE: section containing "fee" → FEE, "interest" → INT, else CREDIT/DEBIT.
Loans are skipped (INFO log names index + kind only).
