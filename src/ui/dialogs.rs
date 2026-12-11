//! Modal dialogs: create-language and destructive-action confirmations.

use eframe::egui::{self, Context, Key, RichText, TextEdit};

use fluent_editor::project::validate_locale_code;

use super::app::FluentEditorApp;
use super::theme::{ACCENT, status_color};
use fluent_editor::catalog::MessageStatus;

impl FluentEditorApp {
    /// First-open source-locale chooser: shown once per project (until a
    /// choice is remembered in `.fluent-editor/project.meta`), with the
    /// heuristic suggestion preselected.
    pub fn source_picker_dialog(&mut self, ctx: &Context) {
        if !self.show_source_picker {
            return;
        }
        let Some(project) = &self.project else {
            self.show_source_picker = false;
            return;
        };
        let codes = project.locale_codes();
        let suggested = project.source_locale().to_string();
        let mut open = true;
        let mut confirm = false;
        let mut dismiss = false;
        egui::Window::new("Choose the source locale")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(
                    "Which locale holds the source catalogs that all other \
                     languages are translated from? This is remembered for \
                     this project, so you won't be asked again.",
                );
                ui.add_space(6.0);
                for code in &codes {
                    let selected = self.source_picker_choice.as_deref() == Some(code.as_str());
                    ui.horizontal(|ui| {
                        if ui.selectable_label(selected, code).clicked() {
                            self.source_picker_choice = Some(code.clone());
                        }
                        if *code == suggested {
                            ui.label(RichText::new("(suggested)").weak().italics().size(11.0));
                        }
                    });
                }
                if let Some(error) = &self.source_picker_error {
                    ui.label(
                        RichText::new(error)
                            .color(status_color(MessageStatus::Invalid))
                            .size(12.0),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            self.source_picker_choice.is_some(),
                            egui::Button::new("Use as source and remember")
                                .small()
                                .fill(ACCENT),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.add(egui::Button::new("Not now").small()).clicked() {
                        dismiss = true;
                    }
                });
            });
        if confirm {
            self.confirm_source_picker();
        } else if dismiss || !open {
            self.dismiss_source_picker();
        }
    }

    pub fn new_language_dialog(&mut self, ctx: &Context) {
        if !self.show_new_language {
            return;
        }
        let mut open = true;
        let mut create = false;
        let mut cancel = false;
        egui::Window::new("Create new language")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(
                    "A new locale folder is created next to the existing ones, with a \
                     catalog for every source file. Source text is copied in as a \
                     starting point, but the new language starts completely \
                     untranslated (0%) — and stays that way after reopening until \
                     you translate each message.",
                );
                ui.add_space(6.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.new_language_input)
                        .hint_text("Language code, e.g. fr, pt-BR, zh-Hans")
                        .desired_width(f32::INFINITY),
                );
                response.request_focus();
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    create = true;
                }
                match validate_locale_code(&self.new_language_input) {
                    Ok(_) if !self.new_language_input.trim().is_empty() => {
                        ui.label(
                            RichText::new("Looks good.")
                                .color(status_color(MessageStatus::Complete))
                                .size(12.0),
                        );
                    }
                    Ok(_) => {}
                    Err(message) => {
                        if !self.new_language_input.trim().is_empty() {
                            ui.label(
                                RichText::new(message)
                                    .color(status_color(MessageStatus::Invalid))
                                    .size(12.0),
                            );
                        }
                    }
                }
                if let Some(error) = &self.new_language_error {
                    ui.label(
                        RichText::new(error)
                            .color(status_color(MessageStatus::Invalid))
                            .size(12.0),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let valid = validate_locale_code(&self.new_language_input).is_ok()
                        && !self.new_language_input.trim().is_empty();
                    if ui
                        .add_enabled(
                            valid,
                            egui::Button::new("Create language").small().fill(ACCENT),
                        )
                        .clicked()
                    {
                        create = true;
                    }
                    if ui.add(egui::Button::new("Cancel").small()).clicked() {
                        cancel = true;
                    }
                });
            });
        if !open || cancel {
            self.show_new_language = false;
            self.new_language_error = None;
        }
        if create {
            let input = self.new_language_input.clone();
            match self.project.as_mut() {
                Some(project) => match project.create_language(&input) {
                    Ok(code) => {
                        self.target_locale = Some(code.clone());
                        self.selected_entry = None;
                        self.drafts = None;
                        self.notice = Some(format!(
                            "Created new language “{code}” from the source structure."
                        ));
                        self.error = None;
                        self.show_new_language = false;
                        self.new_language_input.clear();
                        self.new_language_error = None;
                    }
                    Err(err) => self.new_language_error = Some(err.to_string()),
                },
                None => self.show_new_language = false,
            }
        }
    }

    pub fn confirm_dialogs(&mut self, ctx: &Context) {
        // Opening another project while edits are unsaved.
        if let Some(path) = self.pending_open.clone() {
            let mut discard = false;
            let mut keep = false;
            egui::Window::new("Discard unsaved changes?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Opening {} will discard unsaved changes in the current project.",
                        path.display()
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new("Discard and open").small())
                            .clicked()
                        {
                            discard = true;
                        }
                        if ui.add(egui::Button::new("Cancel").small()).clicked() {
                            keep = true;
                        }
                    });
                });
            if discard {
                self.pending_open = None;
                self.open_path(&path);
            } else if keep {
                self.pending_open = None;
            }
        }

        // Reloading while edits are unsaved.
        if self.confirm_reload {
            let mut discard = false;
            let mut keep = false;
            egui::Window::new("Reload from disk?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label(
                        "Reloading re-reads every catalog from disk and discards unsaved changes.",
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new("Discard and reload").small())
                            .clicked()
                        {
                            discard = true;
                        }
                        if ui.add(egui::Button::new("Cancel").small()).clicked() {
                            keep = true;
                        }
                    });
                });
            if discard {
                self.reload_now();
            } else if keep {
                self.confirm_reload = false;
            }
        }

        // Quitting with unsaved changes.
        if self.confirm_quit {
            let mut save_quit = false;
            let mut discard_quit = false;
            let mut keep = false;
            egui::Window::new("Unsaved changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label("This project has unsaved changes.");
                    if self
                        .drafts
                        .as_ref()
                        .is_some_and(|d| d.syntax_error.is_some())
                    {
                        ui.label(
                            RichText::new(
                                "The current message also has invalid edits that will not be saved.",
                            )
                            .color(status_color(MessageStatus::Invalid)),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new("Save and quit").small()).clicked() {
                            save_quit = true;
                        }
                        if ui.add(egui::Button::new("Discard and quit").small()).clicked() {
                            discard_quit = true;
                        }
                        if ui.add(egui::Button::new("Cancel").small()).clicked() {
                            keep = true;
                        }
                    });
                });
            if keep {
                self.confirm_quit = false;
            } else if discard_quit {
                self.confirm_quit = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if save_quit {
                self.save();
                if !self.is_dirty() {
                    self.confirm_quit = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }
}
