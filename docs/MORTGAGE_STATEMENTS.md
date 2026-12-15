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
  optional `late_fee`, optional `escrow_detail` (`[{"label", "amount"}]`).
- **Text layout A**: `Loan Number: ******NNNN`, `Payment Date: MM/DD/YYYY`, an
  "Explanation of Payment Received" block (Principal, Interest, Escrow, Fees and
  Charges, Total Payment Received) and an "Escrow Detail" block.
- **Text layout B**: `Loan ending in NNNN`, `Payment Received On: YYYY-MM-DD`,
  a "Payment Breakdown" block (Principal, Interest, Escrow, Late Charge, Total
  Payment) and an "Escrow Breakdown" block.

A statement is refused unless principal + interest + escrow + late fee equals
the total, and any escrow detail equals escrow, exactly. An unknown line in the
payment block is refused rather than guessed. Errors name a code and a column
(`code=sum column=total`), never an amount.

## Import and matching

`ya serve` (/e/ENTITY/mortgage), `ya import-mortgage-statement --entity SLUG
FILE...` and the MCP tool `import_mortgage_statement` share
`ya_app::mortgage::import_into`:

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
resolve per loan: the reviewer's pick (override), else the loan's saved
default (`registry.sqlite` `recipe_defaults`, recipe `mortgage_payment`,
slot `<slot>.<loan account id>`), else the one candidate named "Mortgage
interest", "Escrow" or "Late fees", else unresolved. A late fee with no expense
flags the group (`late_fee_unresolved`) and Commit refuses it.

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

## Not built: real PDF statements

This slice reads only the synthetic format above. Real servicer PDFs would
need:

- a text layer (pdftotext, as paystubs use) and OCR for scanned statements;
- a per-servicer layout map kept outside git, like the paystub label map, since
  servicers name and order the blocks differently and change them over time;
- telling the payment that was received apart from the next payment due, and
  handling a statement that covers several payments, partial payments,
  suspense or unapplied funds, and principal curtailments;
- escrow disbursements and escrow analysis pages, which are not payment legs;
- a fixture policy: real statements never enter git, so tests stay synthetic.
