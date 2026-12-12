//! Per-project metadata persisted separately from the Fluent catalogs.
//!
//! Everything Fluent Editor needs to remember about a project that is
//! *not* part of the translations themselves lives in a `.fluent-editor`
//! directory at the project root:
//!
//! * `project.meta` — the remembered source locale (`source_locale`), so
//!   reopening a project restores the user's choice instead of guessing.
//! * `state.tsv` — untranslated seed records, one tab-separated record
//!   per line. (Legacy `A` approval lines from older versions are read
//!   once and migrated into the JSON approval files below.)
//!
//! Approval metadata lives **per language and catalog**, next to the
//! catalog it describes: `fr/app.ftl` ↔ `fr/app.approvals.json`. The
//! JSON is deliberately Git-friendly and sync-ready for a future
//! GitHub integration: schema `version`, sorted message-id keys,
//! source/translation content hashes only (no timestamps, no absolute
//! paths, no user names), stable 2-space pretty-printing with a
//! trailing newline, so diffs stay minimal and merges stay trivial.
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
/// File holding untranslated seed records, one per line.
pub const STATE_FILE: &str = "state.tsv";
/// Approval-file suffix: `app.ftl` → `app.approvals.json`.
pub const APPROVALS_SUFFIX: &str = ".approvals.json";
/// Approval JSON schema version written by this build.
pub const APPROVALS_FORMAT_VERSION: u64 = 1;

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

/// Whether the `.fluent-editor` directory itself is a symlink. Such a
/// directory would redirect every metadata read/write outside the
/// project (cloned projects can contain one), so metadata loaders treat
/// it as absent and savers refuse to write through it.
pub(crate) fn metadata_dir_is_symlink(root: &Path) -> bool {
    std::fs::symlink_metadata(metadata_dir(root))
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Read a whole text file with a byte cap, refusing non-regular files
/// (FIFOs/devices would block or stream forever). `None` on any problem,
/// matching the lenient-metadata contract.
pub(crate) fn read_capped_text(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Size cap for metadata JSON/TSV files. Approvals files grow with the
/// catalogs they describe; 16 MiB is generous headroom over any real one.
pub(crate) const MAX_METADATA_BYTES: u64 = 16 * 1024 * 1024;

/// Read the remembered source locale for `root`, if a readable preference
/// file names one. `None` covers: file missing, unreadable, malformed, or
/// no valid `source_locale` line — callers fall back to their heuristic.
pub fn load_saved_source_locale(root: &Path) -> Option<String> {
    if metadata_dir_is_symlink(root) {
        return None;
    }
    let text = read_capped_text(&project_meta_path(root), 1024 * 1024)?;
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
    if metadata_dir_is_symlink(root) {
        return Err(ProjectError::Io {
            path: metadata_dir(root),
            message: "metadata directory is a symlink; refusing to write through it".to_string(),
        });
    }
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
    let parts = entry_parts(entry);
    if parts.len() <= 1 {
        // Single-part framing is unambiguous (fixed "value=" label) and
        // keeping it preserves hashes for the overwhelmingly common case.
        let joined = parts
            .iter()
            .map(|(part, pattern)| format!("{}={}", part.label(), pattern_to_text(pattern)))
            .collect::<Vec<_>>()
            .join("\n");
        return stable_hash(&joined);
    }
    // Multi-part: length-prefix every field so text containing "\n"
    // can never shift a boundary and alias a different part split.
    let mut out = String::new();
    for (part, pattern) in &parts {
        let label = part.label();
        let text = pattern_to_text(pattern);
        out.push_str(&format!(
            "{}:{}={}:{};",
            label.len(),
            label,
            text.len(),
            text
        ));
    }
    stable_hash(&out)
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
    // Order-insensitive: attribute order in the file is formatting, not
    // content — a copied entry must not read as "translated" merely
    // because its attributes were reordered.
    let mut used = vec![false; target_parts.len()];
    source_parts.iter().all(|(sp, s)| {
        let s_text = pattern_to_text(s);
        match target_parts
            .iter()
            .zip(used.iter_mut())
            .find(|((tp, t), u)| !**u && sp == tp && pattern_to_text(t) == s_text)
        {
            Some((_, u)) => {
                *u = true;
                true
            }
            None => false,
        }
    })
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

/// Path of the approvals JSON file sitting next to a catalog file:
/// `app.ftl` → `app.approvals.json` in the same directory.
pub fn approvals_path_for_catalog(catalog_path: &Path) -> PathBuf {
    // Derive from the raw filename bytes instead of the lossy stem:
    // `to_string_lossy` collapses distinct non-UTF-8 names onto one
    // approvals file. An uppercase `.FTL` extension keeps its case in
    // the derived name so `app.ftl` and `app.FTL` (distinct files on
    // Linux) never share an approvals file.
    #[cfg(unix)]
    let name_bytes: Vec<u8> = {
        use std::os::unix::ffi::OsStrExt;
        catalog_path
            .file_name()
            .map(|n| n.as_bytes().to_vec())
            .unwrap_or_else(|| b"catalog.ftl".to_vec())
    };
    #[cfg(not(unix))]
    let name_bytes: Vec<u8> = catalog_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned().into_bytes())
        .unwrap_or_else(|| b"catalog.ftl".to_vec());
    let lower: Vec<u8> = name_bytes.iter().map(|b| b.to_ascii_lowercase()).collect();
    let new_name: Vec<u8> = if lower.ends_with(b".ftl") {
        let base = &name_bytes[..name_bytes.len() - 4];
        let mut out = base.to_vec();
        if &name_bytes[name_bytes.len() - 3..] != b"ftl" {
            // Non-lowercase extension: keep it in the derived name.
            out.push(b'.');
            out.extend_from_slice(&name_bytes[name_bytes.len() - 3..]);
        }
        out.extend_from_slice(APPROVALS_SUFFIX.as_bytes());
        out
    } else {
        let base = match name_bytes.iter().rposition(|b| *b == b'.') {
            Some(dot) if dot > 0 => &name_bytes[..dot],
            _ => &name_bytes[..],
        };
        let mut out = base.to_vec();
        out.extend_from_slice(APPROVALS_SUFFIX.as_bytes());
        out
    };
    #[cfg(unix)]
    let os_name: std::ffi::OsString = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(new_name)
    };
    #[cfg(not(unix))]
    let os_name: std::ffi::OsString = String::from_utf8_lossy(&new_name).into_owned().into();
    catalog_path.with_file_name(os_name)
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Render one catalog's approvals as deterministic, Git-friendly JSON:
/// fixed field order, sorted message-id keys (the map is a
/// `BTreeMap`), 2-space indent, trailing newline.
pub fn render_approvals_json(
    locale: &str,
    catalog_relative_path: &Path,
    source_locale: &str,
    approvals: &BTreeMap<String, ApprovalRecord>,
) -> String {
    let catalog = catalog_relative_path.to_string_lossy().replace('\\', "/");
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"version\": {APPROVALS_FORMAT_VERSION},\n"));
    out.push_str(&format!("  \"locale\": {},\n", json_escape(locale)));
    out.push_str(&format!("  \"catalog\": {},\n", json_escape(&catalog)));
    out.push_str(&format!(
        "  \"source_locale\": {},\n",
        json_escape(source_locale)
    ));
    if approvals.is_empty() {
        out.push_str("  \"approvals\": {}\n");
    } else {
        out.push_str("  \"approvals\": {\n");
        let last = approvals.len() - 1;
        for (index, (id, record)) in approvals.iter().enumerate() {
            out.push_str(&format!("    {}: {{\n", json_escape(id)));
            out.push_str(&format!(
                "      \"source_hash\": \"{:016x}\",\n",
                record.source_hash
            ));
            out.push_str(&format!(
                "      \"translation_hash\": \"{:016x}\"\n",
                record.target_hash
            ));
            out.push_str(if index == last { "    }\n" } else { "    },\n" });
        }
        out.push_str("  }\n");
    }
    out.push_str("}\n");
    out
}

/// Minimal JSON value (parser below). Hand-rolled: the editor has no
/// serde dependency, and approval files are small and single-schema.
#[derive(Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> Option<JsonValue> {
        // The parser (and JsonValue drop) recurse per nesting level; an
        // adversarial approvals file must fail closed long before the
        // stack does.
        if depth > 100 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            '{' => self.parse_object(depth),
            '[' => self.parse_array(depth),
            '"' => self.parse_string().map(JsonValue::String),
            't' => self.parse_literal("true", JsonValue::Bool(true)),
            'f' => self.parse_literal("false", JsonValue::Bool(false)),
            'n' => self.parse_literal("null", JsonValue::Null),
            '-' | '0'..='9' => self.parse_number(),
            _ => None,
        }
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Option<JsonValue> {
        for expected in literal.chars() {
            if self.peek() != Some(expected) {
                return None;
            }
            self.pos += 1;
        }
        Some(value)
    }

    fn parse_number(&mut self) -> Option<JsonValue> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        let mut saw_digit = false;
        while matches!(self.peek(), Some('0'..='9' | '.' | 'e' | 'E' | '+' | '-')) {
            saw_digit = saw_digit || self.peek().is_some_and(|c| c.is_ascii_digit());
            self.pos += 1;
        }
        if !saw_digit {
            return None;
        }
        Some(JsonValue::Number(
            self.chars[start..self.pos].iter().collect(),
        ))
    }

    fn parse_hex4(&mut self) -> Option<u32> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let digit = self.peek()?.to_digit(16)?;
            value = value * 16 + digit;
            self.pos += 1;
        }
        Some(value)
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek() != Some('"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let ch = self.peek()?;
            self.pos += 1;
            match ch {
                '"' => return Some(out),
                '\\' => {
                    let esc = self.peek()?;
                    self.pos += 1;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let first = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&first) {
                                // High surrogate: expect \uXXXX low part.
                                if self.peek() != Some('\\') {
                                    return None;
                                }
                                self.pos += 1;
                                if self.peek() != Some('u') {
                                    return None;
                                }
                                self.pos += 1;
                                let second = self.parse_hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return None;
                                }
                                let combined =
                                    0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
                                out.push(char::from_u32(combined)?);
                            } else {
                                out.push(char::from_u32(first)?);
                            }
                        }
                        _ => return None,
                    }
                }
                c if (c as u32) < 0x20 => return None,
                c => out.push(c),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<JsonValue> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Some(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(':') {
                return None;
            }
            self.pos += 1;
            let value = self.parse_value(depth + 1)?;
            entries.push((key, value));
            self.skip_ws();
            match self.peek()? {
                ',' => self.pos += 1,
                '}' => {
                    self.pos += 1;
                    return Some(JsonValue::Object(entries));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<JsonValue> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.peek()? {
                ',' => self.pos += 1,
                ']' => {
                    self.pos += 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }
}

fn json_object_get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// Parse an approvals JSON document into message-id → record. Lenient
/// by contract: malformed documents, unknown future schema versions,
/// and individual malformed entries yield no (or fewer) records rather
/// than an error — approval metadata must never make a project
/// unopenable. Hand-edited whitespace/key order is accepted.
pub fn parse_approvals_json(text: &str) -> BTreeMap<String, ApprovalRecord> {
    let mut out = BTreeMap::new();
    let mut parser = JsonParser::new(text);
    let Some(value) = parser.parse_value(0) else {
        return out;
    };
    parser.skip_ws();
    if parser.pos != parser.chars.len() {
        // Trailing content after the document: not our file format.
        return out;
    }
    let JsonValue::Object(top) = &value else {
        return out;
    };
    // Duplicated header keys are ambiguous — refuse the document rather
    // than guessing which occurrence wins.
    for key in ["version", "approvals"] {
        if top.iter().filter(|(k, _)| k == key).count() > 1 {
            return out;
        }
    }
    // A numeric version 1 is required; a missing or non-numeric version
    // used to slip past the gate entirely.
    match json_object_get(&value, "version") {
        Some(JsonValue::Number(version))
            if version.parse::<u64>().ok() == Some(APPROVALS_FORMAT_VERSION) => {}
        _ => return out,
    }
    let Some(JsonValue::Object(entries)) = json_object_get(&value, "approvals") else {
        return out;
    };
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (id, record) in entries {
        if !seen.insert(id.as_str()) {
            continue;
        }
        let (Some(JsonValue::String(source)), Some(JsonValue::String(translation))) = (
            json_object_get(record, "source_hash"),
            json_object_get(record, "translation_hash"),
        ) else {
            continue;
        };
        let (Ok(source_hash), Ok(target_hash)) = (
            u64::from_str_radix(source, 16),
            u64::from_str_radix(translation, 16),
        ) else {
            continue;
        };
        out.insert(
            id.clone(),
            ApprovalRecord {
                target_hash,
                source_hash,
            },
        );
    }
    out
}

/// Like [`parse_approvals_json`], but additionally rejects the document
/// when its written `locale`/`catalog` header names a different catalog
/// than the one being loaded — an approvals file copied from another
/// locale must not silently apply here.
pub fn parse_approvals_json_for(
    text: &str,
    locale: &str,
    catalog_relative_path: &Path,
) -> BTreeMap<String, ApprovalRecord> {
    let mut parser = JsonParser::new(text);
    let Some(value) = parser.parse_value(0) else {
        return BTreeMap::new();
    };
    if let Some(JsonValue::String(l)) = json_object_get(&value, "locale")
        && l != locale
    {
        return BTreeMap::new();
    }
    let expected_catalog = catalog_relative_path.to_string_lossy().replace('\\', "/");
    if let Some(JsonValue::String(c)) = json_object_get(&value, "catalog")
        && c != &expected_catalog
    {
        return BTreeMap::new();
    }
    parse_approvals_json(text)
}

/// Load approvals for one catalog from its sibling JSON file
/// (missing/malformed file → empty).
pub fn load_approvals_for(catalog_path: &Path) -> BTreeMap<String, ApprovalRecord> {
    match read_capped_text(
        &approvals_path_for_catalog(catalog_path),
        MAX_METADATA_BYTES,
    ) {
        Some(text) => parse_approvals_json(&text),
        None => BTreeMap::new(),
    }
}

/// Load approvals for one catalog, rejecting a file whose header names
/// a different locale/catalog (see [`parse_approvals_json_for`]).
pub fn load_approvals_for_checked(
    catalog_path: &Path,
    locale: &str,
    catalog_relative_path: &Path,
) -> BTreeMap<String, ApprovalRecord> {
    match read_capped_text(
        &approvals_path_for_catalog(catalog_path),
        MAX_METADATA_BYTES,
    ) {
        Some(text) => parse_approvals_json_for(&text, locale, catalog_relative_path),
        None => BTreeMap::new(),
    }
}

/// Write approvals for one catalog atomically. An empty approval set
/// removes the file instead of leaving an empty JSON husk behind, so
/// revoking the last approval is a clean deletion in Git.
pub fn save_approvals_for(
    catalog_path: &Path,
    locale: &str,
    catalog_relative_path: &Path,
    source_locale: &str,
    approvals: &BTreeMap<String, ApprovalRecord>,
) -> Result<(), ProjectError> {
    let path = approvals_path_for_catalog(catalog_path);
    if approvals.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                return Err(crate::project::ProjectError::Io {
                    path,
                    message: err.to_string(),
                });
            }
        }
    }
    let text = render_approvals_json(locale, catalog_relative_path, source_locale, approvals);
    atomic_write(&path, &text)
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

/// Untranslated seed records for a project, persisted in `state.tsv`.
///
/// On-disk format, one record per line, tab-separated, fields escaped
/// with [`escape_field`]:
///
/// ```text
/// v1<TAB>U<TAB>{locale}<TAB>{relative/path.ftl}<TAB>{entry-key}<TAB>{part-label}
/// ```
///
/// Loading is lenient: a missing file means no records, and malformed
/// lines are skipped, so hand-edited or partially written metadata can
/// never make a project unopenable.
///
/// Legacy `A` approval lines (pre-JSON storage) are parsed into
/// `legacy_approvals` at load and drained via
/// [`StateStore::take_legacy_approvals`] for one-time migration into
/// the per-catalog JSON files; `save` never writes them back.
#[derive(Clone, Debug, Default)]
pub struct StateStore {
    seeds: BTreeSet<SeedKey>,
    /// Source-part text hash at seed-creation time (`stable_hash` of the
    /// canonical source pattern text), keyed by seed. Lets a seed stay
    /// honored after the source text itself moves — without it, a stale
    /// copy would be pruned on reopen and count as translated.
    seed_source_hashes: BTreeMap<SeedKey, u64>,
    legacy_approvals: BTreeMap<ApprovalKey, ApprovalRecord>,
    dirty: bool,
    /// Hash of `state.tsv` as loaded (`None` = absent/unreadable then).
    /// `save` refuses to overwrite when the file changed underneath us.
    loaded_hash: Option<u64>,
}

impl StateStore {
    /// Load records for the project rooted at `root` (empty if none).
    pub fn load(root: &Path) -> Self {
        let mut store = Self::default();
        if metadata_dir_is_symlink(root) {
            return store;
        }
        let Some(text) = read_capped_text(&state_path(root), MAX_METADATA_BYTES) else {
            return store;
        };
        store.loaded_hash = Some(stable_hash(&text));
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
                    store.legacy_approvals.insert(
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
                Some("U") if fields.len() == 6 || fields.len() == 7 => {
                    let Some(part) = part_from_label(&unescape_field(fields[5])) else {
                        continue;
                    };
                    let seed = SeedKey {
                        locale: unescape_field(fields[2]),
                        relative_path: path_from_field(fields[3]),
                        entry_key: EntryKey::parse(&unescape_field(fields[4])),
                        part,
                    };
                    store.seeds.insert(seed.clone());
                    // Optional 7th field: source-part hash at seed time.
                    if let Some(hash_field) = fields.get(6)
                        && let Ok(hash) = u64::from_str_radix(hash_field, 16)
                    {
                        store.seed_source_hashes.insert(seed, hash);
                    }
                }
                _ => continue,
            }
        }
        store
    }

    /// Write all seed records atomically (legacy approval lines are
    /// never written back — approvals live in JSON now). Clears the
    /// dirty flag on success. Refuses when `state.tsv` changed on disk
    /// since load, instead of silently overwriting the other writer.
    pub fn save(&mut self, root: &Path) -> Result<(), ProjectError> {
        if metadata_dir_is_symlink(root) {
            return Err(ProjectError::Io {
                path: metadata_dir(root),
                message: "metadata directory is a symlink; refusing to write through it"
                    .to_string(),
            });
        }
        let path = state_path(root);
        let exists_now = std::fs::symlink_metadata(&path).is_ok();
        let current_hash = read_capped_text(&path, MAX_METADATA_BYTES).map(|t| stable_hash(&t));
        // Unchanged means: still absent when absent at load, or the same
        // readable hash as loaded. Anything else — created, deleted,
        // edited, or grown past the readable cap — is a conflict.
        let unchanged = match (exists_now, current_hash, self.loaded_hash) {
            (false, _, None) => true,
            (true, Some(cur), Some(loaded)) => cur == loaded,
            _ => false,
        };
        if !unchanged {
            return Err(ProjectError::Conflict(path));
        }
        let mut out = String::new();
        for seed in &self.seeds {
            out.push_str(&format!(
                "v1\tU\t{}\t{}\t{}\t{}",
                escape_field(&seed.locale),
                path_field(&seed.relative_path),
                escape_field(&seed.entry_key.to_string()),
                escape_field(&seed.part.label()),
            ));
            if let Some(hash) = self.seed_source_hashes.get(seed) {
                out.push_str(&format!("\t{hash:016x}"));
            }
            out.push('\n');
        }
        atomic_write(&path, &out)?;
        self.loaded_hash = Some(stable_hash(&out));
        self.dirty = false;
        Ok(())
    }

    /// Record the source-part hash for a seed (see the field docs).
    pub fn set_seed_source_hash(&mut self, seed: &SeedKey, hash: u64) {
        self.seed_source_hashes.insert(seed.clone(), hash);
    }

    /// Source-part hash recorded for a seed (`0` = unknown/legacy).
    pub fn seed_source_hash(&self, seed: &SeedKey) -> u64 {
        self.seed_source_hashes.get(seed).copied().unwrap_or(0)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Drain legacy TSV approval records parsed at load, for one-time
    /// migration into per-catalog JSON files (JSON wins on conflicts —
    /// see `Project::open`). Empty for projects without legacy data.
    pub fn take_legacy_approvals(&mut self) -> BTreeMap<ApprovalKey, ApprovalRecord> {
        std::mem::take(&mut self.legacy_approvals)
    }

    /// Restore a previously captured dirty flag (rollback after a failed
    /// save must not lose changes pending from before).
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
        self.seed_source_hashes.retain(|seed, _| {
            !(seed.locale == locale && seed.relative_path == relative_path) || new.contains(seed)
        });
        self.seeds.extend(new);
        self.dirty = true;
        true
    }

    /// Keep only the given seeds (load-time cleanup of stale records).
    /// Does not touch the dirty flag: cleanup is reconciled silently and
    /// reaches disk on the next metadata save for any reason.
    pub(crate) fn retain_seeds(&mut self, keep: &BTreeSet<SeedKey>) {
        self.seeds.retain(|seed| keep.contains(seed));
        self.seed_source_hashes
            .retain(|seed, _| keep.contains(seed));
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
    fn state_store_roundtrips_seeds_and_drains_legacy_approvals() {
        let root =
            std::env::temp_dir().join(format!("fluent-editor-meta-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // Seeds round-trip, including attribute parts.
        let seed = SeedKey {
            locale: "fr".to_string(),
            relative_path: PathBuf::from("app.ftl"),
            entry_key: EntryKey::message("msg"),
            part: PatternPart::Attribute("title".to_string()),
        };
        let mut store = StateStore::default();
        assert!(store.add_seed(seed.clone()));
        assert!(!store.add_seed(seed.clone()), "duplicate is no change");
        assert!(store.is_dirty());
        store.save(&root).unwrap();
        assert!(!store.is_dirty());

        let mut loaded = StateStore::load(&root);
        assert!(loaded.seeds().contains(&seed), "{:?}", loaded.seeds());
        assert!(loaded.take_legacy_approvals().is_empty());
        // Replacing with the same set is not a change.
        assert!(!loaded.replace_seeds("fr", Path::new("app.ftl"), [seed.clone()]));
        assert!(loaded.replace_seeds("fr", Path::new("app.ftl"), std::iter::empty::<SeedKey>()));
        assert!(loaded.is_dirty());

        // Legacy A lines are drained for migration; garbage is skipped;
        // the next save writes seeds only (no A lines ever again).
        let path = state_path(&root);
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(
            "v1\tA\tfr\tbrowser/menu.ftl\t-brand-name\t0123456789abcdef\t000000000000002a\n",
        );
        text.push_str("garbage line\nv1\tA\tbad\nv9\tA\tfr\tx\ty\tzz\tzz\n");
        std::fs::write(&path, &text).unwrap();
        let mut migrated = StateStore::load(&root);
        let legacy = migrated.take_legacy_approvals();
        assert_eq!(legacy.len(), 1, "{legacy:?}");
        let record = legacy.values().next().unwrap();
        assert_eq!(record.target_hash, 0x0123_4567_89ab_cdef);
        assert_eq!(record.source_hash, 42);
        migrated.save(&root).unwrap();
        let rewritten = std::fs::read_to_string(&path).unwrap();
        assert!(!rewritten.contains("\tA\t"), "{rewritten}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn approvals_json_roundtrips_and_is_deterministic() {
        let mut approvals = BTreeMap::new();
        approvals.insert(
            "welcome-user".to_string(),
            ApprovalRecord {
                target_hash: 0x0123_4567_89ab_cdef,
                source_hash: 42,
            },
        );
        approvals.insert(
            "-brand-name".to_string(),
            ApprovalRecord {
                target_hash: 7,
                source_hash: 7,
            },
        );
        let text = render_approvals_json("fr", Path::new("browser/menu.ftl"), "en-US", &approvals);
        // Sorted keys, stable header fields, trailing newline.
        assert!(text.ends_with("}\n"));
        assert!(
            text.find("-brand-name").unwrap() < text.find("welcome-user").unwrap(),
            "{text}"
        );
        assert!(text.contains("\"catalog\": \"browser/menu.ftl\""), "{text}");
        assert!(
            text.contains("\"translation_hash\": \"0123456789abcdef\""),
            "{text}"
        );
        assert!(
            text.contains("\"source_hash\": \"000000000000002a\""),
            "{text}"
        );
        assert_eq!(parse_approvals_json(&text), approvals);

        // Rendering twice is byte-identical (Git-friendly determinism).
        let again = render_approvals_json("fr", Path::new("browser/menu.ftl"), "en-US", &approvals);
        assert_eq!(text, again);
    }

    #[test]
    fn approvals_json_parsing_is_lenient() {
        assert!(parse_approvals_json("not json at all").is_empty());
        assert!(parse_approvals_json("").is_empty());
        assert!(parse_approvals_json("{}").is_empty());
        assert!(parse_approvals_json("[]").is_empty());
        // Unknown future schema version: ignored, never misread.
        let future = "{\"version\": 99, \"approvals\": {\"x\": \
                      {\"source_hash\": \"1\", \"translation_hash\": \"2\"}}}";
        assert!(parse_approvals_json(future).is_empty());
        // Malformed entries are skipped individually.
        let mixed = "{\"version\": 1, \"approvals\": {\"good\": \
                     {\"source_hash\": \"0001\", \"translation_hash\": \"0002\"}, \
                     \"bad\": {\"source_hash\": \"zz\"}}}";
        let parsed = parse_approvals_json(mixed);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed["good"].target_hash, 2);
        // Hand-edited whitespace and escapes are accepted.
        let escaped = "{ \"version\" : 1 , \"approvals\" : { \"a\\u002db\" : \
                       { \"source_hash\" : \"a\" , \"translation_hash\" : \"b\" } } }";
        let parsed = parse_approvals_json(escaped);
        assert!(parsed.contains_key("a-b"), "{parsed:?}");
    }

    #[test]
    fn approvals_path_sits_next_to_catalog() {
        assert_eq!(
            approvals_path_for_catalog(Path::new("locales/fr/app.ftl")),
            PathBuf::from("locales/fr/app.approvals.json")
        );
        assert_eq!(
            approvals_path_for_catalog(Path::new("locales/fr/browser/menu.ftl")),
            PathBuf::from("locales/fr/browser/menu.approvals.json")
        );
        // Uppercase-extension catalogs must not share the lowercase
        // file on case-sensitive filesystems.
        assert_eq!(
            approvals_path_for_catalog(Path::new("locales/fr/app.FTL")),
            PathBuf::from("locales/fr/app.FTL.approvals.json")
        );
    }

    #[test]
    fn deeply_nested_approvals_json_is_rejected_not_crash() {
        let depth = 100_000;
        let mut text = String::from("{\"version\":1,\"approvals\":{\"x\":");
        text.push_str(&"[".repeat(depth));
        text.push_str(&"]".repeat(depth));
        text.push_str("}}");
        assert!(parse_approvals_json(&text).is_empty());
    }

    #[test]
    fn approvals_json_requires_numeric_version_and_no_trailing_content() {
        let rec = "{\"source_hash\":\"1\",\"translation_hash\":\"2\"}";
        let doc =
            |version: &str| format!("{{\"version\":{version},\"approvals\":{{\"x\":{rec}}}}}");
        assert_eq!(parse_approvals_json(&doc("1")).len(), 1);
        // String version used to bypass the gate.
        assert!(parse_approvals_json(&doc("\"1\"")).is_empty());
        // Missing version is not version 1.
        let missing = format!("{{\"approvals\":{{\"x\":{rec}}}}}");
        assert!(parse_approvals_json(&missing).is_empty());
        // Trailing junk after the document.
        assert!(parse_approvals_json(&format!("{} garbage", doc("1"))).is_empty());
        // Duplicate approval id: first occurrence wins.
        let dup = format!(
            "{{\"version\":1,\"approvals\":{{\"x\":{rec},\"x\":{{\"source_hash\":\"9\",\"translation_hash\":\"9\"}}}}}}"
        );
        let parsed = parse_approvals_json(&dup);
        assert_eq!(parsed["x"].source_hash, 1);
    }

    #[test]
    fn approvals_header_mismatch_is_rejected() {
        let mut approvals = BTreeMap::new();
        approvals.insert(
            "x".to_string(),
            ApprovalRecord {
                target_hash: 1,
                source_hash: 2,
            },
        );
        let text = render_approvals_json("fr", Path::new("app.ftl"), "en-US", &approvals);
        assert_eq!(
            parse_approvals_json_for(&text, "fr", Path::new("app.ftl")),
            approvals
        );
        assert!(parse_approvals_json_for(&text, "de", Path::new("app.ftl")).is_empty());
        assert!(parse_approvals_json_for(&text, "fr", Path::new("menu.ftl")).is_empty());
    }

    #[test]
    fn state_save_refuses_external_change() {
        let root = std::env::temp_dir().join(format!(
            "fluent-editor-meta-conflict-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut store = StateStore::default();
        store.save(&root).unwrap();
        let mut loaded = StateStore::load(&root);
        // External writer changes the file after load.
        std::fs::write(state_path(&root), "v1\tU\tfr\tapp.ftl\tx\tvalue\n").unwrap();
        assert!(matches!(
            loaded.save(&root),
            Err(crate::project::ProjectError::Conflict(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_source_hash_roundtrips() {
        let root = std::env::temp_dir().join(format!(
            "fluent-editor-meta-seedhash-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let seed = SeedKey {
            locale: "fr".to_string(),
            relative_path: PathBuf::from("app.ftl"),
            entry_key: EntryKey::message("msg"),
            part: PatternPart::Value,
        };
        let mut store = StateStore::default();
        store.add_seed(seed.clone());
        store.set_seed_source_hash(&seed, 0x0123_4567_89ab_cdef);
        store.save(&root).unwrap();
        let loaded = StateStore::load(&root);
        assert_eq!(loaded.seed_source_hash(&seed), 0x0123_4567_89ab_cdef);
        let _ = std::fs::remove_dir_all(&root);
    }
}
