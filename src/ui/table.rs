//! Editable multilingual table: message keys as rows, languages as
//! columns, for the catalog file selected in the sidebar.
//!
//! Cells show the translation text (truncated) plus its effective
//! status; clicking *Edit* (or double-clicking the text) opens an
//! inline editor for the value part. Complex entries (attributes,
//! selects) remain fully editable in the detailed message editor —
//! the table edits only the value, preserving attributes. Column
//! widths are resizable via drag handles in the header and are fitted
//! to the panel with [`super::layout::allocate_column_widths`] so the
//! grid can never overlap itself.

use eframe::egui::{self, ComboBox, Label, RichText, ScrollArea, TextEdit, Ui};

use fluent_editor::catalog::EntryKey;
use fluent_editor::project::{
    TableCell, TableRow, TableSort, TranslationStatus, filter_table_rows, sort_table_rows,
};

use super::app::FluentEditorApp;
use super::layout::allocate_column_widths;
use super::theme::{ACCENT, MUTED_BADGE, translation_status_badge, word_badge};

const KEY_COLUMN: &str = "__key";
const SOURCE_COLUMN: &str = "__source";

fn default_width(id: &str) -> f32 {
    match id {
        KEY_COLUMN => 190.0,
        SOURCE_COLUMN => 250.0,
        _ => 230.0,
    }
}

fn min_width(id: &str) -> f32 {
    match id {
        KEY_COLUMN => 110.0,
        SOURCE_COLUMN => 150.0,
        _ => 130.0,
    }
}

const STATUS_FILTERS: [Option<TranslationStatus>; 6] = [
    None,
    Some(TranslationStatus::Missing),
    Some(TranslationStatus::Invalid),
    Some(TranslationStatus::Translated),
    Some(TranslationStatus::Approved),
    Some(TranslationStatus::NeedsReview),
];

const SORTS: [TableSort; 5] = [
    TableSort::KeyAsc,
    TableSort::KeyDesc,
    TableSort::SourceAsc,
    TableSort::SourceDesc,
    TableSort::StatusWorstFirst,
];

struct TableEditRequest {
    locale: String,
    key: EntryKey,
    text: String,
}

enum CellAction {
    None,
    StartEdit(TableEditRequest),
    Approve(String, EntryKey),
    Revoke(String, EntryKey),
    KeepAndApprove(String, EntryKey),
    OpenDetail(String),
}

impl FluentEditorApp {
    pub fn table_view(&mut self, ui: &mut Ui) {
        let Some(rel) = self.selected_file.clone() else {
            ui.label("Select a catalog file in the sidebar to view it as a table.");
            return;
        };
        // Owned snapshot — rendering below mutates app/project state.
        let (all_codes, source_code, rows_all) = match &self.project {
            Some(project) => (
                project.locale_codes(),
                project.source_locale().to_string(),
                {
                    let visible: Vec<String> = project
                        .locale_codes()
                        .iter()
                        .filter(|c| **c != project.source_locale())
                        .filter(|c| !self.table_hidden_locales.contains(*c))
                        .cloned()
                        .collect();
                    project.table_rows(&rel, &visible)
                },
            ),
            None => return,
        };
        let target_codes: Vec<String> = all_codes
            .iter()
            .filter(|c| **c != source_code)
            .cloned()
            .collect();
        let visible: Vec<String> = target_codes
            .iter()
            .filter(|c| !self.table_hidden_locales.contains(*c))
            .cloned()
            .collect();

        let mut rows = filter_table_rows(
            &rows_all,
            &self.table_search,
            self.table_status_filter,
            &visible,
        );
        sort_table_rows(&mut rows, self.table_sort);
        let total = rows_all.len();

        self.table_controls(ui, &rel, &target_codes, &source_code, rows.len(), total);

        // Column set: key, optional source, visible target locales.
        let mut col_ids: Vec<String> = vec![KEY_COLUMN.to_string()];
        if self.table_show_source {
            col_ids.push(SOURCE_COLUMN.to_string());
        }
        col_ids.extend(visible.iter().cloned());

        let titles: Vec<String> = col_ids
            .iter()
            .map(|id| match id.as_str() {
                KEY_COLUMN => "Message key".to_string(),
                SOURCE_COLUMN => format!("Source · {source_code}"),
                locale => locale.to_string(),
            })
            .collect();

        let desired: Vec<f32> = col_ids
            .iter()
            .map(|id| {
                self.table_column_widths
                    .get(id)
                    .copied()
                    .unwrap_or_else(|| default_width(id))
            })
            .collect();
        let mins: Vec<f32> = col_ids.iter().map(|id| min_width(id)).collect();
        let spacing = ui.spacing().item_spacing.x * (col_ids.len().saturating_sub(1) as f32);
        let available = (ui.available_width() - spacing - 4.0).max(0.0);
        let widths = allocate_column_widths(&desired, &mins, available);

        self.table_header(ui, &col_ids, &titles, &widths);
        ui.separator();

        if visible.is_empty() && !self.table_show_source {
            ui.label(
                RichText::new(
                    "All language columns are hidden — use the “Languages” menu above \
                     to show some.",
                )
                .weak()
                .italics(),
            );
        }

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if rows.is_empty() {
                    ui.add_space(16.0);
                    ui.label("No messages match the current search and status filter.");
                    if ui.button("Clear search and filter").clicked() {
                        self.table_search.clear();
                        self.table_status_filter = None;
                    }
                    return;
                }
                for row in &rows {
                    self.table_row(ui, row, &col_ids, &widths, &visible);
                    ui.separator();
                }
            });
    }

    fn table_controls(
        &mut self,
        ui: &mut Ui,
        rel: &std::path::Path,
        target_codes: &[String],
        source_code: &str,
        shown: usize,
        total: usize,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(rel.display().to_string()).strong().size(14.0));
            ui.label(
                RichText::new(format!("source: {source_code}"))
                    .weak()
                    .size(11.0),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.table_search)
                    .hint_text("Search keys and text…")
                    .desired_width(230.0),
            );
            // Status filter.
            let status_label = self
                .table_status_filter
                .map_or("All statuses", |s| s.label())
                .to_string();
            let mut chosen_status: Option<Option<TranslationStatus>> = None;
            ComboBox::from_id_salt("table_status_filter")
                .selected_text(status_label)
                .show_ui(ui, |ui| {
                    for filter in STATUS_FILTERS {
                        let label = filter.map_or("All statuses", |s| s.label());
                        let selected = self.table_status_filter == filter;
                        if ui.selectable_label(selected, label).clicked() {
                            chosen_status = Some(filter);
                        }
                    }
                });
            if let Some(filter) = chosen_status {
                self.table_status_filter = filter;
            }
            // Sort order.
            let mut chosen_sort: Option<TableSort> = None;
            ComboBox::from_id_salt("table_sort")
                .selected_text(self.table_sort.label())
                .show_ui(ui, |ui| {
                    for sort in SORTS {
                        if ui
                            .selectable_label(self.table_sort == sort, sort.label())
                            .clicked()
                        {
                            chosen_sort = Some(sort);
                        }
                    }
                });
            if let Some(sort) = chosen_sort {
                self.table_sort = sort;
            }
            ui.checkbox(&mut self.table_show_source, "Source column");
            ui.menu_button("Languages", |ui| {
                for code in target_codes {
                    let mut is_visible = !self.table_hidden_locales.contains(code);
                    if ui.checkbox(&mut is_visible, code).changed() {
                        if is_visible {
                            self.table_hidden_locales.remove(code);
                        } else {
                            self.table_hidden_locales.insert(code.clone());
                        }
                    }
                }
                if target_codes.is_empty() {
                    ui.label(RichText::new("(no target languages)").weak());
                }
            });
            ui.label(
                RichText::new(format!("{shown} of {total} messages"))
                    .weak()
                    .size(11.0),
            );
        });
        ui.separator();
    }

    fn table_header(&mut self, ui: &mut Ui, col_ids: &[String], titles: &[String], widths: &[f32]) {
        ui.horizontal(|ui| {
            for (idx, id) in col_ids.iter().enumerate() {
                let width = widths[idx];
                let title = titles[idx].clone();
                ui.scope(|ui| {
                    ui.set_width(width);
                    ui.set_min_width(width);
                    ui.set_max_width(width);
                    ui.horizontal(|ui| {
                        ui.scope(|ui| {
                            ui.set_max_width((width - 12.0).max(0.0));
                            ui.add(Label::new(RichText::new(title).weak().size(11.0)).truncate());
                        });
                        // Drag handle at the column's right edge.
                        let (rect, response) =
                            ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::drag());
                        if response.hovered() || response.dragged() {
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(rect.center().x - 1.0, rect.top()),
                                    egui::vec2(2.0, rect.height()),
                                ),
                                1.0,
                                ACCENT,
                            );
                        }
                        if response.dragged() {
                            let current = self
                                .table_column_widths
                                .get(id)
                                .copied()
                                .unwrap_or_else(|| default_width(id));
                            let updated = (current + response.drag_delta().x).clamp(60.0, 700.0);
                            self.table_column_widths.insert(id.clone(), updated);
                        }
                        if response.double_clicked() {
                            self.table_column_widths.remove(id);
                        }
                    });
                });
            }
        });
    }

    fn table_row(
        &mut self,
        ui: &mut Ui,
        row: &TableRow,
        col_ids: &[String],
        widths: &[f32],
        visible: &[String],
    ) {
        let mut action = CellAction::None;
        ui.horizontal_top(|ui| {
            for (idx, id) in col_ids.iter().enumerate() {
                let width = widths[idx];
                match id.as_str() {
                    KEY_COLUMN => {
                        ui.scope(|ui| {
                            ui.set_width(width);
                            ui.set_min_width(width);
                            ui.set_max_width(width);
                            ui.vertical(|ui| {
                                let response = ui.add(
                                    Label::new(
                                        RichText::new(row.key.to_string()).monospace().strong(),
                                    )
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                );
                                if response.clicked() {
                                    action = CellAction::OpenDetail(row.key.to_string());
                                }
                                response.on_hover_text("Open in the detailed editor");
                                if row.key.is_term() {
                                    word_badge(ui, "term", MUTED_BADGE);
                                }
                            });
                        });
                    }
                    SOURCE_COLUMN => {
                        ui.scope(|ui| {
                            ui.set_width(width);
                            ui.set_min_width(width);
                            ui.set_max_width(width);
                            if row.source_text.is_empty() {
                                ui.label(
                                    RichText::new("(not in source)").weak().italics().size(12.0),
                                );
                            } else {
                                let response = ui.add(
                                    Label::new(RichText::new(&row.source_text).size(13.0))
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                );
                                if response.clicked() {
                                    action = CellAction::OpenDetail(row.key.to_string());
                                }
                                response.on_hover_text("Open in the detailed editor");
                            }
                        });
                    }
                    locale => {
                        let Some(cell) = row.cells.get(locale) else {
                            continue;
                        };
                        let cell_action = self.table_cell(ui, width, row, locale, cell);
                        if !matches!(cell_action, CellAction::None) {
                            action = cell_action;
                        }
                    }
                }
            }
        });
        let _ = visible;
        match action {
            CellAction::None => {}
            CellAction::StartEdit(request) => {
                self.editing_table_cell = Some((request.locale, request.key.to_string()));
                self.editing_table_text = request.text;
                self.editing_table_error = None;
                self.editing_table_focus_pending = true;
            }
            CellAction::Approve(locale, key) => self.approve_from_table(&locale, &key),
            CellAction::Revoke(locale, key) => self.revoke_from_table(&locale, &key),
            CellAction::KeepAndApprove(locale, key) => self.keep_source_from_table(&locale, &key),
            CellAction::OpenDetail(key_display) => {
                self.selected_entry = Some(key_display);
                self.drafts = None;
                self.view = super::app::View::Detail;
            }
        }
    }

    fn table_cell(
        &mut self,
        ui: &mut Ui,
        width: f32,
        row: &TableRow,
        locale: &str,
        cell: &TableCell,
    ) -> CellAction {
        let is_editing = self
            .editing_table_cell
            .as_ref()
            .is_some_and(|(loc, key)| loc == locale && key == &row.key.to_string());
        let can_edit = row.source_has_value;
        ui.scope(|ui| {
            ui.set_width(width);
            ui.set_min_width(width);
            ui.set_max_width(width);
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    translation_status_badge(ui, cell.status);
                    if !cell.present && cell.status.is_missing() {
                        ui.label(RichText::new("no entry").weak().italics().size(12.0));
                    }
                });
                if is_editing {
                    self.table_cell_editor(ui, width, row, locale)
                } else {
                    self.table_cell_display(ui, width, row, locale, cell, can_edit)
                }
            })
            .inner
        })
        .inner
    }

    fn table_cell_display(
        &mut self,
        ui: &mut Ui,
        _width: f32,
        row: &TableRow,
        locale: &str,
        cell: &TableCell,
        can_edit: bool,
    ) -> CellAction {
        let mut action = CellAction::None;
        if cell.text.is_empty() {
            ui.label(RichText::new("—").weak().size(13.0));
        } else {
            let response = ui.add(
                Label::new(RichText::new(&cell.text).size(13.0))
                    .truncate()
                    .sense(egui::Sense::click()),
            );
            if can_edit && response.double_clicked() {
                action = CellAction::StartEdit(TableEditRequest {
                    locale: locale.to_string(),
                    key: row.key.clone(),
                    text: cell.text.clone(),
                });
            }
            response.on_hover_text(if can_edit {
                "Double-click to edit the value (attributes stay intact)"
            } else {
                "Attributes-only or target-only entry — edit in the detailed editor"
            });
        }
        ui.horizontal_wrapped(|ui| {
            let edit_response = ui.add_enabled(
                can_edit,
                egui::Button::new(RichText::new("Edit").size(12.0))
                    .frame(false)
                    .small(),
            );
            if edit_response.clicked() {
                action = CellAction::StartEdit(TableEditRequest {
                    locale: locale.to_string(),
                    key: row.key.clone(),
                    text: cell.text.clone(),
                });
            }
            if !can_edit {
                edit_response.on_hover_text(
                    "This entry has no editable value part in the source; \
                     use the detailed editor.",
                );
            }
            match cell.status {
                TranslationStatus::Translated | TranslationStatus::NeedsReview => {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Approve").color(ACCENT).size(12.0))
                                .frame(false)
                                .small(),
                        )
                        .clicked()
                    {
                        action = CellAction::Approve(locale.to_string(), row.key.clone());
                    }
                }
                TranslationStatus::Approved => {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Revoke").size(12.0))
                                .frame(false)
                                .small(),
                        )
                        .clicked()
                    {
                        action = CellAction::Revoke(locale.to_string(), row.key.clone());
                    }
                }
                TranslationStatus::Missing if cell.identical => {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Keep source text & approve")
                                    .color(ACCENT)
                                    .size(12.0),
                            )
                            .frame(false)
                            .small(),
                        )
                        .clicked()
                    {
                        action = CellAction::KeepAndApprove(locale.to_string(), row.key.clone());
                    }
                }
                TranslationStatus::Missing | TranslationStatus::Invalid => {}
            }
        });
        action
    }

    fn table_cell_editor(
        &mut self,
        ui: &mut Ui,
        width: f32,
        row: &TableRow,
        locale: &str,
    ) -> CellAction {
        let mut apply_clicked = false;
        let mut cancel_clicked = false;
        let edit_id = ui.make_persistent_id(("table_edit_cell", locale, row.key.to_string()));
        let response = ui.add(
            TextEdit::multiline(&mut self.editing_table_text)
                .id(edit_id)
                .font(egui::TextStyle::Monospace)
                .desired_width((width - 8.0).max(60.0))
                .desired_rows(3)
                .hint_text("Write the translation…"),
        );
        if self.editing_table_focus_pending {
            response.request_focus();
            self.editing_table_focus_pending = false;
        }
        if let Some(error) = &self.editing_table_error.clone() {
            ui.label(
                RichText::new(error)
                    .color(super::theme::translation_status_color(
                        TranslationStatus::Invalid,
                    ))
                    .size(12.0),
            );
        }
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new("Apply").fill(ACCENT).small())
                .clicked()
            {
                apply_clicked = true;
            }
            if ui.add(egui::Button::new("Cancel").small()).clicked() {
                cancel_clicked = true;
            }
        });
        if cancel_clicked {
            self.cancel_table_edit();
            return CellAction::None;
        }
        if apply_clicked {
            self.apply_table_edit();
        }
        CellAction::None
    }

    fn cancel_table_edit(&mut self) {
        self.editing_table_cell = None;
        self.editing_table_text.clear();
        self.editing_table_error = None;
        self.editing_table_focus_pending = false;
    }

    /// Apply the inline cell editor's text to the catalog model.
    /// Errors keep the editor open with the message shown in the cell.
    fn apply_table_edit(&mut self) {
        let Some((locale, key_display)) = self.editing_table_cell.clone() else {
            return;
        };
        let Some(rel) = self.selected_file.clone() else {
            return;
        };
        let key = EntryKey::parse(&key_display);
        let text = self.editing_table_text.clone();
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.apply_table_edit(&locale, &rel, &key, &text) {
            Ok(()) => {
                self.editing_table_cell = None;
                self.editing_table_error = None;
                self.drafts = None;
                self.notice = Some(format!("Updated {locale} translation for {key}."));
            }
            Err(message) => {
                self.editing_table_error = Some(message);
            }
        }
    }

    fn approve_from_table(&mut self, locale: &str, key: &EntryKey) {
        let Some(rel) = self.selected_file.clone() else {
            return;
        };
        let result = self.project.as_mut().map(|p| p.approve(locale, &rel, key));
        match result {
            Some(Ok(())) => {
                self.notice = Some(format!("Approved {locale} translation for {key}."));
            }
            Some(Err(err)) => self.error = Some(err.to_string()),
            None => {}
        }
    }

    fn keep_source_from_table(&mut self, locale: &str, key: &EntryKey) {
        let Some(rel) = self.selected_file.clone() else {
            return;
        };
        let result = self
            .project
            .as_mut()
            .map(|p| p.keep_source_and_approve(locale, &rel, key));
        match result {
            Some(Ok(())) => {
                self.editing_table_cell = None;
                self.drafts = None;
                self.notice = Some(format!(
                    "Kept the source text and approved {locale} “{key}”."
                ));
            }
            Some(Err(err)) => self.error = Some(err.to_string()),
            None => {}
        }
    }

    fn revoke_from_table(&mut self, locale: &str, key: &EntryKey) {
        let Some(rel) = self.selected_file.clone() else {
            return;
        };
        let result = self
            .project
            .as_mut()
            .map(|p| p.revoke_approval(locale, &rel, key));
        match result {
            Some(Ok(())) => {
                self.notice = Some(format!("Revoked approval for {locale} “{key}”."));
            }
            Some(Err(err)) => self.error = Some(err.to_string()),
            None => {}
        }
    }
}
