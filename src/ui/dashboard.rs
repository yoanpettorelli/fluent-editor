//! Global dashboard: translation and approval statistics per language
//! and per catalog file, computed from the library's
//! [`LocaleStats`]/[`FileStats`] snapshots.
//!
//! Rows are laid out with [`super::layout::allocate_column_widths`] so
//! every column fits the panel exactly — at narrow widths columns
//! shrink (respecting minimums where possible) instead of overlapping.

use eframe::egui::{self, ComboBox, Label, RichText, ScrollArea, Ui};

use fluent_editor::project::{LocaleStats, Progress};

use super::app::FluentEditorApp;
use super::layout::allocate_column_widths;
use super::theme::{ACCENT, MUTED_BADGE, translation_status_color};
use fluent_editor::project::TranslationStatus;

/// Column widths (desired, minimum) for the statistics tables:
/// name, total, missing, invalid, translated, approved, needs review,
/// progress (flexible).
const STATS_DESIRED: [f32; 8] = [160.0, 64.0, 80.0, 80.0, 100.0, 96.0, 112.0, 220.0];
const STATS_MINS: [f32; 8] = [110.0, 48.0, 62.0, 62.0, 74.0, 74.0, 88.0, 130.0];
const STATS_HEADERS: [&str; 8] = [
    "Language",
    "Total",
    "Missing",
    "Invalid",
    "Translated",
    "Approved",
    "Needs review",
    "Progress",
];

/// Whole-project rollup over the target locales (source excluded from
/// approval math; its message total defines `messages`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DashboardSummary {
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

impl DashboardSummary {
    pub fn translated_percent(&self) -> usize {
        let total = self.messages.saturating_mul(self.target_languages);
        if total == 0 {
            100
        } else {
            (self.translated * 100).div_ceil(total)
        }
    }
    pub fn approval_percent(&self) -> usize {
        if self.translated == 0 {
            0
        } else {
            (self.approved * 100).div_ceil(self.translated)
        }
    }
}

pub fn summarize(stats: &[LocaleStats], files: usize) -> DashboardSummary {
    let mut summary = DashboardSummary {
        languages: stats.len(),
        files,
        target_languages: 0,
        messages: 0,
        translated: 0,
        approved: 0,
        needs_review: 0,
        missing: 0,
        invalid: 0,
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

fn stats_widths(ui: &mut Ui) -> Vec<f32> {
    let spacing = ui.spacing().item_spacing.x * (STATS_DESIRED.len() - 1) as f32;
    // Small reserve so the table never touches the scrollbar.
    let available = (ui.available_width() - spacing - 4.0).max(0.0);
    allocate_column_widths(&STATS_DESIRED, &STATS_MINS, available)
}

fn header_row(ui: &mut Ui, widths: &[f32], first: &str) {
    ui.horizontal(|ui| {
        for (i, width) in widths.iter().enumerate() {
            let text = if i == 0 { first } else { STATS_HEADERS[i] };
            ui.allocate_ui(egui::vec2(*width, 18.0), |ui| {
                ui.add(Label::new(RichText::new(text).weak().size(11.0)).truncate());
            });
        }
    });
}

fn stat_cell(ui: &mut Ui, width: f32, text: &str, color: Option<egui::Color32>) {
    ui.allocate_ui(egui::vec2(width, 20.0), |ui| {
        let mut label = RichText::new(text);
        if let Some(color) = color {
            label = label.color(color);
        }
        ui.add(Label::new(label).truncate());
    });
}

fn progress_cell(ui: &mut Ui, width: f32, progress: &Progress) {
    ui.allocate_ui(egui::vec2(width, 20.0), |ui| {
        if width >= 150.0 {
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(progress.fraction())
                        .desired_height(5.0)
                        .desired_width((width - 52.0).max(40.0)),
                );
                ui.label(format!("{}%", progress.percent()));
            });
        } else {
            ui.label(format!("{}%", progress.percent()));
        }
    });
}

fn stats_cells(ui: &mut Ui, widths: &[f32], progress: &Progress, is_source: bool) {
    stat_cell(ui, widths[1], &progress.total.to_string(), None);
    stat_cell(
        ui,
        widths[2],
        &progress.missing.to_string(),
        Some(translation_status_color(TranslationStatus::Missing)),
    );
    stat_cell(
        ui,
        widths[3],
        &progress.invalid.to_string(),
        Some(translation_status_color(TranslationStatus::Invalid)),
    );
    stat_cell(
        ui,
        widths[4],
        &progress.translated.to_string(),
        Some(translation_status_color(TranslationStatus::Translated)),
    );
    if is_source {
        stat_cell(ui, widths[5], "—", None);
        stat_cell(ui, widths[6], "—", None);
    } else {
        stat_cell(
            ui,
            widths[5],
            &progress.approved.to_string(),
            Some(translation_status_color(TranslationStatus::Approved)),
        );
        stat_cell(
            ui,
            widths[6],
            &progress.needs_review.to_string(),
            Some(translation_status_color(TranslationStatus::NeedsReview)),
        );
    }
    progress_cell(ui, widths[7], progress);
}

impl FluentEditorApp {
    pub fn dashboard_view(&mut self, ui: &mut Ui) {
        // Snapshot owned statistics first; clicks below mutate app state.
        let Some(project) = &self.project else {
            return;
        };
        let locale_stats = project.stats_by_locale();
        let file_count = project.all_relative_files().len();
        let default_locale = locale_stats
            .iter()
            .find(|s| !s.is_source)
            .map(|s| s.locale.clone())
            .or_else(|| locale_stats.first().map(|s| s.locale.clone()));
        let dash_locale = match &self.dashboard_locale {
            Some(code) if locale_stats.iter().any(|s| &s.locale == code) => code.clone(),
            _ => default_locale.clone().unwrap_or_default(),
        };
        if self.dashboard_locale.as_deref() != Some(dash_locale.as_str()) {
            self.dashboard_locale = Some(dash_locale.clone());
        }
        let file_stats = project.stats_by_file(&dash_locale);
        let codes: Vec<String> = locale_stats.iter().map(|s| s.locale.clone()).collect();
        let summary = summarize(&locale_stats, file_count);

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.label(RichText::new("Dashboard").strong().size(16.0));
                ui.label(
                    RichText::new(
                        "Coverage and approval state per language and file. \
                         Needs Review = changed since approval.",
                    )
                    .weak()
                    .size(12.0),
                );
                ui.add_space(10.0);

                // Flat summary stats (no card boxes), separated by
                // hairlines, wrapping as a row instead of overflowing.
                ui.horizontal_wrapped(|ui| {
                    let cards: [(&str, String); 6] = [
                        (
                            "Languages",
                            format!(
                                "{} ({} target)",
                                summary.languages, summary.target_languages
                            ),
                        ),
                        ("Catalog files", summary.files.to_string()),
                        ("Messages each", summary.messages.to_string()),
                        (
                            "Translated",
                            format!("{} ({}%)", summary.translated, summary.translated_percent()),
                        ),
                        (
                            "Approved",
                            format!(
                                "{} ({}% of translated)",
                                summary.approved,
                                summary.approval_percent()
                            ),
                        ),
                        ("Needs review", summary.needs_review.to_string()),
                    ];
                    for (index, (label, value)) in cards.into_iter().enumerate() {
                        if index > 0 {
                            ui.separator();
                        }
                        ui.scope(|ui| {
                            ui.set_min_width(105.0);
                            ui.label(RichText::new(label).weak().size(11.0));
                            ui.label(RichText::new(value).strong().size(17.0));
                        });
                    }
                });

                ui.add_space(16.0);
                ui.label(RichText::new("By language").strong().size(13.0));
                let widths = stats_widths(ui);
                header_row(ui, &widths, STATS_HEADERS[0]);
                ui.separator();
                for row in &locale_stats {
                    let selected = dash_locale == row.locale;
                    ui.horizontal(|ui| {
                        ui.allocate_ui(egui::vec2(widths[0], 20.0), |ui| {
                            ui.horizontal(|ui| {
                                ui.add(Label::new(RichText::new(&row.locale).strong()).truncate());
                                if row.is_source {
                                    ui.label(
                                        RichText::new("source").weak().strong().color(MUTED_BADGE),
                                    );
                                }
                                if selected {
                                    ui.label(RichText::new("below").weak().italics().size(12.0));
                                }
                            });
                        });
                        stats_cells(ui, &widths, &row.progress, row.is_source);
                    });
                    if ui
                        .add_enabled(
                            !selected,
                            egui::Button::new(
                                RichText::new("Inspect files").color(ACCENT).size(12.0),
                            )
                            .frame(false)
                            .small(),
                        )
                        .clicked()
                    {
                        self.dashboard_locale = Some(row.locale.clone());
                        self.target_locale = Some(row.locale.clone());
                        self.drafts = None;
                    }
                    ui.separator();
                }

                ui.add_space(16.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("By file — {dash_locale}"))
                            .strong()
                            .size(13.0),
                    );
                    let mut chosen: Option<String> = None;
                    ComboBox::from_id_salt("dashboard_locale")
                        .selected_text(dash_locale.clone())
                        .show_ui(ui, |ui| {
                            for code in &codes {
                                if ui.selectable_label(code == &dash_locale, code).clicked() {
                                    chosen = Some(code.clone());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        self.dashboard_locale = Some(code.clone());
                        self.target_locale = Some(code);
                        self.drafts = None;
                    }
                });
                if file_stats.is_empty() {
                    ui.label("No catalog files to show for this language.");
                    return;
                }
                let widths = stats_widths(ui);
                header_row(ui, &widths, "File");
                ui.separator();
                for row in &file_stats {
                    ui.horizontal(|ui| {
                        ui.allocate_ui(egui::vec2(widths[0], 20.0), |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(row.relative_path.display().to_string())
                                        .monospace(),
                                )
                                .truncate(),
                            );
                        });
                        stats_cells(ui, &widths, &row.progress, false);
                    });
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Open").color(ACCENT).size(12.0))
                                .frame(false)
                                .small(),
                        )
                        .clicked()
                    {
                        self.selected_file = Some(row.relative_path.clone());
                        self.selected_entry = None;
                        self.drafts = None;
                        self.view = super::app::View::Detail;
                    }
                    ui.separator();
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent_editor::project::Progress;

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
        assert_eq!(summary.translated_percent(), 50);
        assert_eq!(summary.approval_percent(), 70);
    }

    #[test]
    fn summary_handles_empty_project() {
        let summary = summarize(&[], 0);
        assert_eq!(summary.translated_percent(), 100);
        assert_eq!(summary.approval_percent(), 0);
    }
}
