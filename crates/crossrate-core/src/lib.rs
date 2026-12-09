//! Framework-independent CrossRate engine.
//!
//! This crate owns market parsing, filtering, pair selection, the cross-rate
//! snapshot, FX resolution and alert transitions. It has no Tauri, filesystem or
//! notification dependencies, so the same code runs in the macOS app host and in
//! the server-hosted monitor.

pub mod alert;
pub mod binance;
pub mod engine;
pub mod filters;
pub mod fx;
pub mod history;
pub mod http;
pub mod model;
pub mod signal;
pub mod util;

pub use model::*;
