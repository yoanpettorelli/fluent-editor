//! Selected-message editor: search/filter toolbar, a virtualized
//! message list card, and a detail card with the source text above
//! the translation field(s) — stacked per pattern part, so entries
//! with attributes or select variants keep every part editable.

use eframe::egui::{
    self, Align2, CornerRadius, FontFamily, FontId, Frame, Label, Margin, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};

use fluent_editor::catalog::{
    AstEntry, EntryKey, PatternPart, Severity, analyze_pattern, entry_comment, entry_parts,
    pattern_to_text, validate_pattern_text,
};
use fluent_editor::project::Project;

use super::app::{FluentEditorApp, MessageRow, StatusFilter};
use super::theme::{
    ACCENT, ACCENT_SOFT, APPROVED, APPROVED_SOFT, BG, BORDER, INK, MISSING, MISSING_SOFT, MUTED,
    REVIEW, REVIEW_SOFT, chip, ellipsize, inner_rect, locale_name, measure, mono_semi,
    mono_semibold_family, paint_card, pill, semi, semibold_family, severity_color, text,
    translation_status_color,
};

const LIST_ROW_HEIGHT: f32 = 56.0;

fn rows_for_text(text: &str) -> usize {
    text.lines().count().clamp(1, 10)
}

/// Pattern text font: monospace when the text is structured
/// (line breaks or placeholders), proportional for plain strings —
/// matching the mockup's clean source/translation boxes.
fn part_font(text: &str) -> FontId {
    if text.contains('\n') || text.contains('{') {
        FontId::new(13.0, FontFamily::Monospace)
    } else {
        FontId::new(14.0, FontFamily::Proportional)
    }
}

struct EditorSnapshot {
    key: EntryKey,
    source: Option<AstEntry>,
    target: Option<AstEntry>,
    copied_parts: Vec<PatternPart>,
    validation: fluent_editor::catalog::EntryValidation,
    translation_status: fluent_editor::project::TranslationStatus,
    identical_to_source: bool,
    is_source_locale: bool,
    source_locale: String,
    target_locale: String,
}

fn snapshot(app: &FluentEditorApp, key: &EntryKey) -> Option<EditorSnapshot> {
    let project: &Project = app.project.as_ref()?;
    let rel = app.selected_file.as_ref()?;
    let target_locale = app.target_locale.clone()?;
    let source = app.source_entry(key);
    let target = app.target_entry(key);
    let copied_parts = project
        .file_for(&target_locale, rel)
        .map_or_else(Vec::new, |f| f.copied_parts(key));
    let validation = match &source {
        Some(source_entry) => project.validate(&target_locale, rel, source_entry, key),
        None => fluent_editor::catalog::validate_entry(
            None,
            target.as_ref(),
            &copied_parts,
            &target_locale,
            project.is_source_locale(&target_locale),
        ),
    };
    let translation_status = match &source {
        Some(source_entry) => project.translation_status(&target_locale, rel, source_entry, key),
        None => fluent_editor::project::TranslationStatus::from(validation.status),
    };
    let identical_to_source = project.is_identical_to_source(&target_locale, rel, key);
    Some(EditorSnapshot {
        key: key.clone(),
        source,
        target,
        copied_parts,
        validation,
        translation_status,
        identical_to_source,
        is_source_locale: project.is_source_locale(&target_locale),
        source_locale: project.source_locale().to_string(),
        target_locale,
    })
}

/// Paint a card into `rect` and return a child Ui for its interior
/// (inset by `margin` on every side).
fn card_child(ui: &mut Ui, rect: egui::Rect, margin: f32) -> egui::Ui {
    paint_card(ui.painter(), &rect);
    ui.new_child(UiBuilder::new().max_rect(inner_rect(&rect, margin)))
}

impl FluentEditorApp {
    pub fn editor_view(&mut self, ui: &mut Ui) {
        self.ensure_drafts();
        let rows = self.fix_selection();
        self.editor_toolbar(ui);
        ui.add_space(12.0);

        let avail_w = ui.available_width();
        let avail_h = ui.available_height();
        if avail_w >= 600.0 {
            let list_w = (avail_w * 0.4).clamp(250.0, 340.0).min(avail_w - 220.0);
            let (list_rect, _) = ui.allocate_exact_size(vec2(list_w, avail_h), Sense::hover());
            let mut list_ui = card_child(ui, list_rect, 0.0);
            self.message_list_card(&mut list_ui, &rows);
            // Position the detail card explicitly beside the list:
            // allocating a second full-height rect in the same row
            // makes the placer wrap it onto the next line.
            let detail_w = (avail_w - list_w - 16.0).max(0.0);
            let detail_rect = egui::Rect::from_min_size(
                pos2(list_rect.right() + 16.0, list_rect.top()),
                vec2(detail_w, avail_h),
            );
            let mut detail_ui = card_child(ui, detail_rect, 24.0);
            self.message_detail_card(&mut detail_ui, &rows);
        } else {
            // Narrow windows: list on top (capped), detail below.
            let list_h = 210.0_f32.min(avail_h * 0.4);
            let (list_rect, _) = ui.allocate_exact_size(vec2(avail_w, list_h), Sense::hover());
            let mut list_ui = card_child(ui, list_rect, 0.0);
            self.message_list_card(&mut list_ui, &rows);
            let detail_h = (avail_h - list_h - 12.0).max(0.0);
            let detail_rect = egui::Rect::from_min_size(
                pos2(list_rect.left(), list_rect.bottom() + 12.0),
                vec2(avail_w, detail_h),
            );
            let mut detail_ui = card_child(ui, detail_rect, 24.0);
            self.message_detail_card(&mut detail_ui, &rows);
        }
    }

    fn editor_toolbar(&mut self, ui: &mut Ui) {
        let filters = [
            StatusFilter::All,
            StatusFilter::Missing,
            StatusFilter::Invalid,
            StatusFilter::Translated,
            StatusFilter::Approved,
            StatusFilter::NeedsReview,
        ];
        let chip_font = FontId::new(13.0, semibold_family());
        let chips_w: f32 = filters
            .iter()
            .map(|f| measure(ui, f.label(), &chip_font) + 30.0)
            .sum::<f32>()
            + 8.0 * (filters.len() - 1) as f32;
        let search_w = (ui.available_width() - chips_w - 8.0).max(170.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.search)
                    .hint_text("Search messages")
                    .desired_width(search_w),
            );
            for filter in filters {
                if chip(ui, filter.label(), self.filter == filter).clicked() {
                    self.filter = filter;
                }
            }
        });
    }

    fn message_list_card(&mut self, ui: &mut Ui, rows: &[MessageRow]) {
        let width = ui.available_width();
        // Header: file name + counts, then per-file progress.
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            if let Some(rel) = &self.selected_file {
                let total = self.all_rows().len();
                let label = if rows.len() == total {
                    format!("{} · {total} messages", rel.display())
                } else {
                    format!("{} · {} of {total} messages", rel.display(), rows.len())
                };
                ui.label(semi(label, 13.0, MUTED));
            }
        });
        if let (Some(project), Some(rel), Some(target)) =
            (&self.project, &self.selected_file, &self.target_locale)
        {
            let progress = project.progress(target, Some(rel));
            if progress.total > 0 {
                let mut progress_text = format!(
                    "{target} · {}% · {}/{} translated",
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
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.add(
                        Label::new(text(progress_text, 11.0, MUTED))
                            .truncate()
                            .sense(Sense::hover()),
                    );
                });
            }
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
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.add(Label::new(text(line, 12.0, MISSING)).truncate());
                });
            }
        }
        ui.separator();

        if rows.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(text(
                    "No messages match the current search and filter.",
                    13.0,
                    MUTED,
                ));
                if ui.button("Clear search and filters").clicked() {
                    self.search.clear();
                    self.filter = StatusFilter::All;
                }
            });
            return;
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        let mut clicked_key: Option<String> = None;
        ScrollArea::vertical()
            .id_salt("message-list")
            .auto_shrink([false, false])
            .show_rows(ui, LIST_ROW_HEIGHT, rows.len(), |ui, range| {
                let key_font = FontId::new(13.0, mono_semibold_family());
                let preview_font = FontId::new(12.5, FontFamily::Proportional);
                let suffix_font = FontId::new(11.0, FontFamily::Proportional);
                for index in range {
                    let row = &rows[index];
                    let selected = self
                        .selected_entry
                        .as_deref()
                        .is_some_and(|s| s == row.key.to_string());
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(width, LIST_ROW_HEIGHT), Sense::click());
                    if selected {
                        ui.painter().rect_filled(rect, 0, ACCENT_SOFT);
                    }
                    let color = translation_status_color(row.status);
                    ui.painter().circle_filled(
                        pos2(rect.right() - 16.0, rect.center().y),
                        4.0,
                        color,
                    );
                    let id_text = if row.key.is_term() {
                        format!("-{}", row.key.id)
                    } else {
                        row.key.id.clone()
                    };
                    let mut suffix = String::new();
                    if row.key.is_term() {
                        suffix.push_str(" · term");
                    }
                    if row.extra {
                        suffix.push_str(" · not in source");
                    }
                    let suffix_w = if suffix.is_empty() {
                        0.0
                    } else {
                        measure(ui, &suffix, &suffix_font)
                    };
                    let key_avail = (width - 32.0 - 20.0 - suffix_w).max(0.0);
                    let key_shown = ellipsize(ui.painter(), &id_text, &key_font, key_avail);
                    let key_fg = if selected { ACCENT } else { INK };
                    ui.painter().text(
                        pos2(rect.left() + 16.0, rect.top() + 10.0),
                        Align2::LEFT_TOP,
                        &key_shown,
                        key_font.clone(),
                        key_fg,
                    );
                    if !suffix.is_empty() {
                        let key_w = measure(ui, &key_shown, &key_font);
                        ui.painter().text(
                            pos2(rect.left() + 16.0 + key_w, rect.top() + 12.0),
                            Align2::LEFT_TOP,
                            &suffix,
                            suffix_font.clone(),
                            MUTED,
                        );
                    }
                    if !row.preview.is_empty() {
                        let preview_avail = (width - 32.0 - 20.0).max(0.0);
                        let preview_shown =
                            ellipsize(ui.painter(), &row.preview, &preview_font, preview_avail);
                        ui.painter().text(
                            pos2(rect.left() + 16.0, rect.top() + 30.0),
                            Align2::LEFT_TOP,
                            &preview_shown,
                            preview_font.clone(),
                            MUTED,
                        );
                    }
                    if index + 1 < rows.len() {
                        ui.painter().hline(
                            rect.x_range(),
                            rect.bottom() - 0.5,
                            Stroke::new(1.0, BORDER),
                        );
                    }
                    let was_clicked = response.clicked();
                    response.on_hover_text(format!(
                        "{}{}",
                        row.status.label(),
                        if row.extra { " · not in source" } else { "" }
                    ));
                    if was_clicked {
                        clicked_key = Some(row.key.to_string());
                    }
                }
            });
        if let Some(key) = clicked_key {
            self.selected_entry = Some(key);
            self.drafts = None;
        }
    }

    fn message_detail_card(&mut self, ui: &mut Ui, rows: &[MessageRow]) {
        self.ensure_drafts();
        let Some(key) = self.selected_key() else {
            ui.vertical_centered(|ui| {
                ui.add_space(48.0);
                ui.label(text(
                    "Select a message to edit its translation.",
                    13.0,
                    MUTED,
                ));
            });
            return;
        };
        let Some(snap) = snapshot(self, &key) else {
            ui.label(text("This message is no longer available.", 13.0, MUTED));
            return;
        };
        let position = rows.iter().position(|r| r.key == snap.key);
        let syntax_error = self.drafts.as_ref().and_then(|d| d.syntax_error.clone());

        ScrollArea::vertical()
            .id_salt("message-detail")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Key + status pills.
                ui.horizontal(|ui| {
                    ui.label(mono_semi(snap.key.to_string(), 20.0, INK));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.status_pills(ui, &snap, syntax_error.is_some());
                    });
                });
                // Quiet extra badges (term / copied / warnings).
                let mut badges: Vec<String> = Vec::new();
                if snap.key.is_term() {
                    badges.push("term".to_string());
                }
                if !snap.copied_parts.is_empty() {
                    badges.push("copied from source".to_string());
                }
                if snap.validation.has_warnings() && syntax_error.is_none() {
                    badges.push("check warnings".to_string());
                }
                if !badges.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for badge in &badges {
                            ui.label(text(badge, 11.0, MUTED));
                        }
                    });
                }
                if let Some(error) = &syntax_error {
                    ui.label(semi(format!("Syntax error: {error}"), 12.5, MISSING));
                }
                if snap.is_source_locale {
                    ui.label(text(
                        format!(
                            "You are editing the {} source catalog itself; the translation field mirrors the source.",
                            snap.source_locale
                        ),
                        12.5,
                        MUTED,
                    ));
                }
                self.comment_blocks(ui, &snap);
                self.missing_target_file_notice(ui, &snap);
                ui.add_space(4.0);
                let changed = self.stacked_parts(ui, &snap);
                if changed {
                    self.apply_drafts();
                }
                self.placeholders_strip(ui, &snap);
                self.issues_box(ui, &snap);
                ui.add_space(16.0);
                ui.horizontal_wrapped(|ui| {
                    self.approval_controls(ui, &snap);
                    if let Some(index) = position {
                        if ui
                            .add_enabled(
                                index > 0,
                                egui::Button::new(semi("Previous", 13.0, INK)),
                            )
                            .clicked()
                        {
                            self.selected_entry = Some(rows[index - 1].key.to_string());
                            self.drafts = None;
                        }
                        if ui
                            .add_enabled(
                                index + 1 < rows.len(),
                                egui::Button::new(semi("Next message", 13.0, INK)),
                            )
                            .clicked()
                        {
                            self.selected_entry = Some(rows[index + 1].key.to_string());
                            self.drafts = None;
                        }
                        ui.label(text(
                            format!("{} of {}", index + 1, rows.len()),
                            12.0,
                            MUTED,
                        ));
                    }
                });
                ui.add_space(8.0);
                ui.label(text(
                    "Valid edits apply immediately; Save all (Ctrl/Cmd+S) writes files.",
                    11.0,
                    MUTED,
                ));
            });
    }

    fn status_pills(&self, ui: &mut Ui, snap: &EditorSnapshot, syntax_error: bool) {
        use fluent_editor::project::TranslationStatus;
        // right-to-left: first pill added ends up rightmost.
        if syntax_error {
            pill(ui, "Invalid", MISSING, MISSING_SOFT, None);
            return;
        }
        match snap.translation_status {
            TranslationStatus::Missing => {
                pill(ui, "Missing", MISSING, MISSING_SOFT, None);
            }
            TranslationStatus::Invalid => {
                pill(ui, "Invalid", MISSING, MISSING_SOFT, None);
            }
            TranslationStatus::Translated => {
                pill(ui, "Not approved", MUTED, BG, Some(BORDER));
                pill(ui, "Translated", ACCENT, ACCENT_SOFT, None);
            }
            TranslationStatus::Approved => {
                pill(ui, "Approved", APPROVED, APPROVED_SOFT, None);
            }
            TranslationStatus::NeedsReview => {
                pill(ui, "Needs review", REVIEW, REVIEW_SOFT, None);
                pill(ui, "Translated", ACCENT, ACCENT_SOFT, None);
            }
        }
    }

    /// "No target file yet" notice with the create-structure action,
    /// shown above the parts when the target catalog is absent.
    fn missing_target_file_notice(&mut self, ui: &mut Ui, snap: &EditorSnapshot) {
        let (Some(project), Some(rel)) = (&self.project, &self.selected_file.clone()) else {
            return;
        };
        let target_missing =
            project.file_for(&snap.target_locale, rel).is_none() && !snap.is_source_locale;
        if !target_missing {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(semi(
                format!(
                    "No {} file yet — editing creates it from the source.",
                    snap.target_locale
                ),
                12.5,
                REVIEW,
            ));
            if ui
                .add(egui::Button::new(semi("Create file structure", 12.0, INK)).small())
                .clicked()
            {
                let (rel2, target2) = (rel.clone(), snap.target_locale.clone());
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

    /// Approval actions for the selected message. Approvals live in the
    /// per-catalog `*.approvals.json` files (never in the catalog) and
    /// are saved immediately; editing either side afterwards demotes
    /// the message to Needs Review automatically.
    fn approval_controls(&mut self, ui: &mut Ui, snap: &EditorSnapshot) {
        use fluent_editor::project::TranslationStatus;
        if snap.is_source_locale {
            return;
        }
        let rel = self.selected_file.clone();
        let accent_button =
            |label: &str| egui::Button::new(semi(label, 13.0, egui::Color32::WHITE)).fill(ACCENT);
        ui.horizontal_wrapped(|ui| match snap.translation_status {
            TranslationStatus::Approved => {
                ui.label(text(
                    "Approval current for this exact text.",
                    12.5,
                    APPROVED,
                ));
                if ui
                    .add(egui::Button::new(semi("Revoke", 13.0, INK)))
                    .clicked()
                    && let (Some(rel), Some(project)) = (&rel, self.project.as_mut())
                {
                    match project.revoke_approval(&snap.target_locale, rel, &snap.key) {
                        Ok(()) => {
                            self.notice = Some(format!(
                                "Revoked approval for {} “{}”.",
                                snap.target_locale, snap.key
                            ));
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            }
            TranslationStatus::NeedsReview => {
                ui.label(text("Changed since approval — needs review.", 12.5, REVIEW));
                if ui.add(accent_button("Approve current text")).clicked()
                    && let (Some(rel), Some(project)) = (&rel, self.project.as_mut())
                {
                    match project.approve(&snap.target_locale, rel, &snap.key) {
                        Ok(()) => {
                            self.notice = Some(format!(
                                "Approved {} translation for {}.",
                                snap.target_locale, snap.key
                            ));
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            }
            TranslationStatus::Translated => {
                if ui.add(accent_button("Approve translation")).clicked()
                    && let (Some(rel), Some(project)) = (&rel, self.project.as_mut())
                {
                    match project.approve(&snap.target_locale, rel, &snap.key) {
                        Ok(()) => {
                            self.notice = Some(format!(
                                "Approved {} translation for {}.",
                                snap.target_locale, snap.key
                            ));
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            }
            TranslationStatus::Missing if snap.identical_to_source => {
                ui.label(text(
                    "Identical to source — untranslated until approved.",
                    12.5,
                    MUTED,
                ));
                if ui
                    .add(accent_button("Keep source text & approve"))
                    .clicked()
                    && let (Some(rel), Some(project)) = (&rel, self.project.as_mut())
                {
                    match project.keep_source_and_approve(&snap.target_locale, rel, &snap.key) {
                        Ok(()) => {
                            self.drafts = None;
                            self.notice = Some(format!(
                                "Kept the source text and approved {} “{}”.",
                                snap.target_locale, snap.key
                            ));
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            }
            TranslationStatus::Missing | TranslationStatus::Invalid => {
                ui.label(text(
                    "Approve becomes available once this message is translated and valid.",
                    12.5,
                    MUTED,
                ));
            }
        });
    }

    fn comment_blocks(&self, ui: &mut Ui, snap: &EditorSnapshot) {
        let source_comment = snap.source.as_ref().and_then(entry_comment);
        let target_comment = snap.target.as_ref().and_then(entry_comment);
        if let Some(comment) = &source_comment {
            ui.label(text(comment, 13.0, MUTED));
        }
        if let Some(comment) = &target_comment
            && source_comment.as_deref() != Some(comment.as_str())
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(semi(
                    format!("{} comment:", locale_name(&snap.target_locale)),
                    11.0,
                    MUTED,
                ));
                ui.label(text(comment, 13.0, MUTED));
            });
        }
    }

    /// Source box above translation field for every pattern part
    /// (union of source parts, then target-only parts). Returns
    /// whether any draft text changed.
    fn stacked_parts(&mut self, ui: &mut Ui, snap: &EditorSnapshot) -> bool {
        let mut parts: Vec<PatternPart> = Vec::new();
        if let Some(entry) = &snap.source {
            for (part, _) in entry_parts(entry) {
                parts.push(part);
            }
        }
        if let Some(entry) = &snap.target {
            for (part, _) in entry_parts(entry) {
                if !parts.contains(&part) {
                    parts.push(part);
                }
            }
        }
        if parts.is_empty() {
            parts.push(PatternPart::Value);
        }
        let multiple = parts.len() > 1;
        let source_name = locale_name(&snap.source_locale).to_uppercase();
        let target_name = locale_name(&snap.target_locale).to_uppercase();
        let mut changed = false;

        for part in &parts {
            let source_text = snap
                .source
                .as_ref()
                .and_then(|entry| {
                    entry_parts(entry)
                        .into_iter()
                        .find(|(p, _)| p == part)
                        .map(|(_, pattern)| pattern_to_text(pattern))
                })
                .unwrap_or_default();
            let part_suffix = if multiple {
                format!(" · {}", part.label())
            } else {
                String::new()
            };

            // Source (read-only).
            ui.label(semi(
                format!("{source_name} (SOURCE){part_suffix}"),
                12.0,
                MUTED,
            ));
            Frame::new()
                .fill(BG)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    if snap.source.is_none() {
                        ui.label(text("(not present in the source catalog)", 12.5, MUTED));
                    } else {
                        let mut owned = source_text.clone();
                        ui.add(
                            TextEdit::multiline(&mut owned)
                                .font(part_font(&source_text))
                                .desired_rows(rows_for_text(&source_text))
                                .desired_width(f32::INFINITY)
                                .frame(Frame::NONE)
                                .interactive(false),
                        );
                    }
                });
            ui.add_space(6.0);

            // Translation (editable draft).
            ui.horizontal_wrapped(|ui| {
                ui.label(semi(format!("{target_name}{part_suffix}"), 12.0, MUTED));
                if snap.copied_parts.contains(part) {
                    ui.label(semi("copied from source", 11.0, REVIEW));
                }
            });
            if snap.target.is_none() {
                ui.label(text(
                    "Not translated yet — type the translation here.",
                    12.0,
                    MUTED,
                ));
            }
            if let Some(draft_index) = self
                .drafts
                .as_ref()
                .and_then(|d| d.parts.iter().position(|p| &p.part == part))
            {
                let text_now = self.drafts.as_ref().unwrap().parts[draft_index]
                    .text
                    .clone();
                let edit_id =
                    ui.make_persistent_id(("draft-part", snap.key.to_string(), part.label()));
                let focused = ui.ctx().memory(|m| m.focused() == Some(edit_id));
                let frame = Frame::new()
                    .fill(egui::Color32::WHITE)
                    .stroke(Stroke::new(1.0, if focused { ACCENT } else { BORDER }))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12));
                let mut owned = text_now.clone();
                let response = ui.add(
                    TextEdit::multiline(&mut owned)
                        .id(edit_id)
                        .font(part_font(&source_text))
                        .frame(frame)
                        .desired_rows(rows_for_text(&text_now))
                        .desired_width(f32::INFINITY)
                        .hint_text("Write the translation…"),
                );
                if response.changed() {
                    if let Some(drafts) = self.drafts.as_mut() {
                        drafts.parts[draft_index].text = owned;
                    }
                    changed = true;
                }
            }
            ui.add_space(12.0);
        }
        changed
    }

    fn placeholders_strip(&self, ui: &mut Ui, snap: &EditorSnapshot) {
        let Some(source) = &snap.source else { return };
        let mut variables: Vec<String> = Vec::new();
        for (_, pattern) in entry_parts(source) {
            for var in analyze_pattern(pattern).variables {
                if !variables.contains(&var) {
                    variables.push(var);
                }
            }
        }
        if variables.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(text("Placeholders:", 11.5, MUTED));
            for var in &variables {
                ui.label(
                    RichText::new(format!("{{ {var} }}"))
                        .monospace()
                        .color(MUTED)
                        .size(11.5),
                );
            }
        });
        ui.add_space(4.0);
    }

    fn issues_box(&self, ui: &mut Ui, snap: &EditorSnapshot) {
        // Start from the model validation, then re-validate the live
        // drafts so problems are visible before they are applied.
        let mut issues = snap.validation.issues.clone();
        let syntax_error = self.drafts.as_ref().and_then(|d| d.syntax_error.clone());

        let draft_issues = match &self.drafts {
            Some(drafts) if drafts.syntax_error.is_none() => {
                let mut all = Vec::new();
                for draft in &drafts.parts {
                    let source_pattern = snap.source.as_ref().and_then(|entry| {
                        entry_parts(entry)
                            .into_iter()
                            .find(|(p, _)| p == &draft.part)
                            .map(|(_, pattern)| pattern.clone())
                    });
                    all.extend(validate_pattern_text(
                        &draft.part,
                        source_pattern.as_ref(),
                        &draft.text,
                        &snap.target_locale,
                        snap.is_source_locale,
                        snap.key.is_term(),
                    ));
                }
                // Deduplicate against the model-level list by message.
                all.retain(|issue| !issues.iter().any(|i| i.message == issue.message));
                all
            }
            _ => Vec::new(),
        };
        issues.extend(draft_issues);

        if issues.is_empty() {
            if snap.target.is_some() && !snap.copied_parts.is_empty() {
                // copied-warning already in model issues; nothing extra.
            } else if snap.validation.status.is_complete() {
                ui.label(text(
                    "Looks good — placeholders and plurals match the source.",
                    12.5,
                    APPROVED,
                ));
            }
            return;
        }

        // Plain colored lines (severity is already in the text).
        for issue in &issues {
            let kind = match issue.severity {
                Severity::Error => "Error",
                Severity::Warning => "Warning",
            };
            ui.label(text(
                format!("{kind}: {}", issue.message),
                12.5,
                severity_color(issue.severity),
            ));
        }
        let _ = syntax_error;
    }
}
