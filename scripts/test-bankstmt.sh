#!/usr/bin/env bash
# Run the vendored extractor's synthetic test suite (tools/bankstmt).
# Needs uv; the first run downloads the locked Python 3.12 dependencies.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root/tools/bankstmt"

if ! command -v uv >/dev/null 2>&1; then
  echo "uv is not on PATH. Install uv to run the extractor tests." >&2
  exit 1
fi

uv run --frozen --python 3.12 ruff check
uv run --frozen --python 3.12 ruff format --check
uv run --frozen --python 3.12 mypy --strict src
uv run --frozen --python 3.12 pytest "$@"
