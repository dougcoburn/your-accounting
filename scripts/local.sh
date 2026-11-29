#!/usr/bin/env bash
# Build ya, install the vendored extractor (tools/bankstmt) with uv, and create
# the local data directory and the empty entity registry. Safe to run again
# after every pull. Then run: ./accounting-core/target/debug/ya serve
# bankstmt requires Python 3.12 and pins pdfplumber==0.11.10, pdfminer.six==20260107, jsonschema==4.25.1.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is not on PATH. Install the Rust toolchain, then run this again." >&2
  exit 1
fi

if ! command -v uv >/dev/null 2>&1; then
  echo "uv is not on PATH. Install uv (https://docs.astral.sh/uv/, e.g. brew install uv), then run this again." >&2
  echo "bankstmt is installed from ./tools/bankstmt with uv and needs Python 3.12." >&2
  exit 1
fi

# --reinstall picks up a re-copied tools/bankstmt; it is a no-op otherwise.
uv tool install --quiet --reinstall --python 3.12 ./tools/bankstmt
if ! command -v bankstmt >/dev/null 2>&1; then
  echo "bankstmt was installed but is not on PATH. Run: uv tool update-shell, then open a new terminal." >&2
  echo "Until then ya falls back to: uv run --project tools/bankstmt bankstmt" >&2
fi

mkdir -p local-data/inbox local-data/extracted local-data/db local-data/evidence

# ya serve writes local-data/accounts.toml the first time an account is mapped.
cargo build --manifest-path accounting-core/Cargo.toml -p ya-app --bin ya
./accounting-core/target/debug/ya init
echo "Next: ./accounting-core/target/debug/ya serve, then open http://127.0.0.1:5170/"
echo "For an agent harness (Cursor, Claude Code): see docs/MCP.md for ya mcp."
