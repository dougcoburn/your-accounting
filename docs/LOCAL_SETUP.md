# Local setup

Run your-accounting on a Mac from this checkout. Real statement PDFs stay in `local-data/`, which is gitignored.

## Prerequisites

- Rust toolchain (`cargo`, edition 2021)
- Python 3.12 via [uv](https://docs.astral.sh/uv/)
- `pdftotext` from poppler-utils (`brew install poppler` on a Mac), used to recognise paystub PDFs by their text layer. Without it every PDF is treated as a bank statement. Override the command with `YA_PDFTOTEXT`.
- The bank-statement extractor, package `bankstmt` (`requires-python` 3.12). It is vendored in this checkout under `tools/bankstmt/`. Its libraries are pdfplumber==0.11.10, jsonschema==4.25.1, and pdfminer.six at the 2026-01-07 release, locked in `tools/bankstmt/uv.lock`. The console script is `bankstmt`.

## Install the extractor

`tools/bankstmt/` is a copy of the extractor from the local-only bank-statements repo, branch `m5-all-october-formats` at commit `80a242e`. It is not a submodule. Updates are re-copied into this directory in a reviewed PR. Real-sample tests, samples, and account maps were not copied.

`./scripts/local.sh` runs this step for you. To do it by hand, from the repository root:

```bash
uv tool install --python 3.12 ./tools/bankstmt
```

After pulling a change to `tools/bankstmt/`, install again with `--reinstall`:

```bash
uv tool install --reinstall --python 3.12 ./tools/bankstmt
```

If `bankstmt` is still not found, run `uv tool update-shell` and open a new terminal.

`ya` picks the extractor in this order:

1. `BANKSTMT_CMD`, then `bankstmt_cmd` in `local-data/accounts.toml`. The value is split on spaces, so `BANKSTMT_CMD="uv run --project tools/bankstmt bankstmt"` works. Shell quoting is not supported.
2. `bankstmt` on `PATH` (the `uv tool install` above).
3. `uv run --frozen --quiet --project <checkout>/tools/bankstmt bankstmt`, when `uv` is on `PATH`. The first run creates `tools/bankstmt/.venv/`, which is gitignored.

If none of these works, the import prints the install hint and does not pretend the PDF was imported.

To run the extractor's synthetic tests:

```bash
./scripts/test-bankstmt.sh
```

## Main path: `./scripts/local.sh`, then `ya serve`

From the repository root:

```bash
./scripts/local.sh
./accounting-core/target/debug/ya serve
```

Then open <http://127.0.0.1:5170/>. You do not need any other command.

`./scripts/local.sh` installs `bankstmt` from `./tools/bankstmt` with `uv tool install --reinstall` (safe to repeat), builds the `ya` binary, and creates `local-data/inbox/`, `local-data/extracted/`, `local-data/db/`, `local-data/evidence/`, and an empty entity registry, `local-data/registry.sqlite`. The registry also keeps per-entity app preferences: paycheck recipe defaults and saved rules (ids, hit counts and, for a rule with a description condition, the regex the reviewer typed; no transaction text). When saved rules disagree on a suggestion, its category picker lists their categories first. Back it up together with `local-data/db/`.

`ya serve` listens on 127.0.0.1 only (`--port N` picks another port; the default is 5170). It answers only requests addressed to `127.0.0.1:<port>` or `localhost:<port>`, refuses cross-site form posts, makes no outbound connections, uses no JavaScript or CDN, and does not log requests, statement text, descriptions, or amounts. Stop it with Ctrl-C.

### First launch: create an entity

The registry starts with **no entities**. The first page asks for the name of your first entity, for example `Example Household`. Each entity is one set of books in its own SQLite database (ADR 0004), named from a safe slug of the name: `Acme LLC` becomes `local-data/db/acme-llc.sqlite`. Add more entities from **+ Add entity**; the switcher in the header lists every registered entity. A database file that already exists but is not registered is never adopted. The short name `ledger` is reserved: `db/ledger.sqlite` is the single database an older version used. If that file is there, the home and entity pages say it is unused and safe to delete; `ya` never opens, migrates or deletes it. There is one entity registry per data directory, shared by every entity in it; to keep a separate set of books with its own registry, run `ya` with a separate `YA_DATA_DIR`.

### Accounts page

For the selected entity: list its financial accounts and create new ones (name, kind, currency USD, tracking mode, institution, last 4). Creating a transparent account also creates its backing ledger account (checking, savings, cash and store credit → asset `cash`; credit card → liability `card`; loan → liability `loan`; brokerage, retirement, HSA → asset `investment`; real estate and vehicle → asset `fixed_asset`, property whose value is tracked over time from estimates; gift card and other asset → asset `other_asset`). Black box is for cash accounts only; brokerage, HSA and every other kind are transparent. A black-box account gets no ledger account (ADR 0005: it has no tracking asset). An account created under the earlier rules (a black-box brokerage account, a gift card backed by `cash`, or an other-asset account backed by `cash` or `fixed_asset`) is kept as created and flagged in its row; it cannot be moved to another entity. Last 4 is the only part of a number that is stored or shown.

**Transactions** (in the header, or **Imported transactions** on an account row) lists that entity's imported observations, filterable by account and by month (`/e/<slug>/transactions?account=<id>&month=YYYY-MM`). It is read-only: occurred and posted dates, account and last 4, description, amount, source (statement or Monarch), and whether the row is current, revised, or voided. There is no edit, void or recipe action.

The same page writes the statement map, `local-data/accounts.toml`: each row maps `(bank, kind, key)` to a financial account and names the entity it routes to:

```toml
[[account]]
bank = "example"
kind = "deposit"
key = "1234"
financial_account_id = "01ARZ3NDEKTSV4RRFFQ69GACCT"
entity = "example-household"
```

`key` is the last 4, or `account_key` when the statement prints no last 4. `kind` is `deposit`, `loan`, or `card`. A row without `entity` (written before `ya serve`) routes to the default entity, or to the only entity when there is one. `ya serve` creates the file, with a fresh `feed_id`, the first time you map an account.

#### Moving an account to another entity

If an account was created under the wrong entity, use **Move** in the last column of its row on the Accounts page and pick the entity it belongs to. The move carries the financial account (same id, name, kind, institution, last 4 and tracking mode), its ledger account, and everything imported for it: statements, balance checks, import runs and imported transactions (with their revisions or voids). The target database re-seals those rows in new commits; the source keeps its old commit rows, now empty, so its revision never goes back. Every `[[account]]` row and every Monarch `[[hint_account]]` row for the account in `local-data/accounts.toml` is repointed to `entity = "<target>"` (payroll hint rows name no financial account and stay with their entity); the rest of the file and its permissions are kept. Re-importing the same statement afterwards lands in the target and is skipped as already imported. The target is written and checked in one transaction, then the source in another; if the source step fails, the copy is removed again, and the statement map is rewritten last.

The move is refused, with nothing changed and every reason listed, when:

- the account's data reaches another account: a journal event or transfer posting against another financial account or a category, or one import commit (or import run) that also holds another account's rows, as the single-entity CLI path writes for a multi-account statement;
- it is linked to parties, tags, evidence documents, or a cross-entity recipe half;
- the target entity already has an account with the same id, the same kind and last 4, or the same kind and name, or already maps one of the account's statement keys.

Editing and deleting accounts are not offered.

### Upgrading an existing `local-data`

Entity databases created before 2026-11-29 are schema migration 1. The first time `ya serve` (or `ya import-statements`) opens one, the kernel upgrades it to migration 2 in one transaction (`docs/schema-v2-migration-2.sql`: ledger kind `other_asset`, black box for cash only); rows are copied unchanged. Databases at migration 2 are upgraded the same way to migration 3 (`docs/schema-v2-migration-3.sql`: the statement chain side tables of ADR 0014, a cache of each statement's net movement and the balance mismatch issues; nothing existing changes). **Back up first, outside this checkout:** `mkdir -p ../your-accounting-backups && cp -a local-data ../your-accounting-backups/local-data.before-migration-3` (or another directory outside the repo; if `YA_DATA_DIR` points elsewhere, copy that directory instead). Do not leave backup copies such as `local-data.before-migration-3` inside the checkout: they hold real data, and although Git ignores root-level `local-data.*`, a copy under another name could still be committed.

### Upload page

**Upload statements** in the header is one page for every entity; you do not pick an entity to import. Choose one or more PDF statements or extracted `bank-statement` JSON files. They are saved in `local-data/inbox/`. Each financial account belongs to exactly one entity, so each **account section** of a statement is imported into the entity that owns its mapped account (the `entity` of its row in `local-data/accounts.toml`). One statement with, for example, a checking section and a card section can therefore feed two entities. Each section commits on its own and gets its own result, with the entity it went to and its last 4 or key: **imported** (new, revised and unchanged row counts), **skipped** (already imported, nothing changed), or an error column such as `column=account` (unmapped) or `column=entity` (a row without `entity` when several entities exist and no default is picked). A statement whose opening does not match the account's neighbouring statement still imports; the break is recorded as an account issue, listed under **Open issues** on the Accounts page, where a missing statement clears by itself once uploaded and a real mismatch stays until you **Resolve** it with a note (ADR 0014). Statements can be uploaded in any order. An account heading the extractor's map lacks no longer stops the file: the other sections import and the heading is listed as not imported, with its transaction count; add it on the Extractor map page if you use it. A file-level failure (`column=extractor`, `column=reconciliation`, `column=unsupported`) has no sections. A section that prints no opening and no closing balance is a pass-through ("via") service, such as a payment courier, that keeps no balance; it is not a financial account, so the page offers nothing to create or map for it and leaves it unimported (using such statements as evidence is a follow-up). For an unmapped section the page offers **Create, map and retry** in an entity you choose, prefilled from the statement's bank, kind and key, or **Map and retry** to an existing account in any entity; both write the row to `local-data/accounts.toml` and retry the whole upload. The optional **Default entity for new accounts** only preselects that entity in the create form (and is the entity for older rows that name none). Splitting a single transaction across entities is a recipe concern, not an import one.

### Monarch hints

**Monarch hints** in the header imports a Monarch CSV. On each entity's Accounts page, map a Monarch account first: a last 4 of a financial account (the cell looks like `Name (...2210)`), or a payroll name with no last 4. Those rows are a hint feed (`hint_feed_id` in `local-data/accounts.toml`, beside the statement `feed_id`). They are stored and can be imported again, and they are not posted. They do not appear in the worklist count on the Transactions page. The import result is counts only. An ordinary import only adds and updates: rows missing from the file stay, so a filtered export voids nothing. Tick **Complete snapshot** only when the file is the full export for those accounts; it voids stored rows the file leaves out (where the file covers 7 days either side). **Preview** shows how many rows that would void and writes nothing. A voided row stays voided if it is uploaded again; the result says how many (restore is not built yet). `ya mcp` does the same import with `import_monarch_hints` and `complete_snapshot`.

If two Monarch accounts share a last 4 (two cards from one issuer, say), add an explicit row for each to `local-data/accounts.toml` by hand: `monarch_account` is the full Account cell from the Monarch CSV, optionally with `institution` and `kind` (checked against the statement `[[account]]` row for the same financial account when there is one). `fixtures/statements/accounts.example.toml` shows the format. An explicit row wins; a last 4 maps only when it is unique; otherwise the import is refused, naming the Monarch account and its last 4, and nothing is written. The file stays local and gitignored.

When Monarch splits one statement line into several category rows (same account, date and merchant, amounts that add up to the line), the review page shows that line as one card purchase with a category pick per Monarch row, and Commit posts one category line per row.

### Extractor map page

AFCU statements print account headings without numbers, so the extractor needs `local-data/local/accounts.toml` to map each heading to a stable key (see `tools/bankstmt/README.md`). **Extractor map** lists the heading entries (key, last 4, and whether an OFX bank id is set, never its value) and adds or updates one. Other entries are kept as they are. The file is written with mode 600. If the file uses TOML the page cannot round-trip, the page shows it read-only; edit it by hand.

## Import through an agent: `ya mcp`

`ya mcp --root <statements folder>` is an MCP server on stdio for Cursor, Claude Code or another agent harness. The agent scans a folder, proposes the owning entity, name, kind and institution for each new account in one question for you to confirm, creates and maps accounts, imports, and can move an account to another entity, using the same rules as the upload page. Paths outside the import roots are refused. Setup, registration snippets and the tool list are in [`docs/MCP.md`](MCP.md).

## Import from the command line (optional)

```bash
./accounting-core/target/debug/ya import-statements statement.pdf
./accounting-core/target/debug/ya import-statements local-data/inbox
./accounting-core/target/debug/ya import-statements --entity example-household local-data/extracted/statement.json
```

Each account section goes to the entity of its mapping row, as on the upload page, and is reported as `file=<n> section=<m> account_key=<last 4 or key> entity=<slug> imported|skipped`. `--entity` is only the entity for older rows that name none (needed when more than one entity exists). A PDF is copied into `local-data/inbox/` and extracted with:

```text
bankstmt extract <pdf> -o local-data/extracted/<name>.json
```

The extractor runs from the data directory with absolute paths. Its own account map, which AFCU statements need to map account headings to keys, is therefore `local-data/local/accounts.toml` (see `tools/bankstmt/README.md`). It is inside `local-data/`, so git ignores it.

`bankstmt_debug = true` in the config adds the global `--debug` flag before `extract`. Already-extracted JSON is imported directly. Running the same file again is a no-op when nothing changed.

Exit 2 from the extractor (`column=reconciliation`) and exit 3 (`column=unsupported`) are per-file errors. The other files still import. A missing `bankstmt` prints the install hint and does not pretend the PDF was imported.

`YA_DATA_DIR` overrides the data directory for every `ya` command. The default is `./local-data`.

## What the adapter checks

- Schema `1.0.0` and `1.1.0`. Unknown JSON fields are ignored. A file with `unparsed_sections` is rejected.
- Deposit: closing = opening + credits − debits. A credit is money in and a debit is money out.
- Card and loan: the printed balances are the amount owed. A positive value means owed. Closing owed = opening owed − credits + debits. A card credit is a payment, return, or credit. A card debit is a purchase, cash advance, fee, or interest. A loan credit is a payment. A loan debit is an advance, fee, or interest. When `ending_balance` is absent, `new_balance` is the closing.
- No printed opening, with a closing: the opening is computed from that same rule. A mortgage payment is a credit.
- No printed opening and no closing: pass-through, opening 0 and closing 0, and the transactions must net to zero.
- The stored `balance_minor` uses the kernel's sign: positive means an asset held or a liability owed, and a card credit balance is negative. Card and loan closings are stored owed-positive. The chain never blocks an import (ADR 0014). Openings are derived (current closing minus the statement's net movement), and the account's opening balance is the derived opening of its earliest statement. Statements at most 7 days apart are checked: a different opening is a balance mismatch, an open issue on the Accounts page until you resolve it. Statements further apart leave a coverage gap, shown for information only; it disappears once statements fill it. Every import rechecks both neighbours, so files can be imported in any order.

Errors name the file index and the account key. They do not include a description or an amount. An account that is not mapped to exactly one USD financial account fails the whole file and writes nothing.

## Review page (slice 7)

Open http://127.0.0.1:PORT/e/ENTITY/review?month=2025-10 (or /review?entity=ENTITY&month=2025-10). The page is links and forms only, with no JavaScript. Suggestions show a tier and a Why line. Nothing is written until you click Commit, Commit N in a Commit run, Clear recipe, Add category or Void. Back up local-data before the first real commit.

## Mortgage statements (slice 11)

Open http://127.0.0.1:PORT/e/ENTITY/mortgage to import a mortgage servicer statement (the synthetic ya-mortgage-statement/1 format; see [MORTGAGE_STATEMENTS.md](MORTGAGE_STATEMENTS.md)). Create the loan account (kind Loan, with its last 4) first. The statement is stored as evidence and linked to the one bank debit with the same amount within 5 days; if the bank statement is not imported yet, import it and then the statement file again. On the review page the debit is a mortgage_payment group: principal, interest, escrow and any late fee as legs, each with its source, a per-loan account picker (Save as defaults remembers it for that loan), and a leg editor. The legs must add up to the payment exactly. Escrow defaults to the loan's escrow asset account (an Other asset account with "escrow" in its name); pick an expense for a loan and Save as defaults if you prefer. Payments the statement shows were made out of escrow (property tax, hazard insurance) post as their own entries with the payment: they debit the property tax or hazard insurance expense and credit the escrow asset, once, even if a later statement lists them again. From the command line: `ya import-mortgage-statement --entity ENTITY FILE...`; from an agent: `import_mortgage_statement`.

## Amazon orders (slice 12)

Open http://127.0.0.1:PORT/e/ENTITY/amazon to import the Amazon Request Your Data export: unzip Your Orders.zip and upload Order History.csv, Digital Content Orders.csv and Refund Details.csv (see [AMAZON_ORDERS.md](AMAZON_ORDERS.md)). The page shows counts and the saved item rules, with a form to add one (ASIN, product-name regex, seller or department to an entity and category). On the review page a matched card line is an amazon_order group (a refund is amazon_refund) with its items, a category and entity pick per item, and the legs they collapse into: one leg when every item shares category and entity. Tick Remember at Commit to save your picks as ASIN rules. An item on another entity cannot be committed yet. From the command line: `ya import-amazon-orders --entity ENTITY "Your Orders"`; from an agent: `import_amazon_orders`.

## Reimbursements between entities (ADR 0013)

A card or bank line paid for another entity (a household card line for the rental LLC, say) is booked through **inter-entity accounts**: Due from / Due to accounts per entity pair. Set them once per pair, in each entity, on http://127.0.0.1:PORT/e/ENTITY/inter-entity (pick existing receivable and payable accounts, or create "Due from <Name>" and "Due to <Name>"), or from the CLI:

```
./accounting-core/target/debug/ya inter-entity --entity household --counterpart sidecar --create
./accounting-core/target/debug/ya inter-entity --entity sidecar --counterpart household --create
./accounting-core/target/debug/ya reimbursements --entity household
```

On a Suggested card purchase, recurring bill or refund, **Belongs to another entity** picks the entity and its category; **Preview both halves** shows each entity's lines, and Commit writes a half in each entity. The Reimbursements tab lists the claims, the display-only net position, halves to fix, and reimbursement candidates (an outflow in the entity that owes and an inflow in the entity owed, same amount, within 7 days); **Review** shows both halves before **Commit both halves**. Details: [REIMBURSEMENTS.md](REIMBURSEMENTS.md). `ya reimbursements` prints counts and states only.

## Review gate (slice 9)

ya review-gate checks the books against a counts-only answer key (ya-review-key/1, [recipe-review-loop-plan section 8](design/recipe-review-loop-plan.md)). It reads every entity in the data directory and writes nothing to the books:

```
./accounting-core/target/debug/ya review-gate --key ../your-accounting-private/october-key.json
./accounting-core/target/debug/ya review-gate --key KEY --json
```

For each Monarch split, G0 also compares the split rows with the recipe's legs on that statement line (Amazon order evidence first, else the committed journal, else a linked mortgage statement): `split_recipe_agree`, `split_recipe_mismatch` (a failure) and `split_recipe_none`. Keep a real key outside this checkout. The output is counts, the key's group ids (such as g04) and a failure class per failing group; it never prints a row ref, amount, description, merchant or account number. Exit status is 0 when every gate passes, 1 when one fails (or on an error), and 2 when G6 or G8 had no baseline.

G6 (idempotence) and G8 (append-only across months) need a baseline from an earlier run. Save one with --baseline-out FILE (counts, event digests and commit-log digests; keep it outside the checkout too). Re-import the same statements and CSV, then run with --after-reimport FILE for G6. Import the next month, then run with --after-next-month FILE for G8. CI runs the gate on the synthetic key in fixtures/review/aligned through cargo test.
