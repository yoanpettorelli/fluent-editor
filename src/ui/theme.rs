//! Colors and small shared widgets. Colors are chosen to read well on
//! both light and dark egui themes, and text is always used alongside
//! color so status never depends on glyphs the default font may lack.

use eframe::egui::{Button, Color32, Rect, Response, RichText, Ui, pos2, vec2};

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

/// Effective-status badge (Missing / Invalid / Translated / Approved /
/// Needs Review), always text + color so meaning never depends on color
/// alone. Small and quiet so lists stay scannable.
pub fn translation_status_badge(ui: &mut Ui, status: TranslationStatus) {
    ui.label(
        RichText::new(status.label())
            .size(12.0)
            .color(translation_status_color(status)),
    );
}

/// Colored word label used for all the small badges (Source, Term, …).
pub fn word_badge(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).size(11.0).color(color));
}

/// Minimal navigation tab: frameless text button, accent-colored with
/// a 2px underline when active, muted otherwise. Replaces chunky
/// filled pill buttons in the top bar.
pub fn nav_tab(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let color = if selected {
        ACCENT
    } else {
        ui.visuals().weak_text_color()
    };
    let mut text = RichText::new(label).color(color);
    if selected {
        text = text.strong();
    }
    let response = ui.add(Button::new(text).frame(false).small());
    if selected {
        let rect = response.rect;
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(rect.left(), rect.bottom() - 2.0),
                vec2(rect.width(), 2.0),
            ),
            1.0,
            ACCENT,
        );
    }
    response
}
