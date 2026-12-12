//! Overview: headline status for one focus language, four summary
//! tiles, and per-file Translated/Approved progress. Clicking a file
//! opens it in the editor; the locale selector retargets the view
//! (and the editor) to another language.

use eframe::egui::{self, Label, ScrollArea, Sense, Ui, UiBuilder, vec2};

use fluent_editor::project::{LocaleStats, Progress};

use super::app::FluentEditorApp;
use super::layout::allocate_column_widths;
use super::theme::{
    ACCENT, APPROVED, BORDER, INK, MUTED, bar, bold, card, locale_name, semi, text,
};

/// Whole-project rollup over the target locales (source excluded from
/// approval math; its message total defines `messages`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverviewSummary {
    pub languages: usize,
    pub target_languages: usize,
    pub files: usize,
    pub messages: usize,
    pub translated: usize,
    pub approved: usize,
    pub needs_review: usize,
    pub missing: usize,
    pub invalid: usize,
}

impl OverviewSummary {
    pub fn approval_percent(&self) -> usize {
        if self.translated == 0 {
            0
        } else {
            (self.approved * 100).div_ceil(self.translated)
        }
    }
}

pub fn summarize(stats: &[LocaleStats], files: usize) -> OverviewSummary {
    let mut summary = OverviewSummary {
        languages: stats.len(),
        files,
        ..Default::default()
    };
    for row in stats {
        if row.is_source {
            summary.messages = row.progress.total;
        } else {
            summary.target_languages += 1;
            summary.translated += row.progress.translated;
            summary.approved += row.progress.approved;
            summary.needs_review += row.progress.needs_review;
            summary.missing += row.progress.missing;
            summary.invalid += row.progress.invalid;
        }
    }
    summary
}

fn fraction(numerator: usize, total: usize) -> f32 {
    if total == 0 {
        0.0
    } else {
        numerator as f32 / total as f32
    }
}

/// Allocate exactly `size` and run `add` inside it (centered).
/// `allocate_ui`/`scope_builder` shrink the parent's cursor advance
/// to the used rect, so fixed cells need `allocate_exact_size` plus a
/// `new_child` Ui pinned to the allocated rect.
fn exact_cell<R>(ui: &mut Ui, size: egui::Vec2, add: impl FnOnce(&mut Ui) -> R) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    add(&mut child);
    rect
}

fn tile(ui: &mut Ui, width: f32, label: &str, value: &str, caption: &str) {
    ui.allocate_ui(vec2(width, 104.0), |ui| {
        card(16).show(ui, |ui| {
            ui.set_width((width - 32.0).max(0.0));
            ui.vertical(|ui| {
                ui.label(text(label, 13.0, MUTED));
                ui.label(bold(value, 28.0, INK));
                ui.add(Label::new(text(caption, 12.0, MUTED)).truncate());
            });
        });
    });
}

/// Progress bar + "x/y" count filling `width`.
fn bar_cell(ui: &mut Ui, width: f32, fraction: f32, color: egui::Color32, count: &str) {
    exact_cell(ui, vec2(width, 20.0), |ui| {
        ui.horizontal(|ui| {
            bar(ui, (width - 52.0).max(0.0), 8.0, fraction, color);
            ui.add_sized(
                [48.0, 20.0],
                Label::new(text(count, 12.0, MUTED)).halign(egui::Align::Min),
            );
        });
    });
}

impl FluentEditorApp {
    pub fn overview_view(&mut self, ui: &mut Ui) {
        // Snapshot owned statistics first; clicks below mutate app state.
        let Some(project) = &self.project else {
            return;
        };
        // Generation-keyed stats cache: full-locale + per-file
        // validation on every frame made the dashboard crawl.
        let cache_root = project.root().to_path_buf();
        let cache_gen = project.generation();
        let locale_stats = match self
            .overview_cache
            .as_ref()
            .filter(|(r, g, _, _, _)| *r == cache_root && *g == cache_gen)
        {
            Some((_, _, _, stats, _)) => stats.clone(),
            None => project.stats_by_locale(),
        };
        let source_code = project.source_locale().to_string();
        let file_count = project.all_relative_files().len();
        let summary = summarize(&locale_stats, file_count);
        // The focus language is the sidebar's working language (the
        // single language-selection location); if the source locale
        // itself is selected for editing, fall back to the first
        // target language for the headline/tiles.
        let focus = match &self.target_locale {
            Some(code)
                if locale_stats
                    .iter()
                    .any(|s| &s.locale == code && !s.is_source) =>
            {
                code.clone()
            }
            _ => locale_stats
                .iter()
                .find(|s| !s.is_source)
                .map(|s| s.locale.clone())
                .or_else(|| locale_stats.first().map(|s| s.locale.clone()))
                .unwrap_or_default(),
        };
        let focus_progress = locale_stats
            .iter()
            .find(|s| s.locale == focus)
            .map_or_else(Progress::default, |s| s.progress);
        let file_stats = match self
            .overview_cache
            .as_ref()
            .filter(|(r, g, f, _, _)| *r == cache_root && *g == cache_gen && *f == focus)
        {
            Some((_, _, _, _, stats)) => stats.clone(),
            None => {
                let stats = project.stats_by_file(&focus);
                self.overview_cache = Some((
                    cache_root,
                    cache_gen,
                    focus.clone(),
                    locale_stats.clone(),
                    stats.clone(),
                ));
                stats
            }
        };
        let target_names: Vec<String> = locale_stats
            .iter()
            .filter(|s| !s.is_source)
            .map(|s| locale_name(&s.locale))
            .collect();

        ScrollArea::vertical()
            .id_salt("overview-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Headline + one-line status for the focus language.
                let (title, subtitle) = headline(&focus, &focus_progress);
                ui.label(bold(title, 32.0, INK));
                ui.label(text(subtitle, 14.0, MUTED));
                ui.add_space(20.0);

                // Four summary tiles.
                let languages_caption = if target_names.is_empty() {
                    format!("{} source", locale_name(&source_code))
                } else if target_names.len() <= 2 {
                    format!(
                        "{} source + {}",
                        locale_name(&source_code),
                        target_names.join(", ")
                    )
                } else {
                    format!(
                        "{} source + {}, {} +{} more",
                        locale_name(&source_code),
                        target_names[0],
                        target_names[1],
                        target_names.len() - 2
                    )
                };
                let tiles: [(&str, String, String); 4] = [
                    (
                        "Languages",
                        summary.languages.to_string(),
                        languages_caption,
                    ),
                    (
                        "Catalog files",
                        summary.files.to_string(),
                        format!("{} messages in total", summary.messages),
                    ),
                    (
                        "Approved",
                        summary.approved.to_string(),
                        format!(
                            "{}% of {} translated",
                            summary.approval_percent(),
                            summary.translated
                        ),
                    ),
                    (
                        "Needs review",
                        summary.needs_review.to_string(),
                        "changed since approval".to_string(),
                    ),
                ];
                let avail = ui.available_width();
                let gap = 16.0;
                let cols = if avail >= 720.0 { 4 } else { 2 };
                // Budget every tile's trailing gap too (rows add one
                // after each tile), or the row overflows by one gap.
                let tile_width = ((avail - gap * cols as f32) / cols as f32).max(0.0);
                for chunk in tiles.chunks(cols) {
                    ui.horizontal(|ui| {
                        for (label, value, caption) in chunk {
                            tile(ui, tile_width, label, value, caption);
                            ui.add_space(gap);
                        }
                    });
                    ui.add_space(gap);
                }

                // Per-file progress card.
                let mut open_file: Option<std::path::PathBuf> = None;
                card(0).show(ui, |ui| {
                    let inner_width = ui.available_width();
                    let spacing_x = ui.spacing().item_spacing.x;
                    let widths = allocate_column_widths(
                        &[200.0, 320.0, 320.0],
                        &[130.0, 150.0, 150.0],
                        (inner_width - 40.0 - 2.0 * spacing_x).max(0.0),
                    );
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        exact_cell(ui, vec2(widths[0], 20.0), |ui| {
                            ui.label(semi("Files", 14.0, INK));
                        });
                        ui.add_space(spacing_x);
                        exact_cell(ui, vec2(widths[1], 20.0), |ui| {
                            ui.label(semi("TRANSLATED", 11.0, MUTED));
                        });
                        ui.add_space(spacing_x);
                        exact_cell(ui, vec2(widths[2], 20.0), |ui| {
                            ui.label(semi("APPROVED", 11.0, MUTED));
                        });
                    });
                    ui.add_space(8.0);

                    if file_stats.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.label(text("No catalog files yet.", 13.0, MUTED));
                        });
                        ui.add_space(14.0);
                        return;
                    }
                    let last = file_stats.len() - 1;
                    for (index, row) in file_stats.iter().enumerate() {
                        let row_width = inner_width;
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(row_width, 36.0), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                egui::CornerRadius::same(6),
                                egui::Color32::from_rgb(0xF3, 0xF5, 0xF8),
                            );
                        }
                        let mut row_ui = ui.new_child(UiBuilder::new().max_rect(rect));
                        row_ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            exact_cell(ui, vec2(widths[0], 36.0), |ui| {
                                ui.label(semi(row.relative_path.display().to_string(), 13.0, INK));
                            });
                            ui.add_space(spacing_x);
                            bar_cell(
                                ui,
                                widths[1],
                                fraction(row.progress.translated, row.progress.total),
                                ACCENT,
                                &format!("{}/{}", row.progress.translated, row.progress.total),
                            );
                            ui.add_space(spacing_x);
                            bar_cell(
                                ui,
                                widths[2],
                                fraction(row.progress.approved, row.progress.total),
                                APPROVED,
                                &format!("{}/{}", row.progress.approved, row.progress.total),
                            );
                        });
                        if response.clicked() {
                            open_file = Some(row.relative_path.clone());
                        }
                        if index < last {
                            ui.painter().hline(
                                egui::Rect::from_min_size(
                                    egui::pos2(rect.left() + 20.0, rect.bottom() - 0.5),
                                    vec2(rect.width() - 40.0, 1.0),
                                )
                                .x_range(),
                                rect.bottom() - 0.5,
                                egui::Stroke::new(1.0, BORDER),
                            );
                        }
                    }
                    ui.add_space(10.0);
                });

                if let Some(rel) = open_file {
                    self.selected_file = Some(rel);
                    self.selected_entry = None;
                    // Land in the locale whose stats were showing, not
                    // whatever locale was targeted before.
                    if !focus.is_empty() {
                        self.target_locale = Some(focus.clone());
                    }
                    self.view = super::app::View::Editor;
                }
            });
    }
}

fn headline(focus: &str, progress: &Progress) -> (String, String) {
    let name = locale_name(focus);
    if progress.total == 0 {
        return (
            "Nothing to translate yet".to_string(),
            "The source catalogs have no messages yet.".to_string(),
        );
    }
    let mut rest: Vec<String> = Vec::new();
    if progress.missing == 0 && progress.invalid == 0 {
        rest.push("Nothing missing or invalid.".to_string());
    } else {
        if progress.missing > 0 {
            rest.push(format!("{} missing.", progress.missing));
        }
        if progress.invalid > 0 {
            rest.push(format!("{} invalid.", progress.invalid));
        }
    }
    if progress.needs_review > 0 {
        rest.push(format!("{} need review.", progress.needs_review));
    }
    let title = if progress.missing == 0 && progress.invalid == 0 {
        "Everything is translated".to_string()
    } else if progress.translated == 0 {
        "Nothing translated yet".to_string()
    } else {
        format!("{}% translated", progress.percent())
    };
    let subtitle = format!(
        "{} of {} messages are done in {}. {}",
        progress.translated,
        progress.total,
        name,
        rest.join(" ")
    );
    (title, subtitle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(locale: &str, is_source: bool, progress: Progress) -> LocaleStats {
        LocaleStats {
            locale: locale.to_string(),
            is_source,
            progress,
        }
    }

    #[test]
    fn summary_rolls_up_target_locales_only() {
        let stats = vec![
            row(
                "en-US",
                true,
                Progress {
                    total: 10,
                    translated: 10,
                    ..Default::default()
                },
            ),
            row(
                "fr",
                false,
                Progress {
                    total: 10,
                    translated: 8,
                    approved: 5,
                    needs_review: 1,
                    missing: 1,
                    invalid: 1,
                },
            ),
            row(
                "de",
                false,
                Progress {
                    total: 10,
                    translated: 2,
                    approved: 2,
                    missing: 8,
                    ..Default::default()
                },
            ),
        ];
        let summary = summarize(&stats, 3);
        assert_eq!(summary.languages, 3);
        assert_eq!(summary.target_languages, 2);
        assert_eq!(summary.files, 3);
        assert_eq!(summary.messages, 10);
        assert_eq!(summary.translated, 10);
        assert_eq!(summary.approved, 7);
        assert_eq!(summary.needs_review, 1);
        assert_eq!(summary.missing, 9);
        assert_eq!(summary.invalid, 1);
        assert_eq!(summary.approval_percent(), 70);
    }

    #[test]
    fn summary_handles_empty_project() {
        let summary = summarize(&[], 0);
        assert_eq!(summary.approval_percent(), 0);
    }

    #[test]
    fn headline_reflects_focus_progress() {
        let done = Progress {
            total: 10,
            translated: 10,
            ..Default::default()
        };
        let (title, subtitle) = headline("fr", &done);
        assert_eq!(title, "Everything is translated");
        assert_eq!(
            subtitle,
            "10 of 10 messages are done in French. Nothing missing or invalid."
        );

        let partial = Progress {
            total: 10,
            translated: 4,
            missing: 5,
            invalid: 1,
            ..Default::default()
        };
        let (title, subtitle) = headline("de", &partial);
        assert_eq!(title, "40% translated");
        assert_eq!(
            subtitle,
            "4 of 10 messages are done in German. 5 missing. 1 invalid."
        );
    }
}
