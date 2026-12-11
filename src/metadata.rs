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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::catalog::{AstEntry, EntryKey, PatternPart, entry_parts, pattern_to_text};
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

/// Stable 64-bit FNV-1a hash. Unlike `DefaultHasher` this is defined by
/// us, so hashes written to `state.tsv` keep meaning the same thing
/// across Rust versions and runs — approval records depend on that.
pub fn stable_hash(text: &str) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Content fingerprint of one entry: a hash of its parts' canonical
/// pattern texts (value, then attributes). `None` (absent entry) hashes
/// like an entry with no parts. Two entries with the same fingerprint
/// have the same editable content; formatting-only differences in the
/// `.ftl` file collapse because [`pattern_to_text`] canonicalizes.
pub fn entry_fingerprint(entry: Option<&AstEntry>) -> u64 {
    let Some(entry) = entry else {
        return stable_hash("");
    };
    let joined = entry_parts(entry)
        .iter()
        .map(|(part, pattern)| format!("{}={}", part.label(), pattern_to_text(pattern)))
        .collect::<Vec<_>>()
        .join("\n");
    stable_hash(&joined)
}

/// Whether two entries have exactly the same editable content: same
/// parts with the same canonical pattern texts. This is the "identical
/// to the source" test behind the rule that unapproved identical
/// translations count as untranslated — text that merely *looks*
/// translated because it was copied (in this session via seed tracking,
/// or in some earlier session/tool) must not silently count as done.
pub fn entries_identical(source: Option<&AstEntry>, target: Option<&AstEntry>) -> bool {
    let (Some(source), Some(target)) = (source, target) else {
        return false;
    };
    let source_parts = entry_parts(source);
    let target_parts = entry_parts(target);
    if source_parts.is_empty() || source_parts.len() != target_parts.len() {
        return false;
    }
    source_parts
        .iter()
        .zip(target_parts.iter())
        .all(|((sp, s), (tp, t))| sp == tp && pattern_to_text(s) == pattern_to_text(t))
}

/// Identity of one approval: a message in one file of one locale.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ApprovalKey {
    pub locale: String,
    pub relative_path: PathBuf,
    pub entry_key: EntryKey,
}

/// One approval: fingerprints of the target and source entry contents at
/// approval time. The approval is *current* only while both still match;
/// any later edit to either side makes it stale (Needs Review).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApprovalRecord {
    pub target_hash: u64,
    pub source_hash: u64,
}

/// Identity of one untranslated seed: a part of one message that still
/// holds a copy of the source text (created by scaffolding a new
/// language or syncing a file). Persisted so freshly created languages
/// keep counting as untranslated after a save/reopen cycle — the copied
/// tracking in `CatalogFile` alone is session-only.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SeedKey {
    pub locale: String,
    pub relative_path: PathBuf,
    pub entry_key: EntryKey,
    pub part: PatternPart,
}

fn part_from_label(label: &str) -> Option<PatternPart> {
    if label == "value" {
        Some(PatternPart::Value)
    } else {
        label
            .strip_prefix('.')
            .filter(|name| !name.is_empty())
            .map(|name| PatternPart::Attribute(name.to_string()))
    }
}

fn path_field(path: &Path) -> String {
    escape_field(&path.to_string_lossy().replace('\\', "/"))
}

fn path_from_field(field: &str) -> PathBuf {
    PathBuf::from(unescape_field(field))
}

/// Approval and seed records for a project, persisted in `state.tsv`.
///
/// On-disk format, one record per line, tab-separated, fields escaped
/// with [`escape_field`]:
///
/// ```text
/// v1<TAB>A<TAB>{locale}<TAB>{relative/path.ftl}<TAB>{entry-key}<TAB>{target_hash:016x}<TAB>{source_hash:016x}
/// v1<TAB>U<TAB>{locale}<TAB>{relative/path.ftl}<TAB>{entry-key}<TAB>{part-label}
/// ```
///
/// Loading is lenient: a missing file means no records, and malformed
/// lines are skipped, so hand-edited or partially written metadata can
/// never make a project unopenable (worst case, an approval is lost and
/// the message shows as Translated/Needs Review instead).
#[derive(Clone, Debug, Default)]
pub struct StateStore {
    approvals: BTreeMap<ApprovalKey, ApprovalRecord>,
    seeds: BTreeSet<SeedKey>,
    dirty: bool,
}

impl StateStore {
    /// Load records for the project rooted at `root` (empty if none).
    pub fn load(root: &Path) -> Self {
        let mut store = Self::default();
        let Ok(text) = std::fs::read_to_string(state_path(root)) else {
            return store;
        };
        for line in text.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.first() != Some(&"v1") {
                continue;
            }
            match fields.get(1).copied() {
                Some("A") if fields.len() == 7 => {
                    let (Ok(target_hash), Ok(source_hash)) = (
                        u64::from_str_radix(fields[5], 16),
                        u64::from_str_radix(fields[6], 16),
                    ) else {
                        continue;
                    };
                    store.approvals.insert(
                        ApprovalKey {
                            locale: unescape_field(fields[2]),
                            relative_path: path_from_field(fields[3]),
                            entry_key: EntryKey::parse(&unescape_field(fields[4])),
                        },
                        ApprovalRecord {
                            target_hash,
                            source_hash,
                        },
                    );
                }
                Some("U") if fields.len() == 6 => {
                    let Some(part) = part_from_label(&unescape_field(fields[5])) else {
                        continue;
                    };
                    store.seeds.insert(SeedKey {
                        locale: unescape_field(fields[2]),
                        relative_path: path_from_field(fields[3]),
                        entry_key: EntryKey::parse(&unescape_field(fields[4])),
                        part,
                    });
                }
                _ => continue,
            }
        }
        store
    }

    /// Write all records atomically. Clears the dirty flag on success.
    pub fn save(&mut self, root: &Path) -> Result<(), ProjectError> {
        let mut out = String::new();
        for (key, record) in &self.approvals {
            out.push_str(&format!(
                "v1\tA\t{}\t{}\t{}\t{:016x}\t{:016x}\n",
                escape_field(&key.locale),
                path_field(&key.relative_path),
                escape_field(&key.entry_key.to_string()),
                record.target_hash,
                record.source_hash,
            ));
        }
        for seed in &self.seeds {
            out.push_str(&format!(
                "v1\tU\t{}\t{}\t{}\t{}\n",
                escape_field(&seed.locale),
                path_field(&seed.relative_path),
                escape_field(&seed.entry_key.to_string()),
                escape_field(&seed.part.label()),
            ));
        }
        atomic_write(&state_path(root), &out)?;
        self.dirty = false;
        Ok(())
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn approval(&self, key: &ApprovalKey) -> Option<&ApprovalRecord> {
        self.approvals.get(key)
    }

    /// Record an approval, returning the previous record (for rollback
    /// when the immediate save fails).
    pub fn set_approval(
        &mut self,
        key: ApprovalKey,
        record: ApprovalRecord,
    ) -> Option<ApprovalRecord> {
        let previous = self.approvals.insert(key, record);
        self.dirty = true;
        previous
    }

    /// Remove an approval, returning the removed record (for rollback).
    /// Removing a non-existent approval is not a change.
    pub fn remove_approval(&mut self, key: &ApprovalKey) -> Option<ApprovalRecord> {
        let previous = self.approvals.remove(key);
        if previous.is_some() {
            self.dirty = true;
        }
        previous
    }

    /// Restore a record after a failed save (undo of set/remove).
    pub(crate) fn restore_approval(&mut self, key: ApprovalKey, record: Option<ApprovalRecord>) {
        match record {
            Some(record) => {
                self.approvals.insert(key, record);
            }
            None => {
                self.approvals.remove(&key);
            }
        }
    }

    /// Restore a previously captured dirty flag (rollback after a failed
    /// immediate save must not lose changes pending from before).
    pub(crate) fn set_dirty(&mut self, dirty: bool) {
        self.dirty = dirty;
    }

    /// Snapshot of all seed records (load-time reconciliation input).
    pub fn seeds(&self) -> &BTreeSet<SeedKey> {
        &self.seeds
    }

    /// Record one untranslated seed. Returns whether it was new.
    pub fn add_seed(&mut self, seed: SeedKey) -> bool {
        if self.seeds.insert(seed) {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Replace all seeds for one (locale, file) with `seeds` — the exact
    /// reconciliation used after catalog edits, which add/remove copied
    /// parts in memory. Marks dirty only when the set actually changes.
    pub fn replace_seeds(
        &mut self,
        locale: &str,
        relative_path: &Path,
        seeds: impl IntoIterator<Item = SeedKey>,
    ) -> bool {
        let new: BTreeSet<SeedKey> = seeds.into_iter().collect();
        let old: BTreeSet<SeedKey> = self
            .seeds
            .iter()
            .filter(|s| s.locale == locale && s.relative_path == relative_path)
            .cloned()
            .collect();
        if old == new {
            return false;
        }
        self.seeds
            .retain(|s| !(s.locale == locale && s.relative_path == relative_path));
        self.seeds.extend(new);
        self.dirty = true;
        true
    }

    /// Keep only the given seeds (load-time cleanup of stale records).
    /// Does not touch the dirty flag: cleanup is reconciled silently and
    /// reaches disk on the next metadata save for any reason.
    pub(crate) fn retain_seeds(&mut self, keep: &BTreeSet<SeedKey>) {
        self.seeds.retain(|seed| keep.contains(seed));
    }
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

    #[test]
    fn stable_hash_is_deterministic_and_content_sensitive() {
        assert_eq!(stable_hash("hello"), stable_hash("hello"));
        assert_ne!(stable_hash("hello"), stable_hash("hellp"));
        assert_ne!(stable_hash(""), stable_hash("hello"));
    }

    #[test]
    fn state_store_roundtrips_and_skips_garbage() {
        let root =
            std::env::temp_dir().join(format!("fluent-editor-meta-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let key = ApprovalKey {
            locale: "fr".to_string(),
            relative_path: PathBuf::from("browser/menu.ftl"),
            entry_key: EntryKey::term("brand-name"),
        };
        let record = ApprovalRecord {
            target_hash: 0x0123_4567_89ab_cdef,
            source_hash: 42,
        };
        let mut store = StateStore::default();
        assert!(store.approval(&key).is_none());
        store.set_approval(key.clone(), record);
        assert!(store.is_dirty());
        store.save(&root).unwrap();
        assert!(!store.is_dirty());

        let loaded = StateStore::load(&root);
        assert_eq!(loaded.approval(&key), Some(&record));

        // Seeds round-trip too, including attribute parts.
        let seed = SeedKey {
            locale: "fr".to_string(),
            relative_path: PathBuf::from("app.ftl"),
            entry_key: EntryKey::message("msg"),
            part: PatternPart::Attribute("title".to_string()),
        };
        let mut with_seed = StateStore::load(&root);
        assert!(with_seed.add_seed(seed.clone()));
        assert!(!with_seed.add_seed(seed.clone()), "duplicate is no change");
        with_seed.save(&root).unwrap();
        let mut loaded = StateStore::load(&root);
        assert!(loaded.seeds().contains(&seed), "{:?}", loaded.seeds());
        // Replacing with the same set is not a change.
        assert!(!loaded.replace_seeds("fr", Path::new("app.ftl"), [seed.clone()]));
        assert!(loaded.replace_seeds("fr", Path::new("app.ftl"), std::iter::empty::<SeedKey>()));
        assert!(loaded.is_dirty());

        // Appending garbage lines must not break loading.
        let path = state_path(&root);
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("garbage line\nv1\tA\tbad\nv9\tA\tfr\tx\ty\tzz\tzz\n");
        std::fs::write(&path, text).unwrap();
        let reloaded = StateStore::load(&root);
        assert_eq!(reloaded.approval(&key), Some(&record));

        let _ = std::fs::remove_dir_all(&root);
    }
}
