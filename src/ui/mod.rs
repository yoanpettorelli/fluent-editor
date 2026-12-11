//! egui front-end for Fluent Editor (binary crate only).
//!
//! All catalog/project behavior lives in the `fluent_editor` library;
//! this module is widgets and view state on top of it.

mod app;
mod dashboard;
mod dialogs;
mod editor;
mod layout;
mod sidebar;
mod table;
mod theme;

pub use app::FluentEditorApp;
