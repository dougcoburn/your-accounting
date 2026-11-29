//! The service layer that `ya serve` (web) and `ya mcp` share: the data
//! directory's registry, entity databases and statement map
//! (`<data>/accounts.toml`). Front ends render or serialise; the rules live
//! here, in [`crate::accounts`], and in [`crate::routing`].

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::Kernel;
use statement_adapter::{append_config_account, load_config, new_id, ConfigAccount, ImportConfig};

use crate::accounts::{list_accounts, AccountListing};
use crate::error::AppError;
use crate::registry::{valid_slug, RegisteredEntity, Registry};

/// Statement kinds a `[[account]]` row can map (`kind` in the canonical JSON).
pub const STATEMENT_KINDS: &[&str] = &["deposit", "card", "loan"];

/// How a statement account `(bank, kind, key)` resolves in the map.
#[derive(Debug, Clone)]
pub enum Mapping {
    Unmapped,
    One(ConfigAccount),
    /// More than one row maps it; import fails that section until fixed.
    Ambiguous,
}

#[derive(Debug, Clone)]
pub struct Books {
    pub data_dir: PathBuf,
}

impl Books {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("accounts.toml")
    }

    pub fn registry(&self) -> Result<Registry, AppError> {
        Registry::open(&self.data_dir)
    }

    pub fn entity_kernel(&self, slug: &str) -> Result<(RegisteredEntity, Kernel), AppError> {
        if !valid_slug(slug) {
            return Err(AppError::new(
                "entity",
                "no registered entity has that short name",
            ));
        }
        self.registry()?.open_checked(slug)
    }

    pub fn config(&self) -> Result<Option<ImportConfig>, AppError> {
        let path = self.config_path();
        if !path.is_file() {
            return Ok(None);
        }
        load_config(&path).map(Some).map_err(|_| {
            AppError::new(
                "config",
                "local-data/accounts.toml cannot be read; fix it by hand",
            )
        })
    }

    /// The config, creating `accounts.toml` with a fresh feed id when missing.
    pub fn ensure_config(&self) -> Result<ImportConfig, AppError> {
        if let Some(config) = self.config()? {
            return Ok(config);
        }
        let text = format!(
            "# Written by ya serve. Each [[account]] row maps (bank, kind, key) to a\n\
             # financial account in the entity database named by entity.\n\
             feed_id = \"{}\"\nfeed_name = \"Bank statements\"\n",
            new_id()
        );
        fs::create_dir_all(&self.data_dir)
            .and_then(|_| fs::write(self.config_path(), text))
            .map_err(|_| AppError::new("config", "cannot write local-data/accounts.toml"))?;
        self.config()?
            .ok_or_else(|| AppError::new("config", "cannot read local-data/accounts.toml"))
    }

    /// Append one `(bank, kind, key) -> financial account` row routed to `slug`.
    pub fn add_mapping(
        &self,
        slug: &str,
        bank: &str,
        kind: &str,
        key: &str,
        financial_account_id: &str,
    ) -> Result<(), AppError> {
        self.ensure_config()?;
        append_config_account(
            &self.config_path(),
            &ConfigAccount {
                bank: bank.to_string(),
                kind: kind.to_string(),
                key: key.to_string(),
                financial_account_id: financial_account_id.to_string(),
                entity: Some(slug.to_string()),
            },
            &new_id(),
        )
        .map_err(|err| match err.to_string().as_str() {
            "column=duplicate" => AppError::new(
                "duplicate",
                "that statement account is already mapped; edit local-data/accounts.toml to change it",
            ),
            "column=config_value" => AppError::new(
                "mapping",
                "bank, kind and key cannot contain quotes, # or backslashes",
            ),
            _ => AppError::new("config", "cannot update local-data/accounts.toml"),
        })
    }

    /// Rows that route to `slug`, plus rows that name no entity.
    pub fn mappings_for(&self, slug: &str) -> Vec<ConfigAccount> {
        self.config()
            .ok()
            .flatten()
            .map(|config| {
                config
                    .account
                    .into_iter()
                    .filter(|row| row.entity.as_deref().is_none_or(|entity| entity == slug))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// How `(bank, kind, key)` resolves in `config`.
    pub fn mapping(config: Option<&ImportConfig>, bank: &str, kind: &str, key: &str) -> Mapping {
        let Some(config) = config else {
            return Mapping::Unmapped;
        };
        let rows: Vec<&ConfigAccount> = config
            .account
            .iter()
            .filter(|row| row.bank == bank && row.kind == kind && row.key == key)
            .collect();
        match rows.as_slice() {
            [] => Mapping::Unmapped,
            [row] => Mapping::One((*row).clone()),
            _ => Mapping::Ambiguous,
        }
    }

    /// Every entity's accounts: `(entity, listing)`. Entities whose database
    /// fails the registry check are left out.
    pub fn all_accounts(&self) -> Result<Vec<(RegisteredEntity, AccountListing)>, AppError> {
        let registry = self.registry()?;
        let mut out = Vec::new();
        for entity in registry.list()? {
            let Ok((entity, kernel)) = registry.open_checked(&entity.slug) else {
                continue;
            };
            for listing in list_accounts(&kernel)? {
                out.push((entity.clone(), listing));
            }
        }
        Ok(out)
    }
}
