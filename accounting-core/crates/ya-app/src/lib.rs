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
//!
//! Nothing here logs statement text, descriptions, or amounts.

pub mod accounts;
pub mod error;
pub mod extractor_map;
pub mod html;
pub mod http;
pub mod multipart;
pub mod registry;
pub mod relocate;
pub mod routing;
pub mod web;

pub use error::AppError;
