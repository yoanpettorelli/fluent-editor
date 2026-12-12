//! Owned model for a parsed `.ftl` catalog file.
//!
//! A [`CatalogFile`] keeps three views of the same file:
//!
//! * the parsed [`ast::Resource`] (the working model the editor mutates),
//! * the original text as loaded from disk (`original_text`), and
//! * the set of entry keys modified since loading (`modified`).
//!
//! Saving renders surgical edits into `original_text` (see `render.rs`)
//! instead of re-serializing the whole AST. That is deliberate:
//! `fluent_syntax::serializer` normalizes all formatting and silently
//! drops `Junk` entries, so a whole-file rewrite would lose invalid
//! sections and produce noisy diffs. Surgical rendering preserves every
//! untouched byte — comments, junk, spacing — and is verified by
//! re-parsing before anything is written.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::PathBuf;

use fluent_syntax::{ast, serializer};

pub type AstResource = ast::Resource<String>;
pub type AstEntry = ast::Entry<String>;
pub type AstPattern = ast::Pattern<String>;

const WRAP_ID: &str = "tmpkey";

/// Whether an entry is a regular message or a term (`-term`).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum EntryKind {
    Message,
    Term,
}

/// Unique identity of an entry inside one file: its identifier plus kind.
/// Terms are keyed with their leading dash in display form.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EntryKey {
    pub id: String,
    pub kind: EntryKind,
}

impl EntryKey {
    pub fn message(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: EntryKind::Message,
        }
    }

    pub fn term(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: EntryKind::Term,
        }
    }

    pub fn is_term(&self) -> bool {
        matches!(self.kind, EntryKind::Term)
    }

    /// Parse a display key such as `welcome` or `-brand-name`.
    pub fn parse(display: &str) -> Self {
        match display.strip_prefix('-') {
            Some(rest) => Self::term(rest.to_string()),
            None => Self::message(display.to_string()),
        }
    }
}

impl fmt::Display for EntryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_term() {
            write!(f, "-{}", self.id)
        } else {
            write!(f, "{}", self.id)
        }
    }
}

/// One editable part of an entry: the value itself or a named attribute.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum PatternPart {
    Value,
    Attribute(String),
}

impl PatternPart {
    /// Short label used in validation messages, e.g. `(value)` or `.title`.
    pub fn label(&self) -> String {
        match self {
            PatternPart::Value => "value".to_string(),
            PatternPart::Attribute(name) => format!(".{name}"),
        }
    }
}

impl fmt::Display for PatternPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PatternPart::Value => write!(f, "value"),
            PatternPart::Attribute(name) => write!(f, ".{name}"),
        }
    }
}

/// A parser diagnostic with 1-based line/column (byte range kept for tooling).
#[derive(Clone, Debug)]
pub struct ParseDiagnostic {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

/// Identity + borrowed entry yielded by [`CatalogFile::entries`].
pub struct EntryRef<'a> {
    pub key: EntryKey,
    pub entry: &'a AstEntry,
}

/// Whether `entry` is the message/term `key`, without allocating an
/// `EntryKey` (callers scan whole files per entry; cloning the id string
/// per candidate made that needlessly expensive).
fn entry_matches_key(entry: &AstEntry, key: &EntryKey) -> bool {
    match (entry, key.kind) {
        (ast::Entry::Message(m), EntryKind::Message) => m.id.name == key.id,
        (ast::Entry::Term(t), EntryKind::Term) => t.id.name == key.id,
        _ => false,
    }
}

/// Key of a message/term entry, or `None` for comments and junk.
pub fn entry_key(entry: &AstEntry) -> Option<EntryKey> {
    match entry {
        ast::Entry::Message(m) => Some(EntryKey::message(m.id.name.clone())),
        ast::Entry::Term(t) => Some(EntryKey::term(t.id.name.clone())),
        _ => None,
    }
}

/// Comment lines of a message/term joined by newlines, if any.
pub fn entry_comment(entry: &AstEntry) -> Option<String> {
    let comment = match entry {
        ast::Entry::Message(m) => m.comment.as_ref(),
        ast::Entry::Term(t) => t.comment.as_ref(),
        _ => None,
    };
    comment.map(|c| c.content.join("\n"))
}

/// All patterns of an entry in source order: value (if any), then attributes.
pub fn entry_parts(entry: &AstEntry) -> Vec<(PatternPart, &AstPattern)> {
    let mut parts = Vec::new();
    match entry {
        ast::Entry::Message(m) => {
            if let Some(value) = &m.value {
                parts.push((PatternPart::Value, value));
            }
            for attr in &m.attributes {
                parts.push((PatternPart::Attribute(attr.id.name.clone()), &attr.value));
            }
        }
        ast::Entry::Term(t) => {
            parts.push((PatternPart::Value, &t.value));
            for attr in &t.attributes {
                parts.push((PatternPart::Attribute(attr.id.name.clone()), &attr.value));
            }
        }
        _ => {}
    }
    parts
}

pub fn pattern_is_empty(pattern: &AstPattern) -> bool {
    pattern.elements.iter().all(|el| match el {
        ast::PatternElement::TextElement { value } => value.trim().is_empty(),
        ast::PatternElement::Placeable { .. } => false,
    })
}

pub fn entry_all_empty(entry: &AstEntry) -> bool {
    let parts = entry_parts(entry);
    parts.iter().all(|(_, p)| pattern_is_empty(p))
}

/// Hash of file contents used for external-modification conflict detection.
/// Uses the stable FNV-1a hash (never `DefaultHasher`, whose output std
/// does not guarantee across versions) so the contract is explicit.
pub fn hash_text(text: &str) -> u64 {
    crate::metadata::stable_hash(text)
}

/// Maximum placeable/select nesting accepted anywhere. Recursive parsing,
/// validation, serialization, and AST drop all recurse over pattern
/// nesting, so deeper input is rejected before it reaches them (a stack
/// overflow there is an uncatchable process abort, not a panic).
pub(crate) const MAX_PATTERN_DEPTH: usize = 128;

/// Deepest `{`/`}` nesting in `text`, ignoring braces inside string
/// literals within placeables. Approximate by design: it only has to
/// bound recursion before the real parser runs.
pub(crate) fn max_brace_depth(text: &str) -> usize {
    let mut depth = 0usize;
    let mut max = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_string => escaped = true,
            '"' if depth > 0 => in_string = !in_string,
            '{' if !in_string => {
                depth += 1;
                max = max.max(depth);
            }
            '}' if !in_string => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// True when the error position is the 4th `#` of a `####` resource-comment
/// line. fluent-syntax 0.12's full parser expects the space after the 3rd
/// `#`, so standard `####` headers (common in real catalogs) are reported
/// as errors and bagged as `Junk`. Those are not real problems: the header
/// is normalized to a `ResourceComment` entry and the diagnostic dropped.
/// Surgical saving still preserves the original `####` lines verbatim;
/// only canonical serialization of brand-new files rewrites them as `###`.
fn is_resource_comment_error(text: &str, pos: usize) -> bool {
    let Some(prefix) = text.get(..pos.min(text.len())) else {
        return false;
    };
    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    pos == line_start + 3 && text[line_start..].starts_with("####")
}

fn resource_comment_lines(content: &str) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with("####") {
            return None;
        }
        let text = line.trim_start_matches('#');
        lines.push(text.strip_prefix(' ').unwrap_or(text).to_string());
    }
    if lines.is_empty() { None } else { Some(lines) }
}

/// Parse FTL text, normalizing `####` resource headers (see above) into
/// `ResourceComment` entries and dropping their spurious diagnostics.
pub(crate) fn parse_ftl(text: &str) -> (AstResource, Vec<ParseDiagnostic>) {
    if max_brace_depth(text) > MAX_PATTERN_DEPTH {
        // Fail closed without recursing: keep the whole text as Junk so
        // surgical rendering still preserves it byte-for-byte.
        return (
            AstResource {
                body: vec![ast::Entry::Junk {
                    content: text.to_string(),
                }],
            },
            vec![ParseDiagnostic {
                message: format!(
                    "pattern nesting exceeds {MAX_PATTERN_DEPTH} levels; file treated as invalid"
                ),
                line: 1,
                column: 1,
            }],
        );
    }
    let (mut resource, raw_errors) = match fluent_syntax::parser::parse(text.to_string()) {
        Ok(resource) => (resource, Vec::new()),
        Err(pair) => pair,
    };
    // Line-start offsets computed once; the column counter advances
    // incrementally between errors (errors arrive in file order), so
    // diagnostics stay O(n) instead of O(errors × filesize).
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut errors = Vec::new();
    let mut cache_pos = 0usize;
    let mut cache_col = 1usize;
    for e in &raw_errors {
        if is_resource_comment_error(text, e.pos.start) {
            continue;
        }
        let pos = e.pos.start.min(text.len());
        let line_idx = match line_starts.binary_search(&pos) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = line_starts[line_idx];
        if pos < cache_pos || line_start > cache_pos {
            cache_pos = line_start;
            cache_col = 1;
        }
        if let Some(slice) = text.get(cache_pos..pos) {
            cache_col += slice.chars().count();
            cache_pos = pos;
        }
        errors.push(ParseDiagnostic {
            message: e.kind.to_string(),
            line: line_idx + 1,
            column: cache_col,
        });
    }
    for entry in &mut resource.body {
        if let ast::Entry::Junk { content } = entry
            && let Some(lines) = resource_comment_lines(content)
        {
            *entry = ast::Entry::ResourceComment(ast::Comment { content: lines });
        }
    }
    (resource, errors)
}

/// Render a pattern as editable source text (the form shown in the editor).
///
/// Goes through a one-message resource so the canonical serializer handles
/// indentation of continuation lines and select expressions; the synthetic
/// `tmpkey = ` prefix is then stripped and continuation indent removed.
pub fn pattern_to_text(pattern: &AstPattern) -> String {
    if pattern_is_empty(pattern) {
        return String::new();
    }
    let resource: AstResource = AstResource {
        body: vec![ast::Entry::Message(ast::Message {
            id: ast::Identifier {
                name: WRAP_ID.to_string(),
            },
            value: Some(pattern.clone()),
            attributes: Vec::new(),
            comment: None,
        })],
    };
    let serialized = serializer::serialize(&resource);
    let mut lines: Vec<String> = Vec::new();
    for (index, line) in serialized.lines().enumerate() {
        if index == 0 {
            // `tmpkey = first line…` or `tmpkey =` with the pattern indented below.
            let after_eq = line.strip_prefix(WRAP_ID).unwrap_or(line);
            let after_eq = after_eq.strip_prefix(" =").unwrap_or(after_eq);
            let first = after_eq.strip_prefix(' ').unwrap_or(after_eq);
            if !first.is_empty() {
                lines.push(first.to_string());
            }
        } else {
            // Continuation lines carry one extra 4-space indent level.
            lines.push(line.strip_prefix("    ").unwrap_or(line).to_string());
        }
    }
    lines.join("\n")
}

/// Parse editable pattern text back into a [`AstPattern`].
///
/// The text is wrapped as the value of a synthetic message; continuation
/// lines are indented by four spaces so hand-written select expressions
/// (variants at column 0) parse correctly. Empty text yields an empty
/// pattern. On failure the first parser error is returned as a message.
pub fn text_to_pattern(text: &str) -> Result<AstPattern, String> {
    let text = text.trim_start_matches(['\n', '\r']);
    if text.trim().is_empty() {
        return Ok(AstPattern {
            elements: Vec::new(),
        });
    }
    if max_brace_depth(text) > MAX_PATTERN_DEPTH {
        return Err(format!(
            "pattern nesting exceeds {MAX_PATTERN_DEPTH} levels"
        ));
    }
    let mut source = String::from(WRAP_ID);
    source.push_str(" = ");
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            source.push_str("    ");
        }
        source.push_str(line);
        source.push('\n');
    }
    match fluent_syntax::parser::parse(source) {
        Ok(resource) => match resource.body.as_slice() {
            [ast::Entry::Message(message)] => {
                if !message.attributes.is_empty() {
                    // A line like `.title = …` inside the edited text was
                    // parsed as an attribute of the synthetic wrapper.
                    // Returning only the value would silently delete that
                    // line from the user's edit — refuse instead.
                    return Err("Lines that look like attribute definitions (.name = …) \
                         are not part of a pattern."
                        .to_string());
                }
                match &message.value {
                    Some(value) => Ok(value.clone()),
                    None => Err("Expected a pattern, found only attributes.".to_string()),
                }
            }
            _ => Err("Could not parse the pattern.".to_string()),
        },
        Err((_, errors)) => Err(errors
            .first()
            .map(|e| e.kind.to_string())
            .unwrap_or_else(|| "Invalid Fluent syntax.".to_string())),
    }
}

/// Serialize a single entry (used for surgical replacement/insertion blocks).
/// With `include_comment == false` the entry's own comment lines are left out
/// because they already exist in the file and are preserved untouched.
pub fn serialize_entry(entry: &AstEntry, include_comment: bool) -> Vec<String> {
    let mut entry = entry.clone();
    if !include_comment {
        match &mut entry {
            ast::Entry::Message(m) => m.comment = None,
            ast::Entry::Term(t) => t.comment = None,
            _ => {}
        }
    }
    let resource: AstResource = AstResource { body: vec![entry] };
    let text = serializer::serialize(&resource);
    text.trim_end_matches('\n')
        .lines()
        .map(str::to_string)
        .collect()
}

/// One `.ftl` file: parsed AST + original text + edit tracking.
#[derive(Clone, Debug)]
pub struct CatalogFile {
    /// Path relative to the locale directory, e.g. `browser/app.ftl`.
    pub relative_path: PathBuf,
    /// Absolute path on disk.
    pub path: PathBuf,
    /// Working AST (mutated by edits, rendered surgically on save).
    pub resource: AstResource,
    /// Parser diagnostics from loading (invalid sections became `Junk`).
    pub parse_errors: Vec<ParseDiagnostic>,
    /// Text exactly as loaded from disk; empty for files not yet written.
    pub original_text: String,
    /// Whether the file existed on disk when loaded.
    pub existed_on_disk: bool,
    /// Whether the loaded/written text carried a UTF-8 BOM. The BOM is
    /// stripped from `original_text` (the segmenter cannot see it) but
    /// re-emitted by the renderer and included in `on_disk_hash`.
    pub had_bom: bool,
    /// Content hash at load time (of the raw text, BOM included), for
    /// conflict detection before saving.
    pub on_disk_hash: Option<u64>,
    /// Per-entry comment contents at load time, in entry order (with
    /// duplicates). Lets the renderer tell an AST comment the user/merge
    /// actually changed from one it must leave as raw lines.
    loaded_comments: Vec<(EntryKey, Option<String>)>,
    /// Keys of entries present at load time, in file order.
    loaded_keys: Vec<EntryKey>,
    /// Entry keys changed (edited, inserted or deleted) since load.
    modified: BTreeSet<EntryKey>,
    /// (entry, part) pairs whose text is still an untranslated copy of the
    /// source. Populated when a file/sync copies source text into a target
    /// locale; cleared as soon as the translator edits that part.
    copied: BTreeSet<(EntryKey, PatternPart)>,
}

impl CatalogFile {
    /// Parse `text` (already read from `path`) into a catalog file.
    pub fn parse_text(relative_path: PathBuf, path: PathBuf, text: &str) -> Self {
        let raw = text;
        let had_bom = raw.starts_with('\u{feff}');
        let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let (resource, errors) = parse_ftl(text);
        let loaded_keys: Vec<EntryKey> = resource.body.iter().filter_map(entry_key).collect();
        let loaded_comments: Vec<(EntryKey, Option<String>)> = resource
            .body
            .iter()
            .filter_map(|e| entry_key(e).map(|k| (k, entry_comment(e))))
            .collect();
        Self {
            relative_path,
            path,
            resource,
            parse_errors: errors,
            original_text: text.to_string(),
            existed_on_disk: true,
            had_bom,
            // Hash the raw text (BOM included): save re-reads the raw
            // file from disk, so hashing the stripped text made every
            // BOM file a permanent false conflict.
            on_disk_hash: Some(hash_text(raw)),
            loaded_keys,
            loaded_comments,
            modified: BTreeSet::new(),
            copied: BTreeSet::new(),
        }
    }

    /// Build a new (not yet written) target file mirroring a source file:
    /// comments and terms are cloned, messages are copied from the source
    /// and remembered in `copied` so they report as not yet translated.
    pub fn from_source(source: &CatalogFile, path: PathBuf) -> Self {
        let mut copied = BTreeSet::new();
        let mut body: Vec<AstEntry> = Vec::new();
        for entry in &source.resource.body {
            // Junk sections carry over too: dropping them here would
            // silently lose invalid-but-present source content when the
            // scaffolded file is first rendered (the AST would no longer
            // contain them for verification to notice).
            if let Some(key) = entry_key(entry)
                && key.kind == EntryKind::Message
            {
                for (part, _) in entry_parts(entry) {
                    copied.insert((key.clone(), part));
                }
            }
            // Standalone/group/resource comments carry over as-is.
            body.push(entry.clone());
        }
        Self {
            relative_path: source.relative_path.clone(),
            path,
            resource: AstResource { body },
            parse_errors: Vec::new(),
            // Rendered surgically onto the source text (see render_file),
            // so untouched lines — Junk included — survive verbatim.
            original_text: source.original_text.clone(),
            existed_on_disk: false,
            had_bom: source.had_bom,
            on_disk_hash: None,
            loaded_keys: source.loaded_keys.clone(),
            loaded_comments: source.loaded_comments.clone(),
            modified: BTreeSet::new(),
            copied,
        }
    }

    pub fn is_new(&self) -> bool {
        !self.existed_on_disk
    }

    pub fn is_dirty(&self) -> bool {
        !self.modified.is_empty() || (!self.existed_on_disk && self.has_entries())
    }

    pub fn has_entries(&self) -> bool {
        self.resource.body.iter().any(|e| entry_key(e).is_some())
    }

    /// Entry keys present at load time, in order.
    pub fn loaded_keys(&self) -> &[EntryKey] {
        &self.loaded_keys
    }

    pub fn modified_keys(&self) -> &BTreeSet<EntryKey> {
        &self.modified
    }

    /// Whether any part of this entry is still an untranslated source copy.
    pub fn is_copied(&self, key: &EntryKey) -> bool {
        self.copied.iter().any(|(k, _)| k == key)
    }

    /// Parts of this entry that are still untranslated source copies.
    pub fn copied_parts(&self, key: &EntryKey) -> Vec<PatternPart> {
        self.copied
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, part)| part.clone())
            .collect()
    }

    /// All (entry, part) pairs still holding untranslated source copies,
    /// in sorted order. Used to persist seed bookkeeping across sessions
    /// (see `crate::metadata`) so copies stay "untranslated" after a
    /// reopen instead of silently counting as translated.
    pub fn copied_entries(&self) -> Vec<(EntryKey, PatternPart)> {
        self.copied.iter().cloned().collect()
    }

    /// Mark one part as an untranslated source copy (restoring seed
    /// state loaded from metadata at project open).
    pub fn mark_copied(&mut self, key: &EntryKey, part: PatternPart) {
        self.copied.insert((key.clone(), part));
    }

    pub fn entries(&self) -> Vec<EntryRef<'_>> {
        self.resource
            .body
            .iter()
            .filter_map(|entry| entry_key(entry).map(|key| EntryRef { key, entry }))
            .collect()
    }

    pub fn get_entry(&self, key: &EntryKey) -> Option<&AstEntry> {
        self.resource
            .body
            .iter()
            .find(|e| entry_matches_key(e, key))
    }

    /// Number of message entries (terms excluded) — the denominator
    /// progress reporting uses, without cloning keys.
    pub fn message_count(&self) -> usize {
        self.resource
            .body
            .iter()
            .filter(|e| matches!(e, ast::Entry::Message(_)))
            .count()
    }

    /// Comment content this entry had at load time (the `occurrence`-th
    /// entry with this key, for duplicate ids), for the renderer.
    pub(crate) fn loaded_comment_at(
        &self,
        key: &EntryKey,
        occurrence: usize,
    ) -> Option<Option<String>> {
        self.loaded_comments
            .iter()
            .filter(|(k, _)| k == key)
            .nth(occurrence)
            .map(|(_, c)| c.clone())
    }

    pub fn entry_keys(&self) -> Vec<EntryKey> {
        self.resource.body.iter().filter_map(entry_key).collect()
    }

    /// Keys that occur more than once (invalid Fluent, flagged by the UI).
    pub fn duplicate_keys(&self) -> Vec<EntryKey> {
        let mut totals: HashMap<EntryKey, usize> = HashMap::new();
        for entry in self.entries() {
            *totals.entry(entry.key.clone()).or_default() += 1;
        }
        // Report each duplicated key once, in file order.
        let mut reported: Vec<EntryKey> = Vec::new();
        for entry in self.entries() {
            if totals.get(&entry.key).copied().unwrap_or(0) > 1 && !reported.contains(&entry.key) {
                reported.push(entry.key.clone());
            }
        }
        reported
    }

    fn body_index(&self, key: &EntryKey) -> Option<usize> {
        self.resource
            .body
            .iter()
            .position(|e| entry_matches_key(e, key))
    }

    fn mark_modified(&mut self, key: &EntryKey) {
        if self.loaded_keys.contains(key) || self.get_entry(key).is_some() {
            self.modified.insert(key.clone());
        } else {
            // Created and removed again before saving: net no change.
            self.modified.remove(key);
        }
    }

    fn remove_entry(&mut self, key: &EntryKey) {
        if let Some(index) = self.body_index(key) {
            self.resource.body.remove(index);
        }
        self.copied.retain(|(k, _)| k != key);
    }

    /// Insert a clone of `source_entry` (patterns + comment) at the position
    /// matching its order in the source file. Returns the key.
    fn insert_cloned(
        &mut self,
        source_order: &[EntryKey],
        source_entry: &AstEntry,
    ) -> Option<EntryKey> {
        let key = entry_key(source_entry)?;
        if self.get_entry(&key).is_some() {
            return Some(key);
        }
        let source_pos = source_order.iter().position(|k| *k == key)?;
        // Insert before the first existing entry that follows in source order.
        let mut insert_at = self.resource.body.len();
        for (index, entry) in self.resource.body.iter().enumerate() {
            if let Some(existing) = entry_key(entry)
                && let Some(existing_pos) = source_order.iter().position(|k| *k == existing)
                && existing_pos > source_pos
            {
                insert_at = index;
                break;
            }
        }
        self.resource.body.insert(insert_at, source_entry.clone());
        Some(key)
    }

    /// Apply edited pattern texts for one entry.
    ///
    /// All texts are parsed first; if any fails, nothing is applied and the
    /// parser message is returned. Empty parts are removed (an empty value
    /// or attribute is not valid Fluent). If every part ends up empty the
    /// entry is removed, which is how a translation is cleared. A missing
    /// target entry is created from the source entry (keeping its comment)
    /// at the correct source-order position.
    pub fn apply_pattern_texts(
        &mut self,
        source: Option<&CatalogFile>,
        key: &EntryKey,
        part_texts: &[(PatternPart, String)],
    ) -> Result<(), String> {
        let (source_entry, source_order) = match source {
            Some(source) => (source.get_entry(key).cloned(), source.entry_keys()),
            None => (None, Vec::new()),
        };
        self.apply_pattern_texts_from(source_entry.as_ref(), &source_order, key, part_texts)
    }

    /// Like [`Self::apply_pattern_texts`] but takes the source entry and
    /// source key order directly, so project code can edit a target file
    /// while borrowing the source file independently.
    pub fn apply_pattern_texts_from(
        &mut self,
        source_entry: Option<&AstEntry>,
        source_order: &[EntryKey],
        key: &EntryKey,
        part_texts: &[(PatternPart, String)],
    ) -> Result<(), String> {
        let mut parsed: Vec<(PatternPart, AstPattern)> = Vec::with_capacity(part_texts.len());
        for (part, text) in part_texts {
            parsed.push((part.clone(), text_to_pattern(text)?));
        }

        // Refuse to clear a term's value while it still has attributes:
        // the removal below would silently delete those translations too.
        let effective = self.get_entry(key).or(source_entry);
        if let Some(entry) = effective
            && matches!(entry, ast::Entry::Term(_))
        {
            let clearing_value = parsed
                .iter()
                .any(|(p, pat)| matches!(p, PatternPart::Value) && pattern_is_empty(pat));
            let has_attributes = entry_parts(entry)
                .iter()
                .any(|(p, pat)| matches!(p, PatternPart::Attribute(_)) && !pattern_is_empty(pat))
                || parsed.iter().any(|(p, pat)| {
                    matches!(p, PatternPart::Attribute(_)) && !pattern_is_empty(pat)
                });
            if clearing_value && has_attributes {
                return Err(format!(
                    "Cannot clear the value of term {key} while it has attributes; \
                     clear the attributes first."
                ));
            }
        }

        let was_missing = self.get_entry(key).is_none();
        if was_missing {
            let Some(source_entry) = source_entry else {
                return Err(format!(
                    "No source entry for {key} to create a translation from."
                ));
            };
            let source_entry = source_entry.clone();
            self.insert_cloned(source_order, &source_entry);
            // Parts inherited from the source clone that this edit does
            // not touch are still untranslated copies, not translations.
            if key.kind == EntryKind::Message
                && let Some(inserted) = self.get_entry(key).cloned()
            {
                for (part, _) in entry_parts(&inserted) {
                    if !parsed.iter().any(|(p, _)| p == &part) {
                        self.copied.insert((key.clone(), part));
                    }
                }
            }
        }

        {
            let Some(entry) = self
                .resource
                .body
                .iter_mut()
                .find(|e| entry_matches_key(e, key))
            else {
                return Err(format!("Entry {key} disappeared while editing."));
            };
            apply_parts_entry(entry, &parsed);
        }

        // Empty parts were dropped; an entry left with nothing (or a term
        // with an empty value) is removed entirely. Clearing a translation
        // is thus represented by absence, exactly like a never-translated one.
        let remove = match self.get_entry(key) {
            Some(entry) => {
                entry_all_empty(entry)
                    || matches!(entry, ast::Entry::Term(t) if pattern_is_empty(&t.value))
            }
            None => false,
        };
        if remove {
            self.remove_entry(key);
        }
        // Every part this edit touched stops counting as a source copy —
        // including parts it cleared (empty), whose stale copied mark
        // would otherwise linger if the entry survives without them.
        for (part, _) in &parsed {
            self.copied.remove(&(key.clone(), part.clone()));
        }
        self.mark_modified(key);
        Ok(())
    }

    /// Copy every source message/term missing from this file into it (with
    /// source patterns), marking messages as untranslated copies. Existing
    /// entries keep their text; missing attributes of existing entries are
    /// added empty of translation (copied from the source). Returns the
    /// number of entries/attributes added.
    pub fn sync_from(&mut self, source: &CatalogFile) -> usize {
        let source_order = source.entry_keys();
        let mut added = 0;
        for source_entry in &source.resource.body {
            let Some(key) = entry_key(source_entry) else {
                continue;
            };
            if self.get_entry(&key).is_none() {
                if self.insert_cloned(&source_order, source_entry).is_some() {
                    if key.kind == EntryKind::Message {
                        for (part, _) in entry_parts(source_entry) {
                            self.copied.insert((key.clone(), part));
                        }
                    }
                    self.mark_modified(&key);
                    added += 1;
                }
                continue;
            }
            // Entry exists: add any parts the source has that it lacks,
            // copying the source pattern and marking just that part copied.
            // Parts still marked as copies are refreshed to the current
            // source text — otherwise a source edit would strand them as
            // stale English that starts counting as translated on reopen
            // (their seed record is pruned once they differ from source).
            let copies: Vec<(PatternPart, AstPattern)> = entry_parts(source_entry)
                .into_iter()
                .map(|(part, pattern)| (part, pattern.clone()))
                .collect();
            let copied_before = self.copied_parts(&key);
            let mut added_parts: Vec<PatternPart> = Vec::new();
            if let Some(entry) = self
                .resource
                .body
                .iter_mut()
                .find(|e| entry_matches_key(e, &key))
            {
                for (part, pattern) in copies {
                    let changed = if copied_before.contains(&part) {
                        set_part_overwrite(entry, &part, pattern)
                    } else {
                        set_part_if_missing(entry, &part, pattern)
                    };
                    if changed {
                        added_parts.push(part);
                    }
                }
            }
            if !added_parts.is_empty() {
                if key.kind == EntryKind::Message {
                    for part in &added_parts {
                        self.copied.insert((key.clone(), part.clone()));
                    }
                }
                self.mark_modified(&key);
                added += 1;
            }
        }
        added
    }

    /// Record that an entry's AST comment was changed directly (the
    /// three-way merge does this), so the renderer splices the new
    /// comment lines in instead of copying the loaded ones verbatim.
    // The only production caller is the GitHub merge (feature-gated);
    // renderer tests also use it. `allow` (not `expect`) because the
    // lint only fires without the feature.
    #[allow(dead_code)]
    pub(crate) fn note_entry_comment_changed(&mut self, key: &EntryKey) {
        self.mark_modified(key);
    }

    /// Reset edit tracking after the current AST was written to disk.
    pub fn mark_saved(&mut self, written_text: &str) {
        self.had_bom = written_text.starts_with('\u{feff}');
        let stripped = written_text
            .strip_prefix('\u{feff}')
            .unwrap_or(written_text);
        self.original_text = stripped.to_string();
        self.existed_on_disk = true;
        // Hash the raw written text (BOM included), matching parse_text
        // and the re-read at save time.
        self.on_disk_hash = Some(hash_text(written_text));
        self.loaded_keys = self.entry_keys();
        self.loaded_comments = self
            .resource
            .body
            .iter()
            .filter_map(|e| entry_key(e).map(|k| (k, entry_comment(e))))
            .collect();
        // Diagnostics must describe the file as written, not as loaded
        // (insertions/deletions above a Junk section shift its lines).
        self.parse_errors = parse_ftl(stripped).1;
        self.modified.clear();
        // `copied` intentionally survives a save within the session: those
        // entries are still untranslated copies until edited.
    }
}

fn apply_parts(
    value: &mut Option<AstPattern>,
    attributes: &mut Vec<ast::Attribute<String>>,
    parsed: &[(PatternPart, AstPattern)],
) {
    for (part, pattern) in parsed {
        let empty = pattern_is_empty(pattern);
        match part {
            PatternPart::Value => {
                *value = if empty { None } else { Some(pattern.clone()) };
            }
            PatternPart::Attribute(name) => {
                if let Some(attr) = attributes.iter_mut().find(|a| &a.id.name == name) {
                    attr.value = pattern.clone();
                } else if !empty {
                    attributes.push(ast::Attribute {
                        id: ast::Identifier { name: name.clone() },
                        value: pattern.clone(),
                    });
                }
                if empty {
                    attributes.retain(|a| &a.id.name != name);
                }
            }
        }
    }
}

fn apply_parts_entry(entry: &mut AstEntry, parsed: &[(PatternPart, AstPattern)]) {
    match entry {
        ast::Entry::Message(m) => {
            let mut value = m.value.clone();
            apply_parts(&mut value, &mut m.attributes, parsed);
            m.value = value;
        }
        ast::Entry::Term(t) => {
            // Terms always have a value in the AST; an emptied value is
            // represented as an empty pattern and removed by the caller.
            let mut value = Some(t.value.clone());
            apply_parts(&mut value, &mut t.attributes, parsed);
            t.value = value.unwrap_or(AstPattern {
                elements: Vec::new(),
            });
        }
        _ => {}
    }
}

/// Set `part` to `pattern` unconditionally; returns whether it changed.
/// Used to refresh still-copied (untranslated) parts from a moved source.
fn set_part_overwrite(entry: &mut AstEntry, part: &PatternPart, pattern: AstPattern) -> bool {
    match entry {
        ast::Entry::Message(m) => match part {
            PatternPart::Value => {
                if m.value.as_ref() == Some(&pattern) {
                    false
                } else {
                    m.value = Some(pattern);
                    true
                }
            }
            PatternPart::Attribute(name) => {
                if let Some(attr) = m.attributes.iter_mut().find(|a| &a.id.name == name) {
                    if attr.value == pattern {
                        false
                    } else {
                        attr.value = pattern;
                        true
                    }
                } else {
                    m.attributes.push(ast::Attribute {
                        id: ast::Identifier { name: name.clone() },
                        value: pattern,
                    });
                    true
                }
            }
        },
        ast::Entry::Term(t) => match part {
            PatternPart::Value => {
                if t.value == pattern {
                    false
                } else {
                    t.value = pattern;
                    true
                }
            }
            PatternPart::Attribute(name) => {
                if let Some(attr) = t.attributes.iter_mut().find(|a| &a.id.name == name) {
                    if attr.value == pattern {
                        false
                    } else {
                        attr.value = pattern;
                        true
                    }
                } else {
                    t.attributes.push(ast::Attribute {
                        id: ast::Identifier { name: name.clone() },
                        value: pattern,
                    });
                    true
                }
            }
        },
        _ => false,
    }
}

fn set_part_if_missing(entry: &mut AstEntry, part: &PatternPart, pattern: AstPattern) -> bool {
    match entry {
        ast::Entry::Message(m) => match part {
            PatternPart::Value => {
                if m.value.is_none() {
                    m.value = Some(pattern);
                    true
                } else {
                    false
                }
            }
            PatternPart::Attribute(name) => {
                if m.attributes.iter().any(|a| &a.id.name == name) {
                    false
                } else {
                    m.attributes.push(ast::Attribute {
                        id: ast::Identifier { name: name.clone() },
                        value: pattern,
                    });
                    true
                }
            }
        },
        ast::Entry::Term(t) => match part {
            PatternPart::Value => false,
            PatternPart::Attribute(name) => {
                if t.attributes.iter().any(|a| &a.id.name == name) {
                    false
                } else {
                    t.attributes.push(ast::Attribute {
                        id: ast::Identifier { name: name.clone() },
                        value: pattern,
                    });
                    true
                }
            }
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> CatalogFile {
        CatalogFile::parse_text(PathBuf::from("app.ftl"), PathBuf::from("app.ftl"), text)
    }

    #[test]
    fn pattern_text_roundtrip() {
        for text in [
            "Hello, World!",
            "Welcome, { $userName }!",
            "{ $count ->\n[one] One item\n*[other] { $count } items\n}",
            "First line\nsecond line",
            "{ -brand-name } rocks",
            "{ UNKNOWNFUNC($x, flag: true) }",
        ] {
            let pattern = text_to_pattern(text).expect("valid pattern text");
            let back = pattern_to_text(&pattern);
            let reparsed = text_to_pattern(&back).expect("serialized pattern re-parses");
            assert_eq!(pattern_to_text(&reparsed), back, "roundtrip for {text:?}");
        }
    }

    #[test]
    fn pattern_text_rejects_invalid_syntax() {
        assert!(text_to_pattern("{ $x ").is_err());
        assert!(text_to_pattern("{  }").is_err());
    }

    #[test]
    fn empty_pattern_text_is_empty() {
        assert_eq!(pattern_to_text(&AstPattern { elements: vec![] }), "");
        assert!(pattern_is_empty(&text_to_pattern("   ").unwrap()));
    }

    #[test]
    fn entry_key_parsing() {
        assert_eq!(EntryKey::parse("-brand"), EntryKey::term("brand"));
        assert_eq!(EntryKey::parse("plain-key"), EntryKey::message("plain-key"));
        assert_eq!(EntryKey::term("brand").to_string(), "-brand");
    }

    #[test]
    fn parse_keeps_junk_and_reports_line() {
        let file = parse("good = Good\n\ng@rbage here\n");
        assert_eq!(file.entry_keys(), vec![EntryKey::message("good")]);
        assert_eq!(file.parse_errors.len(), 1);
        assert_eq!(file.parse_errors[0].line, 3);
        assert!(matches!(file.resource.body[1], ast::Entry::Junk { .. }));
    }

    #[test]
    fn resource_comment_header_is_not_an_error() {
        // fluent-syntax 0.12 bags `####` resource headers as junk; we
        // normalize them to ResourceComment entries with no diagnostics.
        let file = parse("#### Sample catalog header\n\nhello = Hello\n");
        assert!(file.parse_errors.is_empty(), "{:?}", file.parse_errors);
        assert!(matches!(
            file.resource.body[0],
            ast::Entry::ResourceComment(_)
        ));
        assert_eq!(file.entry_keys(), vec![EntryKey::message("hello")]);
    }

    #[test]
    fn duplicate_keys_detected() {
        let file = parse("a = One\na = Two\nb = B\n");
        assert_eq!(file.duplicate_keys(), vec![EntryKey::message("a")]);
    }

    #[test]
    fn apply_creates_entry_at_source_position() {
        let source = parse("first = First\nsecond = Second\nthird = Third\n");
        let mut target = CatalogFile::parse_text(
            PathBuf::from("app.ftl"),
            PathBuf::from("app.ftl"),
            "first = Premier\nthird = Troisième\n",
        );
        let key = EntryKey::message("second");
        target
            .apply_pattern_texts(
                Some(&source),
                &key,
                &[(PatternPart::Value, "Deuxième".to_string())],
            )
            .unwrap();
        assert_eq!(
            target.entry_keys(),
            vec![
                EntryKey::message("first"),
                EntryKey::message("second"),
                EntryKey::message("third")
            ]
        );
    }

    #[test]
    fn clearing_translation_removes_entry() {
        let source = parse("hello = Hello\n");
        let mut target = parse("hello = Bonjour\n");
        let key = EntryKey::message("hello");
        target
            .apply_pattern_texts(
                Some(&source),
                &key,
                &[(PatternPart::Value, "   ".to_string())],
            )
            .unwrap();
        assert!(target.get_entry(&key).is_none());
        assert!(target.modified_keys().contains(&key));
    }

    #[test]
    fn invalid_edit_applies_nothing() {
        let source = parse("hello = Hello { $name }\n");
        let mut target = parse("hello = Bonjour { $name }\n");
        let key = EntryKey::message("hello");
        let result = target.apply_pattern_texts(
            Some(&source),
            &key,
            &[(PatternPart::Value, "{ $name ".to_string())],
        );
        assert!(result.is_err());
        let entry = target.get_entry(&key).unwrap();
        let (_, pattern) = entry_parts(entry).into_iter().next().unwrap();
        assert_eq!(pattern_to_text(pattern), "Bonjour { $name }");
        assert!(target.modified_keys().is_empty());
    }

    #[test]
    fn pattern_text_rejects_attribute_lines() {
        // `.title = …` inside edited text parses as an attribute of the
        // synthetic wrapper; it must be refused, not silently dropped.
        let result = text_to_pattern("Hello\n.title = Title");
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn deep_nesting_becomes_junk_instead_of_recursing() {
        let depth = 5000;
        let text = format!(
            "x = {}{}$v{}{}\n",
            "{".repeat(depth),
            "",
            "}".repeat(depth),
            ""
        );
        let file = parse(&text);
        assert!(!file.parse_errors.is_empty());
        assert!(file.entries().is_empty());
        assert!(matches!(
            file.resource.body.first(),
            Some(ast::Entry::Junk { .. })
        ));
    }

    #[test]
    fn clearing_term_value_with_attributes_is_refused() {
        let source = parse("-brand = Aurora\n    .title = Brand\n");
        let mut target = parse("-brand = Aurore\n    .title = Marque\n");
        let key = EntryKey::term("brand");
        let result = target.apply_pattern_texts(
            Some(&source),
            &key,
            &[
                (PatternPart::Value, String::new()),
                (PatternPart::Attribute("title".to_string()), "Marque".into()),
            ],
        );
        let err = result.expect_err("clearing a term value with attributes must fail");
        assert!(err.contains("Cannot clear"), "{err}");
        assert!(target.get_entry(&key).is_some());
    }
}
