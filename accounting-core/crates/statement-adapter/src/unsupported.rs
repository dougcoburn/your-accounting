//! Why the extractor refused a PDF (exit 3, `column=unsupported`).
//!
//! `bankstmt` writes one `error: ...` line to stderr that carries layout ids,
//! a section and line index, or an account heading, never row text or
//! amounts. Only these known shapes are recognised; anything else is
//! `parse_failed` with no text. Stderr itself is never printed or logged.

/// The reason code and what can safely be passed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedDetail {
    /// `no_text_layer`, `no_layout_matched`, `ambiguous_layout`,
    /// `layout_not_implemented`, `unmapped_heading` or `parse_failed`.
    pub reason: &'static str,
    /// Layout ids, for `ambiguous_layout` and `layout_not_implemented`.
    pub layouts: Vec<String>,
    /// `<bank>:<heading>` the extractor map needs, for `unmapped_heading`.
    pub heading_ref: Option<String>,
}

/// `bank.layout`, the extractor's layout id shape.
fn layout_id(value: &str) -> Option<String> {
    let (bank, layout) = value.split_once('.')?;
    let ok = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    (ok(bank) && ok(layout)).then(|| value.to_string())
}

pub(crate) fn classify(stderr: &str) -> UnsupportedDetail {
    let detail = |reason| UnsupportedDetail {
        reason,
        layouts: Vec::new(),
        heading_ref: None,
    };
    let Some(line) = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("error:"))
    else {
        return detail("parse_failed");
    };
    let message = line.trim_start_matches("error:").trim();
    if message.starts_with("no text layer") {
        return detail("no_text_layer");
    }
    if message == "unsupported layout: no known layout matched" {
        return detail("no_layout_matched");
    }
    if let Some(list) = message.strip_prefix("ambiguous layout: ") {
        let mut out = detail("ambiguous_layout");
        out.layouts = list.split(", ").filter_map(layout_id).collect();
        return out;
    }
    if let Some(rest) = message.strip_prefix("layout ") {
        if let Some(id) = rest.strip_suffix(": not implemented") {
            let mut out = detail("layout_not_implemented");
            out.layouts = layout_id(id).into_iter().collect();
            return out;
        }
    }
    if let Some(rest) =
        message.strip_prefix("add this account to local/accounts.toml: [accounts.\"")
    {
        let mut out = detail("unmapped_heading");
        out.heading_ref = rest
            .split_once("\"]")
            .map(|(reference, _)| reference.to_string())
            .filter(|reference| reference.len() <= 120 && !reference.contains(['\n', '\r']));
        return out;
    }
    detail("parse_failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_messages() {
        assert_eq!(
            classify("error: unsupported layout: no known layout matched\n").reason,
            "no_layout_matched"
        );
        assert_eq!(
            classify("error: no text layer (scanned PDF not supported)").reason,
            "no_text_layer"
        );
        let ambiguous = classify("error: ambiguous layout: example.checking, example.card");
        assert_eq!(ambiguous.reason, "ambiguous_layout");
        assert_eq!(ambiguous.layouts, ["example.checking", "example.card"]);
        let missing = classify("error: layout example.card: not implemented");
        assert_eq!(missing.reason, "layout_not_implemented");
        assert_eq!(missing.layouts, ["example.card"]);
        let heading = classify(
            "warning: x\nerror: add this account to local/accounts.toml: [accounts.\"example:share savings\"] with key",
        );
        assert_eq!(heading.reason, "unmapped_heading");
        assert_eq!(
            heading.heading_ref.as_deref(),
            Some("example:share savings")
        );
        assert_eq!(
            classify("error: transactions: line 4: bad").reason,
            "parse_failed"
        );
        assert_eq!(classify("").reason, "parse_failed");
        assert!(classify("error: ambiguous layout: Not A Layout")
            .layouts
            .is_empty());
    }
}
