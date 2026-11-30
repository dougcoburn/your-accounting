//! Account headings the extractor's own map (`<data>/local/accounts.toml`)
//! does not know yet (AFCU statements print headings, not numbers).
//!
//! The extractor stops the whole file at the first unmapped heading (exit 3,
//! `unmapped_heading`). So that the mapped sections still import, the
//! adapter re-runs it from a private working directory whose
//! `local/accounts.toml` is the owner's map plus one placeholder entry per
//! unmapped heading (`key = "ya-unmapped-heading-<n>"`). Sections with a
//! placeholder key are never imported or offered as accounts: they come back
//! as `UnmappedHeading` warnings with the transaction count and whether the
//! section had no activity. The owner's map is never written here, and the
//! working directory is removed afterwards. The extractor itself is
//! unchanged (a native "report unmapped headings" option is a follow-up).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::balance::roll;
use crate::parse::parse_document;

/// Placeholder key prefix; no real account key looks like this.
pub(crate) const PLACEHOLDER_PREFIX: &str = "ya-unmapped-heading-";
/// At most this many unmapped headings are worked around in one file.
pub(crate) const MAX_HEADINGS: usize = 16;

/// One account section whose heading is not in the extractor's map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedHeading {
    /// 0-based position in the extracted document's `accounts`.
    pub index: usize,
    /// `<bank>:<normalized heading>`, the extractor map's entry name.
    pub heading_ref: String,
    pub kind: String,
    /// The printed heading.
    pub product: String,
    pub period_start: String,
    pub period_end: String,
    pub transactions: u32,
    /// Opening equals closing and no transactions; `None` when the
    /// balances could not be read.
    pub zero_activity: Option<bool>,
}

/// Whether `key` is a placeholder this module wrote.
pub fn is_placeholder_key(key: &str) -> bool {
    key.starts_with(PLACEHOLDER_PREFIX)
}

/// A heading ref that is safe to write as a TOML table name.
pub(crate) fn writable_ref(heading_ref: &str) -> bool {
    !heading_ref.is_empty()
        && heading_ref.len() <= 120
        && heading_ref.contains(':')
        && !heading_ref
            .chars()
            .any(|c| c == '"' || c == '\\' || c.is_control())
}

/// A private working directory under `<data>/tmp/` whose
/// `local/accounts.toml` is the owner's map plus placeholders.
pub(crate) struct WorkDir(PathBuf);

impl WorkDir {
    pub(crate) fn create(data_dir: &Path, refs: &[String]) -> std::io::Result<Self> {
        let dir = data_dir
            .join("tmp")
            .join(format!("extract-{}", crate::system::new_id()));
        fs::create_dir_all(data_dir.join("tmp"))?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir.join("local"))?;
        let work = Self(dir);
        let mut text = match fs::read_to_string(data_dir.join("local").join("accounts.toml")) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err),
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        for (n, reference) in refs.iter().enumerate() {
            text.push_str(&format!(
                "\n[accounts.\"{reference}\"]\nkey = \"{PLACEHOLDER_PREFIX}{}\"\n",
                n + 1
            ));
        }
        let path = work.0.join("local").join("accounts.toml");
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&path)?.write_all(text.as_bytes())?;
        Ok(work)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The placeholder sections of an extracted document, as warnings.
pub(crate) fn unmapped_headings(json: &str, refs: &[String]) -> Vec<UnmappedHeading> {
    let Ok(doc) = parse_document(json) else {
        return Vec::new();
    };
    doc.accounts
        .iter()
        .enumerate()
        .filter_map(|(index, account)| {
            let n: usize = account
                .account_key
                .strip_prefix(PLACEHOLDER_PREFIX)?
                .parse()
                .ok()?;
            let heading_ref = refs.get(n.checked_sub(1)?)?.clone();
            let mut credits = 0i64;
            let mut debits = 0i64;
            for txn in &account.transactions {
                if txn.direction == "credit" {
                    credits = credits.saturating_add(txn.amount_minor);
                } else {
                    debits = debits.saturating_add(txn.amount_minor);
                }
            }
            let zero_activity = roll(&account.kind, account.summary, credits, debits)
                .ok()
                .map(|rolled| {
                    account.transactions.is_empty() && rolled.opening_minor == rolled.closing_minor
                });
            Some(UnmappedHeading {
                index,
                heading_ref,
                kind: account.kind.clone(),
                product: account.product.clone(),
                period_start: account.period_start.clone(),
                period_end: account.period_end.clone(),
                transactions: u32::try_from(account.transactions.len()).unwrap_or(u32::MAX),
                zero_activity,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_and_keys() {
        assert!(writable_ref("afcu:share savings"));
        assert!(!writable_ref("afcu:bad\"quote"));
        assert!(!writable_ref("no colon"));
        assert!(is_placeholder_key("ya-unmapped-heading-2"));
        assert!(!is_placeholder_key("1234"));
    }

    #[test]
    fn work_dir_copies_the_map_and_adds_placeholders() {
        let data = std::env::temp_dir().join(format!("ya-headings-{}", crate::system::new_id()));
        fs::create_dir_all(data.join("local")).unwrap();
        fs::write(
            data.join("local/accounts.toml"),
            "[accounts.\"afcu:checking\"]\nkey = \"c1\"",
        )
        .unwrap();
        let path;
        {
            let work = WorkDir::create(&data, &["afcu:share savings".to_string()]).unwrap();
            path = work.path().to_path_buf();
            let text = fs::read_to_string(path.join("local/accounts.toml")).unwrap();
            assert!(text.starts_with("[accounts.\"afcu:checking\"]\nkey = \"c1\"\n"));
            assert!(text
                .contains("[accounts.\"afcu:share savings\"]\nkey = \"ya-unmapped-heading-1\"\n"));
        }
        assert!(!path.exists(), "the working directory is removed");
        let _ = fs::remove_dir_all(data);
    }
}
