# Reimbursements between entities (ADR 0013)

A charge one entity pays for another, and the reimbursement that pays it back, are **cross-entity recipes** (ADR 0004): one half in each entity's database, sharing a recipe-instance id. A half that posts to a Due from / Due to account opens or settles claims (INV-021); a claim instance stays Open until it nets to zero (INV-022). Net positions are display-only (§4a).

## Inter-entity accounts

Each entity needs, for each other entity, a **Due from <Name>** receivable and a **Due to <Name>** payable. They resolve in this order:

1. The saved choice: `recipe_defaults` in `registry.sqlite`, recipe `cross_entity`, slots `due_from.<entity id>` and `due_to.<entity id>` (Inter-entity accounts page, `ya inter-entity`, MCP `set_inter_entity_accounts`).
2. The one account of the right kind named "Due from <Name>" or "Due to <Name>", any case.
3. Otherwise unresolved: Commit refuses with `inter_entity_unresolved` and writes nothing. A saved account that is gone or of the wrong kind is `invalid` and refuses the same way.

## Cross-entity charge (`cross_entity_charge`)

From the review page: a Suggested one-line card purchase, recurring bill or refund, **Belongs to another entity**; or an Amazon order or refund whose items include another entity's (see [AMAZON_ORDERS.md](AMAZON_ORDERS.md)). For an outflow:

| Entity | Debit | Credit | Claim |
|---|---|---|---|
| Payer | its own categories (if any), Due from <Other> | the card or bank line | receivable |
| Other | its categories | Due to <Payer> | payable |

A refund (inflow) reverses the sides. One charge reaches at most one other entity (`cross_entity_many`).

Write order (ADR 0004: no cross-database transaction): the other half is staged as a dry run first; then the payer's half commits with a **half spec** evidence row; then the other half commits. If that last write fails, the result is `counterpart_half_pending`: the Reimbursements page lists the instance under **Halves to fix**, review gate G5 reports `missing_half`, and **Write the missing halves** writes it from the spec.

## Reimbursement settlement (`cross_entity_settlement`)

The Reimbursements tab offers a candidate when the debtor has an unassigned bank outflow and the creditor an unassigned bank inflow of the same amount and currency, within 7 days, at most the open shared claims. **Review** shows both halves; **Commit both halves** writes:

| Entity | Debit | Credit |
|---|---|---|
| Debtor | Due to <Creditor> | bank outflow |
| Creditor | bank inflow | Due from <Debtor> |

Each half settles the shared claims oldest first as `payment` rows, using the claims' own accounts. A partial payment leaves the claims Open with the remainder; at zero they are Completed. More than is open is never a candidate and is refused.

## Interfaces

- Web: `/e/{slug}/reimbursements`, `/e/{slug}/reimbursements/settle?key=` (GET, POST), `/e/{slug}/reimbursements/halves` (POST), `/e/{slug}/inter-entity` (GET, POST), `/e/{slug}/inter-entity/create` (POST). No JavaScript, POST-redirect-GET, 127.0.0.1 only, Host and Origin guarded.
- CLI: `ya reimbursements --entity <slug>` (counts only), `ya inter-entity --entity <slug> --counterpart <slug> (--create | --due-from <id> --due-to <id>)`.
- MCP: `list_reimbursements` (read-only counts), `set_inter_entity_accounts`. Committing a charge or a reimbursement stays on the review page.
- Review gate: G5 checks every half is paired and attributed; G2 fails `counterpart_half_missing`; a key `reimbursement` group is satisfied by a committed cross-entity half.

Not in this slice: forgiveness (Write-off) bookings, net-settlement commits (§4a, display-only), and a charge split across more than one other entity.
