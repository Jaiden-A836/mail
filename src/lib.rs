//! Mail: a lightweight terminal email client.
//!
//! The crate is split into an email engine (everything except `tui`) and a
//! terminal interface. The engine never depends on the interface.

pub mod app;
pub mod attachments;
pub mod compose;
pub mod config;
pub mod credentials;
pub mod demo;
pub mod model;
pub mod oauth;
pub mod provider;
pub mod render;
pub mod store;
pub mod sync;
pub mod tui;
