//! Editable multilingual table: message keys as rows, languages as
//! columns, across every catalog file (or one file when the file
//! filter is set), as in the mockup's global table.
//!
//! Cells show a status dot plus the translation text; double-clicking
//! (or the quiet *Edit* action) opens an inline editor for the value
//! part. Complex entries (attributes, selects) remain fully editable
//! in the detailed message editor — the table edits only the value,
//! preserving attributes. Column widths are resizable via drag
//! handles in the header and are fitted to the panel with
//! [`super::layout::allocate_column_widths`] so the grid can never
//! overlap itself. Approving stays available per cell as a small
//! text action (the mockup moves it to the Editor view; existing
//! behavior is preserved here).

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, ComboBox, CornerRadius, FontFamily, FontId, Label, PopupCloseBehavior,
    ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};

use fluent_editor::catalog::EntryKey;
use fluent_editor::project::{
    Progress, TableCell, TableRow, TableSort, TranslationStatus, filter_table_rows, sort_table_rows,
};

use super::app::FluentEditorApp;
use super::layout::allocate_column_widths;
use super::theme::{
    ACCENT, APPROVED, BG, BORDER, INK, MISSING, MUTED, REVIEW, chip, locale_name, measure,
    mini_bar, mono_semi, paint_card, semi, semibold_family, text, translation_status_color,
};

const KEY_COLUMN: &str = "__key";
const SOURCE_COLUMN: &str = "__source";
const ADD_COLUMN: &str = "__add_language";
const HEADER_HEIGHT: f32 = 72.0;
const ROW_HEIGHT: f32 = 56.0;
const EDITING_ROW_HEIGHT: f32 = 136.0;

fn default_width(id: &str) -> f32 {
    match id {
        KEY_COLUMN => 280.0,
        SOURCE_COLUMN => 220.0,
        ADD_COLUMN => 150.0,
        _ => 220.0,
    }
}

fn min_width(id: &str) -> f32 {
    match id {
        KEY_COLUMN => 170.0,
        SOURCE_COLUMN => 150.0,
        ADD_COLUMN => 118.0,
        _ => 170.0,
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
    rel: PathBuf,
    key: EntryKey,
    text: String,
}

enum CellAction {
    None,
    StartEdit(TableEditRequest),
    Approve(String, PathBuf, EntryKey),
    Revoke(String, PathBuf, EntryKey),
    KeepAndApprove(String, PathBuf, EntryKey),
    OpenDetail(PathBuf, String),
}

struct ToolbarData<'a> {
    all_files: &'a [PathBuf],
    target_codes: &'a [String],
    source_code: &'a str,
    shown: usize,
    scope_files: usize,
    total_locales: usize,
    visible_count: usize,
}

struct HeaderData<'a> {
    col_ids: &'a [String],
    widths: &'a [f32],
    visible: &'a [String],
    header_progress: &'a [Progress],
    source_code: &'a str,
}

fn fraction(numerator: usize, total: usize) -> f32 {
    if total == 0 {
        0.0
    } else {
        numerator as f32 / total as f32
    }
}

impl FluentEditorApp {
    pub fn table_view(&mut self, ui: &mut Ui) {
        // Owned snapshot — rendering below mutates app/project state.
        let (all_codes, source_code, all_files, rows_all, scope_files, header_progress) =
            match &self.project {
                Some(project) => {
                    let all_files = project.all_relative_files();
                    // Sanitize a stale file filter (e.g. after reload).
                    let file_filter = self
                        .table_file_filter
                        .clone()
                        .filter(|rel| all_files.contains(rel));
                    if self.table_file_filter != file_filter {
                        self.table_file_filter = file_filter.clone();
                    }
                    let scope_files: Vec<PathBuf> = match &file_filter {
                        Some(rel) => vec![rel.clone()],
                        None => all_files.clone(),
                    };
                    let visible: Vec<String> = project
                        .locale_codes()
                        .iter()
                        .filter(|c| **c != project.source_locale())
                        .filter(|c| !self.table_hidden_locales.contains(*c))
                        .cloned()
                        .collect();
                    let rows_all: Vec<TableRow> = scope_files
                        .iter()
                        .flat_map(|rel| project.table_rows(rel, &visible))
                        .collect();
                    let header_progress: Vec<Progress> = visible
                        .iter()
                        .map(|code| match &file_filter {
                            Some(rel) => project.progress(code, Some(rel)),
                            None => project.progress(code, None),
                        })
                        .collect();
                    (
                        project.locale_codes(),
                        project.source_locale().to_string(),
                        all_files,
                        rows_all,
                        scope_files,
                        header_progress,
                    )
                }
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

        self.table_toolbar(
            ui,
            &ToolbarData {
                all_files: &all_files,
                target_codes: &target_codes,
                source_code: &source_code,
                shown: rows.len(),
                scope_files: scope_files.len(),
                total_locales: all_codes.len(),
                visible_count: visible.len(),
            },
        );
        ui.add_space(10.0);

        // Column set: key, optional source, visible target locales,
        // and the "+ Language" column at the right edge.
        let mut col_ids: Vec<String> = vec![KEY_COLUMN.to_string()];
        if self.table_show_source {
            col_ids.push(SOURCE_COLUMN.to_string());
        }
        col_ids.extend(visible.iter().cloned());
        col_ids.push(ADD_COLUMN.to_string());

        let avail_w = ui.available_width();
        let avail_h = ui.available_height();
        let spacing = ui.spacing().item_spacing.x * (col_ids.len().saturating_sub(1) as f32);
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
        let widths = allocate_column_widths(&desired, &mins, (avail_w - spacing - 4.0).max(0.0));

        let mut add_language = false;
        let (card_rect, _) = ui.allocate_exact_size(vec2(avail_w, avail_h), Sense::hover());
        paint_card(ui.painter(), &card_rect);
        let mut card_ui = ui.new_child(UiBuilder::new().max_rect(card_rect));
        // Header background (top corners rounded only).
        let header_rect = egui::Rect::from_min_max(
            card_rect.min,
            pos2(card_rect.right(), card_rect.top() + HEADER_HEIGHT),
        );
        card_ui.painter().rect_filled(
            header_rect,
            CornerRadius {
                nw: 8,
                ne: 8,
                sw: 0,
                se: 0,
            },
            BG,
        );
        self.table_header(
            &mut card_ui,
            &HeaderData {
                col_ids: &col_ids,
                widths: &widths,
                visible: &visible,
                header_progress: &header_progress,
                source_code: &source_code,
            },
            &mut add_language,
        );
        card_ui.painter().hline(
            card_rect.x_range(),
            header_rect.bottom(),
            Stroke::new(1.0, BORDER),
        );
        let scroll_rect = egui::Rect::from_min_max(
            pos2(card_rect.left(), header_rect.bottom() + 1.0),
            card_rect.max,
        );
        let mut scroll_ui = card_ui.new_child(UiBuilder::new().max_rect(scroll_rect));
        ScrollArea::vertical()
            .id_salt("table-rows")
            .auto_shrink([false, false])
            .show(&mut scroll_ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if visible.is_empty() && !self.table_show_source {
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(text(
                            "All language columns are hidden — use the “Languages” menu above to show some.",
                            13.0,
                            MUTED,
                        ));
                    });
                    ui.add_space(8.0);
                }
                if rows.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(text(
                            "No messages match the current search and status filter.",
                            13.0,
                            MUTED,
                        ));
                        if ui.button("Clear search and filter").clicked() {
                            self.table_search.clear();
                            self.table_status_filter = None;
                        }
                    });
                    return;
                }
                let last = rows.len() - 1;
                for (index, row) in rows.iter().enumerate() {
                    self.table_row(ui, row, &col_ids, &widths);
                    if index < last {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(avail_w, 1.0), Sense::hover());
                        ui.painter().rect_filled(rect, 0, BORDER);
                    }
                }
            });
        if add_language {
            self.show_new_language = true;
            self.new_language_error = None;
        }
    }

    fn table_toolbar(&mut self, ui: &mut Ui, data: &ToolbarData) {
        let ToolbarData {
            all_files,
            target_codes,
            source_code,
            shown,
            scope_files,
            total_locales,
            visible_count,
        } = *data;
        let chip_font = FontId::new(13.0, semibold_family());
        let chips_w: f32 = STATUS_FILTERS
            .iter()
            .map(|f| measure(ui, f.map_or("All", |s| s.label()), &chip_font) + 30.0)
            .sum::<f32>()
            + 8.0 * (STATUS_FILTERS.len() - 1) as f32;
        let shown_total = (self.table_show_source as usize) + visible_count;
        let lang_label = format!("Languages · {shown_total}/{total_locales}");
        let lang_w = measure(ui, &lang_label, &chip_font) + 48.0;
        let file_w = 132.0;
        let search_w = (ui.available_width() - chips_w - lang_w - file_w - 24.0).max(180.0);

        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.table_search)
                    .hint_text("Search keys and text in every language")
                    .desired_width(search_w),
            );
            // File filter ("All files" or one catalog).
            let file_label = match &self.table_file_filter {
                Some(rel) => rel.display().to_string(),
                None => "All files".to_string(),
            };
            let mut chosen_file: Option<Option<PathBuf>> = None;
            ComboBox::from_id_salt("table_file_filter")
                .selected_text(file_label)
                .width(file_w)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(self.table_file_filter.is_none(), "All files")
                        .clicked()
                    {
                        chosen_file = Some(None);
                    }
                    for rel in all_files {
                        if ui
                            .selectable_label(
                                self.table_file_filter.as_ref() == Some(rel),
                                rel.display().to_string(),
                            )
                            .clicked()
                        {
                            chosen_file = Some(Some(rel.clone()));
                        }
                    }
                });
            if let Some(choice) = chosen_file {
                self.table_file_filter = choice;
                self.cancel_table_edit();
            }
            // Languages (columns) menu — stays open while toggling.
            let _ = egui::containers::menu::MenuButton::new(lang_label)
                .config(
                    egui::containers::menu::MenuConfig::new()
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside),
                )
                .ui(ui, |ui| {
                    ui.label(semi("SHOW COLUMNS", 11.0, MUTED));
                    ui.checkbox(
                        &mut self.table_show_source,
                        format!("{} · source", locale_name(source_code)),
                    );
                    for code in target_codes {
                        let mut is_visible = !self.table_hidden_locales.contains(code);
                        if ui.checkbox(&mut is_visible, locale_name(code)).changed() {
                            if is_visible {
                                self.table_hidden_locales.remove(code);
                            } else {
                                self.table_hidden_locales.insert(code.clone());
                            }
                        }
                    }
                    if target_codes.is_empty() {
                        ui.label(text("(no target languages)", 12.0, MUTED));
                    }
                    ui.separator();
                    if ui
                        .add(
                            egui::Button::new(semi("Show all languages", 13.0, ACCENT))
                                .frame(false)
                                .small(),
                        )
                        .clicked()
                    {
                        self.table_show_source = true;
                        self.table_hidden_locales.clear();
                    }
                });
            // Status chips.
            for filter in STATUS_FILTERS {
                let label = filter.map_or("All", |s| s.label());
                if chip(ui, label, self.table_status_filter == filter).clicked() {
                    self.table_status_filter = filter;
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(text(
                format!("{shown} messages · {scope_files} files · {total_locales} languages"),
                13.0,
                MUTED,
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Added first = rightmost in the legend.
                for (label, color) in [
                    ("Missing", MISSING),
                    ("Needs review", REVIEW),
                    ("Approved", APPROVED),
                    ("Translated", ACCENT),
                ] {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
                        ui.painter().circle_filled(rect.center(), 4.0, color);
                        ui.label(text(label, 12.0, MUTED));
                    });
                    ui.add_space(14.0);
                }
                let mut chosen_sort: Option<TableSort> = None;
                ComboBox::from_id_salt("table_sort")
                    .selected_text(self.table_sort.label())
                    .width(168.0)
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
            });
        });
    }

    fn table_header(&mut self, ui: &mut Ui, data: &HeaderData, add_language: &mut bool) {
        let HeaderData {
            col_ids,
            widths,
            visible,
            header_progress,
            source_code,
        } = *data;
        ui.horizontal(|ui| {
            for (idx, id) in col_ids.iter().enumerate() {
                let width = widths[idx];
                let (cell_rect, _) =
                    ui.allocate_exact_size(vec2(width, HEADER_HEIGHT), Sense::hover());
                let inner = egui::Rect::from_min_max(
                    pos2(cell_rect.left() + 16.0, cell_rect.top() + 6.0),
                    pos2(cell_rect.right() - 16.0, cell_rect.bottom() - 4.0),
                );
                let mut cell_ui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(inner)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                match id.as_str() {
                    KEY_COLUMN => {
                        cell_ui.label(semi("KEY", 12.0, MUTED));
                    }
                    SOURCE_COLUMN => {
                        cell_ui.vertical(|ui| {
                            ui.label(semi(locale_name(source_code), 14.0, INK));
                            ui.label(text("Source", 11.0, MUTED));
                        });
                    }
                    ADD_COLUMN => {
                        // Dashed "+ Language" button opening the
                        // new-language dialog.
                        let btn_rect = egui::Rect::from_min_size(
                            pos2(cell_rect.left() + 16.0, cell_rect.center().y - 18.0),
                            vec2((width - 32.0).max(0.0), 36.0),
                        );
                        let response = ui.interact(
                            btn_rect,
                            ui.scope_id().with("add-language"),
                            Sense::click(),
                        );
                        if response.clicked() {
                            *add_language = true;
                        }
                        dashed_rect(ui.painter(), btn_rect, MUTED);
                        ui.painter().text(
                            btn_rect.center(),
                            Align2::CENTER_CENTER,
                            "+ Language",
                            FontId::new(13.0, semibold_family()),
                            MUTED,
                        );
                    }
                    locale => {
                        if let Some(pos) = visible.iter().position(|c| c == locale) {
                            let progress = header_progress.get(pos).copied().unwrap_or_default();
                            cell_ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(semi(locale_name(locale), 14.0, INK));
                                mini_bar(
                                    ui,
                                    "Translated",
                                    fraction(progress.translated, progress.total),
                                    ACCENT,
                                );
                                mini_bar(
                                    ui,
                                    "Approved",
                                    fraction(progress.approved, progress.total),
                                    APPROVED,
                                );
                            });
                        }
                    }
                }
                // Column resize drag handle at the right edge
                // (every column except the "+ Language" one).
                if id.as_str() != ADD_COLUMN {
                    let drag_rect = egui::Rect::from_min_size(
                        pos2(cell_rect.right() - 5.0, cell_rect.top()),
                        vec2(10.0, HEADER_HEIGHT),
                    );
                    let mut drag_ui = ui.new_child(UiBuilder::new().max_rect(drag_rect));
                    let (_, response) =
                        drag_ui.allocate_exact_size(vec2(10.0, HEADER_HEIGHT), Sense::drag());
                    if response.hovered() || response.dragged() {
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                pos2(cell_rect.right() - 1.5, cell_rect.top()),
                                vec2(3.0, HEADER_HEIGHT),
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
                }
            }
        });
    }

    fn table_row(&mut self, ui: &mut Ui, row: &TableRow, col_ids: &[String], widths: &[f32]) {
        let editing_here = self
            .editing_table_cell
            .as_ref()
            .is_some_and(|(_, rel, key)| rel == &row.relative_path && key == &row.key.to_string());
        let row_h = if editing_here {
            if self.editing_table_error.is_some() {
                EDITING_ROW_HEIGHT + 28.0
            } else {
                EDITING_ROW_HEIGHT
            }
        } else {
            ROW_HEIGHT
        };
        let mut action = CellAction::None;
        ui.horizontal_top(|ui| {
            for (idx, id) in col_ids.iter().enumerate() {
                let width = widths[idx];
                match id.as_str() {
                    KEY_COLUMN => {
                        let mut cell = cell_ui(ui, width, row_h, 16.0, 10.0);
                        cell.vertical(|ui| {
                            let response = ui.add(
                                Label::new(mono_semi(row.key.to_string(), 13.0, INK))
                                    .truncate()
                                    .sense(Sense::click()),
                            );
                            let clicked = response.clicked();
                            response.on_hover_text("Open in the detailed editor");
                            if clicked {
                                action = CellAction::OpenDetail(
                                    row.relative_path.clone(),
                                    row.key.to_string(),
                                );
                            }
                            let file_line = if row.key.is_term() {
                                format!("{} · term", row.relative_path.display())
                            } else {
                                row.relative_path.display().to_string()
                            };
                            ui.label(text(file_line, 11.0, MUTED));
                        });
                    }
                    SOURCE_COLUMN => {
                        let (rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
                        ui.painter().rect_filled(rect, 0, BG);
                        let inner = egui::Rect::from_min_max(
                            pos2(rect.left() + 16.0, rect.top() + 10.0),
                            pos2(rect.right() - 16.0, rect.bottom()),
                        );
                        let mut cell = ui.new_child(UiBuilder::new().max_rect(inner));
                        if row.source_text.is_empty() {
                            cell.label(text("(not in source)", 12.0, MUTED));
                        } else {
                            let response = cell.add(
                                Label::new(text(row.source_text.clone(), 13.0, INK))
                                    .truncate()
                                    .sense(Sense::click()),
                            );
                            let clicked = response.clicked();
                            response.on_hover_text("Open in the detailed editor");
                            if clicked {
                                action = CellAction::OpenDetail(
                                    row.relative_path.clone(),
                                    row.key.to_string(),
                                );
                            }
                        }
                    }
                    ADD_COLUMN => {
                        let _ = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
                    }
                    locale => {
                        let Some(cell_data) = row.cells.get(locale) else {
                            continue;
                        };
                        let cell_action = self.table_cell(ui, width, row_h, row, locale, cell_data);
                        if !matches!(cell_action, CellAction::None) {
                            action = cell_action;
                        }
                    }
                }
            }
        });
        match action {
            CellAction::None => {}
            CellAction::StartEdit(request) => {
                self.editing_table_cell =
                    Some((request.locale, request.rel, request.key.to_string()));
                self.editing_table_text = request.text;
                self.editing_table_error = None;
                self.editing_table_focus_pending = true;
            }
            CellAction::Approve(locale, rel, key) => self.approve_from_table(&locale, &rel, &key),
            CellAction::Revoke(locale, rel, key) => self.revoke_from_table(&locale, &rel, &key),
            CellAction::KeepAndApprove(locale, rel, key) => {
                self.keep_source_from_table(&locale, &rel, &key)
            }
            CellAction::OpenDetail(rel, key_display) => {
                self.selected_file = Some(rel);
                self.selected_entry = Some(key_display);
                self.drafts = None;
                self.view = super::app::View::Editor;
            }
        }
    }

    fn table_cell(
        &mut self,
        ui: &mut Ui,
        width: f32,
        row_h: f32,
        row: &TableRow,
        locale: &str,
        cell: &TableCell,
    ) -> CellAction {
        let is_editing = self
            .editing_table_cell
            .as_ref()
            .is_some_and(|(loc, rel, key)| {
                loc == locale && rel == &row.relative_path && key == &row.key.to_string()
            });
        let mut cell_ui = cell_ui(ui, width, row_h, 12.0, 10.0);
        if is_editing {
            self.table_cell_editor(&mut cell_ui, width, row, locale)
        } else {
            self.table_cell_display(&mut cell_ui, row, locale, cell)
        }
    }

    fn table_cell_display(
        &mut self,
        ui: &mut Ui,
        row: &TableRow,
        locale: &str,
        cell: &TableCell,
    ) -> CellAction {
        #[derive(Clone, Copy)]
        enum Extra {
            Edit,
            Approve,
            Revoke,
            Keep,
        }
        let mut action = CellAction::None;
        let can_edit = row.source_has_value;
        // Small text actions sharing the cell's single line (the
        // mockup row height only fits one line); the text truncates
        // to whatever width remains.
        let mut extras: Vec<(&str, egui::Color32, Extra)> = Vec::new();
        if can_edit {
            extras.push(("Edit", MUTED, Extra::Edit));
        }
        match cell.status {
            TranslationStatus::Translated | TranslationStatus::NeedsReview => {
                extras.push(("Approve", ACCENT, Extra::Approve));
            }
            TranslationStatus::Approved => {
                extras.push(("Revoke", MUTED, Extra::Revoke));
            }
            TranslationStatus::Missing if cell.identical => {
                extras.push(("Keep source & approve", ACCENT, Extra::Keep));
            }
            TranslationStatus::Missing | TranslationStatus::Invalid => {}
        }
        let action_font = FontId::new(11.5, semibold_family());
        let actions_w: f32 = extras
            .iter()
            .map(|(label, _, _)| measure(ui, label, &action_font) + 20.0)
            .sum::<f32>()
            + 8.0 * extras.len().saturating_sub(1) as f32;

        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 4.0, translation_status_color(cell.status));
            let text_w = if extras.is_empty() {
                ui.available_width()
            } else {
                (ui.available_width() - actions_w - 8.0).max(36.0)
            };
            ui.scope(|ui| {
                ui.set_max_width(text_w);
                if cell.text.is_empty() {
                    ui.label(text("—", 13.0, MUTED));
                } else {
                    let response = ui.add(
                        Label::new(text(cell.text.clone(), 13.0, INK))
                            .truncate()
                            .sense(Sense::click()),
                    );
                    let double_clicked = response.double_clicked();
                    response.on_hover_text(if can_edit {
                        format!(
                            "{}: {} — double-click to edit the value (attributes stay intact)",
                            cell.status.label(),
                            cell.text
                        )
                    } else {
                        format!(
                            "{}: {} — attributes-only or target-only entry; edit in the detailed editor",
                            cell.status.label(),
                            cell.text
                        )
                    });
                    if can_edit && double_clicked {
                        action = CellAction::StartEdit(TableEditRequest {
                            locale: locale.to_string(),
                            rel: row.relative_path.clone(),
                            key: row.key.clone(),
                            text: cell.text.clone(),
                        });
                    }
                }
            });
            for (label, color, kind) in &extras {
                if ghost_button(ui, label, *color).clicked() {
                    action = match kind {
                        Extra::Edit => CellAction::StartEdit(TableEditRequest {
                            locale: locale.to_string(),
                            rel: row.relative_path.clone(),
                            key: row.key.clone(),
                            text: cell.text.clone(),
                        }),
                        Extra::Approve => CellAction::Approve(
                            locale.to_string(),
                            row.relative_path.clone(),
                            row.key.clone(),
                        ),
                        Extra::Revoke => CellAction::Revoke(
                            locale.to_string(),
                            row.relative_path.clone(),
                            row.key.clone(),
                        ),
                        Extra::Keep => CellAction::KeepAndApprove(
                            locale.to_string(),
                            row.relative_path.clone(),
                            row.key.clone(),
                        ),
                    };
                }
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
        let edit_id = ui.make_persistent_id((
            "table_edit_cell",
            locale,
            row.relative_path.display().to_string(),
            row.key.to_string(),
        ));
        let response = ui.add(
            TextEdit::multiline(&mut self.editing_table_text)
                .id(edit_id)
                .font(FontId::new(13.0, FontFamily::Monospace))
                .desired_width((width - 24.0).max(60.0))
                .desired_rows(3)
                .hint_text("Write the translation…"),
        );
        if self.editing_table_focus_pending {
            response.request_focus();
            self.editing_table_focus_pending = false;
        }
        if let Some(error) = &self.editing_table_error.clone() {
            ui.label(semi(error.clone(), 12.0, MISSING));
        }
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(semi("Apply", 12.0, egui::Color32::WHITE))
                        .fill(ACCENT)
                        .small(),
                )
                .clicked()
            {
                apply_clicked = true;
            }
            if ui
                .add(egui::Button::new(semi("Cancel", 12.0, INK)).small())
                .clicked()
            {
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
        let Some((locale, rel, key_display)) = self.editing_table_cell.clone() else {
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

    fn approve_from_table(&mut self, locale: &str, rel: &Path, key: &EntryKey) {
        let result = self.project.as_mut().map(|p| p.approve(locale, rel, key));
        match result {
            Some(Ok(())) => {
                self.notice = Some(format!("Approved {locale} translation for {key}."));
            }
            Some(Err(err)) => self.error = Some(err.to_string()),
            None => {}
        }
    }

    fn keep_source_from_table(&mut self, locale: &str, rel: &Path, key: &EntryKey) {
        let result = self
            .project
            .as_mut()
            .map(|p| p.keep_source_and_approve(locale, rel, key));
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

    fn revoke_from_table(&mut self, locale: &str, rel: &Path, key: &EntryKey) {
        let result = self
            .project
            .as_mut()
            .map(|p| p.revoke_approval(locale, rel, key));
        match result {
            Some(Ok(())) => {
                self.notice = Some(format!("Revoked approval for {locale} “{key}”."));
            }
            Some(Err(err)) => self.error = Some(err.to_string()),
            None => {}
        }
    }
}

/// Allocate a fixed cell and return a child Ui inset by the given
/// padding (the mockup's 16px horizontal / 10px vertical cell padding).
fn cell_ui(ui: &mut Ui, width: f32, height: f32, pad_x: f32, pad_y: f32) -> Ui {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let inner = egui::Rect::from_min_max(
        pos2(rect.left() + pad_x, rect.top() + pad_y),
        pos2(rect.right() - pad_x, rect.bottom() - pad_y),
    );
    ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    )
}

/// Small frameless text action used inside table cells.
fn ghost_button(ui: &mut Ui, label: &str, color: egui::Color32) -> egui::Response {
    ui.add(
        egui::Button::new(semi(label, 11.5, color))
            .frame(false)
            .small(),
    )
}

/// Dashed rectangle stroke (egui strokes have no dash pattern).
fn dashed_rect(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = Stroke::new(1.0, color);
    let dash = 4.0;
    let gap = 3.0;
    let hline = |y: f32, x0: f32, x1: f32| {
        let mut x = x0;
        while x < x1 {
            let end = (x + dash).min(x1);
            painter.line_segment([pos2(x, y), pos2(end, y)], stroke);
            x += dash + gap;
        }
    };
    let vline = |x: f32, y0: f32, y1: f32| {
        let mut y = y0;
        while y < y1 {
            let end = (y + dash).min(y1);
            painter.line_segment([pos2(x, y), pos2(x, end)], stroke);
            y += dash + gap;
        }
    };
    hline(rect.top(), rect.left(), rect.right());
    hline(rect.bottom(), rect.left(), rect.right());
    vline(rect.left(), rect.top(), rect.bottom());
    vline(rect.right(), rect.top(), rect.bottom());
}
