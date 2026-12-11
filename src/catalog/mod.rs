//! Fluent catalog model, parsing, surgical rendering and validation.
//!
//! This module has no UI or filesystem-writing dependencies beyond
//! reading file contents handed to it: project discovery and the actual
//! writes live in [`crate::project`]. That split keeps catalog logic
//! reusable (tests, future Git integration) without a window attached.

pub mod model;
pub mod render;
pub mod validate;

pub use model::{
    AstEntry, AstPattern, AstResource, CatalogFile, EntryKey, EntryKind, EntryRef, ParseDiagnostic,
    PatternPart, entry_all_empty, entry_comment, entry_key, entry_parts, hash_text,
    pattern_is_empty, pattern_to_text, serialize_entry, text_to_pattern,
};
pub use render::{RenderError, render_file};
pub use validate::{
    EntryValidation, MessageStatus, PatternInfo, SelectInfo, Severity, ValidationIssue,
    analyze_pattern, expected_plural_categories, validate_entry, validate_pattern_text,
};
