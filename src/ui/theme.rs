//! Design tokens and shared widgets, following the mockups in
//! `design/` (see `design/fluent-editor-egui.md` §1): everything is
//! flat — no shadows or gradients, one 8px corner radius, 1px borders.

use eframe::egui::{
    Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Rect,
    Response, RichText, Stroke, TextStyle, Theme, Ui, Visuals, pos2, vec2,
};

use fluent_editor::catalog::{MessageStatus, Severity};
use fluent_editor::project::TranslationStatus;

pub const BG: Color32 = Color32::from_rgb(0xF6, 0xF7, 0xF9);
pub const SURFACE: Color32 = Color32::WHITE;
pub const BORDER: Color32 = Color32::from_rgb(0xE4, 0xE7, 0xEC);
pub const INK: Color32 = Color32::from_rgb(0x1D, 0x24, 0x33);
pub const MUTED: Color32 = Color32::from_rgb(0x5B, 0x65, 0x77);
pub const ACCENT: Color32 = Color32::from_rgb(0x34, 0x51, 0xD1);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xE8, 0xEC, 0xFB);
pub const APPROVED: Color32 = Color32::from_rgb(0x13, 0x7A, 0x4B);
pub const REVIEW: Color32 = Color32::from_rgb(0xB4, 0x53, 0x09);
pub const MISSING: Color32 = Color32::from_rgb(0xC0, 0x26, 0x2D);

// Legacy name kept while the remaining views migrate to the tokens above.
pub const MUTED_BADGE: Color32 = MUTED;

/// Font family names registered by [`apply`]; egui has no notion of
/// font weight, so SemiBold/Bold are separate families selected
/// explicitly (`.strong()` alone only changes the text color).
pub fn semibold_family() -> FontFamily {
    FontFamily::Name("inter-semibold".into())
}

pub fn bold_family() -> FontFamily {
    FontFamily::Name("inter-bold".into())
}

pub fn mono_semibold_family() -> FontFamily {
    FontFamily::Name("mono-semibold".into())
}

/// Inter SemiBold text in `color` at `size` points.
pub fn semi(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into())
        .font(FontId::new(size, semibold_family()))
        .color(color)
}

/// Plain proportional text in `color` at `size` points.
pub fn text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into()).size(size).color(color)
}

/// Apply the design tokens: flat light visuals, Inter fonts
/// (subsetted copies in `assets/fonts/`; OFL licenses alongside) and
/// the mockup spacing.
pub fn apply(ctx: &Context) {
    load_fonts(ctx);

    let mut visuals = Visuals::light();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = SURFACE;
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = REVIEW;
    visuals.error_fg_color = MISSING;
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.inactive.bg_fill = SURFACE;
    visuals.widgets.inactive.weak_bg_fill = SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.hovered.bg_fill = SURFACE;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.active.bg_fill = ACCENT_SOFT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    for w in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(8);
    }
    // The design is light-only: pin the light theme (egui 0.38 keeps
    // separate styles/visuals per theme) instead of following the OS.
    ctx.set_theme(Theme::Light);
    ctx.set_visuals(visuals);

    ctx.style_mut_of(Theme::Light, |style| {
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(14.0, 8.0);
        style.spacing.interact_size.y = 36.0;
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::new(32.0, bold_family()));
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::new(14.0, semibold_family()));
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );
    });
}

fn load_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let mut insert = |name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(FontData::from_static(bytes)),
        );
    };
    insert(
        "inter",
        include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    );
    insert(
        "inter-semibold",
        include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
    );
    insert(
        "inter-bold",
        include_bytes!("../../assets/fonts/Inter-Bold.ttf"),
    );
    insert(
        "jetbrains-mono-semibold",
        include_bytes!("../../assets/fonts/JetBrainsMono-SemiBold.ttf"),
    );

    // Inter first for proportional text; the egui defaults stay behind
    // it as glyph fallbacks (e.g. scripts the subset does not cover).
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".to_owned());
    fonts.families.insert(
        semibold_family(),
        [
            "inter-semibold",
            "inter",
            "Ubuntu-Light",
            "Hack",
            "egui-icons",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    fonts.families.insert(
        bold_family(),
        [
            "inter-bold",
            "inter-semibold",
            "inter",
            "Ubuntu-Light",
            "Hack",
            "egui-icons",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    fonts.families.insert(
        mono_semibold_family(),
        [
            "jetbrains-mono-semibold",
            "Hack",
            "Ubuntu-Light",
            "egui-icons",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    ctx.set_fonts(fonts);
}

pub fn status_color(status: MessageStatus) -> Color32 {
    match status {
        MessageStatus::Complete => APPROVED,
        MessageStatus::Missing | MessageStatus::Invalid => MISSING,
    }
}

pub fn translation_status_color(status: TranslationStatus) -> Color32 {
    match status {
        TranslationStatus::Missing | TranslationStatus::Invalid => MISSING,
        TranslationStatus::Translated => ACCENT,
        TranslationStatus::Approved => APPROVED,
        TranslationStatus::NeedsReview => REVIEW,
    }
}

pub fn severity_color(severity: Severity) -> Color32 {
    match severity {
        Severity::Error => MISSING,
        Severity::Warning => REVIEW,
    }
}

/// Effective-status badge (Missing / Invalid / Translated / Approved /
/// Needs Review), always text + color so meaning never depends on color
/// alone. Small and quiet so lists stay scannable.
pub fn translation_status_badge(ui: &mut Ui, status: TranslationStatus) {
    ui.label(semi(status.label(), 12.0, translation_status_color(status)));
}

/// Colored word label used for all the small badges (Source, Term, …).
pub fn word_badge(ui: &mut Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).size(11.0).color(color));
}

/// Minimal navigation tab: frameless text button, accent-colored with
/// a 2px underline when active, muted otherwise. Replaces chunky
/// filled pill buttons in the top bar.
pub fn nav_tab(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let color = if selected { ACCENT } else { MUTED };
    let button_text = if selected {
        semi(label, 14.0, color)
    } else {
        text(label, 14.0, color)
    };
    let response = ui.add(Button::new(button_text).frame(false).small());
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
