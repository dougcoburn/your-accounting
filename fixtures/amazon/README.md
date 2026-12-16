# Amazon order export fixtures (synthetic)

Every value here is invented for tests: products, ASINs (B0SYNTH...), order
ids (900-SYNTH00-...), addresses and amounts. No real names, addresses,
products, amounts or order ids. The layout follows the Request Your Data
export (Your Orders.zip), unzipped:

- Your Orders/Your Amazon Orders/Order History.csv: one row per item, the
  documented headers plus an extra column (extra columns are ignored).
- Your Orders/Your Amazon Orders/Digital Content Orders.csv
- Your Orders/Your Returns & Refunds/Refund Details.csv

Inferred charges (shipment = Order ID + Ship Date; subtotal + tax + shipping
- discounts):

| Order | Ship date | Charge | Card line(s) in the tests | Shape |
|---|---|---|---|---|
| ...0101 | 2025-10-03 | 32.39 (two Home & Kitchen items) | 10-04 32.39 | 1:1, one leg |
| ...0102 | 2025-10-05 | 32.40 (Books + Home & Kitchen) | 10-06 32.40 | 1:1, split |
| ...0103 | 10-07 and 10-09 | 11.88 + 27.00 | 10-10 38.88 | n:1 |
| ...0104 | 2025-10-12 | 64.80 | 10-13 40.00 + 10-14 24.80 | 1:n |
| D01-...0001 | 2025-10-15 | 9.99 (digital) | 10-15 9.99 | 1:1 |
| ...0105, ...0106 | 2025-10-20 | 15.00 each | two 10-21 lines of 15.00 | tie, refused |
| ...0107 | | cancelled | | left out |
| ...0108 | | not shipped | | no charge yet |

Refunds: 19.44 for the mug of ...0102 on 2025-10-25 (to the card), and a
gift-card refund that is left out.
