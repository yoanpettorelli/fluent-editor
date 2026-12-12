//! Project discovery, locale management and safe saving.
//!
//! A *project* is a directory containing locale directories, each holding
//! `.ftl` catalogs that mirror one another by relative path:
//!
//! ```text
//! project/
//!   locales/            (or l10n/, i18n/, or the project root itself)
//!     en-US/app.ftl     <- source catalogs
//!     fr/app.ftl        <- target catalogs (missing = falls back to source)
//! ```
//!
//! Saving is atomic (temp file in the same directory + rename, preserving
//! permissions) and refuses to overwrite a file that changed on disk since
//! it was loaded, so external edits are never silently clobbered. The
//! actual text rendering lives in [`crate::catalog::render`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::catalog::{
    CatalogFile, EntryKey, MessageStatus, PatternPart, RenderError, entry_parts, hash_text,
    pattern_to_text, render_file, validate_entry,
};

/// Directories never descended into while discovering catalogs.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "target",
    "node_modules",
    "build",
    "dist",
    "vendor",
    "__pycache__",
];

/// Well-known directory names probed (in order) as the container of
/// locale directories, before falling back to the project root itself.
const CONTAINER_CANDIDATES: &[&str] = &["locales", "l10n", "i18n", "localization", "localisation"];

#[derive(Debug)]
pub enum ProjectError {
    NotFound(PathBuf),
    NotDirectory(PathBuf),
    NoCatalogs(PathBuf),
    Io { path: PathBuf, message: String },
    InvalidLocaleCode(String),
    LocaleExists(String),
    UnknownLocale(String),
    UnknownFile(PathBuf),
    Conflict(PathBuf),
    Render(RenderError),
    CannotApprove(String),
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectError::NotFound(path) => write!(f, "Path does not exist: {}", path.display()),
            ProjectError::NotDirectory(path) => {
                write!(f, "Expected a directory, got: {}", path.display())
            }
            ProjectError::NoCatalogs(path) => write!(
                f,
                "No Fluent catalogs (.ftl files) found under {}. \
                 Expected a folder containing locale directories such as en-US/ and fr/, \
                 possibly nested under locales/.",
                path.display()
            ),
            ProjectError::Io { path, message } => {
                write!(f, "Failed to access {}: {message}", path.display())
            }
            ProjectError::InvalidLocaleCode(code) => write!(
                f,
                "Invalid language code “{code}”. Use letters, digits, hyphens or underscores, \
                 for example: fr, en-GB, zh-Hans, pt-BR."
            ),
            ProjectError::LocaleExists(code) => {
                write!(f, "Locale “{code}” already exists in this project.")
            }
            ProjectError::UnknownLocale(code) => write!(f, "Unknown locale “{code}”."),
            ProjectError::UnknownFile(path) => {
                write!(f, "Unknown catalog file: {}", path.display())
            }
            ProjectError::Conflict(path) => write!(
                f,
                "{} changed on disk since it was opened. Reload the project before saving \
                 to avoid overwriting those changes.",
                path.display()
            ),
            ProjectError::Render(err) => write!(f, "{err}"),
            ProjectError::CannotApprove(reason) => write!(f, "Cannot approve: {reason}"),
        }
    }
}

impl std::error::Error for ProjectError {}

impl From<RenderError> for ProjectError {
    fn from(err: RenderError) -> Self {
        ProjectError::Render(err)
    }
}

fn io_err(path: &Path, err: &std::io::Error) -> ProjectError {
    ProjectError::Io {
        path: path.to_path_buf(),
        message: err.to_string(),
    }
}

/// Read a catalog file with the intake caps: must be a regular file of
/// at most [`MAX_CATALOG_BYTES`], valid UTF-8. Stat before open so
/// FIFOs/devices are refused without blocking.
fn read_catalog_text(path: &Path) -> Result<String, ProjectError> {
    let meta = fs::metadata(path).map_err(|e| io_err(path, &e))?;
    if !meta.is_file() {
        return Err(ProjectError::Io {
            path: path.to_path_buf(),
            message: "not a regular file".to_string(),
        });
    }
    if meta.len() > MAX_CATALOG_BYTES {
        return Err(ProjectError::Io {
            path: path.to_path_buf(),
            message: format!(
                "file is {} bytes, exceeding the {MAX_CATALOG_BYTES}-byte catalog limit",
                meta.len()
            ),
        });
    }
    fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::InvalidData {
            ProjectError::Io {
                path: path.to_path_buf(),
                message: format!("file is not valid UTF-8 ({e})"),
            }
        } else {
            io_err(path, &e)
        }
    })
}

#[derive(Clone, Debug)]
pub struct LocaleCatalog {
    pub code: String,
    pub dir: PathBuf,
    /// Catalogs by path relative to the locale directory.
    pub files: BTreeMap<PathBuf, CatalogFile>,
}

/// Effective status of one message in one target locale: the validation
/// outcome ([`MessageStatus`]) refined by approval metadata and by the
/// identical-to-source rule.
///
/// * **Missing** — absent, cleared, still an untranslated source copy,
///   or present but *identical to the source text* with no approval
///   backing it: identical text cannot be told apart from an
///   untranslated copy, so it stays untranslated until explicitly
///   approved (see `Project::keep_source_and_approve`). Terms are
///   exempt — they are identical by design and outside progress counts.
/// * **Invalid** — present but has validation errors.
/// * **Translated** — present, valid, different from the source, and
///   not (yet) approved.
/// * **Approved** — present and valid, and the approval record's
///   fingerprints still match the current target and source contents.
///   (This is also how intentionally identical text becomes done.)
/// * **Needs Review** — present and valid, but an approval exists whose
///   fingerprints no longer match: the translation (or the source) was
///   edited after approval, so the approval no longer covers this text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TranslationStatus {
    Missing,
    Invalid,
    Translated,
    Approved,
    NeedsReview,
}

impl TranslationStatus {
    pub fn label(self) -> &'static str {
        match self {
            TranslationStatus::Missing => "Missing",
            TranslationStatus::Invalid => "Invalid",
            TranslationStatus::Translated => "Translated",
            TranslationStatus::Approved => "Approved",
            TranslationStatus::NeedsReview => "Needs Review",
        }
    }

    /// Underlying validation status: every present-and-valid state
    /// (Translated / Approved / Needs Review) is [`MessageStatus::Complete`].
    pub fn base_status(self) -> MessageStatus {
        match self {
            TranslationStatus::Missing => MessageStatus::Missing,
            TranslationStatus::Invalid => MessageStatus::Invalid,
            TranslationStatus::Translated
            | TranslationStatus::Approved
            | TranslationStatus::NeedsReview => MessageStatus::Complete,
        }
    }

    pub fn is_missing(self) -> bool {
        matches!(self, TranslationStatus::Missing)
    }
    pub fn is_invalid(self) -> bool {
        matches!(self, TranslationStatus::Invalid)
    }
    pub fn is_translated(self) -> bool {
        matches!(self, TranslationStatus::Translated)
    }
    pub fn is_approved(self) -> bool {
        matches!(self, TranslationStatus::Approved)
    }
    pub fn needs_review(self) -> bool {
        matches!(self, TranslationStatus::NeedsReview)
    }

    /// How much attention this status needs, worst first — used to sort
    /// table rows by their worst cell. Lower is worse.
    pub fn severity_rank(self) -> u8 {
        match self {
            TranslationStatus::Invalid => 0,
            TranslationStatus::NeedsReview => 1,
            TranslationStatus::Missing => 2,
            TranslationStatus::Translated => 3,
            TranslationStatus::Approved => 4,
        }
    }
}

impl From<MessageStatus> for TranslationStatus {
    fn from(status: MessageStatus) -> Self {
        match status {
            MessageStatus::Missing => TranslationStatus::Missing,
            MessageStatus::Invalid => TranslationStatus::Invalid,
            MessageStatus::Complete => TranslationStatus::Translated,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    /// Present, valid, and translation-counting messages: plain
    /// Translated + Approved + Needs Review. Identical-to-source text
    /// without a current approval counts as Missing instead, so it is
    /// not in here. (Coverage: `fraction()` is based on this, so an
    /// approval never lowers a locale's completion.)
    pub translated: usize,
    /// Of `translated`, those whose approval record still matches.
    pub approved: usize,
    /// Of `translated`, those approved for text that has since changed
    /// (on either the target or the source side).
    pub needs_review: usize,
    pub total: usize,
    pub missing: usize,
    pub invalid: usize,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            1.0
        } else {
            self.translated as f32 / self.total as f32
        }
    }
    pub fn percent(&self) -> usize {
        (self.fraction() * 100.0).round() as usize
    }
    /// Valid translations with no current approval (Translated +
    /// Needs Review): work still awaiting a reviewer.
    pub fn unapproved(&self) -> usize {
        self.translated.saturating_sub(self.approved)
    }
    /// Approved share of the valid translations (`0.0` when there are
    /// none yet) — the "approval coverage" shown on the dashboard.
    pub fn approval_fraction(&self) -> f32 {
        if self.translated == 0 {
            0.0
        } else {
            self.approved as f32 / self.translated as f32
        }
    }
    pub fn approval_percent(&self) -> usize {
        (self.approval_fraction() * 100.0).round() as usize
    }
}

/// Per-language statistics for the dashboard (source locale flagged so
/// the UI can render it without approval columns).
#[derive(Clone, Debug)]
pub struct LocaleStats {
    pub locale: String,
    pub is_source: bool,
    pub progress: Progress,
}

/// Per-file statistics within one language, for the dashboard.
#[derive(Clone, Debug)]
pub struct FileStats {
    pub relative_path: PathBuf,
    pub progress: Progress,
}

/// One cell of the multilingual table: a message's text in one locale,
/// with its effective status. `text` is the value part's canonical text
/// (for attribute-only entries, all parts joined — those cells are
/// display-only in the table and edited in the detailed editor).
#[derive(Clone, Debug)]
pub struct TableCell {
    pub locale: String,
    pub text: String,
    pub status: TranslationStatus,
    pub present: bool,
    /// Target text is present and exactly identical to the source —
    /// the cell qualifies for "Keep source text & approve".
    pub identical: bool,
}

/// One row of the multilingual table: a message key, its source text,
/// and one cell per requested locale.
#[derive(Clone, Debug)]
pub struct TableRow {
    pub relative_path: PathBuf,
    pub key: EntryKey,
    pub source_text: String,
    /// Whether the source entry has a value part (table-editable). Terms
    /// always do; attribute-only messages do not.
    pub source_has_value: bool,
    pub cells: BTreeMap<String, TableCell>,
    /// Worst [`TranslationStatus::severity_rank`] among the cells that
    /// were requested when this row was built.
    pub worst_status: TranslationStatus,
}

/// Sort orders for the multilingual table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableSort {
    KeyAsc,
    KeyDesc,
    SourceAsc,
    SourceDesc,
    /// Worst cell status first (Invalid, Needs Review, Missing, …),
    /// ties broken by key.
    StatusWorstFirst,
}

impl TableSort {
    pub fn label(self) -> &'static str {
        match self {
            TableSort::KeyAsc => "Key A–Z",
            TableSort::KeyDesc => "Key Z–A",
            TableSort::SourceAsc => "Source A–Z",
            TableSort::SourceDesc => "Source Z–A",
            TableSort::StatusWorstFirst => "Status (worst first)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct SaveProblem {
    pub path: PathBuf,
    pub message: String,
    pub conflict: bool,
}

#[derive(Debug, Default)]
pub struct SaveReport {
    pub saved: Vec<PathBuf>,
    pub problems: Vec<SaveProblem>,
    /// Whether dirty approval/seed metadata was written alongside the
    /// catalogs. Kept out of `saved` (which counts catalog files) so
    /// callers reporting "saved N files" stay accurate.
    pub metadata_saved: bool,
}

impl SaveReport {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }
}

/// One file of the GitHub-sync snapshot: a catalog or approvals
/// file as read from disk, path relative to the project root.
#[derive(Clone, Debug)]
pub struct LocalSyncFile {
    pub relative_path: PathBuf,
    pub text: String,
}

/// One project on disk: source catalogs plus any number of target locales.
#[derive(Debug)]
pub struct Project {
    root: PathBuf,
    locales_root: PathBuf,
    source_locale: String,
    /// Whether `source_locale` came from the remembered per-project
    /// preference (`.fluent-editor/project.meta`) rather than the
    /// heuristic guess used on a project's first-ever open.
    source_locale_saved: bool,
    /// Untranslated-seed records persisted in
    /// `.fluent-editor/state.tsv`, separately from the catalogs.
    state: crate::metadata::StateStore,
    /// Approval records, loaded from the per-catalog JSON files
    /// (`<locale>/<catalog>.approvals.json`) sitting next to each
    /// catalog. Approvals are review state, not translation content,
    /// and must never leak into `.ftl` files.
    approvals: BTreeMap<crate::metadata::ApprovalKey, crate::metadata::ApprovalRecord>,
    /// (locale, catalog) pairs whose approvals JSON needs writing
    /// (changes from approve/revoke, legacy migration, …).
    approvals_dirty: BTreeSet<(String, PathBuf)>,
    locales: BTreeMap<String, LocaleCatalog>,
    /// Non-fatal problems found while opening (skipped unreadable or
    /// outside-root catalogs, …), for the UI to surface.
    warnings: Vec<String>,
    /// Bumped on every content/status mutation; lets caches (duplicate
    /// keys here, row/stats caches in the UI) invalidate cheaply.
    generation: u64,
    /// Per-catalog approvals-file hash as loaded/last written
    /// (`None` = absent then). Saves refuse when it changed underneath.
    approval_hashes: BTreeMap<(String, PathBuf), Option<u64>>,
    /// Hash of `.fluent-editor/project.meta` as loaded/last written.
    source_meta_hash: Option<u64>,
    /// Duplicate-key lists per (locale, catalog), valid for the current
    /// generation only (cleared on every bump).
    duplicate_cache: std::cell::RefCell<BTreeMap<(String, PathBuf), Vec<EntryKey>>>,
}

fn is_skipped_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name) || name.starts_with('.')
}

fn is_ftl(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ftl"))
}

/// Per-catalog size cap (mirrors the GitHub sync limit): a larger file
/// is almost certainly not a translation catalog, and reading it whole
/// is an easy memory exhaustion vector from a crafted project folder.
const MAX_CATALOG_BYTES: u64 = 25 * 1024 * 1024;
/// Bounds on whole-project intake at open.
const MAX_CATALOG_FILES: usize = 10_000;
const MAX_PROJECT_CATALOG_BYTES: u64 = 512 * 1024 * 1024;

/// Does `dir` contain any `.ftl` file within `depth` levels below it?
/// Symlinks are never followed (`DirEntry::file_type` does not follow):
/// a symlinked directory could point outside the project — or, repeated
/// at every level, make traversal exponential.
fn contains_ftl(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_file() && is_ftl(&path) {
            return true;
        }
        if depth > 0 && file_type.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !is_skipped_dir(name) && contains_ftl(&path, depth - 1) {
                return true;
            }
        }
    }
    false
}

fn has_locale_children(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !is_skipped_dir(name) && contains_ftl(&path, 6) {
                return true;
            }
        }
    }
    false
}

fn collect_ftl_files(
    dir: &Path,
    base: &Path,
    out: &mut Vec<(PathBuf, PathBuf)>,
    depth: usize,
    warnings: &mut Vec<String>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            warnings.push(format!("could not read directory {}: {e}", dir.display()));
            return;
        }
    };
    let mut files: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        // `file_type` does not follow symlinks: symlinked files and
        // directories are skipped entirely (see contains_ftl).
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_file() && is_ftl(&path) {
            if let Ok(rel) = path.strip_prefix(base) {
                files.push((rel.to_path_buf(), path));
            }
        } else if depth > 0 && file_type.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !is_skipped_dir(name) {
                dirs.push(path);
            }
        }
    }
    files.sort();
    dirs.sort();
    out.extend(files);
    for d in dirs {
        collect_ftl_files(&d, base, out, depth - 1, warnings);
    }
}

/// Validate + normalize a locale code typed by the user.
/// Accepts BCP-47-ish tags using `-` or `_`, e.g. `fr`, `en-GB`, `zh-Hans`.
pub fn validate_locale_code(code: &str) -> Result<String, String> {
    let code = code.trim();
    if code.is_empty() {
        return Err("Enter a language code, for example: fr, en-GB, pt-BR.".to_string());
    }
    if code.len() < 2 || code.len() > 35 {
        return Err("Language codes are between 2 and 35 characters.".to_string());
    }
    let mut subtags = code.split(['-', '_']);
    let language = subtags.next().unwrap_or("");
    if language.len() < 2
        || language.len() > 3
        || !language.chars().all(|c| c.is_ascii_alphabetic())
    {
        return Err(format!(
            "“{code}” does not look like a language code. \
             It should start with a 2–3 letter language, e.g. fr, de, zh."
        ));
    }
    for subtag in subtags {
        if subtag.is_empty()
            || subtag.len() > 8
            || !subtag.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return Err(format!(
                "“{code}” has an invalid part “{subtag}”. Each part may contain letters and digits only."
            ));
        }
    }
    Ok(code.replace('_', "-"))
}

/// Verify `path` stays inside `base`: lexically (no `..`/root/prefix
/// components in the relative part) and canonically (the deepest
/// existing ancestor, symlinks resolved, must remain under the
/// canonical base). This is the write-side containment check that
/// stops symlinked directories — in the project or in a remote tree
/// mapping — from redirecting writes outside the chosen root.
pub fn ensure_contained(base: &Path, path: &Path) -> Result<(), ProjectError> {
    let outside = |p: &Path| ProjectError::Io {
        path: p.to_path_buf(),
        message: "path resolves outside the project root; refusing to use it".to_string(),
    };
    let rel = path.strip_prefix(base).map_err(|_| outside(path))?;
    if rel.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err(outside(path));
    }
    // Resolve symlinks in the deepest existing ancestor, then re-append
    // the not-yet-existing tail lexically — for both sides, so a base
    // that does not exist yet (fresh import target) resolves through
    // the same canonical ancestor as the destination.
    fn resolve(p: &Path) -> PathBuf {
        let mut suffix: Vec<std::ffi::OsString> = Vec::new();
        let mut cur: &Path = p;
        loop {
            if let Ok(canon) = fs::canonicalize(cur) {
                let mut out = canon;
                for part in suffix.iter().rev() {
                    out.push(part);
                }
                return out;
            }
            match (cur.parent(), cur.file_name()) {
                (Some(parent), Some(name)) => {
                    suffix.push(name.to_os_string());
                    cur = parent;
                }
                _ => return p.to_path_buf(),
            }
        }
    }
    let canon_base = resolve(base);
    if !resolve(path).starts_with(&canon_base) {
        return Err(outside(path));
    }
    Ok(())
}

/// Write `contents` to `path` atomically: temp file in the same directory,
/// fsync, preserve existing permissions, then rename over the target.
pub fn atomic_write(path: &Path, contents: &str) -> Result<(), ProjectError> {
    atomic_write_inner(path, contents, &|_| Ok(()))
}

/// Like [`atomic_write`], but first verifies `path` is contained under
/// `base` (see [`ensure_contained`]).
pub fn atomic_write_under_root(
    base: &Path,
    path: &Path,
    contents: &str,
) -> Result<(), ProjectError> {
    ensure_contained(base, path)?;
    atomic_write(path, contents)
}

/// Atomic write with a last-moment conflict check: immediately before
/// the rename, `path` must still match the expected state — an existing
/// file (`must_exist`) with `expected_hash`, or no file at all. This
/// narrows the check-then-rename TOCTOU window to the rename itself,
/// and makes new-file writes refuse to clobber a file that appeared
/// externally since the project was opened.
pub fn atomic_write_checked(
    base: &Path,
    path: &Path,
    contents: &str,
    expected_hash: Option<u64>,
    must_exist: bool,
) -> Result<(), ProjectError> {
    ensure_contained(base, path)?;
    let expected = (must_exist, expected_hash);
    atomic_write_inner(path, contents, &|target| {
        let exists = fs::symlink_metadata(target).is_ok();
        match expected {
            (false, _) => {
                if exists {
                    Err(ProjectError::Conflict(target.to_path_buf()))
                } else {
                    Ok(())
                }
            }
            (true, Some(hash)) => match fs::read_to_string(target) {
                Ok(cur) if hash_text(&cur) == hash => Ok(()),
                _ => Err(ProjectError::Conflict(target.to_path_buf())),
            },
            (true, None) => {
                if exists {
                    Ok(())
                } else {
                    Err(ProjectError::Conflict(target.to_path_buf()))
                }
            }
        }
    })
}

fn atomic_write_inner(
    path: &Path,
    contents: &str,
    pre_rename: &dyn Fn(&Path) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| io_err(parent, &e))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("catalog.ftl");

    // Unpredictable temp names (pid + counter + timestamp) with retry:
    // the old pid-only name let two writers in one process collide on
    // the same temp path and let a local attacker pre-plant it.
    let mut last_err: Option<std::io::Error> = None;
    for _ in 0..8 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(
            ".{file_name}.fluent-editor-{}-{counter}-{nanos:x}.tmp",
            std::process::id()
        ));

        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            use std::os::unix::fs::PermissionsExt;
            // Create the temp file with the destination's final mode
            // (when the destination is a regular, non-symlink file), so
            // contents are never briefly world-readable under umask.
            let mode = match fs::symlink_metadata(path) {
                Ok(m) if m.file_type().is_file() => m.permissions().mode() & 0o7777,
                _ => 0o666,
            };
            options.mode(mode);
        }
        let mut tmp = match options.open(&tmp_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(io_err(path, &e)),
        };

        let write_result = (|| -> std::io::Result<()> {
            tmp.write_all(contents.as_bytes())?;
            tmp.sync_all()?;
            drop(tmp);
            #[cfg(not(unix))]
            if let Ok(meta) = fs::symlink_metadata(path)
                && meta.file_type().is_file()
            {
                let _ = fs::set_permissions(&tmp_path, meta.permissions());
            }
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(io_err(path, &err));
        }

        if let Err(err) = pre_rename(path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        match fs::rename(&tmp_path, path) {
            Ok(()) => {
                #[cfg(unix)]
                if let Ok(dir) = fs::File::open(parent) {
                    // Durability of the rename itself (file contents were
                    // already fsynced before it).
                    let _ = dir.sync_all();
                }
                return Ok(());
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(io_err(path, &e));
            }
        }
    }
    Err(io_err(
        path,
        &last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AlreadyExists, "temp file collision")
        }),
    ))
}

impl Project {
    /// Open the project rooted at `root` (see module docs for layouts).
    pub fn open(root: &Path) -> Result<Self, ProjectError> {
        if !root.exists() {
            return Err(ProjectError::NotFound(root.to_path_buf()));
        }
        if !root.is_dir() {
            return Err(ProjectError::NotDirectory(root.to_path_buf()));
        }
        let root = root.to_path_buf();
        let mut warnings: Vec<String> = Vec::new();
        let canonical_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());

        // 1) A well-known container directory holds the locales.
        // A symlinked container is not followed (see collect_ftl_files).
        let mut locales_root: Option<PathBuf> = None;
        for candidate in CONTAINER_CANDIDATES {
            let dir = root.join(candidate);
            let real_dir = fs::symlink_metadata(&dir)
                .map(|m| m.file_type().is_dir())
                .unwrap_or(false);
            if real_dir && has_locale_children(&dir) {
                locales_root = Some(dir);
                break;
            }
        }
        // 2) Locale directories directly under the root.
        if locales_root.is_none() && has_locale_children(&root) {
            locales_root = Some(root.clone());
        }

        let mut locale_dirs: Vec<(String, PathBuf)> = Vec::new();
        let locales_root = match locales_root {
            Some(dir) => dir,
            None => {
                // 3) The opened folder itself is a single locale.
                let mut direct: Vec<PathBuf> = Vec::new();
                let mut found = Vec::new();
                collect_ftl_files(&root, &root, &mut found, 0, &mut warnings);
                direct.extend(found.iter().map(|(_, p)| p.clone()));
                if direct.is_empty() {
                    return Err(ProjectError::NoCatalogs(root));
                }
                let code = root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("locale")
                    .to_string();
                let parent = root
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| root.clone());
                locale_dirs.push((code, root.clone()));
                parent
            }
        };

        if locale_dirs.is_empty() {
            let mut children: Vec<PathBuf> = Vec::new();
            match fs::read_dir(&locales_root) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        // Real directories only — never symlinked ones.
                        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                            children.push(entry.path());
                        }
                    }
                }
                Err(e) => warnings.push(format!(
                    "could not read locales directory {}: {e}",
                    locales_root.display()
                )),
            }
            children.sort();
            for child in children {
                let name = child
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() || is_skipped_dir(&name) {
                    continue;
                }
                if contains_ftl(&child, 6) {
                    locale_dirs.push((name, child));
                }
            }
        }

        let mut locales: BTreeMap<String, LocaleCatalog> = BTreeMap::new();
        let mut total_files = 0usize;
        let mut total_bytes = 0u64;
        for (code, dir) in locale_dirs {
            let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
            collect_ftl_files(&dir, &dir, &mut found, 8, &mut warnings);
            let mut files: BTreeMap<PathBuf, CatalogFile> = BTreeMap::new();
            for (rel, path) in found {
                // Defense in depth on top of no-symlink traversal: the
                // canonical path must stay inside the canonical root.
                match fs::canonicalize(&path) {
                    Ok(canon) if canon.starts_with(&canonical_root) => {}
                    Ok(_) => {
                        warnings.push(format!(
                            "skipped {}: resolves outside the project root",
                            path.display()
                        ));
                        continue;
                    }
                    Err(e) => {
                        warnings.push(format!("skipped {}: {e}", path.display()));
                        continue;
                    }
                }
                total_files += 1;
                if total_files > MAX_CATALOG_FILES {
                    return Err(ProjectError::Io {
                        path: root.clone(),
                        message: format!(
                            "project has more than {MAX_CATALOG_FILES} catalog files; refusing to open"
                        ),
                    });
                }
                // One unreadable/oversized/non-UTF-8 catalog must not
                // brick the whole project: skip it loudly instead.
                match read_catalog_text(&path) {
                    Ok(text) => {
                        total_bytes += text.len() as u64;
                        if total_bytes > MAX_PROJECT_CATALOG_BYTES {
                            return Err(ProjectError::Io {
                                path: root.clone(),
                                message: format!(
                                    "catalogs exceed the {MAX_PROJECT_CATALOG_BYTES}-byte intake limit"
                                ),
                            });
                        }
                        files.insert(rel.clone(), CatalogFile::parse_text(rel, path, &text));
                    }
                    Err(e) => warnings.push(e.to_string()),
                }
            }
            if !files.is_empty() {
                locales.insert(code.clone(), LocaleCatalog { code, dir, files });
            }
        }
        if locales.is_empty() {
            return Err(ProjectError::NoCatalogs(root));
        }

        // A remembered preference wins over the heuristic; a stale one
        // (its locale no longer exists) falls back to the guess and is
        // reported as not saved, so the user is asked again.
        let (source_locale, source_locale_saved) =
            match crate::metadata::load_saved_source_locale(&root) {
                Some(code) if locales.contains_key(&code) => (code, true),
                _ => (
                    pick_source_locale(&locales)
                        .ok_or_else(|| ProjectError::NoCatalogs(root.clone()))?,
                    false,
                ),
            };
        // Hash of project.meta as loaded, so set_source_locale can
        // refuse to overwrite an external change like catalogs do.
        let source_meta_hash = crate::metadata::read_capped_text(
            &crate::metadata::project_meta_path(&root),
            1024 * 1024,
        )
        .map(|t| crate::metadata::stable_hash(&t));
        // Restore untranslated-seed bookkeeping so source copies made by
        // scaffolding/syncing in an earlier session still count as
        // Missing after a reopen. A seed is only honored while the
        // target part text still equals the source text (current, or
        // the hash recorded when the seed was created — a moved source
        // must not strand its copies as fake translations) — stale
        // records (external edits, crash between catalog and metadata
        // writes) are dropped silently instead of masking real work.
        let mut state = crate::metadata::StateStore::load(&root);
        let keep: BTreeSet<crate::metadata::SeedKey> = state
            .seeds()
            .iter()
            .filter(|seed| {
                seed_still_copied(&locales, &source_locale, seed, state.seed_source_hash(seed))
            })
            .cloned()
            .collect();
        state.retain_seeds(&keep);
        for seed in &keep {
            if let Some(file) = locales
                .get_mut(&seed.locale)
                .and_then(|l| l.files.get_mut(&seed.relative_path))
            {
                file.mark_copied(&seed.entry_key, seed.part.clone());
            }
        }
        // Load approvals from each target catalog's sibling JSON file,
        // then migrate any legacy TSV approval records (JSON wins on
        // conflicts; migrated files are marked dirty so the next save
        // writes them out as JSON and future opens need no migration).
        let mut approvals: BTreeMap<crate::metadata::ApprovalKey, crate::metadata::ApprovalRecord> =
            BTreeMap::new();
        let mut approval_hashes: BTreeMap<(String, PathBuf), Option<u64>> = BTreeMap::new();
        for (code, locale) in &locales {
            if *code == source_locale {
                continue;
            }
            for (rel, file) in &locale.files {
                let approvals_path = crate::metadata::approvals_path_for_catalog(&file.path);
                let text = crate::metadata::read_capped_text(
                    &approvals_path,
                    crate::metadata::MAX_METADATA_BYTES,
                );
                approval_hashes.insert(
                    (code.clone(), rel.clone()),
                    text.as_ref().map(|t| crate::metadata::stable_hash(t)),
                );
                let Some(text) = text else { continue };
                for (id, record) in crate::metadata::parse_approvals_json_for(&text, code, rel) {
                    approvals.insert(
                        crate::metadata::ApprovalKey {
                            locale: code.clone(),
                            relative_path: rel.clone(),
                            entry_key: crate::catalog::EntryKey::parse(&id),
                        },
                        record,
                    );
                }
            }
        }
        let mut approvals_dirty: BTreeSet<(String, PathBuf)> = BTreeSet::new();
        for (key, record) in state.take_legacy_approvals() {
            if key.locale == source_locale
                || !locales
                    .get(&key.locale)
                    .is_some_and(|l| l.files.contains_key(&key.relative_path))
            {
                continue;
            }
            approvals.entry(key.clone()).or_insert(record);
            approvals_dirty.insert((key.locale, key.relative_path));
        }
        Ok(Self {
            root,
            locales_root,
            source_locale,
            source_locale_saved,
            state,
            approvals,
            approvals_dirty,
            locales,
            warnings,
            generation: 0,
            approval_hashes,
            source_meta_hash,
            duplicate_cache: std::cell::RefCell::new(BTreeMap::new()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Non-fatal problems found while opening (skipped catalogs, …).
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Content generation, bumped on every mutation. Cache key for
    /// derived views (UI rows/statistics) so they need not recompute
    /// from scratch on every frame.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn bump_generation(&mut self) {
        self.generation += 1;
        self.duplicate_cache.borrow_mut().clear();
    }

    /// Duplicate entry keys in one target catalog (cached per
    /// generation — validation would otherwise rescan per entry).
    pub fn duplicate_keys_for(&self, locale: &str, rel: &Path) -> Vec<EntryKey> {
        let cache_key = (locale.to_string(), rel.to_path_buf());
        if let Some(cached) = self.duplicate_cache.borrow().get(&cache_key) {
            return cached.clone();
        }
        let computed = self
            .file_for(locale, rel)
            .map(|f| f.duplicate_keys())
            .unwrap_or_default();
        self.duplicate_cache
            .borrow_mut()
            .insert(cache_key, computed.clone());
        computed
    }

    /// Number of (non-term) source entries in one catalog file.
    pub fn source_file_message_total(&self, rel: &Path) -> usize {
        self.source_file(rel)
            .map(|f| f.message_count())
            .unwrap_or(0)
    }

    pub fn locales_root(&self) -> &Path {
        &self.locales_root
    }

    /// Locales container relative to the project root, slash-joined
    /// (`"locales"`, or `""` for root-level locales and for the
    /// single-locale-folder layout where the root *is* the locale).
    pub fn locales_root_rel_to_root(&self) -> String {
        match self.locales_root.strip_prefix(&self.root) {
            Ok(rel) => rel
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => String::new(),
        }
    }

    /// Whether this project is the single-locale-folder layout (the
    /// opened folder itself is one locale; `locales_root` is then
    /// its parent, outside `root`).
    pub fn is_single_locale_project(&self) -> bool {
        self.locales_root.strip_prefix(&self.root).is_err()
    }

    /// Ground-truth snapshot of the files GitHub sync may read:
    /// every catalog (verified against its load-time disk hash,
    /// like `save_file`) plus sibling approvals files that exist
    /// on disk. Paths are relative to the project root.
    pub fn local_sync_files(&self) -> Result<Vec<LocalSyncFile>, ProjectError> {
        let mut out = Vec::new();
        let mut paths: Vec<(PathBuf, PathBuf)> = Vec::new();
        for locale in self.locales.values() {
            for file in locale.files.values() {
                paths.push((file.path.clone(), file.path.clone()));
                let approvals = crate::metadata::approvals_path_for_catalog(&file.path);
                // Only approvals resolving inside the root may be
                // uploaded; a symlinked approvals file pointing outside
                // must not leak outside content into a push.
                if approvals.exists() && ensure_contained(&self.root, &approvals).is_ok() {
                    paths.push((approvals.clone(), approvals));
                }
            }
        }
        paths.sort();
        paths.dedup();
        for (path, _) in &paths {
            let rel = path
                .strip_prefix(&self.root)
                .map_err(|_| ProjectError::Io {
                    path: path.clone(),
                    message: "catalog is outside the project root".to_string(),
                })?
                .to_path_buf();
            let hash_checked = self
                .locales
                .values()
                .flat_map(|l| l.files.values())
                .find(|f| &f.path == path);
            if let Some(file) = hash_checked
                && file.existed_on_disk
                && let Some(expected) = file.on_disk_hash
            {
                // Capped read: a file grown externally past the intake
                // limit reports as a conflict, never an unbounded read.
                match read_catalog_text(path) {
                    Ok(current) if hash_text(&current) == expected => {
                        out.push(LocalSyncFile {
                            relative_path: rel,
                            text: current,
                        });
                        continue;
                    }
                    _ => return Err(ProjectError::Conflict(path.clone())),
                }
            }
            let text = read_catalog_text(path)?;
            out.push(LocalSyncFile {
                relative_path: rel,
                text,
            });
        }
        Ok(out)
    }

    pub fn source_locale(&self) -> &str {
        &self.source_locale
    }

    /// Whether the source locale was remembered for this project (loaded
    /// from `.fluent-editor/project.meta` or chosen earlier in this
    /// session). When `false`, this project has never been opened with a
    /// confirmed choice — the UI asks the user to pick on first opening,
    /// with [`Self::source_locale`] as the heuristic suggestion.
    pub fn has_saved_source_locale(&self) -> bool {
        self.source_locale_saved
    }

    pub fn locale_codes(&self) -> Vec<String> {
        self.locales.keys().cloned().collect()
    }

    pub fn locale(&self, code: &str) -> Option<&LocaleCatalog> {
        self.locales.get(code)
    }

    pub fn source_catalog(&self) -> &LocaleCatalog {
        // Invariant: source_locale always names an existing locale.
        self.locales
            .get(&self.source_locale)
            .expect("source locale must exist")
    }

    pub fn locales(&self) -> &BTreeMap<String, LocaleCatalog> {
        &self.locales
    }

    /// Choose the source locale and remember it for this project, so the
    /// next open restores the same choice (see
    /// [`Self::has_saved_source_locale`]). All validation/progress derives
    /// from the source, so this takes effect everywhere immediately.
    ///
    /// The preference is persisted first; if writing it fails the current
    /// source locale is left untouched and the error is returned.
    pub fn set_source_locale(&mut self, code: &str) -> Result<(), ProjectError> {
        if !self.locales.contains_key(code) {
            return Err(ProjectError::UnknownLocale(code.to_string()));
        }
        // Refuse to overwrite a project.meta changed externally since
        // load, mirroring the catalog conflict check.
        let meta_path = crate::metadata::project_meta_path(&self.root);
        let exists = fs::symlink_metadata(&meta_path).is_ok();
        let current = crate::metadata::read_capped_text(&meta_path, 1024 * 1024)
            .map(|t| crate::metadata::stable_hash(&t));
        let unchanged = match (exists, current, self.source_meta_hash) {
            (false, _, None) => true,
            (true, Some(cur), Some(loaded)) => cur == loaded,
            _ => false,
        };
        if !unchanged {
            return Err(ProjectError::Conflict(meta_path));
        }
        crate::metadata::save_source_locale(&self.root, code)?;
        self.source_meta_hash = crate::metadata::read_capped_text(&meta_path, 1024 * 1024)
            .map(|t| crate::metadata::stable_hash(&t));
        self.source_locale = code.to_string();
        self.source_locale_saved = true;
        self.bump_generation();
        Ok(())
    }

    /// Union of relative catalog paths across source and all locales, sorted.
    pub fn all_relative_files(&self) -> Vec<PathBuf> {
        let mut set = std::collections::BTreeSet::new();
        for locale in self.locales.values() {
            set.extend(locale.files.keys().cloned());
        }
        set.into_iter().collect()
    }

    pub fn file_for(&self, locale: &str, rel: &Path) -> Option<&CatalogFile> {
        self.locales.get(locale).and_then(|l| l.files.get(rel))
    }

    pub fn source_file(&self, rel: &Path) -> Option<&CatalogFile> {
        self.source_catalog().files.get(rel)
    }

    pub fn is_source_locale(&self, code: &str) -> bool {
        code == self.source_locale
    }

    pub fn is_dirty(&self) -> bool {
        self.metadata_dirty()
            || self
                .locales
                .values()
                .any(|l| l.files.values().any(|f| f.is_dirty()))
    }

    /// Whether seed metadata (`.fluent-editor/state.tsv`) or any
    /// per-catalog approvals JSON has changes not yet written.
    /// (Approvals are normally saved immediately when recorded; this
    /// covers seed bookkeeping from catalog edits and one-time legacy
    /// migration.)
    pub fn metadata_dirty(&self) -> bool {
        self.state.is_dirty() || !self.approvals_dirty.is_empty()
    }

    pub fn dirty_file_count(&self) -> usize {
        self.locales
            .values()
            .flat_map(|l| l.files.values())
            .filter(|f| f.is_dirty())
            .count()
    }

    /// Validation of one source entry in one target locale.
    pub fn validate(
        &self,
        target_locale: &str,
        rel: &Path,
        source_entry: &crate::catalog::AstEntry,
        key: &EntryKey,
    ) -> crate::catalog::EntryValidation {
        let target_is_source = self.is_source_locale(target_locale);
        let (target_entry, copied) = match self.file_for(target_locale, rel) {
            Some(file) => (file.get_entry(key), file.copied_parts(key)),
            None => (None, Vec::new()),
        };
        let mut validation = validate_entry(
            Some(source_entry),
            target_entry,
            &copied,
            target_locale,
            target_is_source,
        );
        // Duplicate ids in the target catalog make every occurrence
        // suspect (lookups see only the first) — surface it as an error
        // here so progress, table, and editor all agree.
        if target_entry.is_some() && self.duplicate_keys_for(target_locale, rel).contains(key) {
            validation.issues.push(crate::catalog::ValidationIssue {
                severity: crate::catalog::Severity::Error,
                message: format!("duplicate message id {key} in this catalog"),
            });
            if validation.status == MessageStatus::Complete {
                validation.status = MessageStatus::Invalid;
            }
        }
        validation
    }

    /// Refine a validation status with approval metadata. A present,
    /// valid translation is Approved only while its approval record's
    /// target *and* source fingerprints still match the current
    /// contents; any edit on either side demotes it to Needs Review.
    /// Missing/Invalid always win over approval state, and the source
    /// locale itself never carries approvals.
    fn effective_status(
        &self,
        validation_status: MessageStatus,
        target_locale: &str,
        rel: &Path,
        source_entry: &crate::catalog::AstEntry,
        key: &EntryKey,
    ) -> TranslationStatus {
        let base: TranslationStatus = validation_status.into();
        if !matches!(base, TranslationStatus::Translated)
            || !self.locales.contains_key(target_locale)
        {
            return base;
        }
        if self.is_source_locale(target_locale) {
            return base;
        }
        let approval_key = crate::metadata::ApprovalKey {
            locale: target_locale.to_string(),
            relative_path: rel.to_path_buf(),
            entry_key: key.clone(),
        };
        let target_entry = self
            .file_for(target_locale, rel)
            .and_then(|f| f.get_entry(key));
        if let Some(record) = self.approvals.get(&approval_key) {
            let current = crate::metadata::ApprovalRecord {
                target_hash: crate::metadata::entry_fingerprint(target_entry),
                source_hash: crate::metadata::entry_fingerprint(Some(source_entry)),
            };
            return if current == *record {
                TranslationStatus::Approved
            } else {
                TranslationStatus::NeedsReview
            };
        }
        // No approval record: text identical to the source counts as
        // untranslated, however it got there. (Terms exempt — identical
        // by design.) An approval record above is what makes identical
        // text legitimately done.
        if !key.is_term() && crate::metadata::entries_identical(Some(source_entry), target_entry) {
            return TranslationStatus::Missing;
        }
        base
    }

    /// Effective status (validation + approval) of one source entry in
    /// one target locale — see [`TranslationStatus`].
    pub fn translation_status(
        &self,
        target_locale: &str,
        rel: &Path,
        source_entry: &crate::catalog::AstEntry,
        key: &EntryKey,
    ) -> TranslationStatus {
        let validation = self.validate(target_locale, rel, source_entry, key);
        self.effective_status(validation.status, target_locale, rel, source_entry, key)
    }

    /// Whether the target entry's editable content is exactly the
    /// source entry's (both present). Structural only — unlike the
    /// effective status, terms are not exempted here; callers decide
    /// how to present it. Used by the UI to offer "Keep source text &
    /// approve" exactly where it applies.
    pub fn is_identical_to_source(&self, target_locale: &str, rel: &Path, key: &EntryKey) -> bool {
        let source_entry = self.source_file(rel).and_then(|f| f.get_entry(key));
        let target_entry = self
            .file_for(target_locale, rel)
            .and_then(|f| f.get_entry(key));
        crate::metadata::entries_identical(source_entry, target_entry)
    }

    /// The stored approval record for one message, if any. Note a record
    /// can exist while the status is Needs Review (stale fingerprints)
    /// or even Missing/Invalid — the record alone never implies approval.
    pub fn approval_record(
        &self,
        target_locale: &str,
        rel: &Path,
        key: &EntryKey,
    ) -> Option<&crate::metadata::ApprovalRecord> {
        self.approvals.get(&crate::metadata::ApprovalKey {
            locale: target_locale.to_string(),
            relative_path: rel.to_path_buf(),
            entry_key: key.clone(),
        })
    }

    /// Approve the current target text of one message: records target
    /// and source fingerprints in the separate metadata store (saved
    /// immediately) so later edits on either side demote the message to
    /// Needs Review. Only a present, valid translation of a source
    /// message in a non-source locale can be approved. Approving an
    /// entry whose text is identical to the source is exactly how such
    /// text stops counting as untranslated (validation passes it with
    /// only the identical-text warning).
    pub fn approve(
        &mut self,
        target_locale: &str,
        rel: &Path,
        key: &EntryKey,
    ) -> Result<(), ProjectError> {
        if self.is_source_locale(target_locale) {
            return Err(ProjectError::CannotApprove(
                "the source locale does not need approval".to_string(),
            ));
        }
        let Some(source_entry) = self.source_file(rel).and_then(|f| f.get_entry(key)) else {
            return Err(ProjectError::CannotApprove(format!(
                "message {key} does not exist in the source catalog {}",
                rel.display()
            )));
        };
        let validation = self.validate(target_locale, rel, source_entry, key);
        if validation.status != MessageStatus::Complete {
            return Err(ProjectError::CannotApprove(format!(
                "message {key} in {target_locale} is {}, not translated and valid",
                match validation.status {
                    MessageStatus::Missing => "missing",
                    MessageStatus::Invalid => "invalid",
                    MessageStatus::Complete => "translated",
                }
            )));
        }
        let target_entry = self
            .file_for(target_locale, rel)
            .and_then(|f| f.get_entry(key));
        let record = crate::metadata::ApprovalRecord {
            target_hash: crate::metadata::entry_fingerprint(target_entry),
            source_hash: crate::metadata::entry_fingerprint(Some(source_entry)),
        };
        let approval_key = crate::metadata::ApprovalKey {
            locale: target_locale.to_string(),
            relative_path: rel.to_path_buf(),
            entry_key: key.clone(),
        };
        let file_key = (target_locale.to_string(), rel.to_path_buf());
        let was_dirty = self.approvals_dirty.contains(&file_key);
        let previous = self.approvals.insert(approval_key.clone(), record);
        self.approvals_dirty.insert(file_key.clone());
        if let Err(err) = self.save_approval_file(target_locale, rel) {
            match previous {
                Some(record) => {
                    self.approvals.insert(approval_key, record);
                }
                None => {
                    self.approvals.remove(&approval_key);
                }
            }
            if was_dirty {
                self.approvals_dirty.insert(file_key);
            } else {
                self.approvals_dirty.remove(&file_key);
            }
            return Err(err);
        }
        self.bump_generation();
        Ok(())
    }

    /// Keep the source text of one message as its translation and
    /// approve it in one step — for strings that are intentionally
    /// identical across locales (brand names, format strings, "OK").
    ///
    /// The target entry is made exactly equal to the source entry
    /// (all source parts copied in, target-only extra parts cleared;
    /// the target file/entry is created from the source structure when
    /// absent), then approved: the JSON approval record makes the
    /// identical text count as done instead of untranslated, and any
    /// later edit on either side demotes it to Needs Review again.
    pub fn keep_source_and_approve(
        &mut self,
        target_locale: &str,
        rel: &Path,
        key: &EntryKey,
    ) -> Result<(), ProjectError> {
        if self.is_source_locale(target_locale) {
            return Err(ProjectError::CannotApprove(
                "the source locale does not need approval".to_string(),
            ));
        }
        let (source_texts, source_parts): (Vec<(PatternPart, String)>, Vec<PatternPart>) = {
            let Some(source_entry) = self.source_file(rel).and_then(|f| f.get_entry(key)) else {
                return Err(ProjectError::CannotApprove(format!(
                    "message {key} does not exist in the source catalog {}",
                    rel.display()
                )));
            };
            // Validate before mutating anything: copying an invalid
            // source entry would fail approval *after* the target was
            // already rewritten, with no rollback.
            let self_validation = validate_entry(
                Some(source_entry),
                Some(source_entry),
                &[],
                target_locale,
                false,
            );
            if self_validation.status != MessageStatus::Complete {
                return Err(ProjectError::CannotApprove(format!(
                    "source message {key} in {} is itself invalid and cannot be kept as-is",
                    rel.display()
                )));
            }
            let parts = entry_parts(source_entry);
            (
                parts
                    .iter()
                    .map(|(part, pattern)| (part.clone(), pattern_to_text(pattern)))
                    .collect(),
                parts.iter().map(|(part, _)| part.clone()).collect(),
            )
        };
        // Clear any target-only parts so the result is truly identical.
        let extra_parts: Vec<PatternPart> = self
            .file_for(target_locale, rel)
            .and_then(|f| f.get_entry(key))
            .map(|entry| {
                entry_parts(entry)
                    .into_iter()
                    .map(|(part, _)| part)
                    .filter(|part| !source_parts.contains(part))
                    .collect()
            })
            .unwrap_or_default();
        let mut part_texts = source_texts;
        part_texts.extend(extra_parts.into_iter().map(|part| (part, String::new())));
        self.apply_edit(target_locale, rel, key, &part_texts)
            .map_err(ProjectError::CannotApprove)?;
        self.approve(target_locale, rel, key)
    }

    /// Remove any approval for one message (the message drops back to
    /// Translated — or to Missing when its text is identical to the
    /// source). Saved immediately, like [`Self::approve`]; revoking a
    /// message that was never approved is a no-op success. Revoking the
    /// last approval of a catalog deletes its approvals JSON file.
    pub fn revoke_approval(
        &mut self,
        target_locale: &str,
        rel: &Path,
        key: &EntryKey,
    ) -> Result<(), ProjectError> {
        let approval_key = crate::metadata::ApprovalKey {
            locale: target_locale.to_string(),
            relative_path: rel.to_path_buf(),
            entry_key: key.clone(),
        };
        let file_key = (target_locale.to_string(), rel.to_path_buf());
        let was_dirty = self.approvals_dirty.contains(&file_key);
        let Some(previous) = self.approvals.remove(&approval_key) else {
            return Ok(());
        };
        self.approvals_dirty.insert(file_key.clone());
        if let Err(err) = self.save_approval_file(target_locale, rel) {
            self.approvals.insert(approval_key, previous);
            if was_dirty {
                self.approvals_dirty.insert(file_key);
            } else {
                self.approvals_dirty.remove(&file_key);
            }
            return Err(err);
        }
        self.bump_generation();
        Ok(())
    }

    /// Write the approvals JSON file for one (locale, catalog) from the
    /// in-memory records, clearing its dirty marker on success. A
    /// missing catalog file makes this a no-op (records for it stay in
    /// memory and dirty).
    fn save_approval_file(&mut self, target_locale: &str, rel: &Path) -> Result<(), ProjectError> {
        let Some(catalog_path) = self.file_for(target_locale, rel).map(|f| f.path.clone()) else {
            return Ok(());
        };
        let approvals: BTreeMap<String, crate::metadata::ApprovalRecord> = self
            .approvals
            .iter()
            .filter(|(k, _)| k.locale == target_locale && k.relative_path == rel)
            .map(|(k, record)| (k.entry_key.to_string(), *record))
            .collect();
        // Refuse to overwrite an approvals file changed externally since
        // load (or created externally for a catalog open didn't know).
        let approvals_path = crate::metadata::approvals_path_for_catalog(&catalog_path);
        let file_key = (target_locale.to_string(), rel.to_path_buf());
        let exists_now = fs::symlink_metadata(&approvals_path).is_ok();
        let current =
            crate::metadata::read_capped_text(&approvals_path, crate::metadata::MAX_METADATA_BYTES)
                .map(|t| crate::metadata::stable_hash(&t));
        let unchanged = match self.approval_hashes.get(&file_key) {
            Some(Some(loaded)) => exists_now && current == Some(*loaded),
            Some(None) => !exists_now,
            None => !exists_now,
        };
        if !unchanged {
            return Err(ProjectError::Conflict(approvals_path));
        }
        crate::metadata::save_approvals_for(
            &catalog_path,
            target_locale,
            rel,
            &self.source_locale,
            &approvals,
        )?;
        let after =
            crate::metadata::read_capped_text(&approvals_path, crate::metadata::MAX_METADATA_BYTES)
                .map(|t| crate::metadata::stable_hash(&t));
        self.approval_hashes.insert(file_key.clone(), after);
        self.approvals_dirty.remove(&file_key);
        Ok(())
    }

    /// Translation progress of a locale (terms excluded), optionally
    /// restricted to one catalog file.
    pub fn progress(&self, target_locale: &str, only_rel: Option<&Path>) -> Progress {
        let mut progress = Progress::default();
        for (rel, source_file) in &self.source_catalog().files {
            if let Some(only) = only_rel
                && rel != only
            {
                continue;
            }
            for entry in source_file.entries() {
                if entry.key.is_term() {
                    continue;
                }
                progress.total += 1;
                let validation = self.validate(target_locale, rel, entry.entry, &entry.key);
                match self.effective_status(
                    validation.status,
                    target_locale,
                    rel,
                    entry.entry,
                    &entry.key,
                ) {
                    TranslationStatus::Missing => progress.missing += 1,
                    TranslationStatus::Invalid => progress.invalid += 1,
                    TranslationStatus::Translated => progress.translated += 1,
                    TranslationStatus::Approved => {
                        progress.translated += 1;
                        progress.approved += 1;
                    }
                    TranslationStatus::NeedsReview => {
                        progress.translated += 1;
                        progress.needs_review += 1;
                    }
                }
            }
        }
        progress
    }

    /// Translation + approval statistics for every locale, in locale
    /// order (the source locale included, flagged `is_source`).
    pub fn stats_by_locale(&self) -> Vec<LocaleStats> {
        self.locales
            .keys()
            .map(|code| LocaleStats {
                is_source: self.is_source_locale(code),
                progress: self.progress(code, None),
                locale: code.clone(),
            })
            .collect()
    }

    /// Translation + approval statistics per source catalog file within
    /// one locale (empty for an unknown locale).
    pub fn stats_by_file(&self, target_locale: &str) -> Vec<FileStats> {
        if !self.locales.contains_key(target_locale) {
            return Vec::new();
        }
        self.source_catalog()
            .files
            .keys()
            .map(|rel| FileStats {
                progress: self.progress(target_locale, Some(rel)),
                relative_path: rel.clone(),
            })
            .collect()
    }

    /// Reconcile persisted seed records for one target file with the
    /// file's in-memory copied-parts set (the source of truth within a
    /// session). Called after every operation that can create or clear
    /// copies — scaffolding, syncing, editing — so the on-disk metadata
    /// (written on save) matches what the catalogs will contain.
    fn sync_seeds_from_file(&mut self, locale: &str, rel: &Path) {
        if self.is_source_locale(locale) {
            return;
        }
        let seeds: Vec<crate::metadata::SeedKey> = match self.file_for(locale, rel) {
            Some(file) => file
                .copied_entries()
                .into_iter()
                .map(|(entry_key, part)| crate::metadata::SeedKey {
                    locale: locale.to_string(),
                    relative_path: rel.to_path_buf(),
                    entry_key,
                    part,
                })
                .collect(),
            None => return,
        };
        let seeds_for_hash = seeds.clone();
        self.state.replace_seeds(locale, rel, seeds);
        // Record the current source-part hash per seed, so reopening
        // still honors the seed after the source text moves on.
        let hashes: Vec<(crate::metadata::SeedKey, u64)> = {
            let mut v = Vec::new();
            if let Some(source_file) = self.source_file(rel) {
                for seed in &seeds_for_hash {
                    if let Some(entry) = source_file.get_entry(&seed.entry_key) {
                        for (part, pattern) in entry_parts(entry) {
                            if part == seed.part {
                                v.push((
                                    seed.clone(),
                                    crate::metadata::stable_hash(&pattern_to_text(pattern)),
                                ));
                            }
                        }
                    }
                }
            }
            v
        };
        for (seed, hash) in hashes {
            self.state.set_seed_source_hash(&seed, hash);
        }
    }

    /// Get (drawing from the source structure if absent) the target file
    /// for `rel` in `locale`, creating it in memory. It is written on the
    /// next save.
    pub fn ensure_target_file(
        &mut self,
        locale: &str,
        rel: &Path,
    ) -> Result<&mut CatalogFile, ProjectError> {
        if !self.locales.contains_key(locale) {
            return Err(ProjectError::UnknownLocale(locale.to_string()));
        }
        if !self.locales[locale].files.contains_key(rel) {
            let Some(source_file) = self.source_file(rel).cloned() else {
                return Err(ProjectError::UnknownFile(rel.to_path_buf()));
            };
            let path = self.locales[locale].dir.join(rel);
            let file = CatalogFile::from_source(&source_file, path);
            self.locales
                .get_mut(locale)
                .expect("locale checked")
                .files
                .insert(rel.to_path_buf(), file);
            // The scaffolded copies start untranslated — persist that so
            // they still do after a reopen. (Source locale never seeds.)
            self.sync_seeds_from_file(locale, rel);
            self.bump_generation();
        }
        Ok(self
            .locales
            .get_mut(locale)
            .expect("locale checked")
            .files
            .get_mut(rel)
            .expect("file ensured"))
    }

    /// Apply edited pattern texts for one entry in a target locale.
    /// Creates the target file/entry from the source structure as needed.
    pub fn apply_edit(
        &mut self,
        target_locale: &str,
        rel: &Path,
        key: &EntryKey,
        part_texts: &[(PatternPart, String)],
    ) -> Result<(), String> {
        // Clone the (single) source entry + key order up front so the
        // target file can be borrowed mutably right after.
        let (source_entry, source_order) = match self.source_file(rel) {
            Some(source) => (source.get_entry(key).cloned(), source.entry_keys()),
            None => (None, Vec::new()),
        };
        if self.file_for(target_locale, rel).is_none() {
            self.ensure_target_file(target_locale, rel)
                .map_err(|e| e.to_string())?;
        }
        let result = {
            let file = self
                .locales
                .get_mut(target_locale)
                .ok_or_else(|| format!("Unknown locale {target_locale}"))?
                .files
                .get_mut(rel)
                .ok_or_else(|| format!("Unknown catalog {}", rel.display()))?;
            file.apply_pattern_texts_from(source_entry.as_ref(), &source_order, key, part_texts)
        };
        if result.is_ok() {
            // Edited parts stop being untranslated copies; keep the
            // persisted seeds in step (written on the next save).
            self.sync_seeds_from_file(target_locale, rel);
            self.bump_generation();
        }
        result
    }

    /// Add any missing messages (copied from the source, marked as
    /// untranslated) to one target file. Returns how many were added.
    pub fn sync_file(&mut self, target_locale: &str, rel: &Path) -> Result<usize, ProjectError> {
        let source_file = self
            .source_file(rel)
            .cloned()
            .ok_or_else(|| ProjectError::UnknownFile(rel.to_path_buf()))?;
        let added = {
            let file = self.ensure_target_file(target_locale, rel)?;
            file.sync_from(&source_file)
        };
        self.sync_seeds_from_file(target_locale, rel);
        self.bump_generation();
        // Syncing is a deliberate, button-level action: persist the seed
        // bookkeeping right away (best effort — a failure leaves the
        // metadata dirty for the next Save all, and load-time pruning
        // drops seeds whose text no longer equals the source anyway).
        if self.state.is_dirty() {
            let _ = self.state.save(&self.root);
        }
        Ok(added)
    }

    /// Message keys of one catalog file across all locales: source
    /// order first, then keys that only exist in some target locale
    /// (in locale order, then file order).
    pub fn table_keys(&self, rel: &Path) -> Vec<EntryKey> {
        let mut keys: Vec<EntryKey> = Vec::new();
        if let Some(source_file) = self.source_file(rel) {
            keys.extend(source_file.entry_keys());
        }
        for locale in self.locales.values() {
            if let Some(file) = locale.files.get(rel) {
                for key in file.entry_keys() {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
            }
        }
        keys
    }

    /// Build multilingual-table rows for one catalog file and the given
    /// locales (columns). Locales that don't exist yield Missing cells;
    /// the source locale may be included like any other.
    pub fn table_rows(&self, rel: &Path, locales: &[String]) -> Vec<TableRow> {
        let mut rows = Vec::new();
        for key in self.table_keys(rel) {
            let source_entry = self
                .source_file(rel)
                .and_then(|f| f.get_entry(&key))
                .cloned();
            let mut cells: BTreeMap<String, TableCell> = BTreeMap::new();
            for locale in locales {
                let target_entry = self.file_for(locale, rel).and_then(|f| f.get_entry(&key));
                let status = match &source_entry {
                    Some(source) => self.translation_status(locale, rel, source, &key),
                    None => {
                        // Target-only entry: no source to validate
                        // against, so present valid text is Translated.
                        let copied = self
                            .file_for(locale, rel)
                            .map_or_else(Vec::new, |f| f.copied_parts(&key));
                        let validation = validate_entry(
                            None,
                            target_entry,
                            &copied,
                            locale,
                            self.is_source_locale(locale),
                        );
                        TranslationStatus::from(validation.status)
                    }
                };
                cells.insert(
                    locale.clone(),
                    TableCell {
                        text: target_entry.map_or_else(String::new, entry_cell_text),
                        status,
                        present: target_entry.is_some(),
                        identical: crate::metadata::entries_identical(
                            source_entry.as_ref(),
                            target_entry,
                        ),
                        locale: locale.clone(),
                    },
                );
            }
            let worst_status = cells
                .values()
                .min_by_key(|c| c.status.severity_rank())
                .map(|c| c.status)
                .unwrap_or(TranslationStatus::Translated);
            rows.push(TableRow {
                relative_path: rel.to_path_buf(),
                source_text: source_entry
                    .as_ref()
                    .map_or_else(String::new, entry_cell_text),
                source_has_value: source_entry.as_ref().is_some_and(|entry| {
                    entry_parts(entry)
                        .iter()
                        .any(|(part, _)| matches!(part, PatternPart::Value))
                }),
                key,
                cells,
                worst_status,
            });
        }
        rows
    }

    /// Apply one table-cell edit: replaces only the entry's value part
    /// in `locale` (creating the target file/entry from the source
    /// structure as needed; attributes are preserved). Empty text
    /// clears the translation. The source locale is read-only here, and
    /// attribute-only source entries have no value to edit — both are
    /// rejected with a message; use the detailed editor for those.
    pub fn apply_table_edit(
        &mut self,
        locale: &str,
        rel: &Path,
        key: &EntryKey,
        text: &str,
    ) -> Result<(), String> {
        if self.is_source_locale(locale) {
            return Err(
                "The source locale is read-only in the table; edit source text in the \
                 detailed editor."
                    .to_string(),
            );
        }
        let Some(source_entry) = self.source_file(rel).and_then(|f| f.get_entry(key)) else {
            return Err(format!(
                "Message {key} does not exist in the source catalog {} and cannot be \
                 edited in the table.",
                rel.display()
            ));
        };
        let has_value = entry_parts(source_entry)
            .iter()
            .any(|(part, _)| matches!(part, PatternPart::Value));
        if !has_value {
            return Err(format!(
                "Message {key} has no value part in the source (attributes only); \
                 edit it in the detailed editor."
            ));
        }
        self.apply_edit(locale, rel, key, &[(PatternPart::Value, text.to_string())])
    }

    /// Create a brand-new locale from the source catalog structure:
    /// directories and files are created on disk immediately (source text
    /// copied in, messages marked untranslated), so the new locale is a
    /// valid, complete starting point committed exactly like the source.
    pub fn create_language(&mut self, code: &str) -> Result<String, ProjectError> {
        let code = validate_locale_code(code).map_err(ProjectError::InvalidLocaleCode)?;
        if self.locales.contains_key(&code) {
            return Err(ProjectError::LocaleExists(code));
        }
        let source = self.source_catalog().clone();
        let dir = self.locales_root.join(&code);
        // Claim the directory exclusively: an existing directory (even a
        // broken symlink, which `exists()` reports as absent) held no
        // catalogs when opened or appeared since — refuse to guess, and
        // never write through a pre-placed symlink.
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ProjectError::LocaleExists(code));
            }
            Err(e) => return Err(io_err(&dir, &e)),
        }
        let mut files: BTreeMap<PathBuf, CatalogFile> = BTreeMap::new();
        let mut created_files: Vec<PathBuf> = Vec::new();
        let result = (|| -> Result<(), ProjectError> {
            for (rel, source_file) in &source.files {
                let path = dir.join(rel);
                let mut file = CatalogFile::from_source(source_file, path.clone());
                let text = render_file(&file)?;
                atomic_write_checked(&self.locales_root, &path, &text, None, false)?;
                created_files.push(path);
                file.mark_saved(&text);
                files.insert(rel.clone(), file);
            }
            Ok(())
        })();
        if let Err(err) = result {
            // Best-effort cleanup so a failed creation leaves no half
            // locale: remove only files we created, then the (now
            // claimed-by-us) directory itself — never recursively, so a
            // file another process dropped in meanwhile survives.
            for path in &created_files {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(&dir);
            return Err(err);
        }
        // Record every copied part as an untranslated seed and persist
        // the metadata together with the new catalogs: a brand-new
        // language must start (and stay, across reopens) 0% translated.
        let was_dirty = self.state.is_dirty();
        for (rel, file) in &files {
            for (entry_key, part) in file.copied_entries() {
                let seed = crate::metadata::SeedKey {
                    locale: code.clone(),
                    relative_path: rel.clone(),
                    entry_key: entry_key.clone(),
                    part: part.clone(),
                };
                self.state.add_seed(seed.clone());
                if let Some(hash) = source
                    .files
                    .get(rel)
                    .and_then(|sf| sf.get_entry(&entry_key))
                    .and_then(|e| {
                        entry_parts(e)
                            .into_iter()
                            .find(|(p, _)| p == &part)
                            .map(|(_, pat)| crate::metadata::stable_hash(&pattern_to_text(pat)))
                    })
                {
                    self.state.set_seed_source_hash(&seed, hash);
                }
            }
        }
        if let Err(err) = self.state.save(&self.root) {
            // Roll back the seed records and the half-created locale.
            for rel in files.keys() {
                self.state
                    .replace_seeds(&code, rel, Vec::<crate::metadata::SeedKey>::new());
            }
            self.state.set_dirty(was_dirty);
            for path in &created_files {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(&dir);
            return Err(err);
        }
        self.locales.insert(
            code.clone(),
            LocaleCatalog {
                code: code.clone(),
                dir,
                files,
            },
        );
        self.bump_generation();
        Ok(code)
    }

    /// Save one file if dirty. Refuses (Conflict) when the file changed on
    /// disk since it was loaded.
    pub fn save_file(&mut self, locale: &str, rel: &Path) -> Result<(), ProjectError> {
        let file = self
            .locales
            .get_mut(locale)
            .and_then(|l| l.files.get_mut(rel))
            .ok_or_else(|| ProjectError::UnknownFile(rel.to_path_buf()))?;
        if !file.is_dirty() {
            return Ok(());
        }
        // Render first (the slow part), then let the checked write
        // re-verify the on-disk hash immediately before the rename —
        // and, for files scaffolded in memory, refuse to clobber a
        // file that appeared externally since open.
        let rendered = render_file(file)?;
        let expected_hash = file.on_disk_hash;
        let must_exist = file.existed_on_disk;
        let path = file.path.clone();
        let base = self.locales_root.clone();
        atomic_write_checked(&base, &path, &rendered, expected_hash, must_exist)?;
        file.mark_saved(&rendered);
        Ok(())
    }

    /// Save every dirty file; per-file failures are collected in the report
    /// instead of aborting the remaining saves.
    pub fn save_all(&mut self) -> SaveReport {
        let mut report = SaveReport::default();
        let mut targets: Vec<(String, PathBuf)> = Vec::new();
        for (code, locale) in &self.locales {
            for (rel, file) in &locale.files {
                if file.is_dirty() {
                    targets.push((code.clone(), rel.clone()));
                }
            }
        }
        let mut failed_catalogs: BTreeSet<(String, PathBuf)> = BTreeSet::new();
        for (code, rel) in targets {
            match self.save_file(&code, &rel) {
                Ok(()) => {
                    if let Some(file) = self.file_for(&code, &rel) {
                        report.saved.push(file.path.clone());
                    }
                }
                Err(ProjectError::Conflict(path)) => {
                    failed_catalogs.insert((code, rel));
                    report.problems.push(SaveProblem {
                        path,
                        message: "Changed on disk since it was opened; reload before saving."
                            .to_string(),
                        conflict: true,
                    });
                }
                Err(err) => {
                    failed_catalogs.insert((code.clone(), rel.clone()));
                    let path = self
                        .file_for(&code, &rel)
                        .map(|f| f.path.clone())
                        .unwrap_or_else(|| rel.clone());
                    report.problems.push(SaveProblem {
                        path,
                        message: err.to_string(),
                        conflict: false,
                    });
                }
            }
        }
        // Persist seed + approval metadata alongside the catalogs so
        // both halves of the project reach disk together. Approval
        // files whose catalog failed to save are skipped (left dirty
        // for a retry) so an approval never lands on disk covering
        // text that didn't. Failures are reported like file failures;
        // metadata is never silently dropped.
        if self.state.is_dirty() {
            match self.state.save(&self.root) {
                Ok(()) => report.metadata_saved = true,
                Err(err) => report.problems.push(SaveProblem {
                    path: crate::metadata::state_path(&self.root),
                    message: format!("Could not save seed metadata: {err}"),
                    conflict: false,
                }),
            }
        }
        let dirty_approvals: Vec<(String, PathBuf)> =
            self.approvals_dirty.iter().cloned().collect();
        for (code, rel) in dirty_approvals {
            if failed_catalogs.contains(&(code.clone(), rel.clone())) {
                continue;
            }
            let path = self
                .file_for(&code, &rel)
                .map(|f| crate::metadata::approvals_path_for_catalog(&f.path))
                .unwrap_or_else(|| rel.clone());
            match self.save_approval_file(&code, &rel) {
                Ok(()) => report.metadata_saved = true,
                Err(err) => report.problems.push(SaveProblem {
                    path,
                    message: format!("Could not save approvals metadata: {err}"),
                    conflict: false,
                }),
            }
        }
        report
    }
}

/// Display/edit text of one entry for a table cell: the value part when
/// present, otherwise all parts joined as `label text` lines.
fn entry_cell_text(entry: &crate::catalog::AstEntry) -> String {
    let parts = entry_parts(entry);
    if let Some((_, pattern)) = parts
        .iter()
        .find(|(part, _)| matches!(part, PatternPart::Value))
    {
        return pattern_to_text(pattern);
    }
    parts
        .iter()
        .map(|(part, pattern)| format!("{} {}", part.label(), pattern_to_text(pattern)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Filter table rows by a case-insensitive query (matched against the
/// key, the source text, and the considered locales' cell texts) and,
/// optionally, an exact status that at least one considered cell must
/// have. `locales` scopes both tests; empty means all cells in the row.
pub fn filter_table_rows(
    rows: &[TableRow],
    query: &str,
    status: Option<TranslationStatus>,
    locales: &[String],
) -> Vec<TableRow> {
    let needle = query.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            let considered: Vec<&TableCell> = if locales.is_empty() {
                row.cells.values().collect()
            } else {
                locales.iter().filter_map(|l| row.cells.get(l)).collect()
            };
            if let Some(wanted) = status
                && !considered.iter().any(|c| c.status == wanted)
            {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            if row.key.to_string().to_lowercase().contains(&needle)
                || row.source_text.to_lowercase().contains(&needle)
            {
                return true;
            }
            considered
                .iter()
                .any(|c| c.text.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

/// Sort table rows in place (see [`TableSort`]); key breaks all ties so
/// the order is stable and predictable.
pub fn sort_table_rows(rows: &mut [TableRow], sort: TableSort) {
    match sort {
        TableSort::KeyAsc => rows.sort_by(|a, b| a.key.cmp(&b.key)),
        TableSort::KeyDesc => rows.sort_by(|a, b| b.key.cmp(&a.key)),
        TableSort::SourceAsc => rows.sort_by(|a, b| {
            a.source_text
                .to_lowercase()
                .cmp(&b.source_text.to_lowercase())
                .then_with(|| a.key.cmp(&b.key))
        }),
        TableSort::SourceDesc => rows.sort_by(|a, b| {
            b.source_text
                .to_lowercase()
                .cmp(&a.source_text.to_lowercase())
                .then_with(|| a.key.cmp(&b.key))
        }),
        TableSort::StatusWorstFirst => rows.sort_by(|a, b| {
            a.worst_status
                .severity_rank()
                .cmp(&b.worst_status.severity_rank())
                .then_with(|| a.key.cmp(&b.key))
        }),
    }
}

/// A persisted seed is still valid while the target part still holds
/// the source text it was copied from: either it still equals the
/// current source text, or it hashes to the source-part hash recorded
/// when the seed was created (`source_hash`, 0 for legacy records) —
/// a source that moved on must not strand its old copies as counted
/// translations. Anything else is a stale record from an external
/// edit, dropped silently instead of masking real translations.
fn seed_still_copied(
    locales: &BTreeMap<String, LocaleCatalog>,
    source_locale: &str,
    seed: &crate::metadata::SeedKey,
    source_hash: u64,
) -> bool {
    if seed.locale == source_locale || seed.entry_key.is_term() {
        return false;
    }
    let part_text = |locale: &str| -> Option<String> {
        let file = locales.get(locale)?.files.get(&seed.relative_path)?;
        let entry = file.get_entry(&seed.entry_key)?;
        entry_parts(entry)
            .into_iter()
            .find(|(part, _)| *part == seed.part)
            .map(|(_, pattern)| pattern_to_text(pattern))
    };
    let Some(target_text) = part_text(&seed.locale) else {
        return false;
    };
    if target_text.is_empty() {
        return false;
    }
    if part_text(source_locale).as_deref() == Some(target_text.as_str()) {
        return true;
    }
    source_hash != 0 && crate::metadata::stable_hash(&target_text) == source_hash
}

fn pick_source_locale(locales: &BTreeMap<String, LocaleCatalog>) -> Option<String> {
    let codes: Vec<&String> = locales.keys().collect();
    for preferred in ["en-US", "en"] {
        if let Some(code) = codes.iter().find(|c| c.eq_ignore_ascii_case(preferred)) {
            return Some((*code).clone());
        }
    }
    if let Some(code) = codes.iter().find(|c| {
        let lower = c.to_ascii_lowercase();
        lower.starts_with("en-") || lower.starts_with("en_")
    }) {
        return Some((*code).clone());
    }
    codes.first().map(|c| (*c).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_code_validation() {
        assert_eq!(validate_locale_code("fr").unwrap(), "fr");
        assert_eq!(validate_locale_code("en-GB").unwrap(), "en-GB");
        assert_eq!(validate_locale_code("pt_BR").unwrap(), "pt-BR");
        assert_eq!(validate_locale_code("zh-Hans").unwrap(), "zh-Hans");
        assert_eq!(validate_locale_code(" es-419 ").unwrap(), "es-419");
        assert!(validate_locale_code("").is_err());
        assert!(validate_locale_code("f").is_err());
        assert!(validate_locale_code("français").is_err());
        assert!(validate_locale_code("../fr").is_err());
        assert!(validate_locale_code("fr/../../etc").is_err());
        assert!(validate_locale_code("fr\\de").is_err());
        assert!(validate_locale_code("english").is_err());
    }

    #[test]
    fn source_locale_preference() {
        let make = |codes: &[&str]| {
            let mut map = BTreeMap::new();
            for code in codes {
                map.insert(
                    (*code).to_string(),
                    LocaleCatalog {
                        code: (*code).to_string(),
                        dir: PathBuf::from(code),
                        files: BTreeMap::new(),
                    },
                );
            }
            pick_source_locale(&map)
        };
        assert_eq!(make(&["fr", "en-US", "de"]).unwrap(), "en-US");
        assert_eq!(make(&["fr", "en", "de"]).unwrap(), "en");
        assert_eq!(make(&["fr", "en-GB"]).unwrap(), "en-GB");
        assert_eq!(make(&["fr", "de"]).unwrap(), "de");
    }
}
