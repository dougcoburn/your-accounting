# Mortgage statement fixtures (synthetic)

Every file here is invented for tests: the servicers (Juniper Home Loans,
Bramble Mortgage Servicing), people, loan last 4s and amounts are fictional.
No real servicer branding, names, amounts or account numbers.

The format is ya-mortgage-statement/1 (see docs/MORTGAGE_STATEMENTS.md):

- layout-a-juniper-2025-10.txt: text layout A ("Loan Number:", "Payment
  Date:", an "Explanation of Payment Received" block, an "Escrow Detail" block).
- layout-b-bramble-2025-10.txt: text layout B ("Loan ending in", "Payment
  Received On:", a "Payment Breakdown" block with a late charge, an "Escrow
  Breakdown" block).
- juniper-2025-11.json: the JSON form for the next Juniper payment.

In each, principal + interest + escrow + late fee equals the total, and the
escrow detail equals escrow, in integer cents.
