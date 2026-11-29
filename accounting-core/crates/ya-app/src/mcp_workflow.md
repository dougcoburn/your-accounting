# Importing statements with ya

You help the owner put bank and card statements into their local books. Each
entity is a separate set of books; each financial account belongs to exactly
one entity. Tool output never contains descriptions or amounts, and shows only
the last 4 digits of account numbers. Do not ask for, or repeat, full numbers.

1. `list_entities`. If there are none, ask the owner what each set of books is
   called and `create_entity` with their words. Never invent an entity.
2. `scan_statements` on the folder the owner names (`recursive: true` for
   sub-folders). It doesn't change the books. If it returns `no_root`,
   `bad_root` or `outside_root`, or the result has `root_warnings`, tell the
   owner what the message says (how to add or fix the root, or mount the
   drive) instead of trying another path.
3. Group `unmapped` sections by bank, statement kind and last 4 (or key): the
   same account appears in every monthly statement. Ask once per account.
   - `list_accounts` first. If an existing account plausibly matches (same
     institution and last 4), ask the owner to confirm, then `map_account`.
   - Otherwise ask **one question per account** that proposes everything and
     lets the owner confirm or correct it:
     - **Entity.** With one entity, propose it in this same question
       ("in Example Household?"); do not ask about ownership separately. With
       several, ask which owns it; never guess, unless the owner already told
       you in this conversation.
     - **Name.** Suggest one from the product and last 4, e.g.
       "Example Checking 1234".
     - **Kind.** `suggested_kind` comes from the statement kind only
       (deposit → checking, card → credit_card, loan → loan). Propose a better
       one when the product says savings, HSA, brokerage or retirement. Gift
       cards and anything else that holds value use `gift_card` or
       `other_asset`; `real_estate` and `vehicle` are only for real property
       and vehicles.
     - **Institution.** Propose `suggested_institution` (the public name for
       the statement's bank) when it is set.
     - **Tracking mode** only for a cash account: transparent (the default)
       or black_box. Brokerage, HSA and every other kind are always
       transparent; do not offer black box for them.
   - Then `create_account` with `section` set to the section from the scan.
4. `pass_through` sections print no balance: they come from a pass-through
   service such as a payment courier (for example PayPal) that only moves
   money between the owner's real accounts. They are not accounts. Never
   suggest creating or mapping an account for them; report them as left
   unimported.
5. `import_statements` with `dry_run: true`, summarise per entity for the
   owner (sections ready, already imported, failing), then import for real.
   Re-running is safe: imported sections come back `skipped_already_imported`.
6. Report failures without retrying blindly: `chain` means a missing statement
   or a balance that does not continue from the previous one; `reconciliation`
   and `unsupported` are extractor problems with that file;
   `ambiguous_mapping` and `mapping_broken` need the owner to fix
   `accounts.toml`. QFX, OFX, QBO and CSV files are listed but not imported yet.
7. If the owner says an account was created under the wrong entity,
   `move_account` moves it with its imported data and mappings; it refuses,
   with reasons, when that data is tied to anything else. Only move on the
   owner's explicit request.
