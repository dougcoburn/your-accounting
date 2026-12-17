# Glossary

## Language

**Observation**:
One imported record of money moving in one account, as reported by a feed. For month 1 a Monarch CSV row. Its imported category is a suggestion, not truth.
_Avoid_: transaction (ambiguous with journal entry)

**Feed**:
A source of Observations (month 1: Monarch CSV export; manual offline extraction for accounts Monarch lacks; November, 2026-11-28: the statement extractor, for all accounts).

**Hint feed**:
A feed whose Observations are suggestions only. They are stored, revised and voided like any other Observation, and they never post. They are not Worklist rows: the worklist count skips every Observation whose feed is a hint feed. A Monarch CSV import is a hint feed when `accounts.toml` names its id as `hint_feed_id`. Category, e-* tags, Reviewed and Pending stay in the observation payload; Reviewed does not reconcile anything, and e-* tags are mapped to Divisions only as hints at import. The hint role is that feed's id in the data directory's `accounts.toml`, beside the statement `feed_id`. No kernel column records it. A posting that links a hint-feed Observation is an import finding (`import.hint_feed_posted`) and does not freeze the database. _Avoid_: treating a Monarch row as the books. Statements are the source of the October books. _Synthetic_: a Monarch row for Pebble Checking (...2210) is a hint; the statement line for the same account is the Observation on the worklist.

**Hint join**:
A read-only correspondence between a Hint feed Observation and a statement Observation on the same financial account. The two share direction and amount, and their Occurred dates differ by at most 3 calendar days. That window is the default and is reversible. Candidate pairs are ordered by the absolute day difference, then the hint's external id, then the statement Observation id. A set of candidates is joined only when one maximum assignment exists. When more than one maximum assignment exists (two identical charges, for example), the tie is ambiguous: no row in it is joined, and the tie is flagged rather than guessed. A closer date does not win when it is not part of that only assignment. Rows with no candidate are unjoined hints or unhinted statement lines. A payroll cross-check hint has no financial account, so it stays unjoined. The result is those counts plus the pairs and the ties. It is computed on read and is not stored. Posted date is not used. _Avoid_: guessing between two charges that could pair either way. _Synthetic_: a hint on Pebble Checking (...2210) for 4200 minor units on 2025-10-02 joins the statement line for the same account, direction and amount dated 2025-10-04. Two hints and two statement lines of 4200 minor units inside the window are one ambiguous tie.

**Split hint**:
Several Hint feed Observations that together are one statement Observation: Monarch split one card or bank line into category rows. The rows share the financial account, direction, Occurred date and payee (the Merchant, compared lowercase with single spaces, in memory only), there are at least two, and their amounts sum exactly, in minor units, to one statement line on the same account and direction inside the Hint join window. Splits are looked for only among rows the one-to-one Hint join left with no candidate, so an exact one-to-one match always wins. All the rows of that account, date and payee form one candidate; a subset is never tried, so a partial sum never matches. As in the Hint join, a set of candidates matches only when one assignment exists; otherwise it is an ambiguous tie. On the review page the statement line is one Suggested card purchase (or recurring bill) with one anticipated leg per row: its amount, its Monarch category, and a category pick (pre-filled when exactly one leaf category has that name). Commit posts one category debit per leg. The review gate counts a split as one matched statement line, and a key group declares it under `"splits"`. It is computed on read and not stored. _Avoid_: matching any subset of rows that happens to add up. _Synthetic_: three Cinder Visa (...5582) rows for Tansy Outfitters (fictional) on 2025-10-24 of 4731, 2919 and 1350 minor units are one split hint for the 9000-unit statement line that day.

**Explicit hint mapping**:
A `[[hint_account]]` row in `accounts.toml` that names the full Monarch account (`monarch_account`, the Account column such as Cinder Visa (...5582)), optionally with the institution and kind of the ya account, and maps it to one financial account. It is how two Monarch accounts that share a last 4 map to different accounts. Resolution order for each Monarch account in a CSV: an explicit mapping (case and spacing ignored); else the last 4, only when one mapping row without `monarch_account` has it, no explicit row shares it, and no other unmapped Monarch account in the file has it; else the import is refused (`ambiguous_hint_account`), naming the Monarch account by name and last 4 and nothing else, and nothing is written. The real file stays local and gitignored; `fixtures/statements/accounts.example.toml` shows the format with invented values. _Avoid_: guessing between two cards from a shared last 4. _Synthetic_: Cinder Visa (...5582) and Ember Rewards (...5582) each have an explicit row; Pebble Checking (...2210) still maps by its unique last 4.

**Evidence**:
A document supporting an Observation or interpretation (later: saved bank statements). Not a feed in month 1. The stored bytes and links belong to observation import; the document before handoff is **Source evidence**. A mortgage servicer statement (slice 11) is evidence for one bank debit: stored with the loan's entity and linked to the debit it explains. _Synthetic_: the Juniper Home Loans (fictional) statement for loan ...7310 is linked to the 2025-10-02 Pebble Checking debit of the same amount.

**Accounting entity** (user-facing synonym: Division):
A set of books, stored in its own database. Month 1: Doug, Household, Dragonfly (business). Esther and Acme Corp are Parties. See ADR 0003.

**Visibility** (viewer-relative):
Determined by a user's access grants, not by the entity. An entity a viewer cannot access appears to them as a Party. See ADR 0003. _Avoid_: "opaque entity".

**Entity tag** (e-*):
Monarch tag Doug uses to fake entities; import maps e-* tags to Accounting entities.

**Reimbursement claim**:
A receivable (AR), or on the other side a payable (AP), created when an expense is paid on behalf of another entity or party. It is settled by a linked reimbursement payment or closed by a Write-off (forgiveness). Reimbursement is the expected path. After about 3 months unreimbursed, a review prompt suggests reimbursing; forgiveness is never automatic and is only a rare, secondary manual option (Doug 2026-11-28, ADR 0013 §3; see **Write-off**). Between entities, a claim belongs to a cross-entity **Recipe instance**, which stays Open until it nets to zero (below); the Open instances are the unreimbursed list. The claim link is at event and instance level: the claim is opened by an event of the instance, and each settling event names the claim(s) and amounts in its settlement rows (INV-021). An instance can be marked Completed only when each entity's attributed AR/AP nets to exactly zero (INV-022), and no AR/AP residual may exist outside an Open instance (INV-023). _Avoid_: "income", "contra-expense" or "contribution" for a reimbursement.

**Recipe instance** (cross-entity; Open / Completed; Doug 2026-11-28):
One occurrence of a cross-entity recipe, identified by its Recipe-instance id. Its halves commit immediately. A **claim instance** (one that opens AR/AP) stays **Open**, with no time limit, until each entity's AR/AP attributed to it nets to exactly zero per currency; only then can it be marked **Completed** (ADR 0013 §4). Open claim instances are the unreimbursed list shown in the Open reimbursements panel. An Open instance is not a missing half. _Avoid_: "recipe instance" for a single-entity Case.

**Settlement kinds** (`obligation_settlements.kind`):
`payment` (cash), `forgiveness` (Write-off), and `offset` (claims in the other direction; decided, deferred with the net-settlement commit, not v1).

**Net settlement** (ADR 0013 §4a; **display-only in v1**, commit deferred):
In v1 the app shows a proposed net settlement and posts nothing. Target model: a single net-settlement event (one half per entity, paired by its own recipe-instance id) completes several Open claim instances, adding each one's missing expected row, funded by cash (`payment`) and/or by offsetting claims in the other direction (`offset`: Dr AP / <other entity>, Cr AR / <other entity>, no clearing account). _Example_ (synthetic): A owes B 100 and B owes A 30. Offset 30 and pay 70 in one event; both instances net to 0 and can be marked Completed.

**Write-off**:
Closing (forgiving) an unpaid Reimbursement claim by reclassifying it as a new event (e.g. as a gift to the other entity, or as a capital contribution, which is an Owner contribution; ADR 0001, ADR 0013 §3). Policy: forgiveness is never automatic and never the suggested action. Claims unpaid after about 3 months get a review prompt whose default is to reimburse; the reviewer may choose to forgive as a rare manual option, and the category is then pre-filled by direction. Booking by direction (Doug 2026-11-28; the forgiver holds the AR, the owing side the AP; each is a cross-entity recipe, ADR 0013 §3):
- **Toward Dragonfly** (from Doug or Household) = **Owner contribution**: forgiver Dr Investment in Dragonfly / Cr AR / Dragonfly; Dragonfly Dr AP / <forgiver> / Cr Owner contributions.
- **From Dragonfly** (to Doug or Household) = **Owner distribution**: Dragonfly Dr Owner distributions / Cr AR / <owing side>; owing side Dr AP / Dragonfly / Cr Investment in Dragonfly (return of basis). Two options: (a) this alone, or (b) this plus separate matching distribution event(s) to the other owner(s) per ownership share, so owners are treated equally. Blocked if it would take the receiver's Investment in Dragonfly below zero (INV-024).
- **Doug → Household** = **Household contribution**: Doug Dr Household contribution (non-deductible expense) / Cr AR / Household; Household Dr AP / Doug / Cr Household contributions — Doug (non-taxable income).
- **Household → Doug** = **Household gift**: Household Dr Household gift (non-deductible expense) / Cr AR / Doug; Doug Dr AP / Household / Cr Gift received — Household (non-taxable income).
A viewer who sees only one entity sees only that entity's half, with the other entity as a Party label. Parties without books (Esther, Acme Corp): the user picks the treatment (ADR 0001).

**Settlement group**:
The set of posting lines that reconcile together under one recipe. State is the latest `settlement_group_states` row: draft, reconciled, or dissolved. A draft names observations or an expected slot and holds no postings (INV-006). A group reconciles only in the commit that links its lines, and only when every clearing account in the group nets to zero per currency (INV-008, AT-030). A posting line belongs to at most one group, ever (ADR 0006). Dissolving a reconciled group reverses every leg and puts each reposted observed leg in a new reconciled group. _Avoid_: "clearing entry" for a missing counterpart. _Synthetic_: a card payoff's checking withdrawal and card credit are one reconciled group; a missing card credit stays a draft with an expected slot and posts nothing.

**Expected movement**:
A movement a recipe says must exist in another account (e.g. HSA receipt for a payroll deduction) that has not been observed. Shown as an unreviewed (draft) register item in its own uncommitted group until its counterpart exists; never parked in committed clearing (ADR 0006).

**Review state** (per live observation):
Unreviewed (no recipe chosen), Interpreted (draft: recipe chosen, group not yet complete), Reconciled (settlement group complete and committed). Unreviewed splits on the strip into **Suggested** (the observation is in a computed suggestion) and **Unassigned** (it is in none). A voided observation is not a review state. It stays on the strip so the counts add up, and it is not a to-do. Agreement with a statement is a separate term: Statement-matched. A transaction's overall state is derived from its lines.

**Tier** (T1-T4):
The deterministic evidence level of a suggestion, never a probability (recipe-review-ux H3). T1: a saved rule and every Match hint the recipe declares; T2: every declared hint; T3: some; T4: no suggestion (the Unassigned lane). A recipe with a Category slot declares a category hint that only a saved rule or a mapped category supplies, so without a Saved rule it is at most T3. Monarch hints add evidence to the Why line and never set a tier alone. _Avoid_: "confidence". _Synthetic_: a same-day checking outflow and savings inflow of equal amount is a T2 transfer.

**Commit run**:
The two-step bulk Commit on the review page: select T1 or T2 groups of a simple recipe type (every slot an observation) with no flag, read a summary (count by recipe type and Division, totals, excluded groups with reasons), then click Commit N. Each group is its own commit. Nothing commits without that click. _Synthetic_: three T2 transfers selected, summary shown, Commit 3.

**Recipe default**:
A saved choice for one resolution field of a recipe in one entity, such as the account that takes a paycheck's 401k pre-tax line. It is used for every later occurrence until it is updated. A default that no longer names a valid account or category is shown as stale and ignored. Defaults are app preferences kept beside the books, not books facts. _Synthetic_: 401k pre-tax goes to Demo 401k for Acme Corp paychecks.

**Resolution override**:
A reviewer's pick for one ambiguous resolution field (deferral account, shared-last-4 deposit account, or category) on the review page, applied to the preview and to that Commit only, with an option to also save it as the Recipe default. Order: override, then Recipe default, then the anticipated value (the only account or category that fits), else unresolved. _Synthetic_: two retirement accounts exist, so the reviewer picks Demo 401k Roth for the Roth line.

**Mortgage statement**:
A servicer's account of mortgage payment activity — either a PHH or Mr. Cooper PDF statement (parsed via pdftotext -layout into 0..N canonical records, last-4 only) or the synthetic ya-mortgage-statement/1 format (JSON or one of two text layouts): loan last 4, payment date, total, principal, interest, escrow, optional escrow detail, optional late fee and optional Escrow disbursements, in integer cents. It parses only when the parts sum exactly to the total. It is Evidence and is linked to the one bank debit with the same amount within 5 days; a tie is refused and writes nothing. _Avoid_: matching a statement to several debits that add up. _Synthetic_: layout B for Bramble Mortgage Servicing (fictional), loan ...5562, with a 45.00 late charge.

**Leg** (of a mortgage payment):
One debit line of a mortgage_payment: principal to the loan's liability ledger, interest, escrow (an asset or an expense, chosen per loan) or a late fee, or one the reviewer added. The legs of a payment must sum exactly to the bank debit, in integer cents, or Commit is refused. _Synthetic_: 612.40 principal, 1,388.10 interest and 449.50 escrow for a 2,450.00 debit.

**Escrow disbursement**:
A payment the servicer made out of a loan's escrow balance (property tax to the county, hazard insurance to an insurer), listed on a Mortgage statement. It is not part of the borrower's payment. Commit records each as its own balanced entry dated when it was paid, debiting a property tax or hazard insurance expense and crediting the loan's escrow asset, in the same transaction as the payment. A marker linked to the debit makes it post once even if a later statement lists it again. It is refused when the expense account or the escrow asset is missing. _Avoid_: putting it in the payment's legs or in one lump escrow expense. _Synthetic_: a 1,205.00 County Property Taxes payment on 12/10/2025 on the Juniper loan (fictional) debits Property tax and credits Escrow.

**Escrow asset account**:
The Other asset account that holds a loan's escrow balance, and the default account for the payment's escrow leg and the credit of every Escrow disbursement. It is found by name: the only Other asset account with "escrow" in its name, else the only one that also carries the loan's last 4 or name words. An expense called Escrow never wins. The reviewer can pick an expense for a loan instead and save it as that loan's Recipe default. _Synthetic_: an Other asset account named Juniper escrow is the escrow asset for the Juniper loan.

**Leg source**:
Where a proposed Leg came from, in rank order: override (the reviewer edited, added or removed legs), evidence (a linked Mortgage statement), monarch_hint (a Monarch split, 2025 scaffolding only) and anticipated. Evidence outranks a Monarch split; a split that disagrees is flagged and does not change the legs. Only override and evidence legs commit; the others are unresolved.

**Anticipated leg**:
A Leg proposed for a mortgage debit with no statement yet: interest and escrow copied from the loan's last statement and the remainder put on principal. The debit must be on the same bank account as that statement's debit, 20 to 40 days later, and within 10% of its total, for exactly one loan. Anticipated legs are unresolved: they never commit until the reviewer accepts or edits them. _Avoid_: treating an anticipated split as evidence.

**Amazon order evidence**:
The Amazon Request Your Data export (Your Orders.zip, unzipped) stored as Evidence in the importing entity (slice 12): Order History (one row per item), Digital Content Orders and Refund Details, parsed with tolerance for extra columns. It explains Amazon card lines through Inferred charges, and a refund in Refund Details credits the category and entity its item was booked to. It is not linked when stored; matching is computed on read. _Avoid_: treating the export as card-charge records (it has none). _Synthetic_: order 900-SYNTH00-0102 has a Field Notes Journal (synthetic) and a Ceramic Mug Set (synthetic); a 19.44 refund for the mug credits the mug's category.

**Inferred charge**:
A charge the Amazon order evidence implies: one shipment, keyed by (Order ID, Ship Date), totaling subtotal + tax + shipping - discounts over its items; a digital order is one charge on its order date. Inferred charges match Amazon card lines to the cent inside 7 days: 1:1 first, then n:1 (several shipments, one card line) and 1:n (one shipment, several card lines), with a bounded search, and a tie is refused. Also called a shipment charge. _Avoid_: trying every subset of charges. _Synthetic_: shipments of 11.88 and 27.00 for order 900-SYNTH00-0103 are one 38.88 Cinder Visa (...5582) line.

**Leg collapse**:
Items of one Amazon charge that share category and entity become one Leg, so most charges post as one debit; a split appears only when categories or entities differ. A Monarch split whose legs all share category and entity is a **Uniform split**: it posts as one leg either way, and the review gate never fails it as undeclared_split. _Avoid_: one leg per item. _Synthetic_: a Lumen Desk Lamp (synthetic) and a Basil Seed Pack (synthetic), both Home goods, are one 32.39 leg.

**Review gate**:
The counts-only acceptance check for a reviewed month (recipe-review-loop-plan section 8), run as ya review-gate against a ya-review-key/1 answer key. It checks G0 to G8 (correspondence, imported counts, groups committed, every Observation placed, books sound, cross-entity halves paired, idempotence, reversals, append-only across months) and prints counts, the key's group ids (g04) and a failure class, never a row ref, amount, description, merchant or account number. G6 and G8 compare with a baseline the command saved before a re-import or the next month's import. _Avoid_: "test suite" or "QA run". _Synthetic_: on the aligned fixture the gate fails G0 with g04 ambiguous, because the key does not accept that tie.

**Saved rule**:
A scoped condition and effect, made from one committed group, that pre-fills later suggestions. It never commits. The condition is the recipe type plus a scope the reviewer chooses: this account with a **Description regex** (typed on the Make a rule form), the whole account (the default, and the only choice for a group with no description), or, for a transfer or card payoff, this account pair (outflow account to inflow account). The effect is that recipe type, plus the group's category when the recipe has a Category slot. A suggestion it matches gets "saved_rule" on its Why line and can reach T1. When rules of different scope match, the narrowest scope decides, so a regex rule overrides a whole-account rule. Rules at that same scope that disagree flag the group **rule_conflict**: nothing is pre-filled and the tier is not raised, and the category picker lists the categories those rules name first (under "Suggested by rules", above "All categories") with none selected. Each rule counts hits (a Commit of a group it proposed, using a category the rule names) and keeps its last-used time. Edit, disable and delete are later work. _Avoid_: "auto-accept". _Synthetic_: an October Pebble Card purchase from Acme Grocer committed to Food and saved with the regex ^acme grocer becomes a rule, so a November Pebble Card purchase from Acme Grocer #48 is proposed T1 with Food, while a purchase from Acme Fuel is not. An **Item rule** (slice 12) is the Amazon form, saved per importing entity in registry.sqlite: an ASIN, a product-name regex, a seller or a department, with an entity and an optional category as the effect. The narrowest kind with a match decides an item's category and entity; two of that kind that disagree leave it unresolved. Remember on the review page saves an overridden item as an ASIN rule. _Synthetic_: department Home & Kitchen to Home goods.

**Description regex**:
The description condition of a Saved rule: a case-insensitive regular expression the reviewer types, at most 200 characters, linear-time (no look-around or backreferences) and size-bounded. It is checked when the rule is saved (empty, invalid or oversized patterns are refused, and it must match the group the rule is made from) and is matched in memory against the observation's description after lowercasing, collapsing whitespace and trimming. Only the pattern is stored or shown, HTML-escaped; descriptions are never stored, logged or rendered. A pattern such as ^acme fuel matches "ACME FUEL 77" and "Acme Fuel 81".

**Interpreted sub-state** (of one Interpreted observation, and of its settlement group):
Draft, Needs answer, Blocked, or Ready. Exactly one is shown. Precedence is Blocked, then Needs answer, then Draft, then Ready, and the four sum to Interpreted. **Blocked** is only the group that is missing its counterpart observation (a required observation or expected-movement slot, or a stored expected slot). **Needs answer** is a typed question on the group that nobody has answered. **Draft** is a recipe chosen with a category still unfilled or a residual that is not zero. **Ready** is complete, zero residual, and not yet committed. An observation that sits in more than one draft shows the stricter sub-state. These are not new Review states, and Open is not an end state. _Avoid_: treating Case verdict labels (Open, Specified, Corrected, Accepted) as extra states. They map onto Unreviewed, these sub-states, or Reconciled.

**Origin** (of a kernel line):
Observed while at least one live observation link points at the line. Expected when none does. A link is live while its observation has no void tombstone. Voiding the only live link makes the line Expected. Voiding one of two duplicate observations leaves the line Observed.

**Tracking mode** (of a financial account):
Transparent (balance tracked; money between two transparent accounts is a **Transfer**) or Black box (an opaque cash account, also called a black-box account; nothing inside is tracked). **Black box is for cash accounts only** (2026-11-29, reversing the earlier PR 91 answer); brokerage and every other kind are transparent. A black-box non-cash account written before this rule stays as created and is flagged. A black-box account has no tracking asset and **always reads zero**. Money sent into it posts expense-like to **Black-box outflow**; money coming back posts to **Black-box inflow** (ADR 0005; owner 2026-11-28). Changed only through the mode-switch wizard. The former separate entry "Black-box account" is folded in here.

**Fixed asset** (ledger kind `fixed_asset`; 2026-11-29):
Real property and vehicles (financial kinds `real_estate`, `vehicle`), whose value is tracked over time from estimates as valuation snapshots (ADR 0005). Book basis is purchase cost plus improvements. _Avoid_: using it for any other owned asset.

**Other asset** (financial kind and ledger kind `other_asset`; 2026-11-29):
Anything else owned that holds a balance and is not cash, an investment or a fixed asset, for example a balance held with a merchant. **Gift cards** (financial kind `gift_card`) use this ledger kind too. Its own ledger kind, never `fixed_asset` or `cash` (ADR 0008 amendment 2026-11-29). A gift card account created earlier with a `cash` ledger account is kept as created and flagged.

**Pass-through service** ("via"; 2026-11-29):
A service that only carries money between real accounts and keeps no balance, for example a payment courier. It is **not a financial account**: a payment through it is the real account's transaction, and the service's statement is evidence for that transaction (follow-up; not built). Its statements print no opening or closing balance, so the statement adapter reads them as pass-through (opening 0, closing 0). _Avoid_: creating a financial account for it.

**Transfer** (2026-11-28, Doug):
A movement between two transparent accounts within one entity, such as Checking A to Card B (`card_payoff`) or Checking A to Brokerage C (`internal_transfer`). It is never income, expense or contra-expense. `card_payoff` is kept as its own recipe type, a specialization of `internal_transfer` with the same posting shape plus its own match hints and statement-balance comparison (ADR 0006). _Avoid_: "transfer" for a movement between two entities (that is a Reimbursement claim, a Household contribution or an Owner contribution).

**Black-box outflow / Black-box inflow** (Doug 2026-11-28; ADR 0005, ADR 0013 §5):
**Black-box outflow** is an expense-type Category for money sent into a black-box account: Dr Black-box outflow / Cr transparent account. **Black-box inflow** is its own Category for money coming back, offsetting Black-box outflow: Dr transparent account / Cr Black-box inflow. Both are reported separately from regular spending. Black-box inflow behaves like an offset but is not a Contra-expense. _Synthetic_: Checking A to Cash 200, then 50 back; Cash reads 0 throughout. _Avoid_: "transfer" or "contra-expense" for these.

**Ledger account**:
An account in one entity's books that postings hit. Has exactly one Account type. Financial accounts (checking, card) map to asset/liability ledger accounts; Categories are income/expense ledger accounts (ADR 0008).

**Account type**:
One of asset, liability, equity, income, expense. Fixes which side increases the account (debit for asset/expense, credit for the rest). Contra amounts are opposite-side postings, not a sixth type.

**Category**:
An income or expense Ledger account, per entity, arranged in a tree; only leaf categories take postings (ADR 0008).

**ChangeSet**:
The plain value one recipe occurrence asks the kernel to commit: the recipe code and version, the settlement groups to open, and the observation links and refund links those groups need. It is not a database row. `commit_recipe` writes it through the kernel transaction, and the same operation is what a web screen, MCP tool, or CLI command calls. A paycheck ChangeSet may carry a settlement instance id. That id is written on `settlement_groups` so the lines of one stub can be read back together. It is not a recipe-instance id: the events leave `recipe_instance_id` unset (ADR 0004).

**Posting**:
One debit or credit line in the journal: ledger account, currency, side, positive `amount_minor`. The entity is the database, not a column (ADR 0004). Every event's postings balance per currency, so the books balance from postings alone.

**Allocation** (retired 2026-11-22):
Spec v0.2's separate P&L record. Replaced by ordinary postings to Category accounts (ADR 0008). _Avoid_: "allocation"; say posting or category posting.

**Contra-expense** (refund, rebate, statement credit):
A credit posting to the original expense category that reduces it rather than counting as income. _Avoid_: "income" or "reward" for card-perk credits (implies taxability).

**Income**:
Reserved for inflows that are genuinely earned or received (wages, interest, business revenue). Not refunds, reimbursements, transfers or money coming back from a black box (that is Black-box inflow). In Household, party deposits that fund Household are a separate non-taxable income category (see **Household contributions**). In Dragonfly, income is reserved for business revenue such as rent; owner funding is equity, not income (see **Owner contributions**).

**Household contributions** (non-taxable income):
Money a party deposits into Household accounts to fund Household — paycheck direct-deposit shares and extra top-ups in the same ratio. Household is not a taxable entity (it holds married-filing-jointly household expenses), so these are booked in Household's books as a credit to an income category, one leaf per party (Household contributions — <party>), flagged non-taxable because the money was already taxed (or not taxable) to the party. One debit/credit pair per deposit.
A contribution is **two single-entity recipes**, not an ADR 0004 cross-entity recipe: no `recipe_instance_id`, no counterpart expectation and no missing-half check (ADR 0013, Doug 2026-11-28). Household's recipe shows only Household's pair. When the contributor is an entity with books (Doug), its own recipe in its own books debits a non-deductible expense category, **Household contribution**, and credits the source account (or, for a paycheck direct-deposit share, carries that debit as a line of the paycheck recipe). A party without books (Esther) has no second recipe. Neither side uses AR/AP; a deposit that does is a Reimbursement claim, not a contribution. _Synthetic_: Doug: Dr Household contribution 500 / Cr Checking D 500. Household: Dr Checking A 500 / Cr Household contributions — Doug 500. _Avoid_: "owner contributions", "equity" or "wages" for these in Household; "reimbursement" (a reimbursement settles a Reimbursement claim).

**Owner contributions** (owner equity):
Money an owner or another entity (for example Household) puts into a business entity such as Dragonfly to fund it, such as a needed capital infusion. Booked in the business entity's own books as a credit to owner equity, not to income; Dragonfly income stays reserved for business revenue such as rent. One debit/credit pair per infusion.
A cash infusion is **two single-entity recipes** (ADR 0013, Doug 2026-11-28). Household debits an asset ledger account **Investment in Dragonfly**, which carries Household's basis in Dragonfly; Dragonfly's business gains and losses stay in Dragonfly's books and are never posted to it. Dragonfly debits the receiving account and credits Owner contributions (equity). Forgiving a Reimbursement claim as a capital contribution (ADR 0001) is an Owner contribution: it closes AR/AP on both sides, so it stays a cross-entity recipe, with the AR/AP lines as its intercompany postings. The intercompany definition (ADR 0004) is not widened: equity and Investment-in lines never count as intercompany. _Synthetic_: Household: Dr Investment in Dragonfly 2,000 / Cr Checking A 2,000. Dragonfly: Dr Checking E 2,000 / Cr Owner contributions 2,000. _Avoid_: "income" for these; using this term for Household deposits (those are **Household contributions**).

**Owner distributions** (owner equity; 2026-11-28):
Value a business entity such as Dragonfly passes back to an owner (Doug or Household). Booked in Dragonfly's books as a debit to Owner distributions (equity), not an expense. The owner's side credits Investment in Dragonfly as a return of basis. A distribution may never take the receiver's Investment in Dragonfly below zero; it is blocked, and there is no excess-income line (INV-024, application-layer validation). Month 1 use: Dragonfly forgiving a claim on Doug or Household (see **Write-off**), optionally with matching distributions to the other owner(s) per ownership share. _Synthetic_: Dragonfly forgives Household 150: Dragonfly Dr Owner distributions 150 / Cr AR / Household 150; Household Dr AP / Dragonfly 150 / Cr Investment in Dragonfly 150.

**Household gift / Gift received — Household** (2026-11-28):
Household forgiving a claim on Doug. Household debits Household gift (non-deductible expense); Doug credits Gift received — Household (non-taxable income). Both carry the Non-taxable flag family (non-deductible / non-taxable).

**Match hint**:
A rule a recipe declares to find candidate participants for its settlement group (amount, date window, party, memo pattern, max participants). Hints live on the recipe, not in a global matcher.

**Commit** (correction commit):
An atomic, append-only batch of journal entries (reversals plus replacements). Valid only if every transaction and settlement group it touches is valid afterward. A review Correct names the current events to reverse and one replacement group. The reversal uses the target's effective date. The replacement may use another date. Every reconciled group of those events is dissolved in the same commit, and each non-voided observation is linked on the replacement and joins the new reconciled group. A dependent event or group left out of that commit is rejected (INV-013). _Avoid_: "edit" for anything in the journal.

**Append-only journal**:
Journal entries are never updated or deleted; apparent edits in the UI are reversals plus new entries. The one exception is the Superseded flag (ADR 0002 amendment).

**Superseded** (`superseded_by`):
A flag on a journal entry pointing to the entry that reverses it, set only in that reversal's commit. Hides the pair from the register; balances ignore it; `doctor` can rebuild it from reversal links. _Avoid_: "deleted" or "edited".

**Minor units** (`amount_minor`):
Money stored as an integer count of the currency's smallest unit (cents for USD), always paired with a currency code. _Avoid_: floats, "dollars" as a stored value.

**Non-taxable fringe benefit** (compensation category):
Employer-paid value received but excluded from taxable wages (e.g. employer health premiums, IRC §106; employer HSA contributions, §223/W-2 box 12 W). Grossed up as compensation plus an equal expense or transfer, as one balanced pair inside the earner's own books (INV-001); no posting lands in another entity. _Avoid_: plain "income" (implies taxable).

**Non-taxable flag** (of a Category; 2026-11-28):
A tax-treatment attribute on an income or expense Category, such as Household contributions (non-taxable income), Non-taxable fringe benefit, or the contributor's non-deductible Household contribution expense. The **black-box** marker on Black-box outflow and Black-box inflow, which reports them separately from regular spending, lives in the same place. Both are category metadata in the recipes context's category registry, not a sixth Account type and not a kernel column; the kernel never reads it (ADR 0008 amendment 2026-11-28).

**Investment income** (dividends, interest, distributions):
A real event inside an investment account, journaled as a transaction with its own `recorded_at`. Part of book basis. _Avoid_: lumping it into gain/loss.

**Book basis** (non-cash asset account):
The account's balance from the journal alone. Investments: contributions + investment income - withdrawals. Real estate and other fixed assets: purchase cost + improvements (ADR 0005).

**Valuation snapshot**:
A point-in-time estimate of a non-cash asset account's market value (a brokerage statement, an appraisal or home-value estimate), recorded outside the journal (never a posting). Allowed on non-cash asset accounts such as investments, real estate and vehicles; never on cash, card or liability accounts.

**Account currency** (ADR 0009, post-month-1):
The one currency of a ledger account, fixed when the account is created. Every posting on the account must be in that currency, or the kernel rejects it (`CurrencyMismatch`). Only the FX Clearing account and logical category nodes have none. A ledger account backed by a financial account has that account's currency. _Avoid_: "the account's main currency" (there is only one).

**Logical category vs. category ledger account** (ADR 0009, post-month-1):
A logical category (Dining, Bank fees) is currency-independent and takes no postings. The ledger account that takes its postings is unique per (category, currency), such as Dining (USD) and Dining (EUR). A category is never reported across currencies; each currency's P&L rolls up the logical tree on its own. _Example_ (synthetic): a USD card dinner in Germany posts to Dining (USD); the entity needs no Dining (EUR) unless it pays EUR expenses from EUR accounts.

**FX Clearing account** (ADR 0009, post-month-1):
The one multi-currency ledger account, one per entity (kind `fx_clearing`). An exchange passes through it: the currency given up is debited to it, and the currency received is credited from it, in the same event. It never shows a balance; reports show it as a list of closed FX groups with their rates. Not the ADR 0006 `clearing` kind used by settlement groups. _Avoid_: "FX suspense", "FX gain/loss account".

**FX group** (exchange transaction; ADR 0009):
One accounting event that has FX Clearing rows. Its FX Clearing debit rows are all in one currency and its credit rows all in one different currency, each side with at least one row; the kernel rejects any other shape, including the same currency on both sides. It is closed when it commits. In a cross-entity recipe, the FX group sits in the converting side's half only, as its bank statement shows (ADR 0009 decision 13). _Example_ (synthetic): Tx 15 debits FX Clearing EUR 1,000.00 and credits it USD 1,080.00 and USD 105.00.

**Derived rate** (ADR 0009):
An FX group's FX Clearing credit total divided by its debit total, in units of the credit currency per unit of the debit currency, after adjusting for each currency's minor-unit exponent: (credit minor / debit minor) x 10^(debit exponent - credit exponent). Derived from the posted amounts, never entered and never stored as authoritative; a cache, if ever added, is non-authoritative. Shown rounded to 7 decimal places, half-even. _Example_ (synthetic): USD 1,185.00 / EUR 1,000.00 = 1.1850000 USD per EUR; its reversal is 0.8438819 EUR per USD; USD 100.00 against JPY 15,000 is 150.0000000 JPY per USD, not the raw minor-unit ratio 1.5.

**Effective balance** (of FX Clearing; ADR 0009):
FX Clearing's balance with each FX group's debit total converted at that group's own derived rate. It is zero after every event by construction, because the kernel only accepts groups with a defined rate. Raw per-currency sums of FX Clearing are never reported as a balance. _Avoid_: "FX Clearing balance" for the raw per-currency sums.

**Net exchanged** (ADR 0009):
Per currency and period, the net amount of that currency that went out or came in through FX Clearing, shown as a flow line backed by the list of closed FX groups. A presentation in the isolated per-currency month-end reports, never an account balance and never a gain or loss.

**Realized exchange gain/loss** (ADR 0009; later report):
The result of several exchanges between the same currency pair over time, such as a USD to EUR to USD round trip. _Example_ (synthetic): USD 1,185.00 became EUR 1,000.00, which later came back as USD 1,150.00, a realized loss of USD 35.00. A later report computed by the application, never a kernel posting. _Avoid_: confusing it with net exchanged.

**Rate plausibility check** (ADR 0009):
An application-level check, outside the kernel `doctor`, that asks a rate-source port about each current, non-reversal FX group's pair and effective date. The port is an interface expected to stay in flux; one implementation is a person's gut-check review. An implausible rate becomes a warning-level to-do (look for a missing tranche or fee, or call the bank). Information only: it never writes, never blocks a commit, and always exits 0. It matters because the zero effective balance is true by construction and cannot catch a wrong amount.

**Unrealized gain/loss** (market move):
Valuation snapshot minus book basis. Derived for display only, never journaled. Only a realized event (e.g. a sale) becomes a transaction. _Avoid_: "valuation adjustment" or a plug entry.

**Dates** (one entry; merged 2026-11-28 from Occurred date, Posted date, Transaction date vs. posting date, and Effective date vs. recorded-at):
- **Effective date** (event `effective_date`): the date that assigns an event to a period for everything, including reconciliation. It is the **source-document date** when the recipe has a source document (for example the paystub pay date), otherwise the **Occurred date** (Doug 2026-11-28, amends the 2026-11-22 decision). Corrections and reversals keep the effective date of the event they correct (ADR 0002). UI label on a group header: "Source-document date" (or "Occurred date" when there is no source document).
- **Occurred date** (observation `occurred_date`): the date the movement actually happened in one account, as the feed reports it.
- **Posted date** (observation `posted_date`): the date the institution posted the feed row. Evidence only; it explains In-flight items and is never used to reconcile.
- **Date offset**: an observation's Occurred date minus its event's Effective date (synthetic: paystub day 7, Checking A occurred day 6, offset -1). An explained class when per-account occurred-date totals are compared with effective-dated postings.
- **Recorded-at**: when the entry was appended to the journal (the commit's timestamp).
_Avoid_: "transaction date" (say Occurred date; "transaction" is ambiguous) and "posting date" (collides with Posting, a journal line; say Posted date). The 2026-11-19 rule that reconciled on posting date is superseded.

**Transaction date vs. posting date** (retired 2026-11-28, merged into Dates):
See **Dates**.

**Party**:
Anyone outside the transparent books: merchants, employers, people (e.g. Esther, Acme Corp, Costco). Can hold obligations. UI may label as vendor/person/organization. _Avoid_: "opaque entity" as a separate concept; an entity a viewer cannot see simply appears as a party to that viewer.

**Party id**:
The ULID of a `parties` row: the identity of a counterparty (a merchant, a person, an employer, or another entity) inside one entity database. Postings and obligations name counterparties by party id.

An entity also has a party id of its own, `entity.party_id`, fixed when the entity is created. It is the **same value in every database** where that entity appears as a party: the party row that stands for that entity in another database has `parties.id = entity.party_id` (ADR 0003).

_Example_: Dragonfly's `entity.party_id` is `01J...PD` (invented). In Household's database, the party row "Dragonfly" has id `01J...PD`, and Household's AR / Dragonfly posting has `party_id = 01J...PD`. Acme Corp, which is not an entity, has a party id only in the databases that know it. _Avoid_: using a party id to locate a database; that is the Registry's job.

**Entity id**:
The ULID `entity.id` of the singleton `entity` row in an entity database. It identifies that set of books. Each database has exactly one, and rows carry no `entity_id` column, because the database *is* the entity (ADR 0004).

It is a different value from the same entity's `entity.party_id`. The entity id answers "which books is this?", and the party id answers "who is this counterparty?".

_Example_: Household's database has `entity.id = 01J...EH` and `entity.party_id = 01J...PH`. Dragonfly's database never stores `01J...EH` as a party; it stores it only as a counterpart entity id on recipe halves.

**Counterpart entity id** (`counterpart_entity_id`):
On one half of a cross-entity recipe, the entity id (`entity.id`) of the *other* entity. It is stored on each half's `accounting_events` row, together with `recipe_instance_id`; the two are both set or both NULL. It is never this database's own `entity.id`.

_Example_: Household's half of "Household pays Dragonfly's $1,200.00 insurance" has `counterpart_entity_id = 01J...ED` (Dragonfly's `entity.id`), with one counterpart expectation, USD 120000. Dragonfly's half has `counterpart_entity_id = 01J...EH`.

**Recipe id** (two meanings; say which):
- **Recipe code**, column `accounting_events.recipe_id`: the stable code of the recipe *type* that built an event, with `recipe_version`. Not a ULID. _Example_: `card_purchase` version `1.0.0` (AT-012).
- **Recipe-instance id**, column `accounting_events.recipe_instance_id`: a ULID minted once per cross-entity recipe *occurrence*. It is shared by its two halves, one in each entity database. This is the "recipe id" of ADR 0004's cross-entity model. One current event per database may carry a given instance id; an identical retry is a no-op, and a different payload is a conflict. A reversal does not carry it; a corrected replacement keeps it. A paycheck is not one of these halves. Its lines share a ULID on `settlement_groups.recipe_instance_id` only, and the events leave this column unset.

_Example_: the insurance payment is instance `01J...R1` on both halves. Dragonfly's later repayment is a new instance `01J...R2`. Both halves of each use the same recipe code.

**Recipe slot**:
A named role on a recipe contract, such as `outflow`, `inflow`, `category`, `net_pay`, or `hsa_employer`. A draft group's members are those slots. An expected slot stores a short JSON descriptor (`{"slot":"<role>"}`) and no posting (INV-006). A role is a code, never a printed label or an amount.

**Counterpart expectation** (`event_counterpart_expectations`):
One row per currency on a recipe half: the amount (`expected_amount_minor` > 0) that the *other* half must carry in that currency on its intercompany account for this entity. A recipe half has at least one row and at most one per currency. A reversal and a plain event have none. The rows are part of the retry payload, so changing one is a different write.

_Example_: Household's half of a payment that also covers a fee in euros has two rows, USD 120000 and EUR 2500. Dragonfly's half must then show 1,200.00 USD and 25.00 EUR on AP / Household.

**Intercompany account; half amount**:
On a recipe half, the intercompany postings for the counterpart are the postings on a `receivable` or `payable` ledger account whose `party_id` is the counterpart's `entity.party_id`. A half's amount in a currency is the absolute net (debits minus credits) of those postings in that currency. Other postings on the same event, such as cash, an expense, an FX difference, or a fee account, do not count. The recipe check compares each half's amount per currency with the other half's expectation for that currency, and expects the two nets on opposite sides.

_Example_: Household's half is Dr AR / Dragonfly 1,200.00, Cr checking 1,200.00. Its intercompany amount is USD 1,200.00 (net debit). Dragonfly's half, Dr insurance expense, Cr AP / Household 1,200.00, has USD 1,200.00 (net credit). They agree.

**Inter-entity accounts** (alias **Due-from / Due-to account**; ADR 0013):
The intercompany accounts one entity uses with one other entity: a **Due from <Name>** receivable (the other entity owes this one) and a **Due to <Name>** payable (this entity owes it). The choice is saved per entity pair as a Recipe default (recipe `cross_entity`, slots `due_from.<entity id>` and `due_to.<entity id>` in `registry.sqlite`). Without a saved choice, the one account of the right kind named "Due from <Name>" or "Due to <Name>" (any case) is used. Otherwise the pair is unresolved and a cross-entity commit refuses with `inter_entity_unresolved`, writing nothing. Both entities of the pair must resolve. _Avoid_: one shared "intercompany" account for every other entity. _Synthetic_: Household's Due from Sidecar and Sidecar's Due to Household.

**Cross-entity charge** (recipe `cross_entity_charge`; ADR 0013):
A statement line paid by one entity for another, such as a household card line for a rental LLC, or the items of a mixed-entity Amazon charge that belong to another entity. It is one claim instance with two halves. The paying half debits its own categories (if any) and Due from <Other>, and credits the line; it opens a receivable claim. The other entity's half debits its categories and credits Due to <Payer>; it opens a payable claim. A refund reverses the sides. One charge reaches at most one other entity (`cross_entity_many`). _Avoid_: booking the other entity's share as this entity's expense. _Synthetic_: a 120.00 Cinder Visa (...5582) line for Sidecar's Supplies.

**Reimbursement settlement** (recipe `cross_entity_settlement`; ADR 0013 §4):
One entity paying another back. The debtor's half debits Due to <Creditor> and credits its bank outflow; the creditor's half debits its bank inflow and credits Due from <Debtor>. Each half settles the shared Open claims oldest first, as `payment` settlement rows (INV-021), never past what is open. Candidates are an outflow in the debtor and an inflow in the creditor of the same amount and currency, within 7 days, at most the open total. The review page shows both halves before Commit. _Avoid_: income or contra-expense for a reimbursement. _Synthetic_: Sidecar pays 70.00, then 50.00, of a 120.00 claim; it is Completed at zero.

**Half spec** (ADR 0004, ADR 0013):
Evidence stored with the paying entity's half of a cross-entity charge (media type `application/vnd.ya.cross-entity-half+json`): the other half's lines, its instance and its expectation. If the second write fails, the first half stays committed (ADR 0004), the Reimbursements page and review gate G5 report `missing_half`, and **Write the missing halves** writes it from the spec. Ids and amounts only. _Avoid_: rolling back the committed half.

**Registry**:
The application's own database (layer 3), one per user login. It maps each entity the user may see, by entity id and party id, to the file location of that entity's database. Entities enter it only by explicit registration; there is no discovery. Before any write, the application opens the target database and checks that its `entity` row (`id`, `party_id`) matches the registry row, and it refuses on a mismatch (`RegistryMismatch`). Different logins can have different, overlapping registries.

_Example_: Doug's registry lists Household (`01J...EH`, `01J...PH`, `household.sqlite`) and Dragonfly (`01J...ED`, `01J...PD`, `dragonfly.sqlite`). Another user's registry lists only Dragonfly, so that user's recipe check reports Dragonfly's halves as "counterpart not visible", never as a missing half.

**How these relate**: a cross-entity recipe instance (`recipe_instance_id`) has one half in each entity database. Each half names the other entity by its entity id (`counterpart_entity_id`) and names the other entity as a counterparty on its postings by party id (`entity.party_id` of the other entity). The registry turns either id into a database file, and the application checks that file's `entity` row before writing.

**Health check**:
Two levels.
- The per-database `doctor` reads one entity database, read-only, and checks that database's own invariants (balance per currency, sealed commits, integrity, evidence hashes).
- The application-level **recipe check** reads every entity database in the user's Registry and checks cross-entity recipes:
  - **counterpart not visible:** the counterpart's database isn't registered or can't be opened by this login. This is information, not a failure.
  - **missing half:** the counterpart database is visible and lacks the half.
  - **orphaned for 7 days:** a missing half older than 7 days is a warning, and the app offers to reverse it. A redo uses a new recipe-instance id.
  - **duplicate**
  - **mismatched counterpart**
  - **mismatched amount**, per currency, on the intercompany account

Both run at least on open. Neither repairs anything; findings surface as flagged open items. See ADR 0004.

**Void** (of an observation):
Removing an erroneous or duplicate observation from the import context. Appears as a delete to the user; recorded as an append-only tombstone. The reason is `duplicate`, `extraction_error`, or `other`. Ends that observation's live links and does not reverse or correct the kernel event or its lines. The line becomes Expected unless another live observation still links to it. The review command voids an Unreviewed or Interpreted observation and drops it from its draft. A draft with nothing left dissolves. A Reconciled observation uses Correct. Restore writes nothing until U42, and a voided identity stays voided on reimport.

**Worklist**:
The strip of every non-hint, non-corroborating observation, live and voided. Unassigned + Suggested + Interpreted + Reconciled + Voided equals that set. Interpreted equals Draft + Needs answer + Blocked + Ready. A second line counts settlement groups (Suggested, Interpreted, Reconciled), plus open partial groups and their expected slots. Group counts are not observation counts. The strip carries an as-of stamp: the latest commit, the import-run count, and the recipe rules version. A month filter keeps observations whose occurred date is in that month. A suggestion is computed on the full unreviewed set, so a cross-month pair still marks the in-month leg Suggested. A group counts in a month when any member's date is in that month. Hint-feed rows stay on the imported-transaction list so an import can be checked; they are not in the strip and not a to-do. Open is a to-do state, not an end state. Voided stays in the sum and is not a to-do.

**In-flight item**:
A line whose occurred and posted dates fall on opposite sides of a statement cutoff. In-flight items and Date offsets across the cutoff (effective date and occurred date on opposite sides) are the only allowed differences between the effective-dated balance and the statement's ending balance.

**Case** (UI only; 2026-11-28):
The review screen's view of one proposed settlement group. Not a kernel or recipe concept and not a Recipe-instance id (that id exists only on cross-entity halves). Its verdict states (Open, Specified, Corrected, Blocked, Accepted) map onto Review state and Interpreted sub-state; a committed, complete group is Reconciled. They are not extra Review states. Only a group whose counterpart is missing is Blocked; other groups from the same observation (for example the paystub's other lines) can still commit (ADR 0006).

**Source evidence** (ADR 0016):
A source document (a statement PDF, a paystub PDF, later a property-manager document) together with the structured facts read from it, before anything is keyed as an Observation. The source-evidence context extracts, validates and hands over. It keeps no ledger rows. _Avoid_: "evidence" alone for this. **Evidence** is the stored bytes and links in observation import; source evidence is the document on its way there. _Synthetic_: a Checking A statement PDF is source evidence; its extracted JSON is an Extracted statement; each of its rows becomes an Observation.

**Extracted statement** (the statement JSON contract; schema 1.0.0 and 1.1.0):
The canonical bank-statement JSON the extractor writes for one PDF: one or more account sections, each with a period, balances (printed, or computed when none is printed) and its transactions. It is the only shape the statement feed reads. The reader is strict: a bad file is refused with an error naming the file, section index and field, never a value. A deposit closing is opening + credits − debits. A card or loan closing is the amount owed: opening − credits + debits. A pass-through section must net to zero. _Synthetic_: Checking A, October, opening 100.00, credits 50.00, debits 30.00, closing 120.00.

**Heading map (map / ignore)**:
The extractor's table from a printed account heading to an account key (`<data>/local/accounts.toml`). For each **Unmapped heading** the owner chooses: **map it** (`map_heading`, or the Extractor map page, writes the entry) or **ignore it** (`ignore_heading` remembers it in the data directory's registry, shared by every entity; `ignore: false` removes it). An ignored heading is not reported again. A scan or import never writes the map (ADR 0014 §8).

**Unmapped heading**:
A printed account heading the Heading map has no key for. It is a warning, never a failure: the file's mapped sections still import, and the unmapped section writes nothing. The warning shows the heading, its transaction count and, when readable, whether the section had no activity (opening equals closing, no transactions). _Synthetic_: a statement prints "Share Savings B" with no key; Checking A imports and Share Savings B is reported.

**Derived opening** (ADR 0014):
An account's opening balance is never stored. A statement's opening is its current closing minus the net movement its file showed. The account's opening is the opening of its earliest imported statement, so it moves back by itself when an older statement is imported. A statement stored before movements were cached derives its opening from its stored transactions dated inside the period. _Synthetic_: closing 120.00, file movement +20.00, opening 100.00.

**Statement chain** (ADR 0014):
An account's stored statements in period order. A statement's predecessor is the latest stored statement that ends before it starts. The chain never blocks an import. After every import the whole chain is rechecked, so statements may arrive in any order. Its review has two outcomes: a **Balance mismatch** or a **Coverage gap**.

**Balance mismatch (7-day adjacency)** (ADR 0014):
Two statements are **adjacent** when the later `period_start` is at most 7 days after the earlier `period_end` (back to back is 1; exactly 7 is adjacent, 8 is a gap). An adjacent pair whose later derived opening is not the earlier closing is a `balance_mismatch` **account issue**. It stays open until a recheck ties it or the owner resolves it with a note of 1 to 500 characters. A closed issue (`cleared` or `resolved`) is kept, never deleted. _Synthetic_: Checking A's October closes at 120.00 and its November statement starts on Nov 1 with a derived opening of 125.00: mismatch.

**Coverage gap** (ADR 0014):
Two statements more than 7 days apart. Information, not an issue: it needs no Resolve. It shows the uncovered dates (`period_end` + 1 to `period_start` − 1) and the net movement still to account for there (later derived opening minus earlier closing, which can be zero). It is computed on read, never stored, and disappears when statements fill it, in any order. _Synthetic_: Oct 31 close, Dec 5 start: Nov 1 to Dec 4 is a gap.

**Paystub evidence** (ADR 0015):
A paystub PDF parsed into stubs and kept in an append-only store in the data directory (`paystubs.sqlite`), not in an entity database. Identity is a hash of template, employer code, employee number, pay date and voucher. The same identity with new content appends a revision. Only printed dates, labels and amounts are stored. Nothing is posted: the paycheck recipe (U28) is not built.

**Label map** (paystub; ADR 0015):
The employer-specific table from a printed paystub line label to a recipe role (gross earnings, a tax, pre-tax 401k, Roth 401k, employee or employer HSA, a benefit). The owner's file is kept outside git and is tried before the committed generic default. Matching ignores case and spacing; simple `*` globs are allowed and exact keys win. An unknown label is an `unmapped_label` warning and is never dropped; the stub is then not recipe-ready. Roles are applied on every read, so remapping needs no re-import.

**Current Period vs. YTD** (paystub columns; informational):
Paystub checks use the Current Period column only: earnings add up to gross, gross − taxes − deductions = net, and the deposit legs add up to net. Year To Date is carried in the output for information and is never checked, within a stub or across stubs.

## Context placement notes (ADR 0010, ADR 0011)

This is where terms belong. The definitions stay above until the move after U22 (ADR 0010, decided item 3).

- **Line**: the same thing as **Posting** (a `journal_postings` row). The kernel stages an event and its lines only (ADR 0011).
- **Settlement group**: settlement and reconciliation. Code is `accounting-kernel` `v2/settlement.rs`. The commit validator that seals a group is `v2/validator.rs` (ledger core).
- **Observation link** (`posting_observations`), **Observation**, **Feed**, **Hint feed**, **Hint join**, **Split hint**, **Explicit hint mapping**, **Amazon order evidence**, **Inferred charge**, **Void**, **Origin**, **Evidence** and **evidence (file) link** (`evidence_links`): observation import context. These are not kernel concepts. The hint role is the feed id in `accounts.toml`, not a kernel column. The hint join is computed on read and is not stored. **Occurred date** and **Posted date** are parts of the shared **Dates** entry (#88). Observation import stores them as columns and does not own them.
- **Source evidence**, **Extracted statement**, **Heading map**, **Unmapped heading**, **Pass-through service**, **Paystub evidence**, **Label map**, **Current Period vs. YTD**: source-evidence context (ADR 0016; docs/contexts/source-evidence/INTERFACE.md). Pass-through service moved here from observation import because the statement reader is what detects it.
- **Derived opening**, **Statement chain**, **Balance mismatch**, **Coverage gap**: ledger core. The code is `accounting-kernel` `v2/chain.rs` (ADR 0014); source evidence only supplies the closing and the file's net movement.
- Every term's context is listed in docs/contexts/TERM-INDEX.md.
- **Refund link** (`refund_links`, the INV-015 cap): recipes context. **Contra-expense**, the posting pattern, stays in ledger core.
- **Household contributions**, **Owner contributions**, **Owner distributions**, **Household gift**, **Transfer**, **Black-box outflow / Black-box inflow** and the **Non-taxable** flag and **black-box** marker: recipes context (single-entity recipe shapes, category metadata). **Net settlement**: cross-entity recipes context; its INV-021 to INV-023 claim rules sit with settlement and reconciliation (bounded-contexts.md §3.3 to §3.5).
- **Inter-entity accounts**, **Cross-entity charge**, **Reimbursement settlement**, **Half spec**: cross-entity recipes (bounded-contexts.md §3.5). Kernel claim writes are `accounting-kernel` `v2/claims.rs`; the recipes are `accounting-recipes` `expand.rs`; the pure pairing and settlement rules are `ya-app` `cross_entity.rs` and the SQLite I/O is `reimburse.rs`.
- **Case**: UI only (bounded-contexts.md §3.10).
- **Worklist**, **Review state**, and **Interpreted sub-state**: read models. The strip classification is `accounting-kernel` `v2/review.rs` (plain values). The SQL read is `v2/contexts/import.rs` (`worklist_facts`). The application operation is `ya-app` `worklist.rs`. Page: docs/contexts/read-models/INTERFACE.md.
- **Tag** (`tags`, `posting_tags`): application context. **Entity tag** (e-*) hints come from adapters and recipes.
- Context rows reference a kernel event or line **by id**, and they commit in the kernel's transaction.
- **Context participant**: a registered context that stages its rows with `stage()` and checks them with `validate()` inside the kernel's write transaction (ADR 0011, decided 2026-11-26; KERNEL_INTERFACE_SPEC §3.14).

