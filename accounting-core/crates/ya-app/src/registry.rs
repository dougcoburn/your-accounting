//! The entity registry (ADR 0004, layer 3).
//!
//! `<data>/registry.sqlite` maps each registered entity's `entity.id` and
//! `entity.party_id` to its database file `<data>/db/<slug>.sqlite`. It starts
//! with zero entities. A database enters it only when the user creates an
//! entity here: nothing scans `db/`. Before every write the application opens
//! the entity database and checks that its `entity` row still has the
//! registered ids (`RegistryMismatch` otherwise).

use std::path::{Path, PathBuf};

use accounting_kernel::v2::{register_hint_feed_check, Kernel, NewEntity};
use accounting_recipes::v2::{recipes_participant, register_recipe_checks};
use rusqlite::{params, Connection, OptionalExtension};
use statement_adapter::{load_config, open_entity_with};

use crate::error::AppError;

const MAX_SLUG: usize = 48;

/// The single-database file an older `ya` kept at `<data>/db/ledger.sqlite`.
/// It is unused and never opened, migrated or deleted here.
pub const LEGACY_DB_FILE: &str = "ledger.sqlite";

/// Slugs no entity may take, because their database file name is reserved:
/// `ledger` would be `db/ledger.sqlite`, the older version's file.
pub const RESERVED_SLUGS: &[&str] = &["ledger"];

/// Whether the older version's `db/ledger.sqlite` is present. A stat only
/// (`symlink_metadata`, which does not follow a link); the file is never opened.
/// `<bank>:<heading>` in the extractor's lookup form, or `None` if it is
/// not a plain heading ref.
pub fn normalize_heading_ref(heading_ref: &str) -> Option<String> {
    let (bank, heading) = heading_ref.trim().split_once(':')?;
    let heading = crate::extractor_map::normalize_heading(heading);
    let plain = |value: &str| {
        !value.is_empty()
            && value.len() <= 120
            && !value.contains(['"', '\\', '\n', '\r', '#', ']'])
    };
    let bank_ok = !bank.is_empty()
        && bank
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    (bank_ok && plain(&heading)).then(|| format!("{bank}:{heading}"))
}

pub fn legacy_db_present(data_dir: &Path) -> bool {
    data_dir
        .join("db")
        .join(LEGACY_DB_FILE)
        .symlink_metadata()
        .is_ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredEntity {
    pub slug: String,
    pub name: String,
    pub entity_id: String,
    pub party_id: String,
    pub db_file: String,
}

/// A filesystem-safe slug: lowercase ASCII letters and digits, runs of
/// anything else become one `-`, trimmed, at most 48 bytes.
pub fn slugify(name: &str) -> Option<String> {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(ch.to_ascii_lowercase());
        } else {
            dash = true;
        }
        if out.len() >= MAX_SLUG {
            break;
        }
    }
    let out = out.trim_matches('-').to_string();
    (!out.is_empty()).then_some(out)
}

pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_SLUG
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub struct Registry {
    conn: Connection,
    data_dir: PathBuf,
}

impl Registry {
    pub fn open(data_dir: &Path) -> Result<Self, AppError> {
        std::fs::create_dir_all(data_dir.join("db"))
            .map_err(|_| AppError::new("registry", "cannot create the data directory"))?;
        let conn = Connection::open(data_dir.join("registry.sqlite"))
            .map_err(|_| AppError::new("registry", "cannot open registry.sqlite"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS entities (
                slug          TEXT PRIMARY KEY,
                entity_id     TEXT NOT NULL UNIQUE,
                party_id      TEXT NOT NULL UNIQUE,
                name          TEXT NOT NULL,
                db_file       TEXT NOT NULL UNIQUE,
                registered_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
            );
            CREATE TABLE IF NOT EXISTS ignored_headings (
                heading_ref TEXT PRIMARY KEY,
                ignored_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
            );
            CREATE TABLE IF NOT EXISTS recipe_defaults (
                entity_id  TEXT NOT NULL CHECK (length(entity_id) > 0),
                recipe_id  TEXT NOT NULL CHECK (length(recipe_id) > 0),
                slot       TEXT NOT NULL CHECK (length(slot) > 0),
                target_id  TEXT NOT NULL CHECK (length(target_id) > 0),
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                PRIMARY KEY (entity_id, recipe_id, slot)
            );
            CREATE TABLE IF NOT EXISTS saved_rules (
                id                 TEXT PRIMARY KEY CHECK (length(id) = 26),
                entity_id          TEXT NOT NULL CHECK (length(entity_id) > 0),
                recipe_id          TEXT NOT NULL CHECK (length(recipe_id) > 0),
                scope_kind         TEXT NOT NULL CHECK (scope_kind IN ('account', 'account_pair')),
                account_id         TEXT NOT NULL CHECK (length(account_id) > 0),
                counter_account_id TEXT,
                category_id        TEXT,
                source_group_id    TEXT NOT NULL CHECK (length(source_group_id) > 0),
                created_at         TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                hits               INTEGER NOT NULL DEFAULT 0 CHECK (hits >= 0),
                last_used_at       TEXT,
                description_regex  TEXT CHECK (description_regex IS NULL
                    OR (scope_kind = 'account' AND length(trim(description_regex)) > 0
                        AND length(description_regex) <= 200)),
                CHECK ((scope_kind = 'account') = (counter_account_id IS NULL))
            );
            CREATE TABLE IF NOT EXISTS amazon_item_rules (
                id            TEXT PRIMARY KEY CHECK (length(id) = 26),
                entity_id     TEXT NOT NULL CHECK (length(entity_id) > 0),
                kind          TEXT NOT NULL CHECK (kind IN
                                  ('asin', 'product_regex', 'seller', 'department')),
                pattern       TEXT NOT NULL CHECK (length(trim(pattern)) > 0
                                  AND length(pattern) <= 200),
                target_entity TEXT NOT NULL CHECK (length(target_entity) > 0),
                category_id   TEXT,
                created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                hits          INTEGER NOT NULL DEFAULT 0 CHECK (hits >= 0),
                last_used_at  TEXT
            );",
        )
        .map_err(|_| AppError::new("registry", "cannot initialise registry.sqlite"))?;
        upgrade_saved_rules(&conn)?;
        Ok(Self {
            conn,
            data_dir: data_dir.to_path_buf(),
        })
    }

    /// Saved recipe defaults of one entity: slot to target id (a financial
    /// account or ledger category id of that entity). App preferences, not
    /// books facts, so they live here and the entity schema stays unchanged.
    pub fn recipe_defaults(
        &self,
        entity_id: &str,
        recipe_id: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, AppError> {
        let fail = |_| AppError::new("registry", "cannot read recipe defaults");
        let mut stmt = self
            .conn
            .prepare(
                "SELECT slot, target_id FROM recipe_defaults
                 WHERE entity_id = ?1 AND recipe_id = ?2",
            )
            .map_err(fail)?;
        let rows = stmt
            .query_map(params![entity_id, recipe_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(fail)?;
        rows.collect::<Result<_, _>>().map_err(fail)
    }

    /// Save or update recipe defaults in one transaction. Returns how many.
    pub fn save_recipe_defaults(
        &self,
        entity_id: &str,
        recipe_id: &str,
        choices: &std::collections::BTreeMap<String, String>,
    ) -> Result<usize, AppError> {
        let fail = |_| AppError::new("registry", "cannot save recipe defaults");
        let tx = self.conn.unchecked_transaction().map_err(fail)?;
        for (slot, target) in choices {
            tx.execute(
                "INSERT INTO recipe_defaults (entity_id, recipe_id, slot, target_id)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (entity_id, recipe_id, slot) DO UPDATE SET
                   target_id = excluded.target_id,
                   updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
                params![entity_id, recipe_id, slot, target],
            )
            .map_err(fail)?;
        }
        tx.commit().map_err(fail)?;
        Ok(choices.len())
    }

    /// Saved rules of one entity, oldest first (slice 8).
    pub fn saved_rules(&self, entity_id: &str) -> Result<Vec<crate::rules::SavedRule>, AppError> {
        use crate::rules::{SavedRule, Scope};
        let fail = |_| AppError::new("registry", "cannot read saved rules");
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, recipe_id, scope_kind, account_id, counter_account_id, category_id,
                        source_group_id, created_at, hits, last_used_at, description_regex
                 FROM saved_rules WHERE entity_id = ?1 ORDER BY created_at, id",
            )
            .map_err(fail)?;
        let rows = stmt
            .query_map(params![entity_id], |row| {
                let account: String = row.get(3)?;
                let counter: Option<String> = row.get(4)?;
                let pattern: Option<String> = row.get(10)?;
                let scope = match (counter, pattern) {
                    (Some(to), _) if row.get::<_, String>(2)? == "account_pair" => {
                        Scope::AccountPair { from: account, to }
                    }
                    (_, Some(description_regex)) => Scope::AccountRegex {
                        account_id: account,
                        description_regex,
                    },
                    _ => Scope::Account {
                        account_id: account,
                    },
                };
                Ok(SavedRule {
                    id: row.get(0)?,
                    recipe_id: row.get(1)?,
                    scope,
                    category_id: row.get(5)?,
                    source_group_id: row.get(6)?,
                    created_at: row.get(7)?,
                    hits: row.get(8)?,
                    last_used_at: row.get(9)?,
                })
            })
            .map_err(fail)?;
        rows.collect::<Result<_, _>>().map_err(fail)
    }

    /// Save a rule. False when the same rule (same id) is already saved.
    pub fn insert_saved_rule(
        &self,
        entity_id: &str,
        rule: &crate::rules::SavedRule,
    ) -> Result<bool, AppError> {
        use crate::rules::Scope;
        let (account, counter, pattern) = match &rule.scope {
            Scope::Account { account_id } => (account_id.as_str(), None, None),
            Scope::AccountRegex {
                account_id,
                description_regex,
            } => (account_id.as_str(), None, Some(description_regex.as_str())),
            Scope::AccountPair { from, to } => (from.as_str(), Some(to.as_str()), None),
        };
        // The stored scope kind: a pattern rule is an account rule with a pattern.
        let kind = if counter.is_some() {
            "account_pair"
        } else {
            "account"
        };
        let added = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO saved_rules
                   (id, entity_id, recipe_id, scope_kind, account_id, counter_account_id,
                    category_id, source_group_id, description_regex)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    rule.id,
                    entity_id,
                    rule.recipe_id,
                    kind,
                    account,
                    counter,
                    rule.category_id,
                    rule.source_group_id,
                    pattern
                ],
            )
            .map_err(|_| AppError::new("registry", "cannot save the rule"))?;
        Ok(added == 1)
    }

    /// Count one hit for each rule (a group it proposed was committed).
    pub fn record_rule_hits(
        &self,
        entity_id: &str,
        rule_ids: &[String],
    ) -> Result<usize, AppError> {
        let fail = |_| AppError::new("registry", "cannot count rule hits");
        let tx = self.conn.unchecked_transaction().map_err(fail)?;
        let mut n = 0;
        for id in rule_ids {
            n += tx
                .execute(
                    "UPDATE saved_rules SET hits = hits + 1,
                       last_used_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                     WHERE entity_id = ?1 AND id = ?2",
                    params![entity_id, id],
                )
                .map_err(fail)?;
        }
        tx.commit().map_err(fail)?;
        Ok(n)
    }

    /// Saved Amazon item rules of one entity, oldest first (slice 12).
    pub fn amazon_rules(&self, entity_id: &str) -> Result<Vec<crate::amazon::ItemRule>, AppError> {
        use crate::amazon::{ItemRule, RuleKind};
        let fail = |_| AppError::new("registry", "cannot read item rules");
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, pattern, target_entity, category_id
                 FROM amazon_item_rules WHERE entity_id = ?1 ORDER BY created_at, id",
            )
            .map_err(fail)?;
        let rows = stmt
            .query_map(params![entity_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(fail)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, pattern, entity, category_id) = row.map_err(fail)?;
            if let Some(kind) = RuleKind::parse(&kind) {
                out.push(ItemRule {
                    id,
                    kind,
                    pattern,
                    entity,
                    category_id,
                });
            }
        }
        Ok(out)
    }

    /// Save an item rule, or replace the effect of the same rule (same id:
    /// same entity, kind and pattern). Returns true when it was new.
    pub fn insert_amazon_rule(
        &self,
        entity_id: &str,
        rule: &crate::amazon::ItemRule,
    ) -> Result<bool, AppError> {
        let fail = |_| AppError::new("registry", "cannot save the item rule");
        let existed: bool = self
            .conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM amazon_item_rules WHERE id = ?1",
                params![rule.id],
                |row| row.get(0),
            )
            .map_err(fail)?;
        self.conn
            .execute(
                "INSERT INTO amazon_item_rules
                   (id, entity_id, kind, pattern, target_entity, category_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (id) DO UPDATE SET
                   target_entity = excluded.target_entity,
                   category_id = excluded.category_id",
                params![
                    rule.id,
                    entity_id,
                    rule.kind.code(),
                    rule.pattern.trim(),
                    rule.entity,
                    rule.category_id
                ],
            )
            .map_err(fail)?;
        Ok(!existed)
    }

    /// Count one hit for each item rule a committed group used.
    pub fn record_amazon_rule_hits(
        &self,
        entity_id: &str,
        rule_ids: &[String],
    ) -> Result<usize, AppError> {
        let fail = |_| AppError::new("registry", "cannot count rule hits");
        let tx = self.conn.unchecked_transaction().map_err(fail)?;
        let mut n = 0;
        for id in rule_ids {
            n += tx
                .execute(
                    "UPDATE amazon_item_rules SET hits = hits + 1,
                       last_used_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                     WHERE entity_id = ?1 AND id = ?2",
                    params![entity_id, id],
                )
                .map_err(fail)?;
        }
        tx.commit().map_err(fail)?;
        Ok(n)
    }

    /// Extractor headings (`<bank>:<normalized heading>`) the owner chose not
    /// to import, for every entity in this data directory. A section under
    /// one is not imported and no longer reported as unmapped.
    pub fn ignored_headings(&self) -> Result<std::collections::BTreeSet<String>, AppError> {
        let read = |_| AppError::new("registry", "cannot read registry.sqlite");
        let mut stmt = self
            .conn
            .prepare("SELECT heading_ref FROM ignored_headings ORDER BY heading_ref")
            .map_err(read)?;
        let rows = stmt.query_map([], |row| row.get(0)).map_err(read)?;
        rows.collect::<Result<_, _>>().map_err(read)
    }

    /// Ignore (or stop ignoring) one heading. Returns whether anything changed.
    pub fn set_heading_ignored(&self, heading_ref: &str, ignored: bool) -> Result<bool, AppError> {
        let reference = normalize_heading_ref(heading_ref).ok_or_else(|| {
            AppError::new(
                "heading",
                "heading_ref must be <bank>:<heading>, as the scan reported it",
            )
        })?;
        let write = |_| AppError::new("registry", "cannot write registry.sqlite");
        let changed = if ignored {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO ignored_headings(heading_ref) VALUES (?1)",
                    [&reference],
                )
                .map_err(write)?
        } else {
            self.conn
                .execute(
                    "DELETE FROM ignored_headings WHERE heading_ref = ?1",
                    [&reference],
                )
                .map_err(write)?
        };
        Ok(changed > 0)
    }

    pub fn list(&self) -> Result<Vec<RegisteredEntity>, AppError> {
        let read = |_| AppError::new("registry", "cannot read registry.sqlite");
        let mut stmt = self
            .conn
            .prepare(
                "SELECT slug, name, entity_id, party_id, db_file FROM entities
                 ORDER BY registered_at, slug",
            )
            .map_err(read)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(RegisteredEntity {
                    slug: row.get(0)?,
                    name: row.get(1)?,
                    entity_id: row.get(2)?,
                    party_id: row.get(3)?,
                    db_file: row.get(4)?,
                })
            })
            .map_err(read)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(read)
    }

    pub fn get(&self, slug: &str) -> Result<Option<RegisteredEntity>, AppError> {
        self.conn
            .query_row(
                "SELECT slug, name, entity_id, party_id, db_file FROM entities WHERE slug = ?1",
                [slug],
                |row| {
                    Ok(RegisteredEntity {
                        slug: row.get(0)?,
                        name: row.get(1)?,
                        entity_id: row.get(2)?,
                        party_id: row.get(3)?,
                        db_file: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|_| AppError::new("registry", "cannot read registry.sqlite"))
    }

    /// Create a new entity database and register it. Refuses a name whose
    /// slug is taken, and a database file that exists but is not registered
    /// (explicit registration only; nothing is adopted).
    pub fn create_entity(&mut self, name: &str) -> Result<RegisteredEntity, AppError> {
        let name = name.trim();
        if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
            return Err(AppError::new("name", "enter a name of 1 to 120 characters"));
        }
        let slug = slugify(name)
            .ok_or_else(|| AppError::new("name", "the name needs at least one letter or digit"))?;
        if RESERVED_SLUGS.contains(&slug.as_str()) {
            return Err(AppError::new(
                "reserved",
                format!(
                    "the short name {slug} is reserved: db/{slug}.sqlite is the file an older \
version used. Pick another name, for example {slug} books"
                ),
            ));
        }
        if self.get(&slug)?.is_some() {
            return Err(AppError::new(
                "duplicate",
                format!("an entity with the short name {slug} already exists"),
            ));
        }
        let db_file = format!("{slug}.sqlite");
        let db_path = self.data_dir.join("db").join(&db_file);
        if db_path.exists() {
            return Err(AppError::new(
                "db_exists",
                format!(
                    "db/{db_file} exists but is not registered; move it aside or pick another name"
                ),
            ));
        }
        let mut kernel = open_kernel(&self.data_dir, &slug)?;
        let revision = kernel.revision()?;
        let mut tx = kernel.begin_transaction(Some(revision))?;
        tx.create_entity(NewEntity {
            id: None,
            party_id: None,
            name: name.to_string(),
        })?;
        tx.commit()?;
        let row = kernel
            .entity()?
            .ok_or_else(|| AppError::new("registry", "the new database has no entity row"))?;
        self.conn
            .execute(
                "INSERT INTO entities(slug, entity_id, party_id, name, db_file)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![slug, row.id, row.party_id, name, db_file],
            )
            .map_err(|_| AppError::new("registry", "cannot write registry.sqlite"))?;
        Ok(RegisteredEntity {
            slug,
            name: name.to_string(),
            entity_id: row.id,
            party_id: row.party_id,
            db_file,
        })
    }

    /// Open a registered entity's database after checking its `entity` row.
    pub fn open_checked(&self, slug: &str) -> Result<(RegisteredEntity, Kernel), AppError> {
        let entity = self
            .get(slug)?
            .ok_or_else(|| AppError::new("entity", "no registered entity has that short name"))?;
        if !self.data_dir.join("db").join(&entity.db_file).is_file() {
            return Err(AppError::new(
                "RegistryMismatch",
                "the entity database file is missing",
            ));
        }
        let mut kernel = open_kernel(&self.data_dir, &entity.slug)?;
        match kernel.entity()? {
            Some(row) if row.id == entity.entity_id && row.party_id == entity.party_id => {
                register_hint_role(&self.data_dir, &mut kernel);
                Ok((entity, kernel))
            }
            _ => Err(AppError::new(
                "RegistryMismatch",
                "the entity database does not match the registry; nothing was written",
            )),
        }
    }
}

/// Observation import stays first. Recipe checks are registered on every open.
/// A registry made by slice 8 has saved_rules without description_regex. Add
/// the column (nullable, so every old rule stays an account or account-pair rule).
fn upgrade_saved_rules(conn: &Connection) -> Result<(), AppError> {
    let fail = |_| AppError::new("registry", "cannot upgrade saved_rules");
    let has_column: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('saved_rules') WHERE name = 'description_regex'",
            [],
            |row| row.get(0),
        )
        .map_err(fail)?;
    if !has_column {
        conn.execute_batch(
            "ALTER TABLE saved_rules ADD COLUMN description_regex TEXT CHECK (description_regex IS NULL
                OR (scope_kind = 'account' AND length(trim(description_regex)) > 0
                    AND length(description_regex) <= 200));",
        )
        .map_err(fail)?;
    }
    Ok(())
}

fn open_kernel(data_dir: &Path, slug: &str) -> Result<Kernel, AppError> {
    let mut kernel = open_entity_with(data_dir, slug, vec![recipes_participant()])?;
    register_recipe_checks(&mut kernel);
    Ok(kernel)
}

/// The hint role lives in `accounts.toml`, not in the entity database.
/// A missing or unreadable config registers nothing and does not fail the open.
fn register_hint_role(data_dir: &Path, kernel: &mut Kernel) {
    let Ok(config) = load_config(&data_dir.join("accounts.toml")) else {
        return;
    };
    let Some(id) = config.hint_feed_id else {
        return;
    };
    register_hint_feed_check(kernel, &[id]);
}
