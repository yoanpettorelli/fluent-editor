//! Application state and top-level layout.
//!
//! Rendering is split across `sidebar.rs` (languages/files), `editor.rs`
//! (the selected message) and `dialogs.rs` (modals); this file owns the
//! shared state, actions (open/save/reload/new language), the message
//! list model and the overall panel layout.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{self, CentralPanel, Key, Panel, Ui};

use fluent_editor::catalog::{
    AstEntry, EntryKey, PatternPart, entry_comment, entry_parts, pattern_to_text,
};
use fluent_editor::project::Project;

#[cfg(feature = "github")]
use super::theme::secondary_button;
use super::theme::{
    BG, INK, MISSING, MUTED, SURFACE, bold, ghost_button, nav_item, primary_button, section_title,
    text,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusFilter {
    All,
    Missing,
    Invalid,
    Translated,
    Approved,
    NeedsReview,
}

impl StatusFilter {
    pub fn label(self) -> &'static str {
        match self {
            StatusFilter::All => "All",
            StatusFilter::Missing => "Missing",
            StatusFilter::Invalid => "Invalid",
            StatusFilter::Translated => "Translated",
            StatusFilter::Approved => "Approved",
            StatusFilter::NeedsReview => "Needs Review",
        }
    }
    fn matches(self, status: fluent_editor::project::TranslationStatus) -> bool {
        match self {
            StatusFilter::All => true,
            StatusFilter::Missing => status.is_missing(),
            StatusFilter::Invalid => status.is_invalid(),
            StatusFilter::Translated => status.is_translated(),
            StatusFilter::Approved => status.is_approved(),
            StatusFilter::NeedsReview => status.needs_review(),
        }
    }
}

/// Top-level central views. The detailed message editor stays the
/// default; the overview and table are alternatives over the same
/// project state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum View {
    Overview,
    #[default]
    Editor,
    Table,
}

impl View {
    pub fn label(self) -> &'static str {
        match self {
            View::Overview => "Overview",
            View::Editor => "Editor",
            View::Table => "Table",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DraftPart {
    pub part: PatternPart,
    pub text: String,
}

/// Editable texts for the currently selected entry. Drafts are the source
/// of truth *while typing*; valid drafts are applied to the catalog model
/// immediately (see `apply_drafts`), invalid ones are held back with the
/// syntax error shown.
#[derive(Clone, Debug)]
pub struct DraftSet {
    pub entry_key: String,
    pub parts: Vec<DraftPart>,
    pub syntax_error: Option<String>,
    /// (file, target locale) the drafts were built for. Identity is the
    /// full context — keying by entry id alone let drafts leak across
    /// same-key entries in other files/locales.
    pub file: Option<PathBuf>,
    pub locale: Option<String>,
}

/// One row of the message list (derived from source + target files).
#[derive(Clone)]
pub struct MessageRow {
    pub key: EntryKey,
    /// Effective status incl. approval state (Missing / Invalid /
    /// Translated / Approved / Needs Review).
    pub status: fluent_editor::project::TranslationStatus,
    pub extra: bool,
    pub search_text: String,
    pub preview: String,
}

/// Should the first-open source-locale picker be shown for this
/// project? Only when no preference was ever remembered, there is an
/// actual choice to make, and the user hasn't dismissed the prompt for
/// this project root earlier in the session.
pub fn needs_source_prompt(project: &Project, dismissed: &HashSet<PathBuf>) -> bool {
    !project.has_saved_source_locale()
        && project.locale_codes().len() > 1
        && !dismissed.contains(project.root())
}

/// (root, generation, selected file, target locale, rows)
type RowsCacheEntry = (
    PathBuf,
    u64,
    Option<PathBuf>,
    Option<String>,
    Vec<MessageRow>,
);
/// (root, generation, focus locale, locale stats, file stats)
type OverviewCacheEntry = (
    PathBuf,
    u64,
    String,
    Vec<fluent_editor::project::LocaleStats>,
    Vec<fluent_editor::project::FileStats>,
);
/// (root, generation, visible locales, file filter, rows)
type TableCacheEntry = (
    PathBuf,
    u64,
    Vec<String>,
    Option<PathBuf>,
    Vec<fluent_editor::project::TableRow>,
);

pub struct FluentEditorApp {
    pub project: Option<Project>,
    pub error: Option<String>,
    pub target_locale: Option<String>,
    pub selected_file: Option<PathBuf>,
    pub selected_entry: Option<String>,
    pub search: String,
    pub filter: StatusFilter,
    pub drafts: Option<DraftSet>,
    /// Invalid drafts parked per (file, locale, entry-key) when the
    /// user navigates away, restored when they come back — navigation
    /// must never silently destroy held-back typed text.
    pub held_drafts: std::collections::HashMap<(Option<PathBuf>, Option<String>, String), DraftSet>,
    /// Generation-keyed cache of `all_rows()` (root, generation, file,
    /// locale) → rows. Recomputing validation + search text for every
    /// entry on every frame made large catalogs crawl.
    pub rows_cache: std::cell::RefCell<Option<RowsCacheEntry>>,
    /// Generation-keyed cache for the overview statistics.
    pub overview_cache: Option<OverviewCacheEntry>,
    /// Generation-keyed cache for the multilingual table rows.
    pub table_cache: std::cell::RefCell<Option<TableCacheEntry>>,
    pub view: View,
    /// Language whose per-file stats the dashboard shows.
    // Multilingual table view state.
    pub table_search: String,
    pub table_status_filter: Option<fluent_editor::project::TranslationStatus>,
    pub table_sort: fluent_editor::project::TableSort,
    /// Target locales hidden from the table (all shown by default).
    pub table_hidden_locales: HashSet<String>,
    pub table_show_source: bool,
    /// Resizable column widths by column id ("key", "source", locale).
    pub table_column_widths: std::collections::HashMap<String, f32>,
    /// File filter for the table view (`None` = all files, as in the
    /// mockup's global table).
    pub table_file_filter: Option<PathBuf>,
    /// Cell currently being edited: (locale, catalog file, entry-key
    /// display form). The file matters now that the table spans all
    /// catalogs — the same key can occur in several files.
    pub editing_table_cell: Option<(String, PathBuf, String)>,
    pub editing_table_text: String,
    /// Cell text as it was when the inline edit started; applying over
    /// a cell that changed underneath (e.g. fixed in the Editor view)
    /// is refused instead of silently overwriting the newer text.
    pub editing_table_seed: String,
    pub editing_table_error: Option<String>,
    pub editing_table_focus_pending: bool,
    // First-open source-locale picker.
    pub show_source_picker: bool,
    pub source_picker_choice: Option<String>,
    pub source_picker_error: Option<String>,
    /// Project roots whose source prompt was dismissed this session
    /// ("Not now"), so reloads don't nag repeatedly.
    pub dismissed_source_prompts: HashSet<PathBuf>,
    // Dialogs.
    pub show_new_language: bool,
    pub new_language_input: String,
    pub new_language_error: Option<String>,
    pub pending_open: Option<PathBuf>,
    pub recents: super::recent::RecentProjects,
    pub confirm_reload: bool,
    pub confirm_quit: bool,
    #[cfg(feature = "github")]
    pub github: super::github::GithubUiState,
    #[cfg(feature = "screenshot")]
    pub screenshot_path: Option<PathBuf>,
    #[cfg(feature = "screenshot")]
    pub screenshot_frames: u32,
    #[cfg(feature = "screenshot")]
    pub screenshot_requested: bool,
}

impl FluentEditorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_project: Option<PathBuf>) -> Self {
        // Flat light theme, Inter fonts and mockup spacing (design/).
        super::theme::apply(&cc.egui_ctx);

        let mut app = Self {
            project: None,
            error: None,
            target_locale: None,
            selected_file: None,
            selected_entry: None,
            search: String::new(),
            filter: StatusFilter::All,
            drafts: None,
            held_drafts: std::collections::HashMap::new(),
            rows_cache: std::cell::RefCell::new(None),
            overview_cache: None,
            table_cache: std::cell::RefCell::new(None),
            view: View::Editor,
            table_search: String::new(),
            table_file_filter: None,
            table_status_filter: None,
            table_sort: fluent_editor::project::TableSort::KeyAsc,
            table_hidden_locales: HashSet::new(),
            table_show_source: true,
            table_column_widths: std::collections::HashMap::new(),
            editing_table_cell: None,
            editing_table_text: String::new(),
            editing_table_seed: String::new(),
            editing_table_error: None,
            editing_table_focus_pending: false,
            show_source_picker: false,
            source_picker_choice: None,
            source_picker_error: None,
            dismissed_source_prompts: HashSet::new(),
            show_new_language: false,
            new_language_input: String::new(),
            new_language_error: None,
            pending_open: None,
            recents: super::recent::RecentProjects::load(),
            confirm_reload: false,
            confirm_quit: false,
            #[cfg(feature = "github")]
            github: super::github::GithubUiState::new(),
            #[cfg(feature = "screenshot")]
            screenshot_path: std::env::var_os("FLUENT_EDITOR_SCREENSHOT").map(PathBuf::from),
            #[cfg(feature = "screenshot")]
            screenshot_frames: 0,
            #[cfg(feature = "screenshot")]
            screenshot_requested: false,
        };
        if let Some(path) = initial_project {
            app.open_path(&path);
        }
        // Docs tooling (screenshot feature only): allow capturing the
        // table/dashboard views for documentation via
        // FLUENT_EDITOR_VIEW=overview|editor|table (dashboard = overview).
        #[cfg(feature = "screenshot")]
        match std::env::var("FLUENT_EDITOR_VIEW").ok().as_deref() {
            Some("table") => app.view = View::Table,
            Some("dashboard" | "overview") => app.view = View::Overview,
            Some("editor") => app.view = View::Editor,
            _ => {}
        }
        app
    }

    pub fn is_dirty(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.is_dirty())
    }

    /// Anything the user typed that would be lost by open/reload/quit:
    /// model edits, metadata, held-back invalid drafts, and a pending
    /// table-cell edit. (The invalid-draft case used to slip past every
    /// guard because unparseable text never reaches the model.)
    pub fn has_unsaved_work(&self) -> bool {
        self.is_dirty()
            || self
                .drafts
                .as_ref()
                .is_some_and(|d| d.syntax_error.is_some())
            || self.editing_table_cell.is_some()
    }

    pub fn dirty_count(&self) -> usize {
        self.project.as_ref().map_or(0, |p| p.dirty_file_count())
    }

    fn reset_selection_for_project(&mut self, project: &Project) {
        let source = project.source_locale().to_string();
        self.target_locale = project
            .locale_codes()
            .into_iter()
            .find(|c| c != &source)
            .or_else(|| project.locale_codes().into_iter().next());
        self.selected_file = project.all_relative_files().into_iter().next();
        self.selected_entry = None;
        self.drafts = None;
        self.held_drafts.clear();
        self.search.clear();
        self.filter = StatusFilter::All;
        self.view = View::Editor;
        self.table_search.clear();
        self.table_file_filter = None;
        self.table_status_filter = None;
        self.table_sort = fluent_editor::project::TableSort::KeyAsc;
        self.table_hidden_locales.clear();
        self.table_show_source = true;
        self.table_column_widths.clear();
        self.editing_table_cell = None;
        self.editing_table_text.clear();
        self.editing_table_seed.clear();
        self.editing_table_error = None;
        self.editing_table_focus_pending = false;
    }

    pub fn open_path(&mut self, path: &Path) {
        #[cfg(feature = "github")]
        if self.github.is_busy() {
            // A running job snapshots against the current project;
            // switching now would apply its outcome to the wrong root.
            self.error = Some(
                "A GitHub operation is still running; wait for it to finish before opening another project."
                    .into(),
            );
            return;
        }
        match Project::open(path) {
            Ok(mut project) => {
                self.reset_selection_for_project(&project);
                // Single-locale projects have nothing to choose: remember
                // that sole locale immediately instead of prompting.
                if project.locale_codes().len() == 1 && !project.has_saved_source_locale() {
                    let only = project.source_locale().to_string();
                    let _ = project.set_source_locale(&only);
                }
                let prompt = needs_source_prompt(&project, &self.dismissed_source_prompts);
                if prompt {
                    self.source_picker_choice = Some(project.source_locale().to_string());
                    self.source_picker_error = None;
                }
                self.show_source_picker = prompt;
                #[cfg(feature = "github")]
                self.github.load_for_project(project.root());
                let warning_text = {
                    let w = project.warnings();
                    if w.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "Opened with {} problem(s) (some catalogs were skipped):\n{}",
                            w.len(),
                            w.iter()
                                .map(|s| format!("• {s}"))
                                .collect::<Vec<_>>()
                                .join("\n")
                        ))
                    }
                };
                self.project = Some(project);
                if let Some(opened) = self.project.as_ref() {
                    self.recents.record(opened.root());
                }
                self.pending_open = None;
                self.error = warning_text;
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }

    /// Dismiss the first-open source picker without remembering a choice
    /// (the heuristic suggestion stays in effect for this session).
    pub fn dismiss_source_picker(&mut self) {
        self.show_source_picker = false;
        self.source_picker_error = None;
        if let Some(project) = &self.project {
            self.dismissed_source_prompts
                .insert(project.root().to_path_buf());
        }
    }

    /// Confirm the picker's choice: persists it per project (so later
    /// opens never ask again) and re-derives the editor against it.
    pub fn confirm_source_picker(&mut self) {
        let Some(choice) = self.source_picker_choice.clone() else {
            self.dismiss_source_picker();
            return;
        };
        let Some(project) = self.project.as_mut() else {
            self.show_source_picker = false;
            return;
        };
        match project.set_source_locale(&choice) {
            Ok(()) => {
                self.show_source_picker = false;
                self.source_picker_error = None;
                // If the editing target was the newly chosen source,
                // move to the first real target locale if one exists.
                let target_was_choice = self.target_locale.as_deref() == Some(choice.as_str());
                if target_was_choice && let Some(project) = self.project.as_ref() {
                    let source = project.source_locale().to_string();
                    self.target_locale = project
                        .locale_codes()
                        .into_iter()
                        .find(|c| c != &source)
                        .or_else(|| project.locale_codes().into_iter().next());
                }
            }
            Err(err) => {
                self.source_picker_error = Some(err.to_string());
            }
        }
    }

    fn request_open(&mut self, path: PathBuf) {
        if self.has_unsaved_work() {
            self.pending_open = Some(path);
        } else {
            self.open_path(&path);
        }
    }

    pub fn open_project_flow(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open Fluent project folder")
            .pick_folder()
        {
            self.request_open(path);
        }
    }

    pub fn reload(&mut self) {
        #[cfg(feature = "github")]
        if self.github.is_busy() {
            self.error = Some(
                "A GitHub operation is still running; wait for it to finish before reloading."
                    .into(),
            );
            return;
        }
        if self.has_unsaved_work() {
            self.confirm_reload = true;
        } else {
            self.reload_now();
        }
    }

    pub fn reload_now(&mut self) {
        #[cfg(feature = "github")]
        if self.github.is_busy() {
            self.error = Some(
                "A GitHub operation is still running; wait for it to finish before reloading."
                    .into(),
            );
            return;
        }
        self.confirm_reload = false;
        if let Some(root) = self.project.as_ref().map(|p| p.root().to_path_buf()) {
            let target = self.target_locale.clone();
            let file = self.selected_file.clone();
            let view = self.view;
            self.open_path(&root);
            self.view = view;
            if self.project.is_some() {
                if let Some(target) = target
                    && self
                        .project
                        .as_ref()
                        .is_some_and(|p| p.locale_codes().contains(&target))
                {
                    self.target_locale = Some(target);
                }
                if let Some(file) = file
                    && self
                        .project
                        .as_ref()
                        .is_some_and(|p| p.all_relative_files().contains(&file))
                {
                    self.selected_file = Some(file);
                }
            }
        }
    }

    pub fn save(&mut self) {
        #[cfg(feature = "github")]
        if matches!(
            self.github.job_kind(),
            Some(super::github::JobKind::Execute) | Some(super::github::JobKind::Import)
        ) {
            // Saving mid-sync would clear the dirty flag the poll-time
            // guard relies on, letting stale downloads overwrite the
            // just-saved files.
            self.error = Some(
                "A GitHub operation is still running; wait for it to finish before saving.".into(),
            );
            return;
        }
        let Some(project) = self.project.as_mut() else {
            return;
        };
        // Drafts with syntax errors were never applied, so this saves
        // the last valid version of every file; the error itself is
        // shown in the editor detail. Success is visible in the
        // sidebar Save button ("Saved"), failures in the footer line.
        let report = project.save_all();
        if !report.problems.is_empty() {
            let lines: Vec<String> = report
                .problems
                .iter()
                .map(|p| format!("{} — {}", p.path.display(), p.message))
                .collect();
            self.error = Some(format!("Some files were not saved:\n{}", lines.join("\n")));
        } else {
            self.error = None;
        }
    }

    /// Rows for the message list of the selected file/target locale,
    /// before search/filter are applied.
    pub fn all_rows(&self) -> Vec<MessageRow> {
        let Some(project) = &self.project else {
            return Vec::new();
        };
        let Some(target_locale) = &self.target_locale else {
            return Vec::new();
        };
        let Some(rel) = &self.selected_file else {
            return Vec::new();
        };

        let mut rows: Vec<MessageRow> = Vec::new();
        let mut seen: Vec<EntryKey> = Vec::new();

        if let Some(source_file) = project.source_file(rel) {
            for entry in source_file.entries() {
                seen.push(entry.key.clone());
                let validation =
                    project.translation_status(target_locale, rel, entry.entry, &entry.key);
                let (target_text, preview) = match project.file_for(target_locale, rel) {
                    Some(target_file) => match target_file.get_entry(&entry.key) {
                        Some(t) => {
                            let text = parts_search_text(t);
                            let preview = first_nonempty_line(t);
                            (text, preview)
                        }
                        None => (String::new(), first_nonempty_line(entry.entry)),
                    },
                    None => (String::new(), first_nonempty_line(entry.entry)),
                };
                let mut search_text = format!("{} ", entry.key);
                search_text.push_str(&parts_search_text(entry.entry));
                search_text.push(' ');
                search_text.push_str(&target_text);
                if let Some(comment) = entry_comment(entry.entry) {
                    search_text.push(' ');
                    search_text.push_str(&comment);
                }
                rows.push(MessageRow {
                    key: entry.key.clone(),
                    status: validation,
                    extra: false,
                    search_text: search_text.to_lowercase(),
                    preview,
                });
            }
        }

        // Entries that only exist in the target locale (not in the source).
        if let Some(target_file) = project.file_for(target_locale, rel) {
            for entry in target_file.entries() {
                if seen.contains(&entry.key) {
                    continue;
                }
                let search_text = format!(
                    "{} {} {}",
                    entry.key,
                    parts_search_text(entry.entry),
                    entry_comment(entry.entry).unwrap_or_default()
                );
                let copied = target_file.copied_parts(&entry.key);
                let validation = fluent_editor::catalog::validate_entry(
                    None,
                    Some(entry.entry),
                    &copied,
                    target_locale,
                    project.is_source_locale(target_locale),
                );
                rows.push(MessageRow {
                    key: entry.key.clone(),
                    status: fluent_editor::project::TranslationStatus::from(validation.status),
                    extra: true,
                    search_text: search_text.to_lowercase(),
                    preview: first_nonempty_line(entry.entry),
                });
            }
        }
        rows
    }

    /// `all_rows` behind a generation-keyed cache: validation and
    /// search-text construction per entry, per frame, made large
    /// catalogs crawl. The key includes the project root (generation
    /// resets to 0 on every open), file, and target locale.
    pub fn all_rows_cached(&self) -> Vec<MessageRow> {
        let Some(project) = &self.project else {
            return Vec::new();
        };
        let key = (
            project.root().to_path_buf(),
            project.generation(),
            self.selected_file.clone(),
            self.target_locale.clone(),
        );
        if let Some((root, generation, file, locale, rows)) = &*self.rows_cache.borrow()
            && *root == key.0
            && *generation == key.1
            && *file == key.2
            && *locale == key.3
        {
            return rows.clone();
        }
        let rows = self.all_rows();
        *self.rows_cache.borrow_mut() = Some((key.0, key.1, key.2, key.3, rows.clone()));
        rows
    }

    pub fn visible_rows(&self) -> Vec<MessageRow> {
        let needle = self.search.trim().to_lowercase();
        self.all_rows_cached()
            .into_iter()
            .filter(|row| self.filter.matches(row.status))
            .filter(|row| needle.is_empty() || row.search_text.contains(&needle))
            .collect()
    }

    /// Keep the current selection valid inside the filtered rows; returns
    /// the visible rows for rendering.
    pub fn fix_selection(&mut self) -> Vec<MessageRow> {
        let rows = self.visible_rows();
        let still_valid = self
            .selected_entry
            .as_ref()
            .is_some_and(|sel| rows.iter().any(|r| r.key.to_string() == *sel));
        if !still_valid {
            // Prefer a regular message over a term for the initial selection.
            self.selected_entry = rows
                .iter()
                .find(|r| !r.key.is_term())
                .or_else(|| rows.first())
                .map(|r| r.key.to_string());
            // Drafts are intentionally left alone: ensure_drafts parks
            // an invalid draft for its context and restores it later.
        }
        rows
    }

    pub fn selected_key(&self) -> Option<EntryKey> {
        self.selected_entry.as_deref().map(EntryKey::parse)
    }

    pub fn source_entry(&self, key: &EntryKey) -> Option<AstEntry> {
        let project = self.project.as_ref()?;
        let rel = self.selected_file.as_ref()?;
        project.source_file(rel)?.get_entry(key).cloned()
    }

    pub fn target_entry(&self, key: &EntryKey) -> Option<AstEntry> {
        let project = self.project.as_ref()?;
        let rel = self.selected_file.as_ref()?;
        let locale = self.target_locale.as_ref()?;
        project.file_for(locale, rel)?.get_entry(key).cloned()
    }

    /// (Re)build drafts when the selection changed. Draft identity is
    /// the full (file, locale, key) context; an invalid draft for the
    /// previous context is parked in `held_drafts` and restored when
    /// the user navigates back, instead of vanishing.
    pub fn ensure_drafts(&mut self) {
        let Some(sel) = self.selected_entry.clone() else {
            self.drafts = None;
            return;
        };
        let context_file = self.selected_file.clone();
        let context_locale = self.target_locale.clone();
        if self.drafts.as_ref().is_some_and(|d| {
            d.entry_key == sel && d.file == context_file && d.locale == context_locale
        }) {
            return;
        }
        if let Some(old) = self.drafts.take()
            && old.syntax_error.is_some()
        {
            self.held_drafts.insert(
                (old.file.clone(), old.locale.clone(), old.entry_key.clone()),
                old,
            );
        }
        let stash_key = (context_file.clone(), context_locale.clone(), sel.clone());
        if let Some(held) = self.held_drafts.remove(&stash_key) {
            self.drafts = Some(held);
            return;
        }
        let key = EntryKey::parse(&sel);
        let source = self.source_entry(&key);
        let target = self.target_entry(&key);
        if source.is_none() && target.is_none() {
            self.drafts = None;
            self.selected_entry = None;
            return;
        }
        let mut parts: Vec<DraftPart> = Vec::new();
        let push_part = |parts: &mut Vec<DraftPart>, part: PatternPart, text: String| {
            if !parts.iter().any(|p| p.part == part) {
                parts.push(DraftPart { part, text });
            }
        };
        if let Some(entry) = &source {
            for (part, pattern) in entry_parts(entry) {
                let text = target_text_of(target.as_ref(), &part, pattern);
                push_part(&mut parts, part.clone(), text);
            }
        }
        if let Some(entry) = &target {
            for (part, pattern) in entry_parts(entry) {
                let text = pattern_to_text(pattern);
                push_part(&mut parts, part.clone(), text);
            }
        }
        self.drafts = Some(DraftSet {
            entry_key: sel,
            parts,
            syntax_error: None,
            file: context_file,
            locale: context_locale,
        });
    }

    /// Apply the current drafts to the catalog model. Drafts that do not
    /// parse are held back (only the error is recorded).
    pub fn apply_drafts(&mut self) {
        let Some(drafts) = self.drafts.clone() else {
            return;
        };
        // Never apply drafts built for a different (file, locale) context
        // than the one currently selected.
        if drafts.file != self.selected_file || drafts.locale != self.target_locale {
            return;
        }
        let key = EntryKey::parse(&drafts.entry_key);
        let part_texts: Vec<(PatternPart, String)> = drafts
            .parts
            .iter()
            .map(|p| (p.part.clone(), p.text.clone()))
            .collect();
        // Validate syntax first so the error message names the part.
        for (part, text) in &part_texts {
            if let Err(message) = fluent_editor::catalog::text_to_pattern(text) {
                if let Some(current) = self.drafts.as_mut() {
                    current.syntax_error = Some(format!(
                        "{}: invalid Fluent syntax ({message})",
                        part.label()
                    ));
                }
                return;
            }
        }
        let (Some(project), Some(rel), Some(locale)) = (
            self.project.as_mut(),
            self.selected_file.clone(),
            self.target_locale.clone(),
        ) else {
            return;
        };
        match project.apply_edit(&locale, &rel, &key, &part_texts) {
            Ok(()) => {
                if let Some(current) = self.drafts.as_mut() {
                    current.syntax_error = None;
                }
            }
            Err(message) => {
                if let Some(current) = self.drafts.as_mut() {
                    current.syntax_error = Some(message);
                }
            }
        }
    }

    /// With `--features screenshot` and FLUENT_EDITOR_SCREENSHOT set,
    /// capture one frame to a PNG after the UI settles, then quit.
    /// Used to (re)generate the README screenshot.
    #[cfg(feature = "screenshot")]
    fn maybe_screenshot(&mut self, ui: &Ui) {
        let Some(path) = self.screenshot_path.clone() else {
            return;
        };
        self.screenshot_frames += 1;
        ui.ctx().request_repaint();
        if self.screenshot_frames > 600 && !self.screenshot_requested {
            // The capture callback never fired; stop repainting forever.
            eprintln!("fluent-editor: screenshot was not delivered; giving up");
            self.screenshot_requested = true;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.screenshot_frames >= 10 && !self.screenshot_requested {
            self.screenshot_requested = true;
            let ctx = ui.ctx().clone();
            ui.ctx().request_screenshot(move |image| {
                let bytes: Vec<u8> = image
                    .pixels()
                    .iter()
                    .flat_map(|c| c.to_srgba_unmultiplied())
                    .collect();
                if let Some(rgba) =
                    image::RgbaImage::from_raw(image.width() as u32, image.height() as u32, bytes)
                {
                    if let Err(e) = image::DynamicImage::ImageRgba8(rgba).save(&path) {
                        eprintln!(
                            "fluent-editor: could not save screenshot to {}: {e}",
                            path.display()
                        );
                    }
                } else {
                    eprintln!("fluent-editor: screenshot pixel data had unexpected size");
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
    }

    pub fn handle_shortcuts(&mut self, ui: &Ui) {
        let command = ui.input(|i| i.modifiers.command);
        if !command {
            return;
        }
        if ui.input(|i| i.key_pressed(Key::S)) {
            self.save();
        } else if ui.input(|i| i.key_pressed(Key::O)) {
            self.open_project_flow();
        }
    }
}

fn target_text_of(
    target: Option<&AstEntry>,
    part: &PatternPart,
    _source_pattern: &fluent_editor::catalog::AstPattern,
) -> String {
    match target {
        Some(entry) => entry_parts(entry)
            .into_iter()
            .find(|(p, _)| p == part)
            .map(|(_, pattern)| pattern_to_text(pattern))
            .unwrap_or_default(),
        None => String::new(),
    }
}

fn parts_search_text(entry: &AstEntry) -> String {
    entry_parts(entry)
        .iter()
        .map(|(_, pattern)| pattern_to_text(pattern))
        .collect::<Vec<_>>()
        .join("\n")
}

fn first_nonempty_line(entry: &AstEntry) -> String {
    for (_, pattern) in entry_parts(entry) {
        let text = pattern_to_text(pattern);
        for line in text.lines() {
            if !line.trim().is_empty() {
                return line.trim().to_string();
            }
        }
    }
    String::new()
}

impl eframe::App for FluentEditorApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        #[cfg(feature = "screenshot")]
        self.maybe_screenshot(ui);
        #[cfg(feature = "github")]
        self.github_poll(ui.ctx());
        self.handle_shortcuts(ui);
        #[cfg(feature = "github")]
        if ui.ctx().input(|i| i.viewport().close_requested()) && self.github.is_busy() {
            // Quitting mid-job would kill the worker at an arbitrary
            // point (possibly after the remote push, before downloads).
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.error = Some(
                "A GitHub operation is still running; wait for it to finish before quitting."
                    .into(),
            );
        }
        if ui.ctx().input(|i| i.viewport().close_requested())
            && self.has_unsaved_work()
            && !self.confirm_quit
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }

        if self.project.is_some() {
            Panel::left("sidebar")
                .exact_size(232.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(SURFACE)
                        .inner_margin(egui::Margin::symmetric(12, 24)),
                )
                .show(ui, |ui| {
                    self.sidebar(ui);
                });
        }

        CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(40, 32)),
            )
            .show(ui, |ui| {
                self.central(ui);
            });

        self.new_language_dialog(ui.ctx());
        self.confirm_dialogs(ui.ctx());
        self.source_picker_dialog(ui.ctx());
        #[cfg(feature = "github")]
        self.github_dialogs(ui.ctx());
    }
}

impl FluentEditorApp {
    fn welcome(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(48.0);
            ui.label(bold("Fluent Editor", 28.0, INK));
            ui.label(text(
                "A local-first desktop editor for Mozilla Fluent (.ftl) translation catalogs.",
                14.0,
                MUTED,
            ));
            ui.add_space(24.0);
            if ui.add(primary_button("Open a project folder…")).clicked() {
                self.open_project_flow();
            }
            #[cfg(feature = "github")]
            {
                ui.add_space(8.0);
                if ui.add(secondary_button("Open from GitHub…")).clicked() {
                    self.open_import();
                }
            }
            if !self.recents.paths().is_empty() {
                ui.add_space(24.0);
                ui.scope(|ui| {
                    ui.set_width(ui.available_width().clamp(0.0, 460.0));
                    section_title(ui, "RECENT PROJECTS");
                    ui.add_space(4.0);
                    let recents = self.recents.paths().to_vec();
                    let mut clicked: Option<PathBuf> = None;
                    for path in &recents {
                        let name = path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let response = nav_item(ui, &name, false);
                        let was_clicked = response.clicked();
                        response.on_hover_text(path.display().to_string());
                        if was_clicked {
                            clicked = Some(path.clone());
                        }
                    }
                    if let Some(path) = clicked {
                        self.open_path(&path);
                        if self.project.is_none() && !path.is_dir() {
                            // The folder vanished since it was recorded.
                            // (Other failures — unreadable, no catalogs —
                            // keep the entry: it may open fine later.)
                            self.recents.remove(&path);
                        }
                    }
                });
            }
            if let Some(error) = self.error.clone() {
                ui.add_space(16.0);
                ui.scope(|ui| {
                    ui.set_width(ui.available_width().clamp(0.0, 460.0));
                    ui.label(text(error, 12.5, MISSING));
                });
                if ui.add(ghost_button("Dismiss", MUTED)).clicked() {
                    self.error = None;
                }
            }
        });
    }

    fn central(&mut self, ui: &mut Ui) {
        if self.project.is_none() {
            self.welcome(ui);
            return;
        }
        match self.view {
            View::Table => self.table_view(ui),
            View::Overview => self.overview_view(ui),
            View::Editor => {
                self.editor_view(ui);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_project(name: &str, locales: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "fluent-editor-ui-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        for code in locales {
            let dir = root.join("locales").join(code);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("app.ftl"), "hello = Hello\n").unwrap();
        }
        root
    }

    #[test]
    fn source_prompt_only_for_unsaved_multi_locale_projects() {
        let root = temp_project("prompt", &["en-US", "fr"]);
        let mut project = Project::open(&root).unwrap();
        let none_dismissed = HashSet::new();
        assert!(needs_source_prompt(&project, &none_dismissed));

        // Dismissed this session -> no re-prompt (e.g. on reload).
        let mut dismissed = HashSet::new();
        dismissed.insert(root.clone());
        assert!(!needs_source_prompt(&project, &dismissed));

        // Once remembered, never prompt again.
        project.set_source_locale("fr").unwrap();
        assert!(!needs_source_prompt(&project, &none_dismissed));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn source_prompt_skips_single_locale_projects() {
        let root = temp_project("single", &["en-US"]);
        let project = Project::open(&root).unwrap();
        assert!(!needs_source_prompt(&project, &HashSet::new()));
        let _ = fs::remove_dir_all(&root);
    }
}
