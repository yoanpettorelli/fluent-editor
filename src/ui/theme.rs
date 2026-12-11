//! Colors and small shared widgets. Colors are chosen to read well on
//! both light and dark egui themes, and text is always used alongside
//! color so status never depends on glyphs the default font may lack.

use eframe::egui::{Color32, RichText, Ui};

use fluent_editor::catalog::{MessageStatus, Severity};
use fluent_editor::project::TranslationStatus;

pub const ACCENT: Color32 = Color32::from_rgb(36, 113, 214);
pub const SUCCESS: Color32 = Color32::from_rgb(30, 142, 62);
pub const WARNING: Color32 = Color32::from_rgb(176, 106, 0);
pub const DANGER: Color32 = Color32::from_rgb(192, 45, 38);
pub const MUTED_BADGE: Color32 = Color32::from_rgb(110, 119, 129);
/// Deep green for Approved — darker than Translated so the two valid
/// states stay distinguishable at a glance (text always accompanies).
pub const APPROVED: Color32 = Color32::from_rgb(14, 94, 56);
/// Burnt orange for Needs Review — attention without alarm (Missing is
/// amber, Invalid is red).
pub const NEEDS_REVIEW: Color32 = Color32::from_rgb(194, 65, 12);

pub fn status_color(status: MessageStatus) -> Color32 {
    match status {
        MessageStatus::Complete => SUCCESS,
        MessageStatus::Missing => WARNING,
        MessageStatus::Invalid => DANGER,
    }
}

pub fn translation_status_color(status: TranslationStatus) -> Color32 {
    match status {
        TranslationStatus::Missing => WARNING,
        TranslationStatus::Invalid => DANGER,
        TranslationStatus::Translated => SUCCESS,
        TranslationStatus::Approved => APPROVED,
        TranslationStatus::NeedsReview => NEEDS_REVIEW,
    }
}

pub fn severity_color(severity: Severity) -> Color32 {
    match severity {
        Severity::Error => DANGER,
        Severity::Warning => WARNING,
    }
}

/// Small colored status word, e.g. "Missing" in amber.
pub fn status_badge(ui: &mut Ui, status: MessageStatus) {
    ui.label(
        RichText::new(status.label())
            .strong()
            .color(status_color(status)),
    );
}

/// Effective-status badge (Missing / Invalid / Translated / Approved /
/// Needs Review), always text + color so meaning never depends on color
/// alone.
pub fn translation_status_badge(ui: &mut Ui, status: TranslationStatus) {
    ui.label(
        RichText::new(status.label())
            .strong()
            .color(translation_status_color(status)),
    );
}

/// Colored word label used for all the small badges (Source, Term, …).
pub fn word_badge(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).strong().color(color));
}
