# ADR 0015: Paystub PDFs are parsed into an append-only evidence store, with an employer-configurable label map

Status: Proposed (PR for the paystub parser, 2026-11-29). The owner chose to parse paystub PDFs; this records how.

Numbering note: ADR 0014 is the statement-chain record (#94, merged first); this ADR does not depend on it, and paystub evidence uses its own database, so it adds no entity schema migration.

## Context
The paystub is the source of truth for a paycheck (U28, ADR 0012). The owner's stubs are ADP Workforce Now "Earnings Statement" PDFs with a text layer, one stub per page, newest first. Their sections are Earnings, W/H Taxes, Deductions, Net Pay, Net Pay Distribution (split deposits by last 4) and Employee Benefits, Allowances, and Other (employer-paid memo lines, including the employer HSA, which are not subtracted from net pay). Each has Current Period and Year To Date columns. Line labels are configured by the employer. The Roth 401k and employee HSA labels have not been seen on a real stub yet.

`paycheck_gross_to_net` exists only as a design (U28, recipe-review UX R-19, ADR 0013). `accounting-recipes` has no such compiler and still targets the v1 store.

## Decision
1. **A new crate, `paystub-adapter`,** parses `pdftotext -layout` text. It does not use fixed coordinates or character columns. It walks the section headers and reads the trailing numeric tokens of each row. It strips `A/C:` last 4, `Voucher No.` and `*Memo Only` trailers first. Every stub on every page is parsed independently. `pdftotext` (poppler-utils) is the one new runtime tool. `YA_PDFTOTEXT` overrides it, and tests use a synthetic stub.
2. **Detection, not mapping.** A PDF whose text has the template signature is a paystub. It needs no financial account or `accounts.toml` row. `ya mcp` scan/import and the `ya serve` upload return it as `document_kind: paystub`. Without `pdftotext`, PDFs go to the statement extractor as before.
3. **Labels map to roles through a file.** The owner's map lives at `<data>/local/paystub-labels.toml`, which is never committed. It is tried before the committed generic default (`paystub-labels.example.toml`, which is compiled in).
   - Matching ignores case, spacing, the employer-paid `*` and filing-status suffixes. Simple `*` globs are allowed, and exact keys win over globs.
   - Unknown labels are `unmapped_label` warnings and are never dropped. The line keeps counting in the checks, but the stub is not recipe-ready.
   - The map is a small TOML subset parsed in-crate, because the workspace has no TOML dependency.
4. **Checks are issues, on the Current Period column only** (the owner's rule):
   - the earnings lines add up to gross;
   - gross − W/H taxes − deductions = net (memo lines excluded);
   - the deposit legs (their Current Period amounts) add up to net.

   Year To Date values are carried in the output for information and are never checked, within a stub or across stubs. Checking them reported `deposits_do_not_sum_to_net` on real stubs whose Year To Date distribution legs legitimately differ from Year To Date net pay, while this period's three legs (two fixed amounts and a remainder) tied to net. A distribution row with no Current Period amount is not a deposit leg (`ytd_only_distribution_row` warning). Wrapped rows, a detached `A/C:`, masked accounts and `$`/percent formats are read as one row.
5. **Evidence, not postings.** Parsed stubs go to `<data>/paystubs.sqlite`, not into an entity database.
   - **Why not an entity database:** no entity is known for a paystub until U28 assigns the earner's books, and a kernel table would need a schema migration that collides with the open migration-3 PR.
   - **Append-only:** the store has no-update and no-delete triggers (the ADR 0002 spirit).
   - **Identity:** sha256 of template, employer code, employee number, pay date and voucher.
   - **Dedupe:** same identity and content is a no-op. Same identity with new content appends revision n+1 (the ADR 0012 pattern).
   - **Stored content** is the printed dates, labels and amounts only. Employer name and address, employee name, number and department are read to build the identity hash and then dropped.
   - **Roles are not stored.** They are applied from the current map on every read, so remapping a label needs no re-import.
6. **Output is the recipe's input.** `PaycheckGrossToNet` holds the effective date (pay date), period, gross with its earnings lines, each tax line, pre-tax 401k, Roth 401k, HSA employee and employer, benefit deductions, the other employer-paid memo items, net pay, the deposit legs and year to date. It is produced only when the stub adds up and every money label has a role. `0.00` lines stay.
7. **Deposit legs link by last 4** to deposit-capable accounts in any entity: one match, none, or ambiguous. The link is reported, not stored.
8. **HSA preference.** The owner's HSA treatment preference does not affect parsing. The employer HSA memo is always captured in its own slot.

## Consequences
- Posting is not end to end. The missing pieces are:
  - the U28 compiler on the v2 kernel;
  - which entity books each employer's paychecks;
  - the ledger accounts: payroll clearing, wages, each tax, benefits, fringe, and the 401k, Roth and HSA destinations;
  - per-line settlement groups, with the employer HSA as its own draft group (AT-019/020);
  - matching deposit legs to bank observations;
  - the Monarch payroll cross-check comparison.
- When U28 lands, it reads `paystubs.sqlite` (or the stubs are moved into the earner's entity) and compiles `PaycheckGrossToNet`.
- Other payroll templates need their own parser. Detection is per template.
- A stub that overflows onto a second page has not been seen. It would parse as a stub with missing totals and be refused with `paystub_field`.
