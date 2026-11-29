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
  `outside_root`. `ya mcp` does not start without at least one root.
- **Data directory.** `YA_DATA_DIR` (default `./local-data`, relative to the
  harness's working directory, so set it explicitly). Scans copy PDFs into
  `<data>/inbox/` and extract them into `<data>/extracted/`, as an import does;
  they write no entity database and no `accounts.toml`.
- **Output.** Stdout carries JSON-RPC only. Stderr gets one startup line;
  requests are not logged. Tool results carry bank, product, statement kind,
  period, transaction counts, account names and ids, and the last 4 digits of
  numbers; never a description, an amount, or a full number. File paths are
  returned as given, so they are the handle the agent passes back.
- **No network.** `ya mcp` opens no sockets; the only subprocess is the
  extractor (`bankstmt`) on PDFs.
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
| `list_accounts(entity?)` | Financial accounts with kind, tracking mode, institution, last 4, ledger accounts and the statement mappings that point at each. |
| `scan_statements(path \| paths, recursive?)` | Read-only. Each file (PDF, bank-statement JSON; QFX/OFX/QBO/CSV listed as unsupported) and each account section: bank, product, statement kind, last 4, period, transaction count, `suggested_kind`, the mapped entity and account, and a status: `unmapped`, `ready` (with new/revised/unchanged counts), `already_imported`, `would_fail` (for example `chain`), `ambiguous_mapping`, `mapping_broken`. |
| `create_account(entity, name, kind, tracking_mode?, institution?, last4?, section?)` | Create a financial account; a transparent one also gets its backing ledger account. With `section` (from the scan) it also maps that statement account to it; a section that is already mapped is refused before anything is created. |
| `map_account(entity, financial_account_id, section)` | Map a statement section to an existing account. |
| `import_statements(path \| paths, recursive?, dry_run?)` | Import; each section goes to the entity that owns its mapped account and commits on its own. Re-importing is a no-op (`skipped_already_imported`). `dry_run` returns the scan instead. |

A `section` is `{"file": "<path>", "index": n}` exactly as the scan returned
it. The server re-reads the section from the file, so statement keys never
travel through the agent.

The server also publishes the workflow below as its `instructions`, as the
prompt `import_statements_workflow`, and as the resource
`ya://docs/statement-workflow`.

`move_account` is not here yet: moving an account between entities is being
added to `ya serve` separately and will be exposed once it lands.

## Example session

> **You:** Import everything in /ABS/Statements/2026.
>
> **Agent:** *(list_entities → none)* There are no entities yet. What should I
> call each set of books you keep?
>
> **You:** "Example Household" and "Example Rental LLC".
>
> **Agent:** *(create_entity ×2, scan_statements recursive)* I found 14
> statements with 3 accounts: Example Checking …1234 (12 monthly deposit
> statements), Example Card …5588 (12 card statements) and one QFX file I can't
> import yet. For Example Checking …1234: which entity owns it, and is
> "Example Checking 1234", kind checking, right?
>
> **You:** Household, yes. The card belongs to the rental.
>
> **Agent:** *(create_account with section ×2, import_statements dry_run)*
> Dry run: 24 sections ready, 0 already imported. Household gets 12, the
> rental gets 12. Importing now. *(import_statements)* Done: 24 imported.
> Running it again would skip them all.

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
