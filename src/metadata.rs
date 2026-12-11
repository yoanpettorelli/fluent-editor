//! Per-project metadata persisted separately from the Fluent catalogs.
//!
//! Everything Fluent Editor needs to remember about a project that is
//! *not* part of the translations themselves lives in a `.fluent-editor`
//! directory at the project root:
//!
//! * `project.meta` — the remembered source locale (`source_locale`), so
//!   reopening a project restores the user's choice instead of guessing.
//! * `state.tsv` — approval records (and, later, untranslated seed
//!   records), one tab-separated record per line; see [`Project`] docs in
//!   `project.rs` for how they are used.
//!
//! Catalog files themselves are never polluted with this data: `.ftl`
//! files stay pure Fluent. All writes go through
//! [`crate::project::atomic_write`], malformed lines are ignored rather
//! than failing the open, and missing files simply mean "no preference /
//! no records yet".

use std::path::{Path, PathBuf};

use crate::project::{ProjectError, atomic_write};

/// Directory (at the project root) holding all editor metadata.
pub const METADATA_DIR_NAME: &str = ".fluent-editor";
/// File remembering the source-locale choice for this project.
pub const PROJECT_META_FILE: &str = "project.meta";
/// File holding approval (and seed) records, one per line.
pub const STATE_FILE: &str = "state.tsv";

/// `.fluent-editor/` directory for the project rooted at `root`.
pub fn metadata_dir(root: &Path) -> PathBuf {
    root.join(METADATA_DIR_NAME)
}

/// Path of the source-locale preference file for `root`.
pub fn project_meta_path(root: &Path) -> PathBuf {
    metadata_dir(root).join(PROJECT_META_FILE)
}

/// Path of the approval/seed state file for `root`.
pub fn state_path(root: &Path) -> PathBuf {
    metadata_dir(root).join(STATE_FILE)
}

/// Escape one TSV field: backslash, tab and newlines become two-character
/// sequences so a field can never break the line/record structure.
/// Real separator tabs stay literal, so `split('\t')` remains safe.
pub(crate) fn escape_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

/// Inverse of [`escape_field`]. Unknown escapes keep the escaped character
/// literally; a trailing lone backslash is kept as-is (lenient parsing of
/// hand-edited files — metadata must never make a project unopenable).
pub(crate) fn unescape_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Read the remembered source locale for `root`, if a readable preference
/// file names one. `None` covers: file missing, unreadable, malformed, or
/// no valid `source_locale` line — callers fall back to their heuristic.
pub fn load_saved_source_locale(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(project_meta_path(root)).ok()?;
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('\t')
            && key == "source_locale"
        {
            let code = unescape_field(value);
            if !code.is_empty() {
                return Some(code);
            }
        }
    }
    None
}

/// Persist `code` as the remembered source locale for `root`, atomically.
pub fn save_source_locale(root: &Path, code: &str) -> Result<(), ProjectError> {
    let path = project_meta_path(root);
    let contents = format!("source_locale\t{}\n", escape_field(code));
    atomic_write(&path, &contents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_escaping_roundtrips() {
        for value in ["en-US", "a\tb", "back\\slash", "line\nbreak", "", "  sp  "] {
            assert_eq!(unescape_field(&escape_field(value)), value, "{value:?}");
        }
        // Escaped output contains no real tabs/newlines to break records.
        let escaped = escape_field("a\tb\nc");
        assert!(!escaped.contains('\t') && !escaped.contains('\n'));
    }

    #[test]
    fn unescape_is_lenient() {
        assert_eq!(unescape_field("a\\xb"), "axb");
        assert_eq!(unescape_field("trailing\\"), "trailing\\");
    }
}
