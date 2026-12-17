//! Application layer (ADR 0007 layer 3) for the local `ya` binary.
//!
//! - [`registry`]: the entity registry (ADR 0004), one per data directory. One SQLite
//!   database per entity under `<data>/db/<slug>.sqlite`. It starts empty.
//! - [`accounts`]: create a financial account (a transparent one together
//!   with its backing ledger account; a black-box one has none), and list them.
//! - [`extractor_map`]: edit the extractor's heading map
//!   (`<data>/local/accounts.toml`) without echoing its values.
//! - [`web`] and [`http`]: `ya serve`, a server-rendered UI bound to
//!   127.0.0.1 only. No JavaScript, no CDN, no outbound requests.
//! - [`service`]: the data-directory services both front ends share.
//! - [`intake`] and [`mcp`]: `ya mcp`, an MCP server on stdio for agent
//!   harnesses: scan a statement folder, map accounts, import. Paths are
//!   limited to allowlisted import roots.
//!
//! - [`paystubs`] and [`paystub_json`]: paystub PDFs (earnings statements)
//!   as a second document kind: detected from the text layer, no account
//!   mapping, stored as append-only evidence in `<data>/paystubs.sqlite`.
//!
//! - [`transactions`]: the read-only imported-transaction list in `ya serve`.
//! - [`worklist`]: the review-state strip (U34), shared by the page and its JSON.
//! - [`correct`]: Correct and Void (U35). Correct is reversal plus replacement.
//!   Void writes a tombstone. Restore is disabled until U42.
//!
//! - [review_gate]: ya review-gate, the counts-only acceptance gate
//!   against a ya-review-key/1 answer key (slice 9).
//!
//! Nothing here logs statement or paystub text, descriptions, or amounts.

pub mod accounts;
pub mod amazon; // slice 12
pub mod correct;
pub mod cross_entity; // ADR 0013: cross-entity charges and reimbursements
pub mod error;
pub mod extractor_map;
pub mod hints;
pub mod html;
pub mod http;
pub mod institutions;
pub mod intake;
pub mod mcp;
pub mod mortgage; // slice 11: mortgage-statement split recipes
pub mod mortgage_pdf;
pub mod multipart;
pub mod paycheck; // slice 7b: paystub to paycheck settlement groups
pub mod paystub_json;
pub mod paystubs;
pub mod registry;
pub mod reimburse;
pub mod reimburse_page;
pub mod relocate;
pub mod review;
pub mod review_gate; // slice 9: ya review-gate
pub mod review_page;
pub mod routing;
pub mod rules; // slice 8: minimal saved rules
pub mod scan_detail;
pub mod service;
pub mod transactions;
pub mod web;
pub mod worklist;

pub use error::AppError;
