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

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::catalog::{
    CatalogFile, EntryKey, MessageStatus, PatternPart, RenderError, hash_text, render_file,
    validate_entry,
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

#[derive(Clone, Debug)]
pub struct LocaleCatalog {
    pub code: String,
    pub dir: PathBuf,
    /// Catalogs by path relative to the locale directory.
    pub files: BTreeMap<PathBuf, CatalogFile>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub translated: usize,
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
}

impl SaveReport {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }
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
    locales: BTreeMap<String, LocaleCatalog>,
}

fn is_skipped_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name) || name.starts_with('.')
}

fn is_ftl(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ftl"))
}

/// Does `dir` contain any `.ftl` file within `depth` levels below it?
fn contains_ftl(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && is_ftl(&path) {
            return true;
        }
        if depth > 0 && path.is_dir() {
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
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !is_skipped_dir(name) && contains_ftl(&path, 6) {
                return true;
            }
        }
    }
    false
}

fn collect_ftl_files(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, PathBuf)>, depth: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_file() && is_ftl(&path) {
            if let Ok(rel) = path.strip_prefix(base) {
                out.push((rel.to_path_buf(), path));
            }
        } else if depth > 0 && path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !is_skipped_dir(name) {
                collect_ftl_files(&path, base, out, depth - 1);
            }
        }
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

/// Write `contents` to `path` atomically: temp file in the same directory,
/// fsync, preserve existing permissions, then rename over the target.
pub fn atomic_write(path: &Path, contents: &str) -> Result<(), ProjectError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| io_err(parent, &e))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("catalog.ftl");
    let tmp_path = parent.join(format!(
        ".{file_name}.fluent-editor-{}.tmp",
        std::process::id()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let _ = fs::remove_file(&tmp_path);
        let mut tmp = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        tmp.write_all(contents.as_bytes())?;
        tmp.sync_all()?;
        drop(tmp);
        #[cfg(unix)]
        if let Ok(meta) = fs::metadata(path) {
            let _ = fs::set_permissions(&tmp_path, meta.permissions());
        }
        fs::rename(&tmp_path, path)
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(io_err(path, &err));
    }
    Ok(())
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

        // 1) A well-known container directory holds the locales.
        let mut locales_root: Option<PathBuf> = None;
        for candidate in CONTAINER_CANDIDATES {
            let dir = root.join(candidate);
            if dir.is_dir() && has_locale_children(&dir) {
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
                collect_ftl_files(&root, &root, &mut found, 0);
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
            let mut children: Vec<PathBuf> = fs::read_dir(&locales_root)
                .map_err(|e| io_err(&locales_root, &e))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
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
        for (code, dir) in locale_dirs {
            let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
            collect_ftl_files(&dir, &dir, &mut found, 8);
            let mut files: BTreeMap<PathBuf, CatalogFile> = BTreeMap::new();
            for (rel, path) in found {
                let text = fs::read_to_string(&path).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::InvalidData {
                        ProjectError::Io {
                            path: path.clone(),
                            message: format!("file is not valid UTF-8 ({e})"),
                        }
                    } else {
                        io_err(&path, &e)
                    }
                })?;
                files.insert(rel.clone(), CatalogFile::parse_text(rel, path, &text));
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
        Ok(Self {
            root,
            locales_root,
            source_locale,
            source_locale_saved,
            locales,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn locales_root(&self) -> &Path {
        &self.locales_root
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
        crate::metadata::save_source_locale(&self.root, code)?;
        self.source_locale = code.to_string();
        self.source_locale_saved = true;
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
        self.locales
            .values()
            .any(|l| l.files.values().any(|f| f.is_dirty()))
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
        validate_entry(
            Some(source_entry),
            target_entry,
            &copied,
            target_locale,
            target_is_source,
        )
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
                match validation.status {
                    MessageStatus::Complete => progress.translated += 1,
                    MessageStatus::Missing => progress.missing += 1,
                    MessageStatus::Invalid => progress.invalid += 1,
                }
            }
        }
        progress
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
        let file = self
            .locales
            .get_mut(target_locale)
            .ok_or_else(|| format!("Unknown locale {target_locale}"))?
            .files
            .get_mut(rel)
            .ok_or_else(|| format!("Unknown catalog {}", rel.display()))?;
        file.apply_pattern_texts_from(source_entry.as_ref(), &source_order, key, part_texts)
    }

    /// Add any missing messages (copied from the source, marked as
    /// untranslated) to one target file. Returns how many were added.
    pub fn sync_file(&mut self, target_locale: &str, rel: &Path) -> Result<usize, ProjectError> {
        let source_file = self
            .source_file(rel)
            .cloned()
            .ok_or_else(|| ProjectError::UnknownFile(rel.to_path_buf()))?;
        let file = self.ensure_target_file(target_locale, rel)?;
        Ok(file.sync_from(&source_file))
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
        if dir.exists() {
            // A directory with that name exists but held no catalogs when
            // the project was opened (or appeared since). Refuse to guess.
            return Err(ProjectError::LocaleExists(code));
        }
        let mut files: BTreeMap<PathBuf, CatalogFile> = BTreeMap::new();
        let mut created_files: Vec<PathBuf> = Vec::new();
        let result = (|| -> Result<(), ProjectError> {
            for (rel, source_file) in &source.files {
                let path = dir.join(rel);
                let mut file = CatalogFile::from_source(source_file, path.clone());
                let text = render_file(&file)?;
                atomic_write(&path, &text)?;
                created_files.push(path);
                file.mark_saved(&text);
                files.insert(rel.clone(), file);
            }
            Ok(())
        })();
        if let Err(err) = result {
            // Best-effort cleanup so a failed creation leaves no half locale.
            for path in &created_files {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir_all(&dir);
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
        if file.existed_on_disk
            && let Some(expected_hash) = file.on_disk_hash
        {
            match fs::read_to_string(&file.path) {
                Ok(current) if hash_text(&current) == expected_hash => {}
                Ok(_) => return Err(ProjectError::Conflict(file.path.clone())),
                Err(_) => return Err(ProjectError::Conflict(file.path.clone())),
            }
        }
        let rendered = render_file(file)?;
        atomic_write(&file.path, &rendered)?;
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
        for (code, rel) in targets {
            match self.save_file(&code, &rel) {
                Ok(()) => {
                    if let Some(file) = self.file_for(&code, &rel) {
                        report.saved.push(file.path.clone());
                    }
                }
                Err(ProjectError::Conflict(path)) => report.problems.push(SaveProblem {
                    path,
                    message: "Changed on disk since it was opened; reload before saving."
                        .to_string(),
                    conflict: true,
                }),
                Err(err) => {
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
        report
    }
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
