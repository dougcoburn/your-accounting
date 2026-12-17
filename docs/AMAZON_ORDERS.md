# Amazon order evidence and splits (slice 12)

Amazon card lines say only "AMAZON MKTPL" and a total. The Amazon **Request Your Data** export says what was bought. This slice stores that export as evidence, infers the charges it implies, matches them to card lines and proposes one leg per category and entity.

## Files

Unzip Your Orders.zip and import the folder, or any of these files (extra columns are ignored, headers are matched without case):

| File | Used columns |
|---|---|
| Your Amazon Orders/Order History.csv (one row per item) | Order ID, Order Date, Ship Date, Order Status, ASIN, Product Name, Department, Currency, Shipment Item Subtotal, Shipment Item Subtotal Tax, Shipping Charge, Total Discounts |
| Your Amazon Orders/Digital Content Orders.csv | Order ID, Order Date, Product Name, Transaction Amount (ASIN, Seller Of Record when present) |
| Your Returns & Refunds/Refund Details.csv | Order ID, Refund Amount, Refund Date, Disbursement Type, Reversal Reason |

Cancelled rows, items with no positive amount, and refunds paid to a gift card balance are left out. An empty amount, or `Not Available`, `Not Applicable`, `n/a`, or `-` (trimmed, any case, spaces ignored), is a missing amount on every money column the importer reads (Shipment Item Subtotal, Shipment Item Subtotal Tax, Shipping Charge, Total Discounts, Transaction Amount, and Refund Amount) and is read as zero. Any other cell that is not money fails the import with `code=amount` and the column name, never the value, and nothing is stored. Files are stored in the importing entity as evidence (media types `application/vnd.ya.amazon-*+csv`); the same file again is not stored twice, and for an order that appears in two exports the newest file wins. There is no zip support: unzip first.

- Web: `/e/ENTITY/amazon` (upload several files at once; Post/Redirect/Get).
- CLI: `ya import-amazon-orders --entity ENTITY "Your Orders"` prints counts only.
- MCP: `import_amazon_orders(entity, path)` answers with counts only.

## Inferred charges and matching

There are no card-charge records in the export. A charge is inferred per shipment, keyed by (Order ID, Ship Date): the sum over its items of subtotal + tax + shipping - discounts. A digital order is one charge on its order date. An item with no ship date yet has no charge.

Card lines are this entity's card or bank lines whose description contains "amazon" or "amzn" (read in memory, never logged), committed or not, so a match is stable after Commit. Matching is to the cent inside `AMAZON_WINDOW_DAYS` (7) and the same currency:

1. **1:1.** Equal-amount pairs. Within a connected component (at most 6 charges and lines) the assignment with the most pairs and then the smallest total day gap wins, and only when it is the only one. Otherwise the whole component is a tie.
2. **n:1 and 1:n.** Among what is left, subsets of 2 to 4 charges (or card lines) among the 12 nearest that sum to one card line (or charge). A candidate is kept only when nothing else claims the same charge or line.

The search is bounded (component size, candidate count and a step budget); a search that stops at the bound proposes nothing and is counted as `bounded`. A tie is never guessed: those card lines stay ordinary card purchases flagged `amazon_tie`. Refunds match card or bank inflows 1:1 only. Everything is computed on read from the stored files and is deterministic.

## Item rules, overrides and legs

Each item gets a category and an entity from saved **item rules** (registry.sqlite, table `amazon_item_rules`, per importing entity), narrowest first: ASIN, product-name regex (case-insensitive, bounded), seller, department. The narrowest kind with a match decides; two rules of that kind that disagree leave the item unresolved (`rule_conflict`). With no rule the item is this entity's, with no category. On the review page each item has a category and an entity pick (GET preview, no JavaScript); **Remember** saves each overridden item as an ASIN rule.

Items that share category and entity **collapse** into one leg, so most charges post as one debit. A split appears only when categories or entities differ. Leg sources follow the mortgage slice: override > evidence > Monarch hint > anticipated; Amazon evidence outranks a Monarch split, which only confirms it (`monarch_split_differs` when it disagrees with a real split).

Commit writes `amazon_order`: a debit per leg and a credit per card line, summing to the cent, plus a marker that records the category and entity each item was booked to. Commit is refused when an item is unresolved, a category is not an expense category of this entity. An item of another entity no longer blocks Commit (the `cross_entity_leg` flag stays as information): Commit writes a half in each entity through the inter-entity accounts (ADR 0013, see [REIMBURSEMENTS.md](REIMBURSEMENTS.md)), and refuses with `inter_entity_unresolved` until both entities' Due from / Due to accounts resolve.

A refund is `amazon_refund`: it credits the category its item was booked to (from the committed order's marker, else the rules), choosing the only item, all items when they share one class, or the only item with the refund's amount.

## Review gate

For a Monarch split on a card line with Amazon evidence, G0 compares the split with the Amazon items and legs (`split_recipe_agree` or `split_recipe_mismatch`). A split whose legs all share category and entity (Amazon collapses it to one leg, or, with no Amazon evidence, every Monarch row names one category) is **uniform**: it posts as one leg either way, so an answer key need not declare it and it never fails `undeclared_split`. G0 counts these as `split_uniform`.

## Privacy

Synthetic fixtures only (`fixtures/amazon`). The import, CLI and MCP print counts; errors name a code and a column. Product names, order ids and amounts appear only on the local review page.
