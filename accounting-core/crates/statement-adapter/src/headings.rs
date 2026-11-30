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
//!
//! Warning only: a placeholder section is read leniently (`quarantine`) and
//! then emptied (no rows, balances only when readable) in the extracted
//! JSON before anything validates it. The strict statement reader never
//! sees its rows, so a row the importer would refuse (for example a zero or
//! missing amount on a share savings with no activity) cannot fail the
//! file, and nothing for that section can be written.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::balance::{parse_amount, parse_balance, roll, Summary};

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

/// The placeholder sections of an extracted document, as warnings, and the
/// document with those sections emptied: no transactions, and a summary
/// that keeps only balances that read cleanly. Section positions do not
/// change, so `{file, index}` handles stay valid. `None` when the document
/// is not a JSON object with an `accounts` array (the strict reader then
/// reports it as before).
pub(crate) fn quarantine(json: &str, refs: &[String]) -> Option<(String, Vec<UnmappedHeading>)> {
    let mut doc: Value = serde_json::from_str(json).ok()?;
    let accounts = doc.get_mut("accounts")?.as_array_mut()?;
    let mut headings = Vec::new();
    for (index, account) in accounts.iter_mut().enumerate() {
        let Some(heading_ref) = placeholder_ref(account, refs) else {
            continue;
        };
        headings.push(read_heading(index, heading_ref, account));
        if let Some(object) = account.as_object_mut() {
            object.insert("transactions".to_string(), Value::Array(Vec::new()));
            let summary = object
                .get("summary")
                .and_then(Value::as_object)
                .map(clean_summary)
                .unwrap_or_default();
            object.insert("summary".to_string(), Value::Object(summary));
        }
    }
    let text = serde_json::to_string_pretty(&doc).ok()?;
    Some((text, headings))
}

fn placeholder_ref(account: &Value, refs: &[String]) -> Option<String> {
    let n: usize = account
        .get("account")?
        .get("account_key")?
        .as_str()?
        .strip_prefix(PLACEHOLDER_PREFIX)?
        .parse()
        .ok()?;
    refs.get(n.checked_sub(1)?).cloned()
}

fn text<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    path.iter()
        .try_fold(value, |value, key| value.get(*key))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Balances that read cleanly; everything else is dropped.
fn clean_summary(summary: &Map<String, Value>) -> Map<String, Value> {
    ["beginning_balance", "ending_balance", "new_balance"]
        .into_iter()
        .filter_map(|key| {
            let value = summary.get(key)?;
            parse_balance(value.as_str()?)?;
            Some((key.to_string(), value.clone()))
        })
        .collect()
}

fn balance(summary: Option<&Map<String, Value>>, key: &str) -> Result<Option<i64>, ()> {
    match summary.and_then(|summary| summary.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => parse_balance(raw).map(Some).ok_or(()),
        Some(_) => Err(()),
    }
}

/// One placeholder section as a warning. Rows whose amount is zero, empty
/// or missing are not activity and are not counted; a row whose amount does
/// not read at all is counted and leaves `zero_activity` unknown.
fn read_heading(index: usize, heading_ref: String, account: &Value) -> UnmappedHeading {
    let kind = text(account, &["account", "kind"]).to_string();
    let rows = account
        .get("transactions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut credits = 0i64;
    let mut debits = 0i64;
    let mut transactions = 0u32;
    let mut unreadable = false;
    for row in rows {
        let raw = row.get("amount").and_then(Value::as_str).unwrap_or("");
        match parse_amount(raw) {
            Some(0) => {}
            None if raw.is_empty() => {}
            None => {
                unreadable = true;
                transactions = transactions.saturating_add(1);
            }
            Some(minor) => {
                transactions = transactions.saturating_add(1);
                if text(row, &["direction"]) == "credit" {
                    credits = credits.saturating_add(minor);
                } else {
                    debits = debits.saturating_add(minor);
                }
            }
        }
    }
    let summary = account.get("summary").and_then(Value::as_object);
    let zero_activity = if unreadable {
        None
    } else if transactions > 0 {
        Some(false)
    } else {
        let read = (|| {
            Ok::<_, ()>(Summary {
                beginning: balance(summary, "beginning_balance")?,
                ending: balance(summary, "ending_balance")?,
                new_balance: balance(summary, "new_balance")?,
            })
        })();
        read.ok()
            .and_then(|summary| roll(&kind, summary, 0, 0).ok())
            .map(|rolled| rolled.opening_minor == rolled.closing_minor)
    };
    UnmappedHeading {
        index,
        heading_ref,
        product: text(account, &["account", "product"]).to_string(),
        kind,
        period_start: text(account, &["period", "start"]).to_string(),
        period_end: text(account, &["period", "end"]).to_string(),
        transactions,
        zero_activity,
    }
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

    fn doc(savings: &str) -> String {
        format!(
            r#"{{"schema_version":"1.1.0","bank":"afcu","layout":"afcu.statement","accounts":[
            {{"account":{{"product":"Example Checking","kind":"deposit","account_key":"4321","number_last4":"4321"}},
              "period":{{"start":"2026-10-01","end":"2026-10-31"}},"summary":{{"beginning_balance":"1.00","ending_balance":"1.00"}},"transactions":[]}},
            {{"account":{{"product":"Share Savings","kind":"deposit","account_key":"ya-unmapped-heading-1"}},
              "period":{{"start":"2026-10-01","end":"2026-10-31"}},{savings}}}]}}"#
        )
    }

    fn refs() -> Vec<String> {
        vec!["afcu:share savings".to_string()]
    }

    #[test]
    fn a_zero_activity_section_with_unreadable_rows_is_emptied_and_warned() {
        let json = doc(
            r#""summary":{"beginning_balance":"5.00","ending_balance":"5.00","dividends":null},
            "transactions":[{"index":0,"amount":"0.00","direction":"credit"},{"index":1,"amount":null}]"#,
        );
        let (text, headings) = quarantine(&json, &refs()).expect("quarantine");
        assert_eq!(headings.len(), 1);
        assert_eq!(headings[0].index, 1);
        assert_eq!(headings[0].heading_ref, "afcu:share savings");
        assert_eq!(headings[0].transactions, 0);
        assert_eq!(headings[0].zero_activity, Some(true));
        let doc = crate::parse::parse_document(&text).expect("strict reader accepts it");
        assert_eq!(doc.accounts.len(), 2, "positions are kept");
        assert!(doc.accounts[1].transactions.is_empty());
        assert_eq!(doc.accounts[0].account_key, "4321");
    }

    #[test]
    fn an_active_section_reports_its_count_and_is_emptied() {
        let json = doc(
            r#""summary":{"beginning_balance":"5.00","ending_balance":"7.00"},
            "transactions":[{"amount":"3.00","direction":"credit"},{"amount":"1.00","direction":"debit"},{"amount":"0.00"}]"#,
        );
        let (text, headings) = quarantine(&json, &refs()).expect("quarantine");
        assert_eq!(headings[0].transactions, 2);
        assert_eq!(headings[0].zero_activity, Some(false));
        let doc = crate::parse::parse_document(&text).expect("strict reader accepts it");
        assert!(doc.accounts[1].transactions.is_empty());
    }

    #[test]
    fn an_unreadable_amount_leaves_activity_unknown() {
        let json = doc(r#""summary":{},"transactions":[{"amount":"n/a"}]"#);
        let (_, headings) = quarantine(&json, &refs()).expect("quarantine");
        assert_eq!(headings[0].transactions, 1);
        assert_eq!(headings[0].zero_activity, None);
    }
}
