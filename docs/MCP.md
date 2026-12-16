# `ya mcp`: statements through an agent

`ya mcp` is a [Model Context Protocol](https://modelcontextprotocol.io/) server
on stdio, built into the same `ya` binary as `ya serve`. An agent harness
(Cursor, Claude Code, or any MCP client) starts it, and the agent works through
a folder of statements with you: it scans the folder, asks you only what it
cannot infer (which entity owns an account, what to call it, its kind and
tracking mode), creates and maps accounts, and imports. It replaces picking
files by hand on the upload page; both use the same code (`ya-app`'s
`service`, `accounts`, `routing` and `intake` modules), the same data
directory and the same `accounts.toml`.

## Build

```bash
./scripts/local.sh        # builds accounting-core/target/debug/ya and installs bankstmt
```

The examples below use absolute paths. Replace `/ABS/your-accounting` with your
checkout and `/ABS/Statements` with the folder you keep statements in.

## Safety

- **Import roots.** Every path a tool reads must be inside an import root:
  `--root <dir>` (repeatable) and/or `YA_IMPORT_ROOTS` (`:`-separated). Paths
  are resolved (`..`, symlinks) before the check, a symlink inside a root that
  points outside it is skipped, and anything else is refused with
  `outside_root`. Without any root `ya mcp` still starts: the entity and
  account tools work, and `scan_statements` and `import_statements` return
  `no_root` with how to add one (`--root` or `YA_IMPORT_ROOTS`).
- **Roots that don't exist.** A `--root` or `YA_IMPORT_ROOTS` entry that is
  not an existing folder (a typo, or a drive that is not mounted) does not
  stop the server. Roots are re-checked on every call, so once the folder
  exists it works without a restart. Until then:
  - If **no** configured root exists, `scan_statements` and
    `import_statements` return `bad_root`, naming the missing path(s) and how
    to fix them.
  - If **some** roots exist, paths inside them work normally, and scan and
    import results carry `root_warnings` (one `bad_root` entry per missing
    root). A path that is not inside an existing root gets `bad_root` rather
    than `outside_root`, because it may belong to the missing root.
  - Entity and account tools work either way; `list_entities` reports
    `import_roots` (existing) and `missing_import_roots`.
- **Data directory.** `YA_DATA_DIR` (default `./local-data`, relative to the
  harness's working directory, so set it explicitly). A scan doesn't change
  your books: it writes no entity database and no `accounts.toml`. It does
  copy PDFs into `<data>/inbox/` and cache their extraction in
  `<data>/extracted/`, as an import does. Paystub evidence lives in
  `<data>/paystubs.sqlite` (created by the first paystub import, never by a
  scan) and the owner's paystub label map in
  `<data>/local/paystub-labels.toml`.
- **Output.** Stdout carries JSON-RPC only. Stderr gets one startup line;
  requests are not logged. Tool results carry bank, product, statement kind,
  period, transaction counts, account names and ids, and the last 4 digits of
  numbers; never a transaction description or amount, or a full number. The
  exceptions are statement balances in the chain review (a balance mismatch,
  a coverage gap's balances and net movement), so you can act on them, and
  paystubs, whose lines and checks carry amounts; those amounts go only to
  your agent, never to stderr or a log (`ya import` prints issue and gap
  counts only). File paths are returned as given, so they are the handle
  the agent passes back.
- **No network.** `ya mcp` opens no sockets; the only subprocesses are the
  extractor (`bankstmt`) on PDFs and `pdftotext` (poppler-utils), which
  reads each PDF's text layer to recognise paystubs. Its output stays in
  memory and its stderr is discarded.
- **Extractor map.** A scan never writes `<data>/local/accounts.toml`. To
  read past an unmapped heading it re-runs the extractor from a private
  work directory (`<data>/tmp/extract-*`, mode 700, removed after the run)
  whose map is a copy of yours plus placeholder keys. Only `map_heading`
  (or `ya serve`'s Extractor map page) edits your map.
- `ya serve` and `ya mcp` can run at the same time on one data directory.

## Register it

### Cursor

User-wide in `~/.cursor/mcp.json`, or for one project in `.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "ya": {
      "command": "/ABS/your-accounting/accounting-core/target/debug/ya",
      "args": ["mcp", "--root", "/ABS/Statements"],
      "env": {
        "YA_DATA_DIR": "/ABS/your-accounting/local-data"
      }
    }
  }
}
```

In a project `.cursor/mcp.json` inside this checkout you can write
`${workspaceFolder}/accounting-core/target/debug/ya` and
`${workspaceFolder}/local-data` instead. Then enable **ya** under Cursor
Settings → MCP.

### Claude Code

```bash
claude mcp add --env YA_DATA_DIR=/ABS/your-accounting/local-data \
  --transport stdio --scope user ya \
  -- /ABS/your-accounting/accounting-core/target/debug/ya mcp --root /ABS/Statements
```

Keep an option between `--env` and the name `ya`, and everything after `--` is
the server command. `claude mcp list` should show `ya` connected; `/mcp` in a
session lists its tools.

To add a second root, repeat `--root <dir>` in the args, or set
`YA_IMPORT_ROOTS=/ABS/Statements:/ABS/Other` in `env`.

## Tools

| Tool | What it does |
| --- | --- |
| `list_entities` | Entities (separate sets of books) in the data directory, with account counts. Starts empty. |
| `create_entity(name)` | Create an entity and its database. Only with a name you gave. |
| `list_accounts(entity?)` | Financial accounts with kind, tracking mode, institution, last 4, ledger accounts, the statement mappings that point at each, its `open_issues` (balance mismatches between adjacent statements, with `issue_id`), its `coverage_gaps` (information) and its `opening_balance` (`as_of` and `opening_source` of the derived opening; the amount is on `ya serve`'s Accounts page). |
| `scan_statements(path \| paths, recursive?)` | Doesn't change your books. Paystub PDFs come back as `document_kind: paystub` files with one entry per stub (see [Paystubs](#paystubs)); every other file is `document_kind: statement`. Each statement file (PDF, bank-statement JSON; QFX/OFX/QBO/CSV listed as unsupported) and each account section: bank, product, statement kind, last 4, period, transaction count, `suggested_kind`, `suggested_institution`, `pass_through`, the mapped entity and account, and a status: `unmapped`, `pass_through`, `ready` (with new/revised/unchanged counts and any `chain` breaks importing would record), `already_imported`, `would_fail`, `ambiguous_mapping`, `mapping_broken`. Mapped sections list the account's `open_issues`; files list unmapped-heading `warnings` and an `ignored_headings` count. |
| `create_account(entity, name, kind, tracking_mode?, institution?, last4?, section?)` | Create a financial account; a transparent one also gets its backing ledger account. With `section` (from the scan) it also maps that statement account to it, and institution and last 4 default from the section. A section that is already mapped, or a pass-through section, is refused before anything is created. |
| `map_account(entity, financial_account_id, section)` | Map a statement section to an existing account. |
| `import_statements(path \| paths, recursive?, dry_run?)` | Import; each section goes to the entity that owns its mapped account and commits on its own. Re-importing is a no-op (`skipped_already_imported`). `dry_run` returns the scan instead. Statements can come in any order; each imported section reports its account's `issues` (`opened`, `cleared`, `open`), `coverage_gaps`, `gaps_filled` and `account_opening`. Paystub stubs are stored as evidence (`imported`, `already_imported`, or `revised` for a reprint with different content); nothing is posted. |
| `move_account(entity, financial_account_id, target_entity)` | Move an account created under the wrong entity, with its imported statements, transactions and mappings, using the same move as `ya serve`. Refused with every reason, and nothing written, when its data is tied to anything else. Its account issues move with it. |
| `resolve_account_issue(entity, issue_id, note)` | Mark an open account issue (a balance mismatch) resolved with your note (1–500 characters). Only on your word. Coverage gaps are never resolved. |
| `map_heading(heading_ref, key, last4?)` | Add an unmapped heading to the extractor's map (`<data>/local/accounts.toml`), as `ya serve`'s Extractor map page does, and stop ignoring it. Scan again to create or map its account. |
| `ignore_heading(heading_ref, ignore?)` | Stop flagging a heading you don't use, for this data directory (`registry.sqlite`). `ignore: false` un-ignores it. |
| `list_paystubs(limit?)` | Stored paystubs, newest pay date first, re-checked against the current label map, with `recipe_input` when ready. Read-only. |
| `map_paystub_label(section, label, role)` | Give a paystub line label its `paycheck_gross_to_net` role in the owner's local label map (`<data>/local/paystub-labels.toml`). Stored stubs pick it up at once. |
| `import_monarch_hints(path, dry_run?, complete_snapshot?)` | Import a Monarch CSV as a hint feed. Map each account on the Accounts page first (a last 4, or a payroll name with no last 4). Two Monarch accounts that share a last 4 need an explicit row each in `local-data/accounts.toml` (`monarch_account`, the full Monarch account name; see `fixtures/statements/accounts.example.toml`): an explicit row wins, a last 4 is used only when it is unique, and otherwise the import is refused with `ambiguous_hint_account`, naming the Monarch account and its last 4 only, and writes nothing. Rows are stored and are not posted, and they are not worklist rows. Re-importing the same file adds 0. An ordinary import only adds and updates; rows missing from the file are kept, so a filtered export is safe. `complete_snapshot` (default false) says the file is the full export: it voids stored rows of the same accounts that the file leaves out, where it covers 7 days either side. A voided row stays voided if uploaded again (`still_voided` counts them; restore is U42). `dry_run` reports mapped last 4 (and `monarch_account` for an explicit row), entity and row counts, `would_void` and `still_voided`, and writes nothing. The result is counts only. |
| `import_mortgage_statement(entity, path)` | Import one mortgage servicer statement (ya-mortgage-statement/1: JSON or one of two text layouts; see [MORTGAGE_STATEMENTS.md](MORTGAGE_STATEMENTS.md)). It is stored as evidence for the loan account with its last 4 and linked to the one bank debit with the same amount within 5 days. `outcome` is `linked`, `unmatched` (stored; import the same file again after the bank statement) or `already_linked`. Two equally good debits refuse with `debit_tie` and write nothing; `no_loan` and `loan_tie` likewise. The reply has the last 4 and the payment date, never amounts. Escrow disbursements on the statement are read and shown on the review page; they post only when the owner commits the payment. It does not commit anything: the owner reviews the legs on the review page. |
| `import_amazon_orders(entity, path)` | Import the Amazon Request Your Data export (the unzipped Your Orders folder, or one of its CSV files; see [AMAZON_ORDERS.md](AMAZON_ORDERS.md)) into an entity as evidence. Every file is parsed before any is stored. The answer is counts only (items, inferred charges, matched and tied charges, refunds), never products, order ids or amounts. Review then proposes amazon_order and amazon_refund groups. |
| `list_reimbursements(entity)` | Read-only. Counts of one entity's cross-entity claims (ADR 0013): open receivables and payables, completed claims, settlement candidates, half findings with their claim instance ids, and whether each entity pair's Due from / Due to accounts are `saved`, `named`, `invalid` or `missing`. No amounts or dates. Settling stays on the Reimbursements page of `ya serve`, where both halves are shown first. |
| `set_inter_entity_accounts(entity, counterpart, create? \| due_from + due_to)` | Choose the receivable and payable ledger accounts `entity` uses with `counterpart`, or create "Due from <Name>" and "Due to <Name>" with `create: true`. Saved per entity pair; run it for each entity of the pair. Only on your word. |
| `worklist_counts(entity, month?)` | Read-only. Counts of one entity's worklist (the entity's short name from `list_entities`), optionally for one `month` (`YYYY-MM`; omit for every month). The same strip as `GET /e/{slug}/worklist.json`, without its rows: `strip` (observations by review state: `unassigned`, `suggested`, `interpreted` with `draft`, `needs_answer`, `blocked`, `ready`; `reconciled`; `voided`; `population`), `groups` (settlement groups, with `open_partial_groups` and `expected_slots`), `as_of` and the `entity`. Counts only: no rows, descriptions, amounts or account numbers, and it changes nothing. An unknown entity is `entity`, a missing one `arguments`, a month that is not `YYYY-MM` is `month`. |

A `section` is `{"file": "<path>", "index": n}` exactly as the scan returned
it. The server re-reads the section from the file, so statement keys never
travel through the agent.

The server also publishes the workflow below as its `instructions`, as the
prompt `import_statements_workflow`, and as the resource
`ya://docs/statement-workflow`.

## Paystubs

The owner chose to parse paystub PDFs. ya reads payroll **earnings statements**
(the ADP Workforce Now "Earnings Statement" template: one stub per page,
newest first, with a text layer) as a second document kind beside bank
statements. Design record: [ADR 0015](adr/0015-paystub-evidence.md).

- **Detection.** Each PDF in a scan or import is first run through
  `pdftotext -layout` (override with `YA_PDFTOTEXT`; the value is split on
  spaces). A PDF whose text has the title "Earnings Statement", the
  Pay Date / Period Start / Period End labels, and the W/H Taxes and Net Pay
  sections is a paystub; anything else, or any PDF when `pdftotext` is not
  installed, goes to the statement extractor as before.
- **No mapping.** A paystub needs no financial account and no
  `accounts.toml` row. `ya serve` uploads take paystubs too and show them in
  a Paystubs table on the results page.
- **Label map.** Line labels are configured by each employer, so they are
  not hard-coded: `<data>/local/paystub-labels.toml` (never committed) maps
  label -> role per section, in front of the committed generic default
  `accounting-core/crates/paystub-adapter/paystub-labels.example.toml`.
  Matching ignores case, extra spaces, the employer-paid `*` and a
  filing-status suffix such as `(M)`; a `*` in a key matches any text
  (`"* State W/H"`). The Roth 401k (`Roth 401k %`) and employee HSA
  (`HSA Family`) labels in the default are hypothesized, not observed:
  remap them with `map_paystub_label` when a real stub words them
  differently. A label that matches nothing is an `unmapped_label` warning,
  never dropped: the line stays in the stub and in the checks, only its role
  is unknown.
- **Roles** (the `paycheck_gross_to_net` slots): earnings
  (`earnings_regular`, `earnings_bonus`, `earnings_overtime`,
  `earnings_other`), taxes (`tax_federal`, `tax_medicare`,
  `tax_social_security`, `tax_state`, `tax_local`, `tax_other`), deductions
  (`pre_tax_401k`, `roth_401k`, `hsa_employee`, `benefit_expense`,
  `other_deduction`), employer-paid memo lines (`hsa_employer`,
  `employer_401k`, `employer_paid`). Deposit legs are
  `net_pay_distribution` and Flex PTO hours are `accrual_hours` (not money).
- **Checks** use the **Current Period** column only, reported as `issues`
  with `expected`, `printed` and `difference`. Year To Date values are
  carried (`ytd_minor`, `ytd`) for information and are never checked: Year
  To Date distribution legs can legitimately differ from Year To Date net
  pay (a leg added or changed during the year, an earlier paper check).
  - `earnings_do_not_sum_to_gross`
  - `net_pay_mismatch`: Gross Pay - W/H taxes - deductions != Net Pay.
    Employer memo lines (including the employer HSA) are not subtracted.
  - `deposits_do_not_sum_to_net`: the Net Pay Distribution legs (their
    Current Period amounts) != Net Pay. Typically two fixed-amount legs
    plus a remainder leg (`Direct Deposit Net Check`).
  - `amount_unreadable`: a line had no readable current amount.

  Warnings: `unmapped_label`, `unclassified_benefit_row` (a non-memo money
  row in the benefits section, kept out of the check), `deposit_without_last4`,
  `ytd_only_distribution_row` (a distribution row with a Year To Date
  amount but no Current Period amount: not a deposit leg of this paycheck),
  `no_deposit_legs`, `unreadable_rows`.
- **Robust rows.** A row pdftotext wrapped (label on one line, amounts on
  the next, in either order), an `A/C:` pushed onto its own line, a masked
  account (`A/C:xxxx1111`, `****1111`), `$` amounts with or without a space,
  thousands separators, trailing minus signs and a trailing percent column
  are all read as one row with this period's amount.
- **Per stub** the result has `pay_date` (the effective date), `period`,
  `voucher`, `gross`, `net_pay`, `status`, `recipe_ready`, `issues`,
  `warnings`, `deposits` and, when the stub adds up and every label has a
  role, `recipe_input`; otherwise `lines` with each line's role (`null` when
  unmapped). `0.00` lines stay (a maxed-out Social Security line matters to
  the payroll cross-check).
- **Deposit legs** link by last 4 to a deposit account (checking, savings,
  HSA, cash, brokerage) in any entity: `link: one` with the account,
  `none`, or `ambiguous` with the candidates. A leg into an account the
  books do not hold is a household contribution under ADR 0013.
- **Evidence, not postings.** Importing stores each stub in
  `<data>/paystubs.sqlite`, append-only (no update, no delete), keyed by a
  hash of the employer code, employee number, pay date and voucher. The
  same stub again is `already_imported`; the same paycheck with different
  printed content is `revised` (a new revision, the old one kept). Stored
  content is the printed lines and amounts only: no employer name or
  address, no employee name, number or department. Roles are not stored;
  they come from the label map whenever a stub is read, so remapping needs
  no re-import.
- **What is missing for posting.** `paycheck_gross_to_net` exists only as a
  design (U28; `accounting-recipes` has no such compiler and still targets
  the v1 store). Posting needs: the recipe compiler on the v2 kernel; the
  earner's entity for each employer; ledger accounts for payroll clearing,
  wages, each tax, benefit expenses, employer-paid fringe and the 401k, Roth
  and HSA destinations; per-line settlement groups with the employer HSA as
  its own draft group (AT-019/020); matching each deposit leg to its bank
  observation; and the Monarch payroll cross-check comparison. `recipe_input`
  is the shape that compiler will take.

`recipe_input` fields: `recipe`, `effective_date`, `period_start`,
`period_end`, `currency`, `gross_minor`, `earnings[]`, `taxes[]` (each with
`role`, `filing_status`, `amount_minor`, `ytd_minor`), `pre_tax_401k_minor`,
`roth_401k_minor`, `hsa_employee_minor`, `hsa_employer_minor`,
`benefit_deductions[]`, `employer_paid[]` (memo items other than the
employer HSA), `net_pay_minor`, `deposits[]` (`account_last4`,
`amount_minor`) and `ytd` (gross, taxes, deductions, net and the four
retirement/HSA slots).

## Problems and what to do

Every problem the owner has to act on carries `reason`, `explanation` and
`next_step`.

**The statement chain: balance mismatches and coverage gaps** (ADR 0014).
The chain never blocks an import, and statements can be imported in any
order: every import rechecks the account's whole chain, so both neighbours
of a new statement are checked. A statement's predecessor is the account's
latest stored statement that **ends before this one starts**.

- **Openings are derived, never stored.** A statement's opening is its
  current closing minus its net movement (`opening_source: printed` or
  `computed`, from the statement file; `derived` for a statement imported
  before this version, from the stored transactions dated in its period). An
  account's opening balance is the derived opening of its **earliest**
  statement and moves back by itself when an older statement is imported.
  Tool output gives only its date and source (`opening_balance.as_of`,
  `opening_source`); `ya serve`'s Accounts page shows the amount.
- **Adjacent statements are validated.** When the later statement starts at
  most **7 days** after the earlier one ends (exactly 7 is adjacent; back to
  back is 1), its opening must equal the earlier closing. If not, that is a
  `balance_mismatch`: an **account issue** that stays open until the
  statements change so the balances tie, or you resolve it with
  `resolve_account_issue` and a note.
- **A longer gap is a coverage gap: information, not a problem.** Statements
  more than 7 days apart (8 or more) leave uncovered dates and a net
  movement still to account for (later opening minus earlier closing).
  Nothing to resolve; it disappears once statements fill it, in any order,
  and a statement inside a gap narrows it to what is left. Coverage gaps are
  computed on the fly, not stored.

A ready section in a scan or dry run lists what importing it would leave
(`side: before` is against the earlier statement, `after` against the later
one):

```json
"chain": [{
  "reason": "balance_mismatch",
  "side": "before",
  "blocks_import": false,
  "records_issue": true,
  "needs_resolve": true,
  "days_apart": 1,
  "earlier_statement": { "period_end": "2026-09-30", "closing": "11.00", "closing_minor": 1100 },
  "later_statement": { "period_start": "2026-10-01", "opening": "11.50", "opening_minor": 1150, "opening_source": "printed" },
  "difference": "0.50",
  "difference_minor": 50,
  "balance_sign": "held",
  "explanation": "…",
  "next_step": "…"
}, {
  "reason": "coverage_gap",
  "side": "after",
  "blocks_import": false,
  "records_issue": false,
  "needs_resolve": false,
  "days_apart": 32,
  "gap": { "start": "2026-11-01", "end": "2026-12-01" },
  "earlier_statement": { "period_end": "2026-10-31", "closing": "11.50", "closing_minor": 1150 },
  "later_statement": { "period_start": "2026-12-02", "opening": "9.00", "opening_minor": 900, "opening_source": "printed" },
  "movement": "-2.50",
  "movement_minor": -250,
  "balance_sign": "held",
  "explanation": "…",
  "next_step": "…"
}]
```

A scanned section also lists `fills_coverage_gaps`: the account's current
gaps its period overlaps, which importing it fills or narrows.

After import, each section reports `issues` (`opened`, `cleared`, `open`),
the account's `coverage_gaps` now, the `gaps_filled` by this import, and
`account_opening` (`as_of`, `opening_source`). `list_accounts` shows `open_issues`,
`coverage_gaps` and `opening_balance`, and the scan's mapped sections show
`open_issues`. An issue is the mismatch object plus `issue_id`,
`financial_account_id`, `status` (`open`, `cleared`, `resolved`),
`detected_at`, `closed_at` and `resolution_note`.

- Cleared and resolved issues are kept, never deleted. An issue clears when
  the balances tie again or another statement now sits between the two. A
  resolved mismatch is not reopened while the two statements and balances
  stay the same.
- `opening_source: computed`: the statement printed no opening, so it was
  computed from the closing and the transactions; a mismatch can also mean
  missing transactions. `derived`: re-importing that statement file replaces
  it with the file's own figures.
- `balance_sign`: `owed` for card and loan statements (a positive balance is
  what you owe), `held` for deposits.
- Overlapping periods are not checked.
- `ya serve`'s Accounts page shows each account's derived opening, open
  issues with a Resolve button that takes a note, and a separate,
  informational **Coverage gaps** section with no Resolve.

**Unmapped headings** (file `warnings`, code `unmapped_heading`). Some
statements print several account headings, and the extractor needs a key
for each one (`[accounts."<bank>:<heading>"]` in its map). A heading it has
no key for no longer blocks the file: the file's other sections import, and
the heading is reported with its `transactions` count and, when the
statement shows it, `zero_activity` (opening equals closing and no
transactions; rows with a zero or missing amount are not counted). Nothing
is written for that section: its rows are dropped from the extracted data
before anything validates it, so a row the importer would refuse (such as
a zero dividend on an idle share savings) cannot fail the file:

```json
"warnings": [{
  "code": "unmapped_heading",
  "heading_ref": "afcu:share savings",
  "heading": "Share Savings",
  "transactions": 0,
  "zero_activity": true,
  "explanation": "…",
  "next_step": "…"
}]
```

If you use that account, `map_heading` it and scan again. If you don't,
`ignore_heading` it: it is not flagged again for any statement in this data
directory, and the file reports `ignored_headings` instead. Up to 16 unmapped
headings per file are handled this way.

**`unsupported`** (file `error`): the extractor refused the PDF. `reason`
comes from the extractor's one-line error, classified without passing its
text on (and never logged):

| `reason` | Meaning | Next step |
| --- | --- | --- |
| `no_layout_matched` | No statement parser recognised it: not a bank, card or loan statement, or a bank/layout ya cannot read yet. | Ask what the file is. Not a statement (report, paystub, tax form): skip it; keep it outside ya as evidence if useful. A statement from a new bank: skip it for now; it needs a parser. |
| `no_text_layer` | A scan or photo with no text. | Use the bank's own downloaded PDF. |
| `unmapped_heading` | More than 16 unmapped headings in one file, or a heading that cannot be written into a map (`heading_ref`). | `map_heading` (or the Extractor map page) or `ignore_heading`, then scan again. |
| `ambiguous_layout`, `layout_not_implemented`, `parse_failed` | Parser problems (`layouts` lists the ids when known). | Skip the file and report it. |

**`unsupported_format`** (QFX, OFX, QBO, CSV): not imported yet; use the PDF
statement for the same period.

## Account rules the agent follows

These are the same rules as `ya serve` (ADR 0005, ADR 0008):

- **Tracking mode.** Black box is for **cash** only. Brokerage, HSA and every
  other kind are always transparent. A black-box account gets no ledger
  account.
- **Ledger kind.** Checking, savings, cash and store credit → `cash`; credit
  card → `card`; loan and other liability → `loan`; brokerage, retirement and
  HSA → `investment`; **gift card and other asset → `other_asset`**;
  `fixed_asset` is only for **real estate and vehicles**.
- **Pass-through services are not accounts.** A section that prints no
  opening or closing balance (a payment courier such as PayPal, which only
  moves money between your real accounts) shows `pass_through`. The agent
  never suggests creating or mapping an account for it, `create_account` and
  `map_account` refuse it, and import leaves it unimported.
- **Institution.** `suggested_institution` is the public name for the
  statement's bank slug (`afcu` → America First Credit Union, `amex` →
  American Express, and so on, in
  [`institutions.rs`](../accounting-core/crates/ya-app/src/institutions.rs)).
  The agent proposes it and you confirm.
- **One question per account.** The agent proposes the entity, name, kind
  and institution together. With a single entity it proposes that entity in
  the same question instead of asking about ownership separately; with
  several it asks which one owns the account and never guesses.

## Example session

> **You:** Import everything in /ABS/Statements/2026.
>
> **Agent:** *(list_entities → none)* There are no entities yet. What should I
> call each set of books you keep?
>
> **You:** "Example Household" and "Example Rental LLC".
>
> **Agent:** *(create_entity ×2, scan_statements recursive)* I found 14
> statements with 2 accounts, one courier statement that is not an account,
> and one QFX file I can't import yet. For …1234 (12 monthly deposit
> statements): which entity owns it — Example Household or Example Rental
> LLC? I'd call it "Example Checking 1234", kind checking, institution
> Example Bank.
>
> **You:** Household, and that's right. The card belongs to the rental.
>
> **Agent:** *(create_account with section ×2, import_statements dry_run)*
> Dry run: 24 sections ready, 0 already imported. Household gets 12, the
> rental gets 12. Importing now. *(import_statements)* Done: 24 imported.
> Running it again would skip them all.
>
> With only one entity the agent asks instead: *"…1234: create it in Example
> Household as "Example Checking 1234", kind checking, institution Example
> Bank?"*

## Workflow the agent follows

The text served to the agent is
[`accounting-core/crates/ya-app/src/mcp_workflow.md`](../accounting-core/crates/ya-app/src/mcp_workflow.md).

## Protocol

Newline-delimited JSON-RPC 2.0 on stdin/stdout (MCP stdio transport).
Supported protocol versions, newest first: `2025-11-25`, `2025-06-18`,
`2025-03-26`, `2024-11-05`; the server echoes the client's version when it is
one of these. Methods: `initialize`, `ping`, `tools/list`, `tools/call`,
`prompts/list`, `prompts/get`, `resources/list`, `resources/templates/list`,
`resources/read`. Tool results carry both `structuredContent` and the same JSON
as text. A tool failure is a result with `isError: true` and
`{"error": {"code", "message"}}`; protocol errors use JSON-RPC error codes.

The server is hand-rolled on `serde_json` (already a dependency) instead of the
`rmcp` SDK: `ya` is synchronous and std-only, `rmcp` brings an async runtime
(`tokio`) and macro crates for the few hundred lines of protocol this server needs, and a
new dependency tree would also have to be fetched and reviewed for a
local-only, privacy-sensitive binary.
