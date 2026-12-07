"""Synthetic look-alike pages for the M5 layouts (invented data only).

Each fixture copies a statement layout (labels, column positions, row shapes) with
made-up merchants, amounts and account numbers. A fixture is a list of
``(page, top, [(text, x0), ...])`` rows; ``lines`` turns it into ``Line`` objects.
"""

from __future__ import annotations

from collections.abc import Callable

from bankstmt.words import Line, Word, group_lines
from tests.synth import phrase

# Label words kept in constants so no source line pairs them with digits (privacy guard).
_ACCT_ENDING = "Account Ending"
_ACCT_NUMBER = "Account Number"
_ACCT_NUMBER_LC = "Account number"

Row = tuple[int, float, list[tuple[str, float]]]
Fixture = list[Row]


def lines(fx: Fixture) -> list[Line]:
    words: list[Word] = []
    for page, top, cells in fx:
        for text, x in cells:
            words += phrase(text, x, top, page)
    return group_lines(words)


def replace(fx: Fixture, old: str, new: str) -> Fixture:
    """Copy of ``fx`` with the first cell whose text is ``old`` set to ``new``."""
    out: Fixture = []
    done = False
    for page, top, cells in fx:
        row = []
        for text, x in cells:
            if not done and text == old:
                row.append((new, x))
                done = True
            else:
                row.append((text, x))
        out.append((page, top, row))
    if not done:
        raise KeyError(old)
    return out


def _stack(
    page: int, top: float, rows: list[list[tuple[str, float]]], step: float = 14.0
) -> Fixture:
    return [(page, top + step * i, r) for i, r in enumerate(rows)]


def elan() -> Fixture:
    return [
        *_stack(
            0,
            40.0,
            [
                [("Elan Financial Services", 40.0)],
                [(f"{_ACCT_ENDING} In: 1111", 40.0)],
                [("Open Date: 09/10/2025 Closing Date: 10/09/2025", 40.0)],
                [("Payment Due Date 11/05/2025", 40.0), ("Activity Summary", 320.0)],
                [("Previous Balance", 320.0), ("$100.00", 470.0)],
                [("Payments", 320.0), ("-$100.00", 470.0)],
                [("Other Credits", 320.0), ("$0.00", 470.0)],
                [("Minimum Payment Due $25.00", 40.0), ("Purchases", 320.0), ("+$55.25", 470.0)],
                [("Fees Charged", 320.0), ("$0.00", 470.0)],
                [("Interest Charged", 320.0), ("$0.00", 470.0)],
                [("New Balance", 320.0), ("$55.25", 470.0)],
            ],
        ),
        *_stack(
            1,
            40.0,
            [
                [("Transactions", 40.0)],
                [("Post Trans", 40.0)],
                [("Date Date Ref # Transaction Description Amount", 40.0)],
                [("Payments and Other Credits", 40.0)],
                [
                    ("09/25", 40.0),
                    ("09/25", 70.0),
                    ("F1234", 100.0),
                    ("PAYMENT THANK YOU", 140.0),
                    ("100.00", 470.0),
                    ("CR", 505.0),
                ],
                [("TOTAL THIS PERIOD", 140.0), ("$100.00", 470.0), ("CR", 510.0)],
                [("Purchases and Other Debits", 40.0)],
                [
                    ("09/14", 40.0),
                    ("09/13", 70.0),
                    ("A5678", 100.0),
                    ("EXAMPLE MART SPRINGFIELD", 140.0),
                    ("30.25", 470.0),
                ],
                [("ORDER 42", 140.0)],
                [
                    ("10/01", 40.0),
                    ("09/30", 70.0),
                    ("B9012", 100.0),
                    ("SAMPLE BOOKS", 140.0),
                    ("25.00", 470.0),
                ],
                [("TOTAL THIS PERIOD", 140.0), ("$55.25", 470.0)],
                [("Fees Charged", 40.0)],
                [("TOTAL THIS PERIOD", 140.0), ("$0.00", 470.0)],
                [("2025 Totals Year-to-Date", 40.0)],
                [("Total fees charged in 2025", 40.0), ("$0.00", 470.0)],
            ],
        ),
    ]


def citi() -> Fixture:
    return [
        *_stack(
            0,
            40.0,
            [
                [("Citi Cards", 40.0)],
                [("Billing Period:", 40.0)],
                [("09/06/25-10/07/25", 40.0)],
                [(f"{_ACCT_NUMBER_LC} ending in: 2222", 40.0)],
                [("Minimum payment due", 40.0), ("$41.00", 200.0), ("Account Summary", 300.0)],
                [("New balance as of 10/07/25:", 40.0), ("$70.00", 200.0)],
                [("Previous balance", 300.0), ("$500.00", 480.0)],
                [("Payments", 300.0), ("-$500.00", 480.0)],
                [("Credits", 300.0), ("-$10.00", 480.0)],
                [("Purchases", 300.0), ("+$80.00", 480.0)],
                [("Cash advances", 300.0), ("+$0.00", 480.0)],
                [("Fees", 300.0), ("+$0.00", 480.0)],
                [("Interest", 300.0), ("+$0.00", 480.0)],
                [("New balance", 300.0), ("$70.00", 480.0)],
            ],
        ),
        *_stack(
            1,
            40.0,
            [
                [
                    ("000123", 10.0),
                    ("Date Date Description Amount", 50.0),
                    ("Rewards 1,234.00", 420.0),
                ],
                [("Payments, Credits and Adjustments", 50.0)],
                [("09/20", 50.0), ("PAYMENT THANK YOU", 120.0), ("-$500.00", 340.0)],
                [
                    ("09/22", 50.0),
                    ("09/23", 80.0),
                    ("RETURN SAMPLE STORE", 120.0),
                    ("-$10.00", 340.0),
                ],
                [
                    ("Total payments, credits and adjustments for this period", 50.0),
                    ("-$510.00", 340.0),
                ],
                [("Standard Purchases", 50.0)],
                [("09/10", 50.0), ("09/11", 80.0), ("EXAMPLE MART", 120.0), ("$45.00", 340.0)],
                [("09/15", 50.0), ("09/16", 80.0), ("FOREIGN CAFE", 120.0)],
                [("EUR 30.00 X 1.16", 120.0), ("$35.00", 340.0)],
                [("Total standard purchases for this period", 50.0), ("$80.00", 340.0)],
                [("Fees Charged", 50.0)],
                [("$0.00", 340.0)],
                [("TOTAL FEES CHARGED FOR THIS PERIOD", 50.0)],
                [("2025 Totals Year-to-Date", 50.0)],
            ],
        ),
    ]


def amex() -> Fixture:
    return [
        *_stack(
            0,
            40.0,
            [
                [("American Express", 40.0)],
                [("Closing Date 10/21/25", 40.0)],
                [(f"{_ACCT_ENDING} 3-33333", 40.0)],
                [("Days in Billing Period: 32", 40.0)],
                [("Minimum Payment Due", 40.0), ("$40.00", 200.0), ("Account Total", 300.0)],
                [("Previous Balance", 300.0), ("$300.00", 480.0)],
                [("Payments/Credits", 300.0), ("-$300.00", 480.0)],
                [("New Charges", 300.0), ("+$45.50", 480.0)],
                [("Fees", 300.0), ("+$0.00", 480.0)],
                [("Interest Charged", 300.0), ("+$0.00", 480.0)],
                [("New Balance", 300.0), ("$45.50", 480.0)],
                [("Total New Charges", 40.0), ("$45.50", 200.0)],
            ],
        ),
        *_stack(
            1,
            40.0,
            [
                [("Detail *Indicates posting date", 40.0)],
                [("Payments", 40.0), ("Amount", 480.0)],
                [("10/05/25*", 40.0), ("ONLINE PAYMENT - THANK YOU", 100.0), ("-$300.00", 480.0)],
                [("New Charges", 40.0)],
                [("Total New Charges", 40.0), ("$45.50", 480.0)],
                [("09/25/25", 40.0), ("SAMPLE DINER", 100.0), ("$20.50", 480.0)],
                [("SPRINGFIELD", 120.0)],
                [("10/10/25", 40.0), ("\u29ebEXAMPLE HARDWARE", 100.0), ("$25.00", 480.0)],
                [("2025 Fees and Interest Totals Year-to-Date", 40.0)],
            ],
        ),
    ]


def healthequity() -> Fixture:
    return _stack(
        0,
        40.0,
        [
            [("HealthEquity", 40.0)],
            [("Health Savings Account", 40.0)],
            [("Period: 10/01/25 through 10/31/25", 40.0)],
            [(f"{_ACCT_NUMBER}: 99994444", 40.0)],
            [("Beginning Balance", 40.0), ("$1,000.00", 480.0)],
            [
                ("10/03/2025", 40.0),
                ("Contribution Employer", 100.0),
                ("200.00", 400.0),
                ("1,200.00", 480.0),
            ],
            [
                ("10/15/2025", 40.0),
                ("Card Purchase", 100.0),
                ("-150.00", 400.0),
                ("1,050.00", 480.0),
            ],
            [("SAMPLE PHARMACY", 120.0)],
            [("10/31/2025", 40.0), ("Interest", 100.0), ("0.10", 400.0), ("1,050.10", 480.0)],
            [("Tier 1 0.05%", 40.0), ("1.00", 400.0)],
            [("Ending Balance", 40.0), ("$1,050.10", 480.0)],
        ],
    )


def paypal() -> Fixture:
    return _stack(
        0,
        40.0,
        [
            [("PayPal Account ID: TEST0000", 40.0)],
            [("Oct 1, 2025 - Oct 31, 2025", 40.0)],
            [("Account activity", 40.0)],
            [
                ("DATE", 40.0),
                ("DESCRIPTION", 100.0),
                ("CURRENCY", 300.0),
                ("AMOUNT", 360.0),
                ("FEES", 420.0),
                ("TOTAL*", 480.0),
            ],
            [
                ("10/05/2025", 40.0),
                ("Express Checkout Payment SAMPLE SHOP", 100.0),
                ("USD", 300.0),
                ("-20.00", 360.0),
                ("0.00", 420.0),
                ("-20.00", 480.0),
            ],
            [("Bank account x-5555", 100.0), ("20.00", 480.0)],
            [("ID: 1ABC2DEF", 100.0)],
            [
                ("10/09/202", 40.0),
                ("Mobile Payment Received", 100.0),
                ("USD", 300.0),
                ("15.00", 360.0),
                ("-0.50", 420.0),
                ("14.50", 480.0),
            ],
            [("5", 40.0), ("from a friend", 100.0)],
            [
                ("10/10/2025", 40.0),
                ("General Withdrawal", 100.0),
                ("USD", 300.0),
                ("-14.50", 360.0),
                ("0.00", 420.0),
                ("-14.50", 480.0),
            ],
            [("*For more information", 40.0)],
        ],
    )


def morgan_stanley() -> Fixture:
    return [
        *_stack(
            0,
            40.0,
            [
                [("CLIENT STATEMENT For the Period October 1-31, 2025", 40.0)],
                [("Morgan Stanley", 40.0)],
                [("Account Summary 111-222233-444", 40.0)],
                [("Platinum CashPlus Account", 40.0)],
                [("TOTAL BEGINNING VALUE", 40.0), ("$5,000.00", 400.0), ("$4,000.00", 500.0)],
                [("OPENING CASH, BDP, MMFs", 40.0), ("$1,000.00", 400.0), ("$900.00", 500.0)],
                [("CLOSING CASH, BDP, MMFs", 40.0), ("$1,100.00", 400.0), ("$1,100.00", 500.0)],
                [("TOTAL ENDING VALUE", 40.0), ("$5,100.00", 400.0), ("$5,100.00", 500.0)],
            ],
        ),
        *_stack(
            1,
            40.0,
            [
                [("CLIENT STATEMENT For the Period October 1-31, 2025", 40.0)],
                [("Account Detail 111-222233-444", 40.0)],
                [("CASH FLOW ACTIVITY BY DATE", 40.0)],
                [
                    ("Activity Settlement Date Date Activity Type Description", 40.0),
                    ("Credits/(Debits)", 690.0),
                ],
                [
                    ("10/02", 40.0),
                    ("10/02", 80.0),
                    ("Funds Received ELECTRONIC TRANSFER", 130.0),
                    ("300.00", 700.0),
                ],
                [
                    ("10/15", 40.0),
                    ("10/15", 80.0),
                    ("Debit Card SAMPLE STORE", 130.0),
                    ("(200.00)", 700.0),
                ],
                [("REF 12", 150.0)],
                [("NET CREDITS/(DEBITS)", 40.0), ("$100.00", 700.0)],
            ],
        ),
    ]


def fidelity() -> Fixture:
    return _stack(
        0,
        40.0,
        [
            [("INVESTMENT REPORT", 40.0)],
            [("Fidelity", 40.0)],
            [("October 1, 2025 - October 31, 2025", 40.0)],
            [("Account # Z99-123456", 40.0)],
            [("TEST OWNER - INDIVIDUAL", 40.0)],
            [
                ("Beginning Account Value", 40.0),
                ("$10,000.00", 250.0),
                ("$9,000.00", 320.0),
                ("Holdings 1.00", 400.0),
            ],
            [("Additions", 40.0), ("500.00", 250.0)],
            [("Subtractions", 40.0), ("-200.00", 250.0)],
            [("Change in Investment Value", 40.0), ("50.00", 250.0)],
            [("Ending Account Value", 40.0), ("$10,350.00", 250.0)],
            [("Total Core Account", 40.0), ("$2,300.00", 600.0)],
            [("Activity", 40.0)],
            [("Deposits", 40.0)],
            [("10/05", 30.0), ("Electronic Funds Transfer Received", 60.0), ("500.00", 600.0)],
            [("Total Deposits", 40.0), ("$500.00", 600.0)],
            [("Withdrawals", 40.0)],
            [("10/20", 30.0), ("Debit Card Purchase SAMPLE STORE", 60.0), ("-200.00", 600.0)],
            [("REF 77", 80.0)],
            [("Total Withdrawals", 40.0), ("-$200.00", 600.0)],
            [("Core Fund Activity", 40.0)],
            [("10/05", 30.0), ("CASH RESERVES Bought", 60.0), ("500.00", 600.0)],
            [("Total Core Fund Activity", 40.0), ("$300.00", 600.0)],
            [("Account # X88-654321", 40.0)],
            [("TEST OWNER - ROTH IRA", 40.0)],
            [("Beginning Account Value", 40.0), ("$1,000.00", 250.0)],
            [("Ending Account Value", 40.0), ("$1,000.00", 250.0)],
            [("ctl 9", 740.0)],
        ],
    )


def phh() -> Fixture:
    return _stack(
        0,
        40.0,
        [
            [("PHH Mortgage", 40.0)],
            [("Monthly Mortgage Statement Dated: October 14, 2025", 40.0)],
            [(f"{_ACCT_NUMBER}: 7777777", 40.0)],
            [("Outstanding Balance (not payoff amount)", 40.0), ("$200,000.00", 300.0)],
            [("Escrow Balance", 40.0), ("$1,500.00", 300.0)],
            [("Transaction Activity", 40.0)],
            [("Posted Received", 40.0)],
            [("Date Date Description Principal Interest Escrow Fees Other Optional Total", 40.0)],
            [
                ("09/16", 40.0),
                ("09/16", 70.0),
                ("Payment", 100.0),
                ("300.00", 200.0),
                ("700.00", 250.0),
                ("400.00", 300.0),
                ("0.00", 350.0),
                ("0.00", 400.0),
                ("0.00", 450.0),
                ("1,400.00", 500.0),
            ],
            [
                ("10/01", 40.0),
                ("Escrow Disbursement", 100.0),
                ("0.00", 200.0),
                ("0.00", 250.0),
                ("-250.00", 300.0),
                ("0.00", 350.0),
                ("0.00", 400.0),
                ("0.00", 450.0),
                ("-250.00", 500.0),
            ],
            [("Past Payments Breakdown", 40.0)],
        ],
    )


def mrcooper() -> Fixture:
    return _stack(
        0,
        40.0,
        [
            [("Mortgage Loan Statement", 40.0)],
            [("Mr. Cooper www.mrcooper.com", 40.0)],
            [("PRINCIPAL BALANCE", 40.0), ("ESCROW BALANCE", 200.0), ("LOAN NUMBER", 300.0)],
            [("$150,000.00", 40.0), ("$2,000.00", 200.0), ("0000888888", 300.0)],
            [("TRANSACTION ACTIVITY (09/03/2025 to 10/02/2025)", 40.0)],
            [
                ("DATE", 40.0),
                ("DESCRIPTION", 100.0),
                ("TOTAL", 250.0),
                ("PRINCIPAL", 320.0),
                ("INTEREST", 390.0),
                ("ESCROW", 460.0),
                ("OTHER", 530.0),
            ],
            [
                ("09/15/2025", 40.0),
                ("PAYMENT", 100.0),
                ("1,500.00", 250.0),
                ("250.00", 320.0),
                ("900.00", 390.0),
                ("350.00", 460.0),
            ],
            [("IMPORTANT MESSAGES", 40.0)],
        ],
    )


def rocket() -> Fixture:
    return [
        *_stack(
            0,
            40.0,
            [
                [("Mortgage Loan statement", 400.0)],
                [("RETURN SERVICE ONLY", 40.0), ("Loan number", 360.0)],
                [("SAMPLE SERVICING ADDRESS", 40.0), ("0000777777", 360.0)],
                [("Statement date", 360.0)],
                [("10/02/2025", 360.0)],
                [("Interest bearing principal balance: $150,000.00", 40.0)],
                [("Interest rate 6.000%", 40.0)],
                [("Escrow balance: $2,000.00", 40.0)],
                [("Rocket Mortgage", 40.0)],
            ],
        ),
        *_stack(
            1,
            40.0,
            [
                [("Loan activity from 09/03/2025 to 10/02/2025", 40.0)],
                [
                    ("Date", 54.0),
                    ("Description", 91.0),
                    ("Total", 275.0),
                    ("Principal", 332.0),
                    ("Interest", 399.0),
                    ("Escrow", 465.0),
                    ("Other", 532.0),
                ],
                [
                    ("10/01/2025", 41.0),
                    ("Payment", 91.0),
                    ("$1,500.00", 266.0),
                    ("$250.00", 334.0),
                    ("$900.00", 396.0),
                    ("$350.00", 464.0),
                ],
                [
                    ("09/10/2025", 41.0),
                    ("Disbursement-Insurance", 91.0),
                    ("$100.00", 270.0),
                    ("$100.00", 464.0),
                ],
                [("Phone: sample", 71.0)],
            ],
        ),
    ]


def kasteel() -> Fixture:
    return _stack(
        0,
        40.0,
        [
            [("Kasteel Property Management, LLC", 40.0)],
            [("Owner Statement", 450.0)],
            [("Sample Owner LLC", 40.0), ("Sep 09, 2025 - Oct 10, 2025", 400.0)],
            [("Transactions", 40.0)],
            [
                ("Date", 45.0),
                ("Payee / Payer", 92.0),
                ("Type", 171.0),
                ("Reference", 207.0),
                ("Description", 256.0),
                ("Cash In", 454.0),
                ("Cash Out", 494.0),
                ("Balance", 537.0),
            ],
            [("Beginning Cash Balance as of 09/09/2025", 256.0), ("1,000.00", 537.0)],
            [("Sample Owner", 90.0)],
            [
                ("09/15/2025", 43.0),
                ("eCheck", 171.0),
                ("AB12-3456", 207.0),
                ("Owner Draw - Owner payment", 256.0),
                ("800.00", 498.0),
                ("200.00", 544.0),
            ],
            [("LLC", 90.0)],
            [
                ("10/01/2025", 43.0),
                ("Receipt", 171.0),
                ("Rent Income", 256.0),
                ("900.00", 461.0),
                ("1,100.00", 537.0),
            ],
            [("Ending Cash Balance", 256.0), ("1,100.00", 537.0)],
            [("Total", 43.0), ("900.00", 454.0), ("800.00", 498.0)],
            [("Please Remit Balance Due", 40.0), ("0.00", 554.0)],
        ],
    )


FIXTURES: dict[str, Callable[[], Fixture]] = {
    "elan.credit_card": elan,
    "citi.credit_card": citi,
    "amex.credit_card": amex,
    "healthequity.hsa": healthequity,
    "paypal.account": paypal,
    "morgan_stanley.client_statement": morgan_stanley,
    "fidelity.investment_report": fidelity,
    "phh.mortgage": phh,
    "mrcooper.mortgage": mrcooper,
    "mrcooper.rocket": rocket,
    "kasteel.owner_statement": kasteel,
}
