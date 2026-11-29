# Local setup

Run your-accounting on a Mac from this checkout. Real statement PDFs stay in `local-data/`, which is gitignored.

## Prerequisites

- Rust toolchain (`cargo`, edition 2021)
- Python 3.12 via [uv](https://docs.astral.sh/uv/)
- The bank-statement extractor, package `bankstmt` (`requires-python` 3.12). Its libraries are pdfplumber==0.11.10, jsonschema==4.25.1, and pdfminer.six at the 2026-01-07 release. The exact pin is the comment in `scripts/local.sh`. The console script is `bankstmt`.

## Get the bank-statements checkout (see note)

The extractor is a separate local-only repo. This checkout does not vendor it. Doug runs it from its `m5-all-october-formats` branch. How that checkout reaches this Mac is not decided yet. Fill this step in when it is. Then:

```bash
uv tool install <path-to-bank-statements-checkout>
```

`bankstmt` must be on `PATH`. Override the executable with `BANKSTMT_CMD` or `bankstmt_cmd` in `local-data/accounts.toml`.

## One command

From the repository root:

```bash
./scripts/local.sh
```

That builds the `ya` binary and creates `local-data/inbox/`, `local-data/extracted/`, `local-data/db/`, and `local-data/accounts.toml` from the synthetic example when the file is missing. Edit `local-data/accounts.toml` so each `(bank, kind, key)` points at a financial account that already exists. `key` is the last 4, or `account_key` when the statement prints no last 4. `kind` is `deposit`, `loan`, or `card`. The adapter does not create financial accounts.

## Import

```bash
./accounting-core/target/debug/ya import-statements statement.pdf
./accounting-core/target/debug/ya import-statements local-data/inbox
./accounting-core/target/debug/ya import-statements local-data/extracted/statement.json
```

A PDF is copied into `local-data/inbox/` and extracted with:

```text
bankstmt extract <pdf> -o local-data/extracted/<name>.json
```

`bankstmt_debug = true` in the config adds the global `--debug` flag before `extract`. Already-extracted JSON is imported directly. Running the same file again is a no-op when nothing changed.

Exit 2 from the extractor (`column=reconciliation`) and exit 3 (`column=unsupported`) are per-file errors. The other files still import. A missing `bankstmt` prints the install hint and does not pretend the PDF was imported.

`YA_DATA_DIR` overrides the data directory. The default is `./local-data`.

## What the adapter checks

- Schema `1.0.0` and `1.1.0`. Unknown JSON fields are ignored. A file with `unparsed_sections` is rejected.
- Deposit: closing = opening + credits − debits. A credit is money in and a debit is money out.
- Card and loan: the printed balances are the amount owed. A positive value means owed. Closing owed = opening owed − credits + debits. A card credit is a payment, return, or credit. A card debit is a purchase, cash advance, fee, or interest. A loan credit is a payment. A loan debit is an advance, fee, or interest. When `ending_balance` is absent, `new_balance` is the closing.
- No printed opening, with a closing: the opening is computed from that same rule. A mortgage payment is a credit.
- No printed opening and no closing: pass-through, opening 0 and closing 0, and the transactions must net to zero.
- The stored `balance_minor` uses the kernel's sign: positive means an asset held or a liability owed, and a card credit balance is negative. Card and loan closings are stored owed-positive. The chain compares that stored closing to the next statement's opening. A gap between the dates is allowed. The reverse direction is checked the next time the later file is imported.

Errors name the file index and the account key. They do not include a description or an amount. An account that is not mapped to exactly one USD financial account fails the whole file and writes nothing.
