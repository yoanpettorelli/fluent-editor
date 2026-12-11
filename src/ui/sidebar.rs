//! Sidebar: source-locale picker, language list with progress, file list.
//!
//! Visual design: quiet section labels, inline badges and thin
//! progress bars — spacing separates groups instead of ruled lines.

use eframe::egui::{self, ComboBox, RichText, ScrollArea, Ui};

use fluent_editor::catalog::MessageStatus;

use super::app::FluentEditorApp;
use super::theme::{ACCENT, MUTED_BADGE, status_color, word_badge};

fn section_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).weak().size(11.0));
}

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

                section_label(ui, "Source locale");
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
                let saved = self
                    .project
                    .as_ref()
                    .is_some_and(|p| p.has_saved_source_locale());
                if !saved {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("not remembered").weak().size(11.0));
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Remember").color(ACCENT).size(12.0),
                                )
                                .frame(false)
                                .small(),
                            )
                            .clicked()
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
                    });
                }

                ui.add_space(14.0);
                section_label(ui, "Languages");
                for code in &codes {
                    let is_source = code == &source;
                    let is_target = target.as_deref() == Some(code.as_str());
                    let progress = match &self.project {
                        Some(project) => project.progress(code, None),
                        None => fluent_editor::project::Progress::default(),
                    };

                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(is_target, RichText::new(code.clone()).strong())
                            .clicked()
                        {
                            self.target_locale = Some(code.clone());
                            self.drafts = None;
                        }
                        if is_source {
                            word_badge(ui, "source", MUTED_BADGE);
                        }
                        if progress.total > 0 && !is_source {
                            ui.label(
                                RichText::new(format!("{}%", progress.percent()))
                                    .weak()
                                    .size(11.0),
                            );
                        }
                    });
                    if !is_source && progress.total > 0 {
                        ui.add(
                            egui::ProgressBar::new(progress.fraction())
                                .desired_height(5.0)
                                .desired_width(ui.available_width().min(220.0)),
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
                        ui.label(RichText::new(counts).weak().size(11.0));
                    }
                    ui.add_space(2.0);
                }
                ui.add(
                    egui::Button::new(RichText::new("+ Language…").color(ACCENT).size(12.0))
                        .frame(false)
                        .small(),
                )
                .on_hover_text("Create a new language from the source structure")
                .clicked()
                .then(|| {
                    self.show_new_language = true;
                    self.new_language_error = None;
                });

                ui.add_space(14.0);
                let files_heading = match &target {
                    Some(t) => format!("Files — {t}"),
                    None => "Files".to_string(),
                };
                section_label(ui, &files_heading);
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
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(selected, rel.display().to_string())
                            .clicked()
                        {
                            self.selected_file = Some(rel.clone());
                            self.selected_entry = None;
                            self.drafts = None;
                        }
                        if target_missing_file {
                            word_badge(ui, "missing file", status_color(MessageStatus::Missing));
                        } else if file_progress.total > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{}/{}",
                                    file_progress.translated, file_progress.total
                                ))
                                .weak()
                                .size(11.0),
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
