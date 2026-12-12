//! Fluent Editor core library.
//!
//! This crate intentionally contains no GUI code: catalog parsing,
//! validation, project discovery, safe saving and the optional GitHub
//! sync live here so they can be tested without a window.
//! The binary in `src/main.rs` is a thin egui/eframe shell on top of it.

pub mod catalog;
#[cfg(feature = "github")]
pub mod github;
pub mod metadata;
pub mod project;

/// Crate version, for `--version` and diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
