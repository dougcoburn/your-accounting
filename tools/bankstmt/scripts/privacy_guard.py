#!/usr/bin/env python3
"""Privacy guard: block real financial data from entering git.

Modes:
  (default)   inspect STAGED paths and added lines (git diff --cached)
  --all       inspect every tracked file (full content)

Findings name file + line number only; matched text is never printed.
Exit 1 on any finding, 0 otherwise.
"""

from __future__ import annotations

import re
import subprocess
import sys
from collections.abc import Iterable, Iterator

BLOCKED_DIRS = ("samples/", "local/", "reference/")
FIXTURE_DIR = "tests/fixtures/"

# 13-19 digits, optionally separated by single spaces or dashes.
DIGIT_RUN = re.compile(r"(?<![0-9A-Za-z])\d(?:[ -]?\d){12,18}(?![0-9A-Za-z])")
ACCOUNT_LABEL = re.compile(r"account\s+(?:number|ending)\b[^\d\n]{0,40}\d", re.IGNORECASE)


def luhn_ok(digits: str) -> bool:
    total = 0
    for i, ch in enumerate(reversed(digits)):
        d = int(ch)
        if i % 2 == 1:
            d *= 2
            if d > 9:
                d -= 9
        total += d
    return total % 10 == 0


def line_problems(line: str) -> list[str]:
    problems: list[str] = []
    for m in DIGIT_RUN.finditer(line):
        digits = re.sub(r"[ -]", "", m.group(0))
        if 13 <= len(digits) <= 19 and luhn_ok(digits):
            problems.append("card-number-like digit run (passes Luhn)")
            break
    if ACCOUNT_LABEL.search(line):
        problems.append("account number/ending label followed by digits")
    return problems


def path_problems(path: str) -> list[str]:
    p = path.replace("\\", "/")
    low = p.lower()
    problems: list[str] = []
    if low.endswith(".pdf"):
        problems.append("PDF files may not be committed")
    for d in BLOCKED_DIRS:
        if p.startswith(d) or f"/{d}" in p:
            problems.append(f"path under {d} may not be committed")
    if low.endswith((".csv", ".ofx", ".qfx")) and not p.startswith(FIXTURE_DIR):
        problems.append("CSV/OFX allowed only under tests/fixtures/")
    return problems


def scan_lines(path: str, numbered: Iterable[tuple[int, str]]) -> Iterator[str]:
    for lineno, text in numbered:
        for prob in line_problems(text):
            yield f"{path}:{lineno}: {prob}"


def _git(*args: str) -> bytes:
    return subprocess.run(["git", *args], check=True, capture_output=True).stdout


def staged_findings() -> list[str]:
    findings: list[str] = []
    names = _git("diff", "--cached", "--name-only", "--diff-filter=ACMR", "-z").split(b"\0")
    paths = [n.decode("utf-8", "replace") for n in names if n]
    for path in paths:
        findings += [f"{path}: {p}" for p in path_problems(path)]
    for path in paths:
        diff = _git("diff", "--cached", "--unified=0", "--no-color", "--", path)
        if b"\0" in diff and b"Binary files" not in diff:
            continue
        added: list[tuple[int, str]] = []
        lineno = 0
        for raw in diff.decode("utf-8", "replace").splitlines():
            if raw.startswith("@@"):
                m = re.search(r"\+(\d+)", raw)
                lineno = int(m.group(1)) if m else 0
            elif raw.startswith("+") and not raw.startswith("+++"):
                added.append((lineno, raw[1:]))
                lineno += 1
        findings += list(scan_lines(path, added))
    return findings


def tracked_findings() -> list[str]:
    findings: list[str] = []
    paths = [n.decode("utf-8", "replace") for n in _git("ls-files", "-z").split(b"\0") if n]
    for path in paths:
        findings += [f"{path}: {p}" for p in path_problems(path)]
        try:
            with open(path, "rb") as fh:
                data = fh.read()
        except OSError:
            continue
        if b"\0" in data:
            continue
        lines = data.decode("utf-8", "replace").splitlines()
        findings += list(scan_lines(path, enumerate(lines, start=1)))
    return findings


def main(argv: list[str]) -> int:
    findings = tracked_findings() if "--all" in argv else staged_findings()
    if findings:
        print("privacy guard: BLOCKED - possible real financial data:", file=sys.stderr)
        for f in findings:
            print(f"  {f}", file=sys.stderr)
        print("Remove/unstage these. Matched text is intentionally not shown.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
