"""Subprocess helper: print canonical JSON (or OFX) for a synthetic statement."""

from __future__ import annotations

import json
import sys

from bankstmt.ofx import to_ofx
from bankstmt.output import dumps
from tests.contract_synth import chase_statement, doc_of, fake_bank_ids, multi_statement

if __name__ == "__main__":
    which, fmt = sys.argv[1], sys.argv[2]
    doc = doc_of(multi_statement() if which == "multi" else chase_statement(which))
    text = dumps(doc) if fmt == "json" else to_ofx(d := json.loads(dumps(doc)), fake_bank_ids(d))
    sys.stdout.write(text)
