# Local setup

Run your-accounting on a Mac from this checkout. Real statement PDFs stay in `local-data/`, which is gitignored.

## Prerequisites

- Rust toolchain (`cargo`, edition 2021)
- Python 3.12 via [uv](https://docs.astral.sh/uv/)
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

## One command

From the repository root:

```bash
./scripts/local.sh
```

That installs `bankstmt` from `./tools/bankstmt` with `uv tool install --reinstall` (safe to repeat), builds the `ya` binary, and creates `local-data/inbox/`, `local-data/extracted/`, `local-data/db/`, and `local-data/accounts.toml` from the synthetic example when the file is missing. Edit `local-data/accounts.toml` so each `(bank, kind, key)` points at a financial account that already exists. `key` is the last 4, or `account_key` when the statement prints no last 4. `kind` is `deposit`, `loan`, or `card`. The adapter does not create financial accounts.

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

The extractor runs from the data directory with absolute paths. Its own account map, which AFCU statements need to map account headings to keys, is therefore `local-data/local/accounts.toml` (see `tools/bankstmt/README.md`). It is inside `local-data/`, so git ignores it.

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
