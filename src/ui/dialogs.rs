//! Modal dialogs: create-language and destructive-action confirmations.

use eframe::egui::{self, Context, Key};

use fluent_editor::project::validate_locale_code;

use super::app::FluentEditorApp;
use super::theme::{
    APPROVED, INK, MUTED, danger_button, dialog_window, error_label, primary_button,
    secondary_button, semi, text, text_input,
};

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
        dialog_window("Choose the source locale")
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(text("Which language holds the source catalogs?", 13.0, INK));
                ui.add_space(8.0);
                for code in &codes {
                    let selected = self.source_picker_choice.as_deref() == Some(code.as_str());
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(selected, semi(code.clone(), 13.5, INK))
                            .clicked()
                        {
                            self.source_picker_choice = Some(code.clone());
                        }
                        if *code == suggested {
                            ui.label(text("(suggested)", 12.0, MUTED));
                        }
                    });
                }
                if let Some(error) = &self.source_picker_error {
                    error_label(ui, error.clone());
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            self.source_picker_choice.is_some(),
                            primary_button("Use as source and remember"),
                        )
                        .clicked()
                    {
                        confirm = true;
                    }
                    if ui.add(secondary_button("Not now")).clicked() {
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
        dialog_window("Create new language")
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(text(
                    "Creates a new language from the source catalogs. It starts untranslated.",
                    13.0,
                    INK,
                ));
                ui.add_space(8.0);
                let response = ui.add(
                    text_input(&mut self.new_language_input)
                        .hint_text("Language code, e.g. fr, pt-BR, zh-Hans")
                        .desired_width(f32::INFINITY),
                );
                response.request_focus();
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    create = true;
                }
                match validate_locale_code(&self.new_language_input) {
                    Ok(_) if !self.new_language_input.trim().is_empty() => {
                        ui.label(semi("Looks good.", 12.5, APPROVED));
                    }
                    Ok(_) => {}
                    Err(message) => {
                        if !self.new_language_input.trim().is_empty() {
                            error_label(ui, message);
                        }
                    }
                }
                if let Some(error) = &self.new_language_error {
                    error_label(ui, error.clone());
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let valid = validate_locale_code(&self.new_language_input).is_ok()
                        && !self.new_language_input.trim().is_empty();
                    if ui
                        .add_enabled(valid, primary_button("Create language"))
                        .clicked()
                    {
                        create = true;
                    }
                    if ui.add(secondary_button("Cancel")).clicked() {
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
            dialog_window("Discard unsaved changes?")
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(text(
                        format!("Opening {} will discard unsaved changes.", path.display()),
                        13.0,
                        INK,
                    ));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(danger_button("Discard and open")).clicked() {
                            discard = true;
                        }
                        if ui.add(secondary_button("Cancel")).clicked() {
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
            dialog_window("Reload from disk?")
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(text("Reloading discards unsaved changes.", 13.0, INK));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(danger_button("Discard and reload")).clicked() {
                            discard = true;
                        }
                        if ui.add(secondary_button("Cancel")).clicked() {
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
            dialog_window("Unsaved changes")
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.label(text("This project has unsaved changes.", 13.0, INK));
                    if self
                        .drafts
                        .as_ref()
                        .is_some_and(|d| d.syntax_error.is_some())
                    {
                        error_label(
                            ui,
                            "The current message also has invalid edits that will not be saved.",
                        );
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary_button("Save and quit")).clicked() {
                            save_quit = true;
                        }
                        if ui.add(danger_button("Discard and quit")).clicked() {
                            discard_quit = true;
                        }
                        if ui.add(secondary_button("Cancel")).clicked() {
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
