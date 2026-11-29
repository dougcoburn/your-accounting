"""Synthetic Chase card statement builder (fake values only; no real data)."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path

from reportlab.pdfgen import canvas

from bankstmt.words import Line, group_lines
from tests.synth import phrase, w

DATE_X, DESC_X, AMOUNT_X = 26.0, 112.0, 470.0
ACCT_LABEL = "Account Number:"


@dataclass
class Card:
    period: str = "11/15/26 - 12/14/26"
    last4: str = "9999"
    product: str = "FAKE BANK FREEDOM UNLIMITED"
    summary: list[tuple[str, str]] = field(
        default_factory=lambda: [
            ("Previous Balance", "$100.00"),
            ("Payment, Credits", "-$100.00"),
            ("Purchases", "+$55.50"),
            ("Cash Advances", "$0.00"),
            ("Balance Transfers", "$0.00"),
            ("Fees Charged", "$0.00"),
            ("Interest Charged", "$0.00"),
            ("New Balance", "$55.50"),
        ]
    )
    # pages of activity lines: ("heading", text) | ("row", mmdd, desc, amount) | ("cont", text)
    activity: list[list[tuple[str, ...]]] = field(
        default_factory=lambda: [
            [
                ("heading", "PAYMENTS AND OTHER CREDITS"),
                ("row", "11/20", "FAKE PAYMENT THANK YOU", "-100.00"),
                ("heading", "PURCHASE"),
                ("row", "11/16", "FAKE STORE ONE", "50.00"),
                ("row", "12/01", "FAKE STORE TWO", "5.50"),
            ]
        ]
    )
    doubled_headings: bool = False
    merchant_x: float = DESC_X  # header 'Merchant' x (real headers print it right of rows)


Placed = tuple[str, float, float, int]  # text, x0, top, page (one phrase)


def placed(card: Card) -> list[Placed]:
    out: list[Placed] = [(card.product, 18.0, 60.0, 0), ("ACCOUNT SUMMARY", 18.0, 390.0, 0)]
    rows = [
        (f"{ACCT_LABEL} XXXX XXXX XXXX {card.last4}", None),
        *card.summary[:-1],
        (card.summary[-1][0], card.summary[-1][1]),
        (f"Opening/Closing Date {card.period}", None),
        ("Credit Access Line", "$1,000"),
        ("Available Credit", "$900"),
    ]
    top = 402.0
    for label, value in rows:
        out.append((label, 18.0, top, 0))
        if value is not None:
            out.append((value, 200.0, top, 0))
        top += 12.0
    out += [
        ("Payment Due Date 01/10/27", 270.0, 402.0, 0),
        ("Minimum Payment Due $25.00", 270.0, 414.0, 0),
    ]
    for p, page in enumerate(card.activity):
        pg = p + 2
        top = 40.0
        out.append(
            ("ACCOUNT ACTIVITY" if p == 0 else "ACCOUNT ACTIVITY (CONTINUED)", 18.0, top, pg)
        )
        top += 14.0
        out.append(("Date of", DATE_X, top, pg))
        top += 10.0
        out += [
            ("Transaction", DATE_X, top, pg),
            ("Merchant Name or Transaction Description", card.merchant_x, top, pg),
            ("$ Amount", AMOUNT_X, top, pg),
        ]
        for item in page:
            top += 12.0
            if item[0] == "heading":
                out.append((item[1], DATE_X, top, pg))
                if card.doubled_headings:
                    out.append((item[1], DATE_X, top, pg))
            elif item[0] == "row":
                out += [(item[1], DATE_X, top, pg), (item[2], DESC_X, top, pg)]
                out.append((item[3], AMOUNT_X + 10.0, top, pg))
            else:
                out.append((item[1], DESC_X, top, pg))
        out.append((f"Page {pg + 1} of {len(card.activity) + 3}", 400.0, 760.0, pg))
    last = len(card.activity) + 1
    out += [
        ("2026 Totals Year-to-Date", 18.0, 600.0, last),
        ("Total fees charged in 2026 $0.00", 18.0, 612.0, last),
        ("Total interest charged in 2026 $0.00", 18.0, 624.0, last),
        ("INTEREST CHARGES", 18.0, 640.0, last),
        ("Purchases 19.99%(v)(d) - 0.00", 18.0, 652.0, last),
    ]
    return out


def lines(card: Card) -> list[Line]:
    words = []
    for text, x0, top, page in placed(card):
        if text.startswith(("$", "-", "+")) or text[:1].isdigit() and " " not in text:
            words.append(w(text, x0, top, page))
        else:
            words += phrase(text, x0, top, page)
    return group_lines(words)


def pdf(card: Card, path: Path) -> Path:
    c = canvas.Canvas(str(path), invariant=1)
    pages = max(p for *_, p in placed(card)) + 1
    by_page: dict[int, list[Placed]] = {}
    for item in placed(card):
        by_page.setdefault(item[3], []).append(item)
    for pg in range(pages):
        c.setFont("Helvetica", 8)
        for text, x0, top, _ in by_page.get(pg, []):
            c.drawString(x0, 792.0 - top, text)
        c.showPage()
    c.save()
    return path
