//! Sidebar: source-locale picker, language list with progress, file list.

use eframe::egui::{self, ComboBox, RichText, ScrollArea, Ui};

use fluent_editor::catalog::MessageStatus;

use super::app::FluentEditorApp;
use super::theme::{MUTED_BADGE, status_color, word_badge};

impl FluentEditorApp {
    pub fn sidebar(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Snapshot owned data first so the picker can mutate the
                // project without fighting a long-lived borrow of it.
                let (source, codes, files, target) = match &self.project {
                    Some(project) => (
                        project.source_locale().to_string(),
                        project.locale_codes(),
                        project.all_relative_files(),
                        self.target_locale.clone(),
                    ),
                    None => return,
                };

                ui.heading(RichText::new("Source locale").size(14.0));
                let mut chosen_source: Option<String> = None;
                ComboBox::from_id_salt("source_locale")
                    .selected_text(source.clone())
                    .show_ui(ui, |ui| {
                        for code in &codes {
                            if ui.selectable_label(code == &source, code).clicked() {
                                chosen_source = Some(code.clone());
                            }
                        }
                    });
                if let Some(code) = chosen_source {
                    if let Some(project) = self.project.as_mut() {
                        let _ = project.set_source_locale(&code);
                    }
                    self.drafts = None;
                }
                ui.label(
                    RichText::new("Messages are validated and counted against this locale.")
                        .weak()
                        .size(12.0),
                );
                let saved = self
                    .project
                    .as_ref()
                    .is_some_and(|p| p.has_saved_source_locale());
                if saved {
                    ui.label(
                        RichText::new("Remembered for this project.")
                            .weak()
                            .size(12.0),
                    );
                } else {
                    ui.label(
                        RichText::new("Not remembered yet — reopening will suggest again.")
                            .weak()
                            .size(12.0),
                    );
                    if ui.button("Remember this choice").clicked()
                        && let Some(project) = self.project.as_mut()
                    {
                        let current = project.source_locale().to_string();
                        match project.set_source_locale(&current) {
                            Ok(()) => {
                                self.notice = Some(format!(
                                    "Source locale “{current}” remembered for this project."
                                ));
                            }
                            Err(err) => self.error = Some(err.to_string()),
                        }
                    }
                }
                ui.separator();

                ui.heading(RichText::new("Languages").size(14.0));
                for code in &codes {
                    let is_source = code == &source;
                    let is_target = target.as_deref() == Some(code.as_str());
                    let progress = match &self.project {
                        Some(project) => project.progress(code, None),
                        None => fluent_editor::project::Progress::default(),
                    };

                    if ui
                        .selectable_label(is_target, RichText::new(code.clone()).strong())
                        .clicked()
                    {
                        self.target_locale = Some(code.clone());
                        self.drafts = None;
                    }
                    ui.horizontal(|ui| {
                        if is_source {
                            word_badge(ui, "source", MUTED_BADGE);
                        }
                        if progress.total > 0 && !is_source {
                            ui.label(format!("{}%", progress.percent()));
                        }
                    });
                    if !is_source && progress.total > 0 {
                        ui.add(
                            egui::ProgressBar::new(progress.fraction())
                                .desired_width(ui.available_width().min(240.0)),
                        );
                        let mut counts =
                            format!("{}/{} translated", progress.translated, progress.total);
                        if progress.missing > 0 {
                            counts.push_str(&format!(" · {} missing", progress.missing));
                        }
                        if progress.invalid > 0 {
                            counts.push_str(&format!(" · {} invalid", progress.invalid));
                        }
                        if progress.approved > 0 {
                            counts.push_str(&format!(" · {} approved", progress.approved));
                        }
                        if progress.needs_review > 0 {
                            counts.push_str(&format!(" · {} needs review", progress.needs_review));
                        }
                        ui.label(RichText::new(counts).weak().size(12.0));
                    }
                    ui.separator();
                }
                if ui.button("+ New language…").clicked() {
                    self.show_new_language = true;
                    self.new_language_error = None;
                }
                ui.separator();

                let files_heading = match &target {
                    Some(t) => format!("Files ({t})"),
                    None => "Files".to_string(),
                };
                ui.heading(RichText::new(files_heading).size(14.0));
                let Some(target_code) = target.clone() else {
                    return;
                };
                for rel in &files {
                    let (file_progress, target_missing_file, target_dirty, has_parse_errors) =
                        match &self.project {
                            Some(project) => (
                                project.progress(&target_code, Some(rel)),
                                project.file_for(&target_code, rel).is_none()
                                    && !project.is_source_locale(&target_code),
                                project
                                    .file_for(&target_code, rel)
                                    .is_some_and(|f| f.is_dirty()),
                                project
                                    .file_for(&target_code, rel)
                                    .is_some_and(|f| !f.parse_errors.is_empty())
                                    || project
                                        .source_file(rel)
                                        .is_some_and(|f| !f.parse_errors.is_empty()),
                            ),
                            None => return,
                        };
                    let selected = self.selected_file.as_ref() == Some(rel);
                    if ui
                        .selectable_label(selected, rel.display().to_string())
                        .clicked()
                    {
                        self.selected_file = Some(rel.clone());
                        self.selected_entry = None;
                        self.drafts = None;
                    }
                    ui.horizontal(|ui| {
                        if target_missing_file {
                            word_badge(ui, "missing file", status_color(MessageStatus::Missing));
                        } else if file_progress.total > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{}/{}",
                                    file_progress.translated, file_progress.total
                                ))
                                .weak()
                                .size(12.0),
                            );
                        }
                        if target_dirty {
                            word_badge(ui, "unsaved", status_color(MessageStatus::Invalid));
                        }
                        if has_parse_errors {
                            word_badge(ui, "parse errors", status_color(MessageStatus::Invalid));
                        }
                    });
                }
            });
    }
}
