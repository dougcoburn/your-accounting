# synthetic

Aligned September, October and November hint feed. Invented merchants and amounts.
The October key is counts and group ids. It names no merchant, amount or account.

| group | recipe | notes |
| --- | --- | --- |
| g01 | card_payoff | partial prior, one slot |
| g02 | card_purchase | one card purchase |
| g03 | card_purchase | ambiguous tie, ambiguous_ok |
| g04 | card_purchase | ambiguous tie, not ambiguous_ok |
| g05 | refund | earlier-month purchase stays outside this group |
| g06 | transfer | partial later, one slot |
| g07 | reimbursement | deferred |
| g08 | card_purchase | split hint: three Monarch rows, one statement line |

October counts: monarch rows 15, statement lines 11, grouped 12, ungrouped 1, expected unmatched 3, groups 8.

paystubs/mapped.txt is recipe-ready and has three deposit legs.
paystubs/unmapped.txt has one unmapped deduction label, so it is not recipe-ready.
g04 is an ambiguous tie the key does not accept, so ya review-gate fails G0 for it.
