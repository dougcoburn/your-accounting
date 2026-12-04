# ADR 0016: Source evidence is its own bounded context, carved out of observation import (docs first)

Status: **Accepted** (Doug, 2026-12-04, relayed by Captain, on the Architect's weekly-retro recommendation). Reversible. Docs only: no code, schema or crate change. Amends the context list in [ADR 0010](0010-bounded-contexts-small-agent-context.md) and [bounded-contexts.md](../design/bounded-contexts.md). It does not change ADR 0010's rules.

## Context

Measured on `origin/main` at `50a3d25` against the last first-parent commit before 2026-11-27 8:48 AM America/Denver (`7302fca`):

- `GLOSSARY.md` grew from 3,161 to 5,098 words, the KIS from 14,816 to 15,741, and MAP from 2,862 to 4,259.
- Nine of the 17 PRs in that window were code in one area: #81, #84, #89 and #91 to #96. Two more (#83, #85) edited ADR 0012. They are the Monarch and statement feeds, openings and coverage, heading maps, paystub evidence, and the `ya serve` and `ya mcp` surfaces.
- The ADR 0010 trigger (more than 25 owned terms) was **not** hit. The largest lists were 15 (ledger core and recipes) and observation import listed 8.
- That count understated the load. Derived opening, coverage gap, balance mismatch, unmapped heading, heading map, statement JSON contract, paystub evidence and label map had no glossary entries and no owner. [bounded-contexts §3.2](../design/bounded-contexts.md) still said "already-keyed feed facts", still named Monarch as its only ACL and still listed Posted date, which #88 merged into the shared Dates entry.
- The first step ADR 0010 asked for (interface pages for ledger core, observation import and doctor) was never done.

## Decision

1. **New context: source evidence** ([§3.11](../design/bounded-contexts.md), [page](../contexts/source-evidence/INTERFACE.md)). It owns bankstmt extraction, the statement JSON contract, heading maps (map, ignore, unmapped-heading warnings), the inputs for opening, coverage and chain derivation, the paystub parser and label map (ADR 0015), and future parsers such as property-management PDFs and CSVs.
2. **Observation import is narrowed** to the store of already-keyed observations, revisions, voids, links and evidence bytes ([page](../contexts/observation-import/INTERFACE.md)). It owns 7 terms. Posted date is no longer listed there.
3. **One narrow handoff.** `ExtractedStatement`, with an optional `EvidenceDocument`, goes to observations and evidence puts. In code that is `import_statement_sections`: `ensure_feed`, `import_observations(ImportBatch)`, the section's closing, and after the commit the file's net movement. Document and feed vocabulary stops there. The two names are page-level names. Today `ImportBatch.document_id` is `None` and nothing puts a statement PDF as evidence. Paystubs do not take the handoff: ADR 0015 keeps them in `paystubs.sqlite`, and they reach the ledger only through the future U28 recipe.
4. **Derivation follows the code as merged.** Derived openings, `account_issues`, adjacency and coverage gaps are in the kernel crate (`v2/chain.rs`, ADR 0014). They are owned by **ledger core**, not source evidence. Source evidence supplies the closing and the file's net movement. Chain review reads `statements` and `balance_assertions`, which §3.3 lists, so it may move if the settlement module is built.
5. **Terms.** 11 ingest entries are added to the glossary. Pass-through service moves from observation import to source evidence, because the statement reader is what detects it. [`TERM-INDEX.md`](../contexts/TERM-INDEX.md) lists the context of every term and takes the place of the `docs/contexts/README.md` ADR 0010 planned. Definitions stay in `GLOSSARY.md`; ADR 0010 decided item 3 (move them after U22) is unchanged and not done here.
6. **No crate split.** `statement-adapter` still holds both the statement reader and the handoff. The seam is a documentation seam first, as ADR 0010 decided for the whole design ("docs now, modules later, crates last").
7. **Not split:** recipes and settlement. Their growth this week came from ADR 0013 and the 15,909-word recipe review UX brief, and their terms are already placed.

## Open items (reversible; defaults chosen)

1. **Doctor.** Should a balance mismatch or coverage gap also be a doctor finding? Default no. Mismatches are owner-resolved account issues and gaps are information. Revisit with the first doctor unit that touches ledger core.
2. **Statement PDFs as evidence.** Default: not stored. `EvidenceDocument` is reserved. Decide when a unit needs the original bytes.
3. **Chain review home.** Default: ledger core, where the code is.
4. **Status lines.** ADR 0014 and ADR 0015 are merged (#94, #95) but their `Status` lines still say Proposed. This PR does not change them.

## Alternatives

- **No split.** Rejected: the term count understates the load, and nine PRs in one week touched the same unowned concepts.
- **Put it in the application shell.** Rejected: the shell owns the registry, CLI and API, not parsing.
- **Split crates now.** Rejected: the handoff code and the reader share a crate, and ADR 0010 chose modules before crates.

## Consequences

- A statement or paystub change loads the source-evidence page, the glossary entries it needs and the handoff. It does not load the observation store.
- Ledger core now owns 20 terms against a trigger of 25. If it grows, moving chain review out with settlement is the first relief.
- When a property-management parser lands, it is a new layout in source evidence, not a new context, unless the context passes 25 owned terms.
- Reversal: delete `docs/contexts/source-evidence/` and restore the old §3.2 text from git history. Nothing in code depends on this PR.
