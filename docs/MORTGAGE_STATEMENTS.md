# Mortgage statements and the mortgage_payment recipe (slice 11)

A mortgage servicer statement is **Evidence** for one bank debit. ya stores it
with the entity that owns the loan, links it to the debit it explains, and the
review page splits that debit into legs: principal, interest, escrow and any
late fee. In 2025, Monarch split rows only confirm the statement's legs; they
never decide them.

## Format: ya-mortgage-statement/1

Three forms parse to the same values (integer cents). Synthetic examples are in
[fixtures/mortgage](../fixtures/mortgage/).

- **JSON**: `"format": "ya-mortgage-statement/1"`, `loan_last4` (4 digits),
  `payment_date` (YYYY-MM-DD), `currency` (default USD), and money as strings
  (`"2450.00"`): `total`, `principal`, `interest`, optional `escrow`,
  optional `late_fee`, optional `escrow_detail` (`[{"label", "amount"}]`) and
  optional `escrow_disbursements` (`[{"date", "label", "amount"}]`).
- **Text layout A**: `Loan Number: ******NNNN`, `Payment Date: MM/DD/YYYY`, an
  "Explanation of Payment Received" block (Principal, Interest, Escrow, Fees and
  Charges, Total Payment Received), an "Escrow Detail" block and an optional
  "Escrow Disbursements" block (one line per payment: a date, a label, an
  amount).
- **Text layout B**: `Loan ending in NNNN`, `Payment Received On: YYYY-MM-DD`,
  a "Payment Breakdown" block (Principal, Interest, Escrow, Late Charge, Total
  Payment), an "Escrow Breakdown" block and the same optional "Escrow
  Disbursements" block.

A statement is refused unless principal + interest + escrow + late fee equals
the total, and any escrow detail equals escrow, exactly. An unknown line in the
payment block is refused rather than guessed. A disbursement is the servicer
paying the county or an insurer out of the escrow balance, so it is not part of
the payment and never changes the sum. Its kind comes from its label: a label
with "tax" is property tax, one with "insurance" or "hazard" is hazard
insurance, and anything else (or both) is refused (`disbursement_kind`). Errors name a code and a column
(`code=sum column=total`), never an amount.

## Import and matching

`ya serve` (/e/ENTITY/mortgage), `ya import-mortgage-statement --entity SLUG
FILE...` and the MCP tool `import_mortgage_statement` share
`ya_app::mortgage::import_file_into` (which routes PDFs through
`ya_app::mortgage_pdf` and JSON/text files through `import_statement`):

1. The loan is the one loan account in the entity whose last 4 the statement
   names (`no_loan` or `loan_tie` otherwise; nothing is written).
2. The debit is the one live cash-account outflow (not a hint row) with the
   same currency and amount as the total, within 5 days of the payment date,
   not already linked to another mortgage statement. Several separate debits
   are never added up to match one statement.
3. One debit: the bytes are stored as evidence (media type
   `application/vnd.ya.mortgage-statement`) and linked to it. None: the
   statement is stored and waits; importing the same file again retries the
   link. More than one: `debit_tie`, and nothing is stored or linked.

## The recipe and its legs

`mortgage_payment` posts one debit per leg and one credit to the cash account,
linked to the debit. Roles: principal to the loan's liability ledger; interest
to a mortgage interest expense; escrow to an escrow asset (an Other asset
account) or an expense; a late fee to an expense. Interest, escrow and late fee
resolve per loan, in this order: the reviewer's pick (override), the loan's
saved default (`registry.sqlite` `recipe_defaults`, recipe `mortgage_payment`,
slot `<slot>.<loan account id>`), then the default. The default for interest,
late fee, property tax and hazard insurance is the one expense named "Mortgage
interest", "Late fees", "Property tax" or "Hazard insurance". The default for
**escrow is the loan's escrow asset account**: among the Other asset accounts
whose name has the word "escrow", the only one; if there are several, the only
one whose name also has the loan's last 4 or the loan's own name words (its
name without words such as mortgage or loan). An expense account never becomes
the escrow default, whatever its name, and an ambiguous or missing escrow asset
is left unresolved for the reviewer. A per-loan override to an expense is
always available: pick it, tick Save as defaults, and it is saved for that loan
only. A late fee with no expense flags the group (`late_fee_unresolved`) and
Commit refuses it.

## Escrow disbursements

When the linked statement lists payments the servicer made out of escrow,
Commit records each as its own balanced journal entry, dated when it was paid:
debit the property tax or hazard insurance expense, credit the escrow asset.
They commit in the same transaction as the payment, so both or neither are
written, and the payment's legs are untouched (they still sum to the bank debit
exactly). The two expense accounts resolve per loan like the others (slots
`property_tax` and `hazard_insurance`). The credit goes to the escrow slot's
account, which must be an escrow asset.

Commit is refused, and the group flagged, when a disbursement cannot post:
`disbursement_account` (no expense account for property tax or hazard
insurance) or `disbursement_no_escrow_asset` (the escrow slot is an expense,
or unset, so there is no escrow asset to credit). Nothing is written.

It is idempotent. Each posted disbursement writes a small marker document
(media type `application/vnd.ya.escrow-disbursement`) linked to the debit,
whose bytes name the loan, date, kind, cents and the nth identical item. A
later statement that lists the same disbursement for the same loan (statements
often repeat earlier ones) shows it as already posted and skips it; two
identical items on one statement are two disbursements. A debit committed some
other way writes no marker, so its disbursements are not assumed posted. When a
payment is corrected, the disbursement entries committed with it are reversed
in the same transaction as the correction. If the replacement is still a
mortgage payment, the disbursements its linked statement lists are posted
again with it, on the accounts the reversed entries used, skipping any that
another payment posted; a replacement under another recipe leaves none posted.
Evidence is append-only, so a marker is not deleted: it counts as posted only
while the commit that linked it still holds a current disbursement entry.
Reversing the entries therefore clears the marker, and the reposted entries
write it again in their own commit, so nothing is skipped or doubled and a
later statement or re-import sees the current state. Correcting the same
payment again targets the replacement, whose commit holds the reposted
entries, so nothing is reversed twice. The review Void refuses a committed
line (`void_reconciled`; Correct is the fix path), so a committed payment is
undone only by Correct. There is no Correct form on the review page yet, so
no page shows the reversal.

Review gate G4 (books sound) counts `orphan_escrow_disbursements`: current
disbursement entries whose payment was reversed without reversing them. Any
such entry fails G4 as `orphaned`.

Leg sources, in rank order:

| Source | When | Commits as is? |
|---|---|---|
| override | The reviewer edited, added or removed legs | Yes, if they sum |
| evidence | A statement is linked to the debit | Yes |
| monarch_hint | No statement, a Monarch split on an anticipated debit | No (unresolved) |
| anticipated | No statement: the loan's last statement's interest and escrow, the remainder on principal, for a debit 20 to 40 days later on the same bank account within 10% of its total | No (unresolved) |

Every leg set must sum exactly to the payment in integer cents, or Commit is
refused (`leg_sum`) and nothing is written. Mortgage groups never join a
Commit run. The review page shows each leg's source, the escrow detail, whether
a Monarch split agrees, and a no-JavaScript leg editor (Preview these legs, Add
leg, Remove).

## Review gate

For every split hint, the gate compares the Monarch rows with the recipe's legs
on the same statement line: the committed group's debit lines, else a linked
statement's legs. G0 counts `split_recipe_agree`, `split_recipe_mismatch`
(a failure, class `split_recipe_mismatch`) and `split_recipe_none` (nothing
to compare yet). Keys are unchanged; old keys stay valid.

## Supported PDF layouts (PHH & Mr. Cooper)

PDF statements are extracted locally with `pdftotext -layout` (override binary
with `YA_PDFTOTEXT`; plain `pdftotext` without `-layout` scrambles columns).
Each payment row in the statement's Transaction Activity table is normalized to
canonical `ya-mortgage-statement/1` JSON containing only the loan's last 4
digits before it is stored as evidence — full loan numbers, names, and raw PDF
bytes are never persisted or logged.

- **PHH Mortgage Services** (`PHH Mortgage Services` / `www.PHHMortgage.com`):
  - Loan number: `Account Number: NNNNNNNNNN` (last 4 digits only).
  - Statement date: `Monthly mortgage statement dated: <Month Day, Year>`, used
    to resolve the year for `MM/DD` activity rows including Dec/Jan rollover
    (e.g., a January statement listing December activity).
  - Parses only the `Transaction Activity` table (ignores `Explanation of Amount
    Due` and `Past Payments Breakdown`).
  - Supports 0..N `Payment` rows per PDF (e.g., a servicing-transfer welcome
    statement with 0 payments returns `no_payments` cleanly without writing
    documents; a statement with multiple payments imports each one).
  - Negative-escrow tax and insurance disbursement rows (such as `County Tax
    <NAME>`) map to positive `escrow_disbursements` entries.
- **Mr. Cooper (Nationstar Mortgage LLC)** (`www.mrcooper.com` and footer
  `Mr. Cooper is a brand name for Nationstar Mortgage LLC`, title
  `MORTGAGE LOAN STATEMENT`):
  - Loan number: `LOAN NUMBER` followed by `NNNNNNNNNN` (last 4 digits only).
  - Parses only `TRANSACTION ACTIVITY (MM/DD/YYYY to MM/DD/YYYY)` (ignores
    `EXPLANATION OF AMOUNT DUE` and the summary graphic).
  - Uses full `MM/DD/YYYY` activity dates and horizontal column alignment from
    the table header, tolerating stray whitespace inserted by `pdftotext`.
  - Maps `County Tax Disbursed` (property tax) and `Disbursement-Insurance`
    (hazard insurance) to positive `escrow_disbursements`.
  - Non-payment, non-tax/insurance rows (`Principal Payment`, `Reversal-Payment`,
    `Disbursement-Escrow Overage`, `Payment-Int on Escrow`) are skipped cleanly
    without failing the import.

### Not yet implemented

- **2026 Onity rebrand layout**: statements issued under the 2026 Onity
  rebrand are not yet implemented.
- Scanned / image-only PDFs without a text layer (OCR is not built).
- Other mortgage servicers; real statements never enter git, so all tests use
  synthetic fixtures.
