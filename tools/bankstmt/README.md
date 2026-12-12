# bankstmt

> **Vendored copy.** This directory is a copy of the local-only bank-statements
> repo, branch `m5-all-october-formats` at commit `80a242e`, taken for
> your-accounting. Change the extractor upstream and re-copy it here; do not
> edit it in place. Real-sample QA tests and their helpers were not copied.
> Install and usage from your-accounting: `docs/LOCAL_SETUP.md` at the
> repository root. When `ya` runs the extractor, its working directory is the
> data directory, so the account map below is `local-data/local/accounts.toml`.

Deterministic extractor that turns bank and card statement PDFs into a canonical
JSON document (`bank-statement/1.x`) and exports standard OFX 2.2 from that
JSON. Local only: no remote, no network, no OCR.

> **Privacy.** This repo works on real financial data. Real statements,
> oracle files, and outputs live only in gitignored `samples/`, `local/`, and
> `reference/`, and must never be committed, pasted, or quoted. Docs, tests,
> and examples use synthetic values only. `make check` and the pre-commit hook
> enforce this (see [Privacy](#privacy)).

## Status

| Layout id | Statement | Milestone | Status |
|---|---|---|---|
| `chase.business_checking` | Chase business checking | M1 | built, unverified |
| `chase.consumer_checking` | Chase consumer checking | M2 | built, unverified |
| `afcu.combined` | AFCU combined (savings, checking, Visa, HELOC) | M3 | in progress; schema 1.1.0 |
| `chase.credit_card` | Chase credit cards | M4 | planned (exits 3 until shipped) |
| `elan.credit_card` | Elan-issued Visa cards | M5 | built, unverified |
| `citi.credit_card` | Citi cards | M5 | built, unverified |
| `amex.credit_card` | American Express cards | M5 | built, unverified |
| `healthequity.hsa` | HealthEquity HSA | M5 | built, unverified |
| `paypal.account` | PayPal account statement (no balances printed: 0 to 0) | M5 | built, unverified |
| `morgan_stanley.client_statement` | Morgan Stanley client statement (cash/BDP/MMF ledger; total value in terms) | M5 | built, unverified |
| `fidelity.investment_report` | Fidelity investment report (core position ledger per account; total value in terms) | M5 | built, unverified |
| `phh.mortgage` | PHH mortgage (loan principal + escrow; openings derived) | M5 | built, unverified |
| `mrcooper.mortgage` | Mr. Cooper mortgage (loan principal + escrow; openings derived) | M5 | built, unverified |
| `mrcooper.rocket` | The same loan after servicing moved to Rocket Mortgage (bank id stays `mrcooper` so mappings carry over) | M5 | built, unverified |
| `kasteel.owner_statement` | Property-manager owner statement (owner cash ledger) | M5 | built, unverified |

M5 layouts live one module per institution format under `src/bankstmt/parsers/`
(listed in `parsers/registry.py`) and reconcile through
`reconcile.check_rollforward`: beginning + signed rows = ending, printed summary
lines and section totals agree with the rows, printed running balances chain.
Mortgage openings are derived from the rows (`terms: beginning_balance=derived`);
check them against the previous statement's printed closing. Synthetic fixtures:
`tests/m5_synth.py`.

A layout is **supported** only after it reconciles on 3 real months. Until then
every run prints a warning on stderr; the output bytes are unchanged. The
warning goes away only through a commit that lists the 3 reconciled months
(`YYYY-MM`) in `src/bankstmt/verified.py` and adds their goldens under
gitignored `local/goldens/<layout>/`.

## Setup

```sh
uv sync          # Python 3.12, locked deps
make check       # guard + ruff + mypy --strict + pytest
```

The upstream repo's real-sample QA tests (`make qa-real`) are not part of this
copy. In your-accounting, `scripts/test-bankstmt.sh` runs the synthetic suite.

## Usage

```sh
bankstmt extract FILE.pdf [-o OUT] [--lenient] [--debug]   # JSON, default local/out/
bankstmt validate FILE.pdf|OUT.json                         # parse+reconcile a PDF, or schema-check JSON
bankstmt export --ofx OUT.json                              # OFX 2.2 from the JSON
bankstmt verify --oracle FILE.(csv|qfx|ofx) [--account NAME]
```

`docs/spec.md` is the contract.

### What a run guarantees

- **Strict, never silent.** Every line in a transaction section is consumed or
  the run fails. Unknown sections, headings, summary rows, block shapes, or
  leftover lines exit 3. Page headers and footers are dropped only when they
  match an explicit allowlist. `--lenient` records them in `unparsed_sections` and
  still exits nonzero.
- **Reconciled to the cent.** Totals, section counts, running and daily
  balances are checked against the statement's own summary (exit 2 on any
  mismatch).
- **Deterministic.** The same PDF gives byte-identical JSON and OFX on every run
  and machine. No timestamps, paths, or floats.
- **JSON validates consistency, not fidelity.** `validate`/`export`/`verify` on
  JSON check that the document is internally consistent (schema, layout id,
  summary vocabulary, reconciliation, derived fields, row dates in window). They
  do not prove it matches the source PDF.
- **Atomic.** Output is written to a mode-600 temp file and renamed only after
  every check passes. A failed run writes nothing.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | ok |
| 1 | usage error |
| 2 | reconciliation or `verify` failure |
| 3 | unsupported layout, section, shape, account, leftover line, or no text layer |

Errors name the section and line index only. Line text appears only with
`--debug`, which must never be used in CI or shared logs.

## Output

- **JSON** is canonical. Field reference and the JSON-to-OFX mapping:
  [`docs/schema.md`](docs/schema.md). The machine-readable schema is
  `schema/bank-statement-1.0.0.schema.json`, plus
  `schema/bank-statement-1.1.0.schema.json` from M3.
- **OFX 2.2** is generated from the JSON (never from the PDF) for import into
  accounting software. Loans are JSON-only in v1, and AFCU Visa export waits
  for M4; `export --ofx` names each skipped account on stderr and exits 0.

### The local account map

Gitignored `local/accounts.toml` holds per-account settings that must never be
committed. Synthetic example:

```toml
# Chase: keyed by bank + printed last 4. Needed only for OFX export.
[accounts."chase:1234"]
bank_id = "<routing number>"  # OFX BANKID

# AFCU: headings print no number, so every block needs an entry.
# Key is "afcu:<heading>", heading case-folded with whitespace collapsed.
[accounts."afcu:example share savings"]
key = "afcu-savings-01"      # stable account_key; feeds transaction IDs
last4 = "0001"               # optional, emitted as number_last4
bank_id = "<routing number>"  # optional; needed to export this account to OFX

# Optional: one membership only. The membership's printed last 4 goes between
# the bank and the heading. It wins over the plain heading above, so two
# memberships that print the same heading get separate accounts.
[accounts."afcu:0002:example share savings"]
key = "afcu-savings-02"
last4 = "0002"
```

The membership is the masked membership number on page 1 ("Account Number:
XXXXXX0002", last 4). When it cannot be read, or that membership has no entry,
the plain heading is used. A section matched by a membership entry does not
emit that entry's `last4` as `number_last4`: ya maps a section by
`number_last4` when present, and the membership's last 4 is shared with its
other accounts (its checking), so the section is mapped by its own `key`.

- An AFCU heading missing from the map exits 3 with "add this account to
  local/accounts.toml". If the bank renames an account, add the new heading
  with the **same** `key`; transaction IDs stay stable.
- `export --ofx` exits 3 with "add bank_id for this account" for any deposit
  account without a `bank_id`. There is no default.

### Cross-checking with a bank download

`verify --oracle` compares an extraction with the bank's own CSV or QFX/OFX for
one account: rows are paired by posted date and signed amount, and names must
match. Chase oracles match when the bank's name is the start of our
description; AFCU CSV matches when its cleaned-up name is contained in our
description. It ignores download-date balances and the bank's FITIDs.

- **Coverage window:** only the overlap of the statement period and the
  oracle's date range is checked. Our rows outside it are reported as "not
  covered"; inside it every row must pair one-to-one. An empty window exits 2.
- **Multi-account statements:** one oracle covers one account (`--account` or
  the unique last-4 match), and the report lists the rest as not covered.
  `--account` on a loan exits 1.

Passing is a bonus check, not a replacement for 3 real months.

## Privacy

The guard (`make check`; upstream also a pre-commit hook) blocks:

- `*.pdf`, `*.csv`, `*.ofx`, `*.qfx` outside `tests/fixtures/`
- anything under `samples/`, `local/`, `reference/`
- Luhn-valid 13–19 digit strings and account-number patterns

Account numbers never appear beyond the last 4 digits.

## Layout of the repo

```
src/bankstmt/   words/lines, layout detector, per-layout parsers, reconcilers, CLI
schema/         committed JSON Schema
docs/spec.md    AGREED design spec (source of truth)
docs/schema.md  JSON field reference + OFX mapping
tests/          synthetic fixtures only (real-sample tests not vendored)
```

## Versioning

`schema_version` follows semver. Adding a field is a minor bump (1.1.0 added
`transaction_date`). Renaming or removing a field, changing a field's meaning,
or changing the transaction ID input rule is a major bump. `parser_version`
bumps whenever a layout's output bytes change.
