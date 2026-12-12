//! Editable multilingual table: message keys as rows, languages as
//! columns, across every catalog file (or one file when the file
//! filter is set), as in the mockup's global table.
//!
//! Cells show a status dot plus the translation text; double-clicking
//! a cell opens an inline editor for the value part. Approvals live
//! only in the Editor view (one logical location for them). Complex
//! entries (attributes, selects) remain fully editable in the
//! detailed message editor — the table edits only the value,
//! preserving attributes. Column widths are resizable via drag
//! handles in the header and are fitted to the panel with
//! [`super::layout::allocate_column_widths`] so the grid can never
//! overlap itself.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, CornerRadius, FontFamily, FontId, Label, PopupCloseBehavior, ScrollArea, Sense, Stroke,
    TextEdit, Ui, UiBuilder, pos2, vec2,
};

use fluent_editor::catalog::{EntryKey, PatternPart, entry_parts, pattern_to_text};
use fluent_editor::project::{
    TableCell, TableRow, TableSort, TranslationStatus, filter_table_rows, sort_table_rows,
};

use super::app::FluentEditorApp;
use super::layout::allocate_column_widths;
use super::theme::{
    ACCENT, APPROVED, BG, BORDER, INK, MISSING, MUTED, REVIEW, chip, ghost_button, locale_name,
    measure, mono_semi, paint_card, primary_button, secondary_button, semi, semibold_family,
    styled_combo, text, text_input, translation_status_color,
};

const KEY_COLUMN: &str = "__key";
const SOURCE_COLUMN: &str = "__source";
const HEADER_HEIGHT: f32 = 48.0;
const ROW_HEIGHT: f32 = 56.0;
const EDITING_ROW_HEIGHT: f32 = 136.0;

fn default_width(id: &str) -> f32 {
    match id {
        KEY_COLUMN => 280.0,
        SOURCE_COLUMN => 220.0,
        _ => 220.0,
    }
}

fn min_width(id: &str) -> f32 {
    match id {
        KEY_COLUMN => 170.0,
        SOURCE_COLUMN => 150.0,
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
    /// Open rel/key in the Editor, switching the target locale first
    /// when the click came from that locale's column (`Some`).
    OpenDetail(PathBuf, String, Option<String>),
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
    source_code: &'a str,
}

impl FluentEditorApp {
    pub fn table_view(&mut self, ui: &mut Ui) {
        // Owned snapshot — rendering below mutates app/project state.
        let (all_codes, source_code, all_files, rows_all, scope_files) = match &self.project {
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
                // Generation-keyed cache: rebuilding every row (with
                // per-entry validation) on every frame made large
                // catalogs crawl on each keystroke.
                let cache_key = (
                    project.root().to_path_buf(),
                    project.generation(),
                    visible.clone(),
                    file_filter.clone(),
                );
                let cached_rows = self
                    .table_cache
                    .borrow()
                    .as_ref()
                    .filter(|(root, generation, vis, filter, _)| {
                        *root == cache_key.0
                            && *generation == cache_key.1
                            && *vis == cache_key.2
                            && *filter == cache_key.3
                    })
                    .map(|(_, _, _, _, rows)| rows.clone());
                let rows_all: Vec<TableRow> = match cached_rows {
                    Some(rows) => rows,
                    None => {
                        let rows: Vec<TableRow> = scope_files
                            .iter()
                            .flat_map(|rel| project.table_rows(rel, &visible))
                            .collect();
                        *self.table_cache.borrow_mut() = Some((
                            cache_key.0,
                            cache_key.1,
                            cache_key.2,
                            cache_key.3,
                            rows.clone(),
                        ));
                        rows
                    }
                };
                (
                    project.locale_codes(),
                    project.source_locale().to_string(),
                    all_files,
                    rows_all,
                    scope_files,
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

        // Column set: key, optional source, visible target locales.
        // (Creating a language lives in the sidebar's LANGUAGES
        // section — the single location for that action.)
        let mut col_ids: Vec<String> = vec![KEY_COLUMN.to_string()];
        if self.table_show_source {
            col_ids.push(SOURCE_COLUMN.to_string());
        }
        col_ids.extend(visible.iter().cloned());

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
                source_code: &source_code,
            },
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
                        if ui.add(secondary_button("Clear search and filter")).clicked() {
                            self.table_search.clear();
                            self.table_status_filter = None;
                        }
                    });
                    return;
                }
                let last = rows.len() - 1;
                for (index, row) in rows.iter().enumerate() {
                    self.table_row(ui, row, &col_ids, &widths, &source_code);
                    if index < last {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(avail_w, 1.0), Sense::hover());
                        ui.painter().rect_filled(rect, 0, BORDER);
                    }
                }
            });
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
                text_input(&mut self.table_search)
                    .hint_text("Search keys and text in every language")
                    .desired_width(search_w),
            );
            // File filter ("All files" or one catalog).
            let file_label = match &self.table_file_filter {
                Some(rel) => rel.display().to_string(),
                None => "All files".to_string(),
            };
            let mut chosen_file: Option<Option<PathBuf>> = None;
            styled_combo("table_file_filter", &file_label, file_w).show_ui(ui, |ui| {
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
                        .add(ghost_button("Show all languages", ACCENT).small())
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
                styled_combo("table_sort", self.table_sort.label(), 168.0).show_ui(ui, |ui| {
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

    fn table_header(&mut self, ui: &mut Ui, data: &HeaderData) {
        let HeaderData {
            col_ids,
            widths,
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
                    locale => {
                        // Progress statistics live in the Overview only.
                        cell_ui.label(semi(locale_name(locale), 14.0, INK));
                    }
                }
                // Column resize drag handle at the right edge.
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
        });
    }

    fn table_row(
        &mut self,
        ui: &mut Ui,
        row: &TableRow,
        col_ids: &[String],
        widths: &[f32],
        source_code: &str,
    ) {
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
                                    None,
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
                                    Some(source_code.to_string()),
                                );
                            }
                        }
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
                // Never silently replace a pending edit in another cell.
                let replacing = self
                    .editing_table_cell
                    .as_ref()
                    .is_some_and(|(loc, rel, key)| {
                        loc != &request.locale
                            || rel != &request.rel
                            || key != &request.key.to_string()
                    });
                if !(replacing && !self.editing_table_text.is_empty()) {
                    self.editing_table_seed = request.text.clone();
                    self.editing_table_cell =
                        Some((request.locale, request.rel, request.key.to_string()));
                    self.editing_table_text = request.text;
                    self.editing_table_error = None;
                    self.editing_table_focus_pending = true;
                }
            }
            CellAction::OpenDetail(rel, key_display, locale) => {
                self.selected_file = Some(rel);
                self.selected_entry = Some(key_display);
                if let Some(locale) = locale {
                    self.target_locale = Some(locale);
                }
                self.editing_table_cell = None;
                self.editing_table_text.clear();
                self.editing_table_seed.clear();
                self.editing_table_error = None;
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
        // One line per cell: status dot + text. Double-click edits
        // the value; approvals live in the Editor view only.
        let mut action = CellAction::None;
        let can_edit = row.source_has_value;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
            ui.painter()
                .circle_filled(rect.center(), 4.0, translation_status_color(cell.status));
            if cell.text.is_empty() {
                // Empty cells are the main "fill this in" case — make
                // them editable in place like any other cell.
                let response = ui.add(
                    Label::new(text("—", 13.0, MUTED)).sense(Sense::click()),
                );
                if can_edit {
                    let double_clicked = response.double_clicked();
                    response.on_hover_text(format!(
                        "{}: — double-click to write the translation",
                        cell.status.label()
                    ));
                    if double_clicked {
                        action = CellAction::StartEdit(TableEditRequest {
                            locale: locale.to_string(),
                            rel: row.relative_path.clone(),
                            key: row.key.clone(),
                            text: String::new(),
                        });
                    }
                }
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
            if ui.add(primary_button("Apply").small()).clicked() {
                apply_clicked = true;
            }
            if ui.add(secondary_button("Cancel").small()).clicked() {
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
        self.editing_table_seed.clear();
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
        // Refuse to overwrite a cell that changed underneath this edit
        // (e.g. fixed in the Editor view while the table editor stayed
        // open): the seed text must still match the model cell.
        let seed_ok = self.project.as_ref().is_some_and(|project| {
            current_cell_text(project, &locale, &rel, &key) == self.editing_table_seed
        });
        if !seed_ok {
            self.editing_table_error = Some(
                "This cell changed since you started editing it. Cancel and re-open \
                 the cell to edit the current text."
                    .into(),
            );
            return;
        }
        let Some(project) = self.project.as_mut() else {
            return;
        };
        match project.apply_table_edit(&locale, &rel, &key, &text) {
            Ok(()) => {
                self.editing_table_cell = None;
                self.editing_table_seed.clear();
                self.editing_table_error = None;
                self.drafts = None;
            }
            Err(message) => {
                self.editing_table_error = Some(message);
            }
        }
    }
}

/// Current model text of one table cell (value part, or all parts
/// joined for attribute-only entries) — mirrors the cell rendering.
fn current_cell_text(
    project: &fluent_editor::project::Project,
    locale: &str,
    rel: &Path,
    key: &EntryKey,
) -> String {
    let Some(entry) = project.file_for(locale, rel).and_then(|f| f.get_entry(key)) else {
        return String::new();
    };
    let parts = entry_parts(entry);
    if let Some((_, pattern)) = parts
        .iter()
        .find(|(part, _)| matches!(part, PatternPart::Value))
    {
        return pattern_to_text(pattern);
    }
    parts
        .iter()
        .map(|(part, pattern)| format!("{} {}", part.label(), pattern_to_text(pattern)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Allocate a fixed cell and return a child Ui inset by the given
/// padding (the mockup's 16px horizontal / 10px vertical cell padding).
fn cell_ui(ui: &mut Ui, width: f32, height: f32, pad_x: f32, pad_y: f32) -> Ui {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let inner = egui::Rect::from_min_max(
        pos2(rect.left() + pad_x, rect.top() + pad_y),
        pos2(
            (rect.right() - pad_x).max(rect.left() + pad_x),
            (rect.bottom() - pad_y).max(rect.top() + pad_y),
        ),
    );
    ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    )
}
