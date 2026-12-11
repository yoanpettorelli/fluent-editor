//! Selected-message editor: side-by-side source/target pattern editing
//! with live validation feedback.

use eframe::egui::{self, Color32, RichText, ScrollArea, TextEdit, Ui};

use fluent_editor::catalog::{
    AstEntry, EntryKey, MessageStatus, PatternPart, Severity, analyze_pattern, entry_comment,
    entry_parts, pattern_to_text, validate_pattern_text,
};
use fluent_editor::project::Project;

use super::app::FluentEditorApp;
use super::theme::{
    ACCENT, severity_color, status_color, translation_status_badge, translation_status_color,
    word_badge,
};

fn rows_for_text(text: &str) -> usize {
    text.lines().count().clamp(1, 10)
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

impl FluentEditorApp {
    pub fn editor(&mut self, ui: &mut Ui) {
        self.ensure_drafts();
        let Some(key) = self.selected_key() else {
            ui.vertical_centered(|ui| {
                ui.add_space(48.0);
                ui.label("Select a message to edit its translation.");
            });
            return;
        };
        let Some(snap) = snapshot(self, &key) else {
            ui.label("This message is no longer available.");
            return;
        };

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.message_header(ui, &snap);
                self.comment_blocks(ui, &snap);
                ui.separator();
                self.side_by_side(ui, &snap);
                self.placeholders_strip(ui, &snap);
                self.issues_box(ui, &snap);
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Valid edits are applied in memory immediately; use Save all \
                         (or Ctrl/Cmd+S) to write files. Clearing every field removes \
                         the translation.",
                    )
                    .weak()
                    .size(12.0),
                );
            });
    }

    fn message_header(&mut self, ui: &mut Ui, snap: &EditorSnapshot) {
        let visible = self.visible_rows();
        let position = visible.iter().position(|r| r.key == snap.key);
        let syntax_error = self.drafts.as_ref().and_then(|d| d.syntax_error.clone());

        // Wrapped title/badges row, then a separate navigation row. The
        // previous right-to-left navigation inside the title row could
        // paint over long keys/badges at narrow widths.
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(snap.key.to_string())
                    .monospace()
                    .strong()
                    .size(20.0),
            );
            if snap.key.is_term() {
                word_badge(ui, "term", super::theme::MUTED_BADGE);
            }
            if syntax_error.is_some() {
                word_badge(ui, "Invalid", status_color(MessageStatus::Invalid));
            } else {
                translation_status_badge(ui, snap.translation_status);
            }
            if snap.validation.has_warnings() && syntax_error.is_none() {
                word_badge(ui, "check warnings", status_color(MessageStatus::Missing));
            }
            if !snap.copied_parts.is_empty() {
                word_badge(
                    ui,
                    "copied from source",
                    status_color(MessageStatus::Missing),
                );
            }
        });
        if let Some(index) = position {
            ui.horizontal(|ui| {
                ui.label(format!("{} of {}", index + 1, visible.len()));
                let has_prev = index > 0;
                if ui
                    .add_enabled(has_prev, egui::Button::new("Previous message"))
                    .clicked()
                {
                    self.selected_entry = Some(visible[index - 1].key.to_string());
                    self.drafts = None;
                }
                let has_next = index + 1 < visible.len();
                if ui
                    .add_enabled(has_next, egui::Button::new("Next message"))
                    .clicked()
                {
                    self.selected_entry = Some(visible[index + 1].key.to_string());
                    self.drafts = None;
                }
            });
        }

        if let Some(error) = &syntax_error {
            ui.label(
                RichText::new(format!("Syntax error: {error}"))
                    .color(status_color(MessageStatus::Invalid)),
            );
        }
        if snap.is_source_locale {
            ui.label(
                RichText::new(format!(
                    "You are editing the {0} source catalog itself; the translation column mirrors the source.",
                    snap.source_locale
                ))
                .weak()
                .italics(),
            );
        }
        self.approval_controls(ui, snap);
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
        ui.horizontal_wrapped(|ui| match snap.translation_status {
            TranslationStatus::Approved => {
                ui.label(
                    RichText::new("Approval is current for this exact text.")
                        .color(translation_status_color(TranslationStatus::Approved)),
                );
                if ui.button("Revoke approval").clicked()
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
                ui.label(
                    RichText::new(
                        "Needs review: this translation or its source changed \
                             since approval.",
                    )
                    .color(translation_status_color(TranslationStatus::NeedsReview)),
                );
                if ui
                    .add(egui::Button::new("Approve current text").fill(ACCENT))
                    .clicked()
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
                if ui
                    .add(egui::Button::new("Approve translation").fill(ACCENT))
                    .clicked()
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
                ui.label(
                    RichText::new(
                        "Approval records this exact source + translation text; \
                             later edits will need review again.",
                    )
                    .weak()
                    .size(12.0),
                );
            }
            TranslationStatus::Missing if snap.identical_to_source => {
                ui.label(
                    RichText::new(
                        "Identical to the source — counts as untranslated \
                         until you approve keeping it.",
                    )
                    .weak()
                    .size(12.0),
                );
                if ui
                    .add(egui::Button::new("Keep source text & approve").fill(ACCENT))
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
                ui.label(
                    RichText::new(
                        "Approve becomes available once this message is \
                             translated and valid.",
                    )
                    .weak()
                    .italics()
                    .size(12.0),
                );
            }
        });
    }

    fn comment_blocks(&self, ui: &mut Ui, snap: &EditorSnapshot) {
        let source_comment = snap.source.as_ref().and_then(entry_comment);
        let target_comment = snap.target.as_ref().and_then(entry_comment);
        if let Some(comment) = &source_comment {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(
                    RichText::new("Translator comment (source)")
                        .strong()
                        .size(12.0),
                );
                ui.label(RichText::new(comment).size(13.0));
            });
        }
        if let Some(comment) = &target_comment
            && source_comment.as_deref() != Some(comment.as_str())
        {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(
                    RichText::new(format!("Comment in {}", snap.target_locale))
                        .strong()
                        .size(12.0),
                );
                ui.label(RichText::new(comment).size(13.0));
            });
        }
    }

    fn side_by_side(&mut self, ui: &mut Ui, snap: &EditorSnapshot) {
        // Union of parts in source order, then any target-only parts.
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

        let source_texts: Vec<(PatternPart, String)> = parts
            .iter()
            .map(|part| {
                let text = snap
                    .source
                    .as_ref()
                    .and_then(|entry| {
                        entry_parts(entry)
                            .into_iter()
                            .find(|(p, _)| p == part)
                            .map(|(_, pattern)| pattern_to_text(pattern))
                    })
                    .unwrap_or_default();
                (part.clone(), text)
            })
            .collect();

        // Side-by-side when there is room; stacked when narrow, where
        // two squeezed columns were hard to read (and `ui.columns`
        // panics on negative widths). Threshold is well above the
        // minimum central-panel width with both side panels open.
        let mut changed = false;
        if ui.available_width() < 560.0 {
            self.source_column(ui, snap, &source_texts);
            ui.separator();
            changed = self.target_column(ui, snap);
        } else {
            ui.columns(2, |cols| {
                self.source_column(&mut cols[0], snap, &source_texts);
                changed |= self.target_column(&mut cols[1], snap);
            });
        }
        if changed {
            self.apply_drafts();
        }
    }

    fn source_column(
        &self,
        ui: &mut Ui,
        snap: &EditorSnapshot,
        source_texts: &[(PatternPart, String)],
    ) {
        ui.heading(RichText::new(format!("Source · {}", snap.source_locale)).size(14.0));
        if snap.source.is_none() {
            ui.label(RichText::new("(not present in the source catalog)").weak());
        }
        for (part, text) in source_texts {
            ui.label(RichText::new(part.label()).strong().size(12.0));
            let mut owned = text.clone();
            ui.add(
                TextEdit::multiline(&mut owned)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(rows_for_text(text))
                    .desired_width(f32::INFINITY)
                    .interactive(false),
            );
        }
    }

    /// Editable target column; returns whether any draft changed.
    fn target_column(&mut self, ui: &mut Ui, snap: &EditorSnapshot) -> bool {
        let mut changed = false;
        let heading = if snap.is_source_locale {
            format!("Source · {}", snap.source_locale)
        } else {
            format!("Translation · {}", snap.target_locale)
        };
        ui.heading(RichText::new(heading).size(14.0));
        if snap.target.is_none() {
            ui.label(
                RichText::new("Not translated yet — type the translation here.")
                    .weak()
                    .italics(),
            );
        }
        let copied = &snap.copied_parts;
        for draft_index in 0..self.drafts.as_ref().map_or(0, |d| d.parts.len()) {
            let (part, text) = {
                let draft = &self.drafts.as_ref().unwrap().parts[draft_index];
                (draft.part.clone(), draft.text.clone())
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(part.label()).strong().size(12.0));
                if copied.contains(&part) {
                    word_badge(
                        ui,
                        "copied from source",
                        status_color(MessageStatus::Missing),
                    );
                }
            });
            let mut owned = text.clone();
            let response = ui.add(
                TextEdit::multiline(&mut owned)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(rows_for_text(&text))
                    .desired_width(f32::INFINITY)
                    .frame(egui::Frame::group(ui.style()))
                    .hint_text("Write the translation…"),
            );
            if response.changed() {
                if let Some(drafts) = self.drafts.as_mut() {
                    drafts.parts[draft_index].text = owned;
                }
                changed = true;
            }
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
            ui.label(RichText::new("Placeholders in source:").weak().size(12.0));
            for var in &variables {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label(RichText::new(format!("{{ {var} }}")).monospace().size(12.0));
                });
            }
        });
    }

    fn issues_box(&self, ui: &mut Ui, snap: &EditorSnapshot) {
        // Start from the model validation, then re-validate the live
        // drafts so problems are visible before they are applied.
        let mut issues = snap.validation.issues.clone();
        let syntax_error = self.drafts.as_ref().and_then(|d| d.syntax_error.clone());
        let mut shown_syntax = false;
        if let Some(drafts) = &self.drafts {
            if drafts.syntax_error.is_some() {
                shown_syntax = true;
            }
            if syntax_error.is_none() {
                // Drafts are valid syntax and already applied; the model
                // validation above already reflects them.
            }
        }
        let _ = shown_syntax;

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
            } else if issues.is_empty() && snap.validation.status.is_complete() {
                ui.label(
                    RichText::new("Looks good — placeholders and plurals match the source.")
                        .color(status_color(MessageStatus::Complete))
                        .size(13.0),
                );
            }
            return;
        }

        let has_errors = issues.iter().any(|i| matches!(i.severity, Severity::Error));
        let fill = if has_errors {
            Color32::from_rgba_unmultiplied(192, 45, 38, 22)
        } else {
            Color32::from_rgba_unmultiplied(176, 106, 0, 26)
        };
        egui::Frame::group(ui.style()).fill(fill).show(ui, |ui| {
            ui.label(RichText::new("Validation").strong().size(13.0));
            for issue in &issues {
                let kind = match issue.severity {
                    Severity::Error => "Error",
                    Severity::Warning => "Warning",
                };
                ui.label(
                    RichText::new(format!("{kind}: {}", issue.message))
                        .color(severity_color(issue.severity))
                        .size(13.0),
                );
            }
        });
        let _ = ACCENT;
    }
}
