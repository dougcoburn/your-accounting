"""Synthetic AFCU ``Line`` builder for QA (fake values only; no real-sample data).

Models the *structure* of the combined AFCU statement (front matter, two-sided
summary, per-account blocks with underlined column headers, card equation and
payment boxes) so ``afcu.parse_lines`` can be driven end to end without a PDF.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import date
from decimal import Decimal

from bankstmt.accounts import AccountSettings, normalize_heading
from bankstmt.words import Line, Word

P_START = date(2026, 5, 1)
P_END = date(2026, 5, 31)

# Column spans (x0, x1) per block kind, plus the underlined labels.
SPANS = {
    "deposit": [(40, 70), (80, 110), (120, 300), (320, 370), (390, 440)],
    "card": [(40, 70), (80, 110), (120, 300), (320, 370), (390, 440)],
    "loan": [(40, 70), (80, 110), (120, 250), (260, 300), (310, 350), (360, 400), (410, 450)],
}
HEADER = {
    "deposit": "Post Effective Transaction Account",
    "card": "Effective Purchase Transaction Loan",
    "loan": "Post Effective Transaction Interest Loan",
}
LABELS = {
    "deposit": [
        "D_a_t_e_",
        "D_a_t_e_",
        "T_r_a_n_s_a_c_t_i_o_n___D_e_s_c_r_i_p_t_i_o_n_",
        "_A_m_o_u_n_t_",
        "_B_a_l_a_n_c_e",
    ],
    "card": [
        "D_a_t_e_",
        "D_a_t_e_",
        "T_r_a_n_s_a_c_t_i_o_n___D_e_s_c_r_i_p_t_i_o_n_",
        "_A_m_o_u_n_t_",
        "_B_a_l_a_n_c_e",
    ],
    "loan": [
        "D_a_t_e_",
        "D_a_t_e_",
        "T_r_a_n_s_a_c_t_i_o_n___D_e_s_c_r_i_p_t_i_o_n_",
        "_A_m_o_u_n_t_",
        "_C_h_a_r_g_e_",
        "_P_r_i_n_c_i_p_a_l_",
        "_B_a_l_a_n_c_e",
    ],
}


def money(v: Decimal) -> str:
    """AFCU token: 1,234.56 / .57 / trailing minus for negatives."""
    s = f"{abs(v):,.2f}"
    if s.startswith("0."):
        s = s[1:]
    return s + ("-" if v < 0 else "")


@dataclass
class Row:
    d1: str  # post (deposit/loan) or effective (card) MM/DD
    desc: str
    amount: Decimal  # signed as printed (negative -> trailing minus)
    d2: str | None = None  # effective (deposit/loan) or purchase (card)
    wrap: str | None = None  # continuation description line
    wrap_money: bool = False  # amounts printed on the continuation line
    balance: Decimal | None = None  # override running balance


@dataclass
class Blk:
    title: str
    kind: str
    begin: Decimal
    rows: list[Row] = field(default_factory=list)
    period: tuple[date, date] = (P_START, P_END)
    summary_name: str | None = None
    ending: Decimal | None = None  # override (printed ENDING BALANCE)
    summary_ending: Decimal | None = None  # override (summary row)
    eq: dict[str, Decimal] | None = None  # card equation override
    split_page: bool = False  # continue the rows on the next page ("<title> Continued")

    def end(self) -> Decimal:
        if self.ending is not None:
            return self.ending
        return self.begin + sum((r.amount for r in self.rows), Decimal(0))


class _B:
    def __init__(self) -> None:
        self.lines: list[Line] = []
        self.page = 0
        self.top = 50.0

    def add(self, words: list[tuple[str, float, float]]) -> None:
        ws = tuple(
            Word(t, x0, x1, self.top, self.top + 8, self.page)
            for t, x0, x1 in sorted(words, key=lambda w: w[1])
        )
        self.lines.append(Line(self.page, self.top, ws))
        self.top += 12

    def text(self, t: str, x: float = 30.0) -> None:
        ws = []
        for tok in t.split():
            ws.append((tok, x, x + 6 * len(tok)))
            x += 6 * len(tok) + 4
        self.add(ws)

    def at(self, tok: str, center: float) -> tuple[str, float, float]:
        return (tok, center - 10, center + 10)

    def new_page(self) -> None:
        self.page += 1
        self.top = 50.0


def _row_lines(b: _B, blk: Blk) -> None:
    spans = SPANS[blk.kind]
    c = [(x0 + x1) / 2 for x0, x1 in spans]
    bal = blk.begin
    money_idx = (3, 4) if blk.kind != "loan" else (3, 6)
    for n, r in enumerate(blk.rows):
        if blk.split_page and n == len(blk.rows) // 2 and n:
            b.new_page()
            b.text(f"{blk.title} Continued")
            b.text(_period_text(blk.period))
        bal = bal + r.amount
        shown = r.balance if r.balance is not None else bal
        dated = [b.at(r.d1, c[0])] + ([b.at(r.d2, c[1])] if r.d2 else [])
        desc = []
        x = spans[2][0] + 2
        for tok in r.desc.split():
            desc.append((tok, x, x + 20))
            x += 24
        amts = [b.at(money(r.amount), c[money_idx[0]]), b.at(money(shown), c[money_idx[1]])]
        if blk.kind == "loan":
            amts += [b.at(".00", c[4]), b.at(money(r.amount), c[5])]
        if r.wrap_money:
            b.add(dated + desc)
            wd = [
                (t, spans[2][0] + 2 + 24 * k, spans[2][0] + 22 + 24 * k)
                for k, t in enumerate((r.wrap or "").split())
            ]
            b.add(wd + amts)
        else:
            b.add(dated + desc + amts)
            if r.wrap:
                wd = [
                    (t, spans[2][0] + 2 + 24 * k, spans[2][0] + 22 + 24 * k)
                    for k, t in enumerate(r.wrap.split())
                ]
                b.add(wd)


def _period_text(p: tuple[date, date]) -> str:
    f = lambda d: f"{d:%B} {d.day}, {d.year}"  # noqa: E731
    return f"Statement Period: {f(p[0])} - {f(p[1])}"


def build(
    blocks: list[Blk],
    stmt_date: date = date(2026, 6, 2),
    extra_summary: list[tuple[str, str]] | None = None,
    totals: dict[str, Decimal | None] | None = None,
    member: str = "0000",
) -> list[Line]:
    """Lines of a synthetic statement; deposit blocks go left, card/loan right."""
    b = _B()
    b.text("AmericaFirstFederalCreditUnion·1-800-000-0000·americafirst.com")
    b.text("P.O.Box1,Faketown,ZZ00000")
    b.text(f"12345 1 Statement Date: {stmt_date:%B} {stmt_date.day}, {stmt_date.year}")
    b.text("#ABC1")
    b.text("#ABC1# " + "Account" + " Number: " + "X" * 6 + member)  # split: privacy guard
    b.text("FAKE MEMBER")
    b.text("1 NOWHERE LANE")
    b.text("Page Number 1 of 3")
    b.text("A Summary of Your Accounts A Summary of Your Loans")
    # Summary header: left centers 160/215, right centers 340/390/440/490; split_x = 244.
    b.add(
        [
            ("Ending", 150, 170),
            ("2026Dividends", 190, 240),
            ("Ending", 330, 350),
            ("Total", 380, 400),
            ("Next", 430, 450),
            ("2026", 480, 500),
        ]
    )
    b.text("Balance Balance AmountDue Payment Interest")
    left = [
        (k.summary_name or k.title, k.summary_ending if k.summary_ending is not None else k.end())
        for k in blocks
        if k.kind == "deposit"
    ]
    right = [
        (k.summary_name or k.title, k.summary_ending if k.summary_ending is not None else k.end())
        for k in blocks
        if k.kind != "deposit"
    ]
    for side, nm in extra_summary or []:
        (left if side == "accounts" else right).append((nm, Decimal("1.00")))
    for i in range(max(len(left), len(right))):
        ws: list[tuple[str, float, float]] = []
        if i < len(left):
            x = 30.0
            for tok in left[i][0].split():
                ws.append((tok, x, x + 20))
                x += 24
            ws.append(b.at(money(left[i][1]), 160))
        if i < len(right):
            x = 250.0
            for tok in right[i][0].split():
                ws.append((tok, x, x + 14))
                x += 16
            ws.append(b.at(money(right[i][1]), 340))
        b.add(ws)
    tot = totals or {}
    lsum = tot.get("accounts", sum((v for _, v in left), Decimal(0)))
    rsum = tot.get("loans", sum((v for _, v in right), Decimal(0)))
    ws = [("Total:", 30, 54), b.at(money(lsum), 160)] if left else []
    if right:
        ws += [("Total:", 250, 274), b.at(money(rsum), 340)]
    b.add(ws)
    for blk in blocks:
        b.text(blk.title)
        b.text(_period_text(blk.period))
        if blk.kind == "card":
            pays = -sum((r.amount for r in blk.rows if r.amount < 0), Decimal(0))
            buys = sum((r.amount for r in blk.rows if r.amount > 0), Decimal(0))
            eq = {
                "b": blk.begin,
                "p": pays,
                "c": Decimal(0),
                "u": buys,
                "a": Decimal(0),
                "d": Decimal(0),
                "i": Decimal(0),
                "e": blk.end(),
            }
            eq.update(blk.eq or {})
            b.text("BEGINNING OTHER CASH OTHER TOTALINTEREST ENDING")
            b.text(
                "BALANCE - PAYMENTS - CREDITS + PURCHASES + ADVANCES + DEBITS + CHARGE = BALANCE"
            )
            b.add([b.at(money(eq[k]), 40 + 50 * n) for n, k in enumerate("bpcuadie")])
        if blk.kind in ("card", "loan"):
            h = "PAYMENT SCHEDULED PAST DUE TOTAL CREDIT DAILY VARIABLE ANNUAL".split()
            xs = [40, 100, 160, 185, 220, 270, 320, 370, 420]
            b.add([(t, x, x + 20) for t, x in zip(h, xs, strict=True)])
            b.text("DUE DATE PAYMENT AMOUNT AMOUNT DUE LIMIT PERIODIC RATE PERCENTAGE RATE")
            b.add([b.at("06/25/2026", 50), b.at("25.00", 230)])
        b.text(HEADER[blk.kind])
        b.add(
            [(lab, x0, x1) for lab, (x0, x1) in zip(LABELS[blk.kind], SPANS[blk.kind], strict=True)]
        )
        b.text(f"BEGINNING BALANCE {money(blk.begin)}")
        _row_lines(b, blk)
        b.text(f"ENDING BALANCE {money(blk.end())}")
    return b.lines


def settings(*titles_keys: tuple[str, str]) -> dict[str, AccountSettings]:
    return {
        f"afcu:{normalize_heading(t)}": AccountSettings(key=k, last4="0000") for t, k in titles_keys
    }


def default_blocks() -> list[Blk]:
    D = Decimal
    return [
        Blk("Share Savings", "deposit", D("5.00")),
        Blk(
            "Fake Checking",
            "deposit",
            D("1,000.00".replace(",", "")),
            [
                Row("05/02", "ALPHA DEPOSIT", D("200.00"), "05/02"),
                Row("05/03", "BRAVO STORE", D("-12.34"), "05/01", wrap="REF 123"),
                Row("05/10", "CHARLIE FEE", D("-0.57"), "05/10"),
                Row("05/20", "DELTA PAY", D("-50.00"), "05/20", wrap="MORE TEXT", wrap_money=True),
            ],
            split_page=True,
        ),
        Blk(
            "Fake Visa Rebate",
            "card",
            D("100.00"),
            [
                Row("04/29", "ECHO SHOP", D("20.00"), "04/27"),
                Row("05/05", "PAYMENT THANK YOU", D("-100.00"), "05/05"),
                Row("05/15", "FOXTROT CAFE", D("7.50")),
            ],
            summary_name="Fake Visa",
        ),
        Blk("Fake Equity Line", "loan", D("0.00")),
    ]


DEFAULT_KEYS = (
    ("Share Savings", "share-savings"),
    ("Fake Checking", "checking"),
    ("Fake Visa Rebate", "visa"),
    ("Fake Equity Line", "heloc"),
)
