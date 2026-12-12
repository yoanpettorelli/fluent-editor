//! egui front-end for Fluent Editor (binary crate only).
//!
//! All catalog/project behavior lives in the `fluent_editor` library;
//! this module is widgets and view state on top of it.

mod app;
mod dialogs;
mod editor;
#[cfg(feature = "github")]
mod github;
mod layout;
mod overview;
mod recent;
mod sidebar;
mod table;
mod theme;

pub use app::FluentEditorApp;
