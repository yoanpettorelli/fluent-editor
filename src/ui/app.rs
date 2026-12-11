//! Application state and top-level layout.
//!
//! Rendering is split across `sidebar.rs` (languages/files), `editor.rs`
//! (the selected message) and `dialogs.rs` (modals); this file owns the
//! shared state, actions (open/save/reload/new language), the message
//! list model and the overall panel layout.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, CentralPanel, Color32, Key, Label, Panel, RichText, ScrollArea, TextEdit, Ui,
};

use fluent_editor::catalog::{
    AstEntry, EntryKey, MessageStatus, PatternPart, entry_comment, entry_parts, pattern_to_text,
};
use fluent_editor::project::Project;

use super::theme::{ACCENT, nav_tab, status_color, translation_status_badge};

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
/// default; the dashboard and table are alternatives over the same
/// project state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum View {
    #[default]
    Detail,
    Table,
    Dashboard,
}

impl View {
    pub fn label(self) -> &'static str {
        match self {
            View::Detail => "Message editor",
            View::Table => "Table",
            View::Dashboard => "Dashboard",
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

pub struct FluentEditorApp {
    pub project: Option<Project>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub target_locale: Option<String>,
    pub selected_file: Option<PathBuf>,
    pub selected_entry: Option<String>,
    pub search: String,
    pub filter: StatusFilter,
    pub drafts: Option<DraftSet>,
    pub view: View,
    /// Language whose per-file stats the dashboard shows.
    pub dashboard_locale: Option<String>,
    // Multilingual table view state.
    pub table_search: String,
    pub table_status_filter: Option<fluent_editor::project::TranslationStatus>,
    pub table_sort: fluent_editor::project::TableSort,
    /// Target locales hidden from the table (all shown by default).
    pub table_hidden_locales: HashSet<String>,
    pub table_show_source: bool,
    /// Resizable column widths by column id ("key", "source", locale).
    pub table_column_widths: std::collections::HashMap<String, f32>,
    /// Cell currently being edited: (locale, entry-key display form).
    pub editing_table_cell: Option<(String, String)>,
    pub editing_table_text: String,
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
    pub confirm_reload: bool,
    pub confirm_quit: bool,
    #[cfg(feature = "screenshot")]
    pub screenshot_path: Option<PathBuf>,
    #[cfg(feature = "screenshot")]
    pub screenshot_frames: u32,
    #[cfg(feature = "screenshot")]
    pub screenshot_requested: bool,
}

impl FluentEditorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_project: Option<PathBuf>) -> Self {
        // Follow the system light/dark preference (egui default), with a
        // slightly airier spacing and the app accent as the selection color.
        cc.egui_ctx.all_styles_mut(|style| {
            // Quiet, compact desktop chrome: tighter spacing and button
            // padding, softer (translucent) selection instead of a
            // solid accent block.
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(7.0, 3.0);
            style.visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(36, 113, 214, 80);
            style.visuals.selection.stroke.color = ACCENT;
        });

        let mut app = Self {
            project: None,
            notice: None,
            error: None,
            target_locale: None,
            selected_file: None,
            selected_entry: None,
            search: String::new(),
            filter: StatusFilter::All,
            drafts: None,
            view: View::Detail,
            dashboard_locale: None,
            table_search: String::new(),
            table_status_filter: None,
            table_sort: fluent_editor::project::TableSort::KeyAsc,
            table_hidden_locales: HashSet::new(),
            table_show_source: true,
            table_column_widths: std::collections::HashMap::new(),
            editing_table_cell: None,
            editing_table_text: String::new(),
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
            confirm_reload: false,
            confirm_quit: false,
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
        // FLUENT_EDITOR_VIEW=table|dashboard.
        #[cfg(feature = "screenshot")]
        match std::env::var("FLUENT_EDITOR_VIEW").ok().as_deref() {
            Some("table") => app.view = View::Table,
            Some("dashboard") => app.view = View::Dashboard,
            _ => {}
        }
        app
    }

    pub fn is_dirty(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.is_dirty())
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
        self.search.clear();
        self.filter = StatusFilter::All;
        self.view = View::Detail;
        self.dashboard_locale = None;
        self.table_search.clear();
        self.table_status_filter = None;
        self.table_sort = fluent_editor::project::TableSort::KeyAsc;
        self.table_hidden_locales.clear();
        self.table_show_source = true;
        self.table_column_widths.clear();
        self.editing_table_cell = None;
        self.editing_table_text.clear();
        self.editing_table_error = None;
        self.editing_table_focus_pending = false;
    }

    pub fn open_path(&mut self, path: &Path) {
        match Project::open(path) {
            Ok(mut project) => {
                self.reset_selection_for_project(&project);
                let root = project.root().to_path_buf();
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
                self.project = Some(project);
                self.pending_open = None;
                self.error = None;
                self.notice = Some(format!("Opened {}", root.display()));
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.notice = None;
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
                self.drafts = None;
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
                self.notice = Some(format!(
                    "Source locale “{choice}” remembered for this project."
                ));
            }
            Err(err) => {
                self.source_picker_error = Some(err.to_string());
            }
        }
    }

    fn request_open(&mut self, path: PathBuf) {
        if self.is_dirty() {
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
        if self.is_dirty() {
            self.confirm_reload = true;
        } else {
            self.reload_now();
        }
    }

    pub fn reload_now(&mut self) {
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
        let Some(project) = self.project.as_mut() else {
            return;
        };
        if self
            .drafts
            .as_ref()
            .is_some_and(|d| d.syntax_error.is_some())
        {
            self.notice = Some(
                "The current message has invalid edits that were not applied; \
                 saving the last valid version of every file."
                    .to_string(),
            );
        }
        let report = project.save_all();
        if !report.saved.is_empty() {
            self.notice = Some(format!(
                "Saved {} file{}.",
                report.saved.len(),
                if report.saved.len() == 1 { "" } else { "s" }
            ));
        } else if report.metadata_saved {
            self.notice = Some("Saved project metadata.".to_string());
        }
        if !report.problems.is_empty() {
            let lines: Vec<String> = report
                .problems
                .iter()
                .map(|p| format!("{} — {}", p.path.display(), p.message))
                .collect();
            self.error = Some(format!("Some files were not saved:\n{}", lines.join("\n")));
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

    pub fn visible_rows(&self) -> Vec<MessageRow> {
        let needle = self.search.trim().to_lowercase();
        self.all_rows()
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
            self.drafts = None;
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

    /// (Re)build drafts when the selection changed.
    pub fn ensure_drafts(&mut self) {
        let Some(sel) = self.selected_entry.clone() else {
            self.drafts = None;
            return;
        };
        if self.drafts.as_ref().is_some_and(|d| d.entry_key == sel) {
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
        });
    }

    /// Apply the current drafts to the catalog model. Drafts that do not
    /// parse are held back (only the error is recorded).
    pub fn apply_drafts(&mut self) {
        let Some(drafts) = self.drafts.clone() else {
            return;
        };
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
                    let _ = image::DynamicImage::ImageRgba8(rgba).save(&path);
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
        self.handle_shortcuts(ui);
        if ui.ctx().input(|i| i.viewport().close_requested())
            && self.is_dirty()
            && !self.confirm_quit
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }

        Panel::top("top_bar").show(ui, |ui| {
            self.top_bar(ui);
        });

        // Compute rows once per frame (also keeps the selection valid).
        // Only the detailed view needs them; table/dashboard compute
        // their own snapshots.
        let rows = if self.project.is_some() && self.view == View::Detail {
            self.fix_selection()
        } else {
            Vec::new()
        };
        let has_project = self.project.is_some();

        if self.project.is_some() {
            Panel::left("sidebar")
                .resizable(true)
                .default_size(300.0)
                .size_range(egui::Rangef::new(220.0, 460.0))
                .show(ui, |ui| {
                    self.sidebar(ui);
                });
        }

        if has_project && self.view == View::Detail {
            Panel::left("message_list")
                .resizable(true)
                .default_size(330.0)
                .size_range(egui::Rangef::new(250.0, 460.0))
                .show(ui, |ui| {
                    self.message_list(ui, rows);
                });
        }

        CentralPanel::default().show(ui, |ui| {
            self.central(ui);
        });

        self.new_language_dialog(ui.ctx());
        self.confirm_dialogs(ui.ctx());
        self.source_picker_dialog(ui.ctx());
    }
}

impl FluentEditorApp {
    fn top_bar(&mut self, ui: &mut Ui) {
        // Two rows: actions on the first, context (root path / hint) on
        // the second. The previous single row mixed a truncating path
        // label and right-aligned buttons in one horizontal layout,
        // which overlapped at narrow widths.
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Fluent Editor").strong().size(14.0));
                if ui.add(egui::Button::new("Open project…").small()).clicked() {
                    self.open_project_flow();
                }
                if self.project.is_some() {
                    if ui.add(egui::Button::new("Reload").small()).clicked() {
                        self.reload();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let dirty = self.dirty_count();
                        let metadata_dirty =
                            self.project.as_ref().is_some_and(|p| p.metadata_dirty());
                        let save_text = if dirty > 0 {
                            format!("Save all ({dirty})")
                        } else if metadata_dirty {
                            "Save metadata".to_string()
                        } else {
                            "Saved".to_string()
                        };
                        let save_button = egui::Button::new(save_text).small().fill(
                            if dirty > 0 || metadata_dirty {
                                ACCENT
                            } else {
                                ui.visuals().widgets.inactive.bg_fill
                            },
                        );
                        if ui
                            .add_enabled(dirty > 0 || metadata_dirty, save_button)
                            .clicked()
                        {
                            self.save();
                        }
                        if ui.add(egui::Button::new("New language…").small()).clicked() {
                            self.show_new_language = true;
                            self.new_language_error = None;
                        }
                    });
                }
            });
            if self.project.is_none() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(
                            "Open a folder containing locale directories (e.g. en-US/, fr/)",
                        )
                        .weak(),
                    );
                });
            } else if let Some(project) = &self.project {
                let root = project.root().display().to_string();
                let source = project.source_locale().to_string();
                let saved = project.has_saved_source_locale();
                ui.horizontal(|ui| {
                    // Frameless navigation tabs first (fixed width), then
                    // the truncating path in whatever remains.
                    for view in [View::Detail, View::Table, View::Dashboard] {
                        if nav_tab(ui, view.label(), self.view == view).clicked() {
                            self.view = view;
                        }
                    }
                    ui.separator();
                    let available = ui.available_width();
                    // Reserve room for the trailing source note (shown
                    // only when unsaved) so the truncated path can
                    // never run underneath it.
                    let reserve = if saved {
                        0.0
                    } else {
                        (170.0_f32).min(available * 0.4)
                    };
                    let path_width = (available - reserve).max(0.0);
                    ui.scope(|ui| {
                        ui.set_max_width(path_width);
                        ui.add(Label::new(RichText::new(root).weak().size(12.0)).truncate());
                    });
                    if !saved {
                        ui.label(
                            RichText::new(format!("source {source} not remembered"))
                                .weak()
                                .size(11.0),
                        );
                    }
                });
            }
        });
    }

    fn banners(&mut self, ui: &mut Ui) {
        if let Some(error) = self.error.clone() {
            let mut dismiss = false;
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgba_unmultiplied(192, 45, 38, 26))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&error).color(Color32::from_rgb(192, 45, 38)));
                        if ui.button("Dismiss").clicked() {
                            dismiss = true;
                        }
                    });
                });
            if dismiss {
                self.error = None;
            }
        }
        if let Some(notice) = self.notice.clone() {
            let mut dismiss = false;
            egui::Frame::group(ui.style())
                .fill(Color32::from_rgba_unmultiplied(30, 142, 62, 26))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&notice).color(Color32::from_rgb(30, 142, 62)));
                        if ui.button("Dismiss").clicked() {
                            dismiss = true;
                        }
                    });
                });
            if dismiss {
                self.notice = None;
            }
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        self.banners(ui);
        ui.vertical_centered(|ui| {
            ui.add_space(60.0);
            ui.heading(
                RichText::new("Fluent Editor")
                    .size(40.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.label(
                "A local-first desktop editor for Mozilla Fluent (.ftl) translation catalogs.",
            );
            ui.add_space(18.0);
            if ui
                .add(
                    egui::Button::new(RichText::new("Open a project folder…").size(17.0))
                        .fill(ACCENT),
                )
                .clicked()
            {
                self.open_project_flow();
            }
            ui.add_space(24.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                // Fit the window instead of a fixed 520px that overflowed
                // on narrow screens.
                ui.set_width(ui.available_width().clamp(0.0, 520.0));
                ui.label(RichText::new("Expected layout").strong());
                ui.label("your-project/");
                ui.label("  locales/            (or l10n/, or the root itself)");
                ui.label("    en-US/app.ftl   <- source catalogs");
                ui.label("    fr/app.ftl      <- translations");
                ui.label("    de/");
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Locale folders are detected automatically, missing translations fall \
                         back to the source, and creating a new language scaffolds it from \
                         the source structure. Nothing leaves your machine.",
                    )
                    .weak(),
                );
            });
        });
    }

    fn central(&mut self, ui: &mut Ui) {
        if self.project.is_none() {
            self.welcome(ui);
            return;
        }
        self.banners(ui);
        match self.view {
            View::Table => self.table_view(ui),
            View::Dashboard => self.dashboard_view(ui),
            View::Detail => {
                self.ensure_drafts();
                let rows = self.visible_rows();
                self.editor_header(ui, &rows);
                ui.separator();
                self.editor(ui);
            }
        }
    }

    fn editor_header(&mut self, ui: &mut Ui, rows: &[MessageRow]) {
        let Some(project) = &self.project else { return };
        let Some(rel) = &self.selected_file else {
            return;
        };
        let Some(target) = &self.target_locale else {
            return;
        };

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(rel.display().to_string()).strong().size(16.0));
            ui.label(
                RichText::new(format!(
                    "{target} translations of {}",
                    project.source_locale()
                ))
                .weak(),
            );
            let progress = project.progress(target, Some(rel));
            if progress.total > 0 {
                ui.add(egui::ProgressBar::new(progress.fraction()).desired_width(150.0));
                let mut progress_text = format!(
                    "{}% · {}/{} translated",
                    progress.percent(),
                    progress.translated,
                    progress.total
                );
                if progress.approved > 0 {
                    progress_text.push_str(&format!(" · {} approved", progress.approved));
                }
                if progress.needs_review > 0 {
                    progress_text.push_str(&format!(" · {} needs review", progress.needs_review));
                }
                ui.label(progress_text);
            }
            if project.is_source_locale(target) {
                ui.label(
                    RichText::new("(editing the source locale itself)")
                        .weak()
                        .italics(),
                );
            }
        });

        // Per-file parse diagnostics, if any.
        let mut diagnostic_lines: Vec<String> = Vec::new();
        if let Some(source_file) = project.source_file(rel) {
            for d in source_file.parse_errors.iter().take(3) {
                diagnostic_lines.push(format!(
                    "Source {}:{}:{} — {}",
                    rel.display(),
                    d.line,
                    d.column,
                    d.message
                ));
            }
        }
        if let Some(target_file) = project.file_for(target, rel) {
            for d in target_file.parse_errors.iter().take(3) {
                diagnostic_lines.push(format!(
                    "Translation {}:{}:{} — {}",
                    rel.display(),
                    d.line,
                    d.column,
                    d.message
                ));
            }
        }
        for line in &diagnostic_lines {
            ui.label(RichText::new(line).color(status_color(MessageStatus::Invalid)));
        }

        let target_missing =
            project.file_for(target, rel).is_none() && !project.is_source_locale(target);
        if target_missing {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "This file does not exist in “{target}” yet. Editing creates it from the source structure."
                    ))
                    .color(status_color(MessageStatus::Missing)),
                );
                if ui.button("Create file structure").clicked() {
                    let (rel2, target2) = (rel.clone(), target.clone());
                    match self.project.as_mut().unwrap().sync_file(&target2, &rel2) {
                        Ok(added) => {
                            self.notice = Some(format!(
                                "Created the {target2} file structure ({added} messages copied, marked untranslated)."
                            ));
                            self.drafts = None;
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            });
        }

        // Search + status filters (wrapped so the six filter chips and
        // the count label reflow instead of overlapping at narrow widths).
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.search)
                    .hint_text("Search messages, comments, translations…")
                    .desired_width(280.0),
            );
            for filter in [
                StatusFilter::All,
                StatusFilter::Missing,
                StatusFilter::Invalid,
                StatusFilter::Translated,
                StatusFilter::Approved,
                StatusFilter::NeedsReview,
            ] {
                let selected = self.filter == filter;
                let text = RichText::new(filter.label()).strong();
                let button = if selected {
                    egui::Button::new(text).fill(ACCENT)
                } else {
                    egui::Button::new(text)
                };
                if ui.add(button).clicked() {
                    self.filter = filter;
                }
            }
            ui.label(
                RichText::new(format!(
                    "{} of {} messages",
                    rows.len(),
                    self.all_rows().len()
                ))
                .weak(),
            );
        });
    }

    fn message_list(&mut self, ui: &mut Ui, rows: Vec<MessageRow>) {
        ui.label(RichText::new("Messages").strong().size(14.0));
        ui.separator();
        {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if rows.is_empty() {
                        ui.add_space(16.0);
                        ui.vertical_centered(|ui| {
                            ui.label("No messages match the current search and filter.");
                            if ui.button("Clear search and filters").clicked() {
                                self.search.clear();
                                self.filter = StatusFilter::All;
                            }
                        });
                        return;
                    }
                    for row in &rows {
                        let selected = self
                            .selected_entry
                            .as_deref()
                            .is_some_and(|s| s == row.key.to_string());
                        let id_text = if row.key.is_term() {
                            format!("-{}", row.key.id)
                        } else {
                            row.key.id.clone()
                        };
                        let label = egui::RichText::new(id_text).monospace().strong();
                        let mut clicked = false;
                        // Wrapped: long ids push badges to the next line
                        // instead of painting over them.
                        ui.horizontal_wrapped(|ui| {
                            let response = ui.selectable_label(selected, label);
                            clicked = response.clicked();
                            translation_status_badge(ui, row.status);
                            if row.extra {
                                ui.label(RichText::new("not in source").weak().italics());
                            }
                            if row.key.is_term() {
                                ui.label(RichText::new("term").weak());
                            }
                        });
                        if !row.preview.is_empty() {
                            ui.add(
                                Label::new(RichText::new(&row.preview).weak().size(12.0))
                                    .truncate(),
                            );
                        }
                        if clicked {
                            self.selected_entry = Some(row.key.to_string());
                            self.drafts = None;
                            // Note: drafts rebuild next frame via ensure_drafts.
                        }
                        ui.separator();
                    }
                });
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
