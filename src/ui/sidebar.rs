//! Sidebar: app title, view navigation, and the project actions
//! (open / reload / save) that used to live in a top bar. It contains
//! only navigation, language selection, and file selection — no
//! progress statistics (those live exclusively in the Overview). The middle
//! sections are contextual to the active view, so each control has
//! one logical location: LANGUAGES (working-language selection,
//! source picker, + Language) shows in Overview and Editor — the
//! Table owns language columns in its header/menu — and FILES
//! (editor file selection) shows only in the Editor, whose list the
//! Table's own file filter and the Overview's Files card would
//! otherwise duplicate.

use eframe::egui::{self, Align2, CornerRadius, FontId, ScrollArea, Sense, Ui};

use fluent_editor::catalog::MessageStatus;

use super::app::{FluentEditorApp, View};
use super::theme::{
    ACCENT, ACCENT_SOFT, INK, MISSING, MUTED, ellipsize, ghost_button, locale_name, nav_item,
    section_title, semi, status_color, styled_combo, text,
};

/// Estimated height of the fixed actions block at the bottom of the
/// sidebar (path label + two button rows + spacing); the files list
/// scrolls in whatever space remains above it.
#[cfg(not(feature = "github"))]
const ACTIONS_HEIGHT: f32 = 134.0;
#[cfg(feature = "github")]
const ACTIONS_HEIGHT: f32 = 222.0;

impl FluentEditorApp {
    pub fn sidebar(&mut self, ui: &mut Ui) {
        // Snapshot owned data first so controls can mutate the project
        // without fighting a long-lived borrow of it.
        let Some(project) = &self.project else {
            return;
        };
        let source = project.source_locale().to_string();
        let codes = project.locale_codes();
        let files = project.all_relative_files();
        let target = self.target_locale.clone();
        let root_label = project.root().display().to_string();
        let saved_source = project.has_saved_source_locale();
        let content_width = ui.available_width();

        ui.label(semi("Fluent Editor", 17.0, INK));
        ui.add_space(14.0);
        for view in [View::Overview, View::Editor, View::Table] {
            if nav_item(ui, view.label(), self.view == view).clicked() {
                self.view = view;
            }
        }

        ui.add_space(20.0);
        if self.view != View::Table {
            section_title(ui, "LANGUAGES");
            ui.add_space(4.0);
            // Bounded height: with many locales the unbounded list used
            // to push the actions below it off-screen.
            egui::ScrollArea::vertical()
                .id_salt("sidebar-languages")
                .max_height(180.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for code in &codes {
                        let is_source = *code == source;
                        let is_target = target.as_deref() == Some(code.as_str());
                        self.language_row(ui, content_width, code, is_source, is_target);
                        ui.add_space(4.0);
                    }
                });

            // Source-locale picker (compact combo, same behavior as before).
            let mut chosen_source: Option<String> = None;
            styled_combo("source_locale", &format!("Source: {source}"), content_width).show_ui(
                ui,
                |ui| {
                    for code in &codes {
                        if ui.selectable_label(code == &source, code).clicked() {
                            chosen_source = Some(code.clone());
                        }
                    }
                },
            );
            if let Some(code) = chosen_source {
                if let Some(project) = self.project.as_mut() {
                    if let Err(e) = project.set_source_locale(&code) {
                        self.error = Some(e.to_string());
                    }
                }
            }
            if !saved_source {
                ui.horizontal_wrapped(|ui| {
                    ui.label(text("not remembered", 11.0, MUTED));
                    if ui.add(ghost_button("Remember", ACCENT).small()).clicked()
                        && let Some(project) = self.project.as_mut()
                    {
                        let current = project.source_locale().to_string();
                        match project.set_source_locale(&current) {
                            Ok(()) => {}
                            Err(err) => self.error = Some(err.to_string()),
                        }
                    }
                });
            }

            ui.add_space(6.0);
            ui.add(
                egui::Button::new(semi("+ Language…", 12.0, ACCENT))
                    .frame(false)
                    .small(),
            )
            .on_hover_text("Create a new language from the source structure")
            .clicked()
            .then(|| {
                self.show_new_language = true;
                self.new_language_error = None;
            });
        }

        if self.view == View::Editor {
            ui.add_space(14.0);
            section_title(ui, "FILES");
            ui.add_space(4.0);
            let files_height = (ui.available_height() - ACTIONS_HEIGHT).max(48.0);
            ScrollArea::vertical()
                .id_salt("sidebar-files")
                .max_height(files_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let Some(target_code) = &target else {
                        return;
                    };
                    for rel in &files {
                        let (total, target_missing_file, target_dirty, has_parse_errors) =
                            match &self.project {
                                Some(project) => (
                                    // Cheap count only — full per-file
                                    // progress validation ran every frame.
                                    project.source_file_message_total(rel),
                                    project.file_for(target_code, rel).is_none()
                                        && !project.is_source_locale(target_code),
                                    project
                                        .file_for(target_code, rel)
                                        .is_some_and(|f| f.is_dirty()),
                                    project
                                        .file_for(target_code, rel)
                                        .is_some_and(|f| !f.parse_errors.is_empty())
                                        || project
                                            .source_file(rel)
                                            .is_some_and(|f| !f.parse_errors.is_empty()),
                                ),
                                None => return,
                            };
                        let selected = self.selected_file.as_ref() == Some(rel);
                        self.file_row(
                            ui,
                            content_width,
                            rel,
                            total,
                            selected,
                            FileFlags {
                                missing: target_missing_file,
                                unsaved: target_dirty,
                                parse_errors: has_parse_errors,
                            },
                        );
                    }
                });
        }

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(4.0);
        // Errors live here, with the project actions that produce
        // them (no persistent banner over the views). Success needs
        // no banner: Save's label, approval pills and the dialogs
        // themselves show the result.
        if let Some(error) = self.error.clone() {
            let mut dismiss = false;
            ui.horizontal(|ui| {
                let response =
                    ui.add(egui::Label::new(text(error.clone(), 11.5, MISSING)).truncate());
                response.on_hover_text(error);
                if ui
                    .add(
                        egui::Button::new(semi("✕", 11.0, MUTED))
                            .frame(false)
                            .small(),
                    )
                    .clicked()
                {
                    dismiss = true;
                }
            });
            if dismiss {
                self.error = None;
            }
            ui.add_space(4.0);
        }
        let path_response =
            ui.add(egui::Label::new(text(root_label.clone(), 11.0, MUTED)).truncate());
        path_response.on_hover_text(root_label);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(egui::Button::new(semi("Open project…", 12.0, INK)).small())
                .clicked()
            {
                self.open_project_flow();
            }
            if ui
                .add(egui::Button::new(semi("Reload", 12.0, INK)).small())
                .clicked()
            {
                self.reload();
            }
        });
        ui.horizontal_wrapped(|ui| {
            let dirty = self.dirty_count();
            let metadata_dirty = self.project.as_ref().is_some_and(|p| p.metadata_dirty());
            let (label, active) = if dirty > 0 {
                (format!("Save all ({dirty})"), true)
            } else if metadata_dirty {
                ("Save metadata".to_string(), true)
            } else {
                ("Saved".to_string(), false)
            };
            let fg = if active { egui::Color32::WHITE } else { MUTED };
            let mut button = egui::Button::new(semi(label, 12.0, fg)).small();
            if active {
                button = button.fill(ACCENT);
            }
            if ui.add_enabled(active, button).clicked() {
                self.save();
            }
        });

        #[cfg(feature = "github")]
        {
            ui.add_space(8.0);
            section_title(ui, "GITHUB");
            ui.add_space(4.0);
            let ctx = ui.ctx().clone();
            match &self.github.config {
                Some(config) => {
                    let label = format!("{}/{}", config.owner, config.repo);
                    let response =
                        ui.add(egui::Label::new(text(label.clone(), 11.5, MUTED)).truncate());
                    response.on_hover_text(label);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add(egui::Button::new(semi("Sync…", 12.0, INK)).small())
                            .clicked()
                        {
                            self.open_sync(&ctx);
                        }
                        if ui
                            .add(egui::Button::new(semi("Connect…", 12.0, MUTED)).small())
                            .clicked()
                        {
                            self.open_connect();
                        }
                    });
                }
                None => {
                    if ui
                        .add(egui::Button::new(semi("Connect…", 12.0, MUTED)).small())
                        .clicked()
                    {
                        self.open_connect();
                    }
                }
            }
            if let Some(notice) = self.github.notice().map(str::to_string) {
                let color = if self.github.notice_is_error() {
                    MISSING
                } else {
                    MUTED
                };
                ui.horizontal(|ui| {
                    let response =
                        ui.add(egui::Label::new(text(notice.clone(), 11.5, color)).truncate());
                    response.on_hover_text(notice);
                    if ui
                        .add(
                            egui::Button::new(semi("✕", 11.0, MUTED))
                                .frame(false)
                                .small(),
                        )
                        .clicked()
                    {
                        self.github.clear_notice();
                    }
                });
            }
            if let Some(url) = self.github.pr_url().map(str::to_string)
                && ui
                    .add(ghost_button("Open pull request ↗", ACCENT).small())
                    .clicked()
            {
                super::github::open_external_url(&ctx, &url);
            }
        }
    }

    /// One language block header: the locale code as a clickable row
    /// (selects it as the editor target), highlighted when selected.
    fn language_row(
        &mut self,
        ui: &mut Ui,
        width: f32,
        code: &str,
        is_source: bool,
        is_target: bool,
    ) {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 24.0), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, code.to_string())
        });
        if is_target {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), ACCENT_SOFT);
        }
        let fg = if is_target { ACCENT } else { INK };
        ui.painter().text(
            egui::pos2(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            code,
            FontId::new(14.0, super::theme::semibold_family()),
            fg,
        );
        let mut hover = format!("{} — {}", code, locale_name(code));
        if is_source {
            hover.push_str(" (source)");
            let badge = "source";
            let code_width = ui
                .painter()
                .layout_no_wrap(
                    code.to_owned(),
                    FontId::new(14.0, super::theme::semibold_family()),
                    fg,
                )
                .size()
                .x;
            ui.painter().text(
                egui::pos2(rect.left() + 8.0 + code_width + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                badge,
                FontId::new(11.0, egui::FontFamily::Proportional),
                MUTED,
            );
        }
        let clicked = response.clicked();
        response.on_hover_text(hover);
        if clicked && !is_target {
            self.target_locale = Some(code.to_string());
        }
    }

    fn file_row(
        &mut self,
        ui: &mut Ui,
        width: f32,
        rel: &std::path::Path,
        total: usize,
        selected: bool,
        flags: FileFlags,
    ) {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::accesskit::Role::Button,
                true,
                rel.display().to_string(),
            )
        });
        if selected {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), ACCENT_SOFT);
        }
        // Right-aligned message count.
        let count = total.to_string();
        let count_font = FontId::new(12.0, egui::FontFamily::Proportional);
        ui.painter().text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            &count,
            count_font.clone(),
            MUTED,
        );
        let count_width = ui
            .painter()
            .layout_no_wrap(count, count_font, MUTED)
            .size()
            .x;
        // File name (truncated), with quiet flags only when relevant.
        let name_font = FontId::new(
            13.0,
            if selected {
                super::theme::semibold_family()
            } else {
                egui::FontFamily::Proportional
            },
        );
        let name = rel.display().to_string();
        let name_max = (rect.width() - count_width - 24.0).max(0.0);
        let shown = ellipsize(ui.painter(), &name, &name_font, name_max);
        let shown_width = ui
            .painter()
            .layout_no_wrap(shown.clone(), name_font.clone(), INK)
            .size()
            .x;
        ui.painter().text(
            egui::pos2(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            &shown,
            name_font,
            INK,
        );
        let clicked = response.clicked();
        response.on_hover_text(name.clone());
        if clicked {
            self.selected_file = Some(rel.to_path_buf());
            self.selected_entry = None;
        }
        // Flags appended after the name when they apply (missing file /
        // unsaved changes / parse errors) — the common case stays clean
        // and matches the mockup file list exactly.
        let mut flag_text = String::new();
        if flags.missing {
            flag_text.push_str("missing file");
        }
        if flags.unsaved {
            if !flag_text.is_empty() {
                flag_text.push_str(" · ");
            }
            flag_text.push_str("unsaved");
        }
        if flags.parse_errors {
            if !flag_text.is_empty() {
                flag_text.push_str(" · ");
            }
            flag_text.push_str("parse errors");
        }
        if !flag_text.is_empty() {
            let flag_font = FontId::new(11.0, egui::FontFamily::Proportional);
            let flag_color = if flags.missing || flags.parse_errors {
                status_color(MessageStatus::Missing)
            } else {
                super::theme::REVIEW
            };
            let flag_x = rect.left() + 8.0 + shown_width + 8.0;
            let flag_max = rect.right() - 16.0 - count_width - flag_x;
            let shown_flag = ellipsize(ui.painter(), &flag_text, &flag_font, flag_max.max(0.0));
            if !shown_flag.is_empty() {
                ui.painter().text(
                    egui::pos2(flag_x, rect.center().y),
                    Align2::LEFT_CENTER,
                    &shown_flag,
                    flag_font,
                    flag_color,
                );
            }
        }
    }
}

struct FileFlags {
    missing: bool,
    unsaved: bool,
    parse_errors: bool,
}
