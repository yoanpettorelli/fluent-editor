//! Design tokens and shared widgets, following the mockups in
//! `design/` (see `design/fluent-editor-egui.md` §1): everything is
//! flat — no shadows or gradients, one 8px corner radius, 1px borders.

use eframe::egui::{
    Align2, Button, Color32, ComboBox, Context, CornerRadius, FontData, FontDefinitions,
    FontFamily, FontId, Frame, Margin, Painter, Rect, Response, RichText, Sense, Shadow, Stroke,
    StrokeKind, TextEdit, TextStyle, Theme, Ui, Visuals, WidgetInfo, Window, accesskit, pos2, vec2,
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
pub const APPROVED_SOFT: Color32 = Color32::from_rgb(0xE6, 0xF5, 0xEC);
pub const REVIEW: Color32 = Color32::from_rgb(0xB4, 0x53, 0x09);
pub const REVIEW_SOFT: Color32 = Color32::from_rgb(0xF9, 0xF0, 0xE1);
pub const MISSING: Color32 = Color32::from_rgb(0xC0, 0x26, 0x2D);
pub const MISSING_SOFT: Color32 = Color32::from_rgb(0xFB, 0xEA, 0xEB);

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

/// Inter Bold text in `color` at `size` points.
pub fn bold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into())
        .font(FontId::new(size, bold_family()))
        .color(color)
}

/// JetBrains Mono SemiBold text — used for message keys.
pub fn mono_semi(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into())
        .font(FontId::new(size, mono_semibold_family()))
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
    // Disabled widgets keep readable text (egui default alpha 0.5
    // washed out labels like the sidebar's "Saved" state).
    visuals.disabled_alpha = 0.75;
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
        // Window titles use this style; 32pt was oversized next to
        // the 14pt body text, so headings sit one step above body.
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::new(20.0, semibold_family()));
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

/// Modal window in the design system: white fill, 1px border, 8px
/// radius, no shadow, modest 16pt semibold title (egui's default
/// window title uses the oversized Heading style).
pub fn dialog_window(title: &str) -> Window<'static> {
    Window::new(semi(title, 16.0, INK))
        .collapsible(false)
        .resizable(false)
        .frame(
            Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(16))
                .shadow(Shadow::NONE),
        )
}

/// Primary action: accent fill, white semibold text.
pub fn primary_button(label: &str) -> Button<'static> {
    Button::new(semi(label, 14.0, Color32::WHITE))
        .fill(ACCENT)
        .stroke(Stroke::new(1.0, ACCENT))
        .corner_radius(CornerRadius::same(8))
}

/// Secondary action: white fill, ink text, bordered.
pub fn secondary_button(label: &str) -> Button<'static> {
    Button::new(semi(label, 14.0, INK))
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
}

/// Destructive-adjacent action: white fill, red text/border.
pub fn danger_button(label: &str) -> Button<'static> {
    Button::new(semi(label, 14.0, MISSING))
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, MISSING))
        .corner_radius(CornerRadius::same(8))
}

/// Frameless inline action (links/labels that act as buttons).
pub fn ghost_button(label: &str, color: Color32) -> Button<'static> {
    Button::new(semi(label, 13.5, color)).frame(false)
}

/// Bordered single-line text input matching card inputs.
pub fn text_input(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text).frame(input_frame())
}

/// Bordered password input matching card inputs.
#[cfg(feature = "github")]
pub fn password_input(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text)
        .password(true)
        .frame(input_frame())
}

fn input_frame() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 7))
}

/// Combo box with the themed selected-text style and width.
pub fn styled_combo<'a>(id_salt: &'a str, selected: &'a str, width: f32) -> ComboBox<'a> {
    ComboBox::from_id_salt(id_salt)
        .selected_text(semi(selected.to_string(), 13.5, INK))
        .width(width)
}

/// Small semibold ink label above/beside a form control.
#[cfg(feature = "github")]
pub fn field_label(ui: &mut Ui, label: &str) {
    ui.label(semi(label, 12.5, INK));
}

/// Muted secondary text (hints, metadata lines).
#[cfg(feature = "github")]
pub fn muted_label(ui: &mut Ui, value: impl Into<String>) {
    ui.label(text(value.into(), 12.5, MUTED));
}

/// Spinner + muted status line for background jobs.
#[cfg(feature = "github")]
pub fn job_row(ui: &mut Ui, label: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(text(label, 12.5, MUTED));
    });
}

/// Error text in the design system's red.
pub fn error_label(ui: &mut Ui, value: impl Into<String>) {
    ui.label(semi(value.into(), 12.5, MISSING));
}

/// Sidebar navigation entry: full-width row, soft accent background
/// when active, muted semibold text otherwise (mockup sidebar).
pub fn nav_item(ui: &mut Ui, label: &str, active: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(accesskit::Role::Button, true, label.to_string()));
    let fill = if active {
        ACCENT_SOFT
    } else if response.hovered() {
        Color32::from_rgb(0xEE, 0xF0, 0xF4)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    }
    let fg = if active { ACCENT } else { MUTED };
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(14.0, semibold_family()),
        fg,
    );
    response
}

/// Small-caps section heading in the sidebar ("LANGUAGES", "FILES").
pub fn section_title(ui: &mut Ui, title: &str) {
    ui.label(semi(title, 11.0, MUTED));
}

/// Flat progress bar with a BORDER-colored track (egui's
/// `ProgressBar` paints its track with `extreme_bg_color`, which is
/// white in this theme and would vanish on white cards).
pub fn bar(ui: &mut Ui, width: f32, height: f32, fraction: f32, fill: Color32) -> Response {
    let fraction = fraction.clamp(0.0, 1.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let radius = CornerRadius::same((height * 0.5).round() as u8);
    ui.painter().rect_filled(rect, radius, BORDER);
    if fraction > 0.0 {
        let fill_rect = Rect {
            max: pos2(rect.left() + width * fraction, rect.bottom()),
            ..rect
        };
        ui.painter().rect_filled(fill_rect, radius, fill);
    }
    response
}

/// Truncate `text` with an ellipsis so it fits `max_width` in `font`
/// (for painter-drawn rows, where `Label::truncate` is not involved).
pub fn ellipsize(painter: &Painter, text: &str, font: &FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    // Bound the work first: inputs are preview lines from user files,
    // and the old char-by-char relayout was O(n²) glyph layouts.
    let mut chars: Vec<char> = text.chars().take(8192).collect();
    let truncated_input = chars.len() == 8192 && text.chars().count() > 8192;
    if truncated_input {
        chars.truncate(8191);
    }
    let width_of = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), INK)
            .size()
            .x
    };
    let full: String = chars.iter().collect();
    if width_of(&full) <= max_width && !truncated_input {
        return full;
    }
    // Binary search the longest fitting prefix (plus the ellipsis).
    let prefix_string = |n: usize| -> String {
        let mut s: String = chars[..n].iter().collect();
        s.push('…');
        s
    };
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if width_of(&prefix_string(mid)) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    prefix_string(lo)
}

/// Human-readable language name for common locale codes ("fr" →
/// "French", "en-US" → "English"); unknown codes are returned as-is.
pub fn locale_name(code: &str) -> String {
    let primary = code.split(['-', '_']).next().unwrap_or(code);
    let name = match primary.to_ascii_lowercase().as_str() {
        "en" => "English",
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "pl" => "Polish",
        "ru" => "Russian",
        "uk" => "Ukrainian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "zh" => "Chinese",
        "ar" => "Arabic",
        "he" => "Hebrew",
        "sv" => "Swedish",
        "da" => "Danish",
        "nb" | "no" => "Norwegian",
        "fi" => "Finnish",
        "cs" => "Czech",
        "sk" => "Slovak",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "bg" => "Bulgarian",
        "hr" => "Croatian",
        "sr" => "Serbian",
        "sl" => "Slovenian",
        "et" => "Estonian",
        "lv" => "Latvian",
        "lt" => "Lithuanian",
        "el" => "Greek",
        "tr" => "Turkish",
        "id" => "Indonesian",
        "vi" => "Vietnamese",
        "th" => "Thai",
        "hi" => "Hindi",
        "fa" => "Persian",
        "ur" => "Urdu",
        "bn" => "Bengali",
        "ms" => "Malay",
        _ => return code.to_owned(),
    };
    name.to_owned()
}

/// White card with a 1px border and the single 8px radius, used for
/// tiles, the files list, the editor panes and the table.
pub fn card(margin: i8) -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(margin))
}

/// Paint a flat card background (fill + 1px border, 8px radius) into
/// an exactly allocated rect; pair with [`inner_rect`] for content.
pub fn paint_card(painter: &Painter, rect: &Rect) {
    painter.rect_filled(*rect, CornerRadius::same(8), SURFACE);
    painter.rect_stroke(
        *rect,
        CornerRadius::same(8),
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
}

/// `rect` shrunk by `margin` points on every side (content area of a
/// manually painted card).
pub fn inner_rect(rect: &Rect, margin: f32) -> Rect {
    // Clamp so tiny rects never produce an inverted (min > max) rect.
    Rect::from_min_max(
        pos2(rect.left() + margin, rect.top() + margin),
        pos2(
            (rect.right() - margin).max(rect.left() + margin),
            (rect.bottom() - margin).max(rect.top() + margin),
        ),
    )
}

/// Width of `text` in `font` (for measured layouts: search field vs
/// filter chips, toolbar budgeting).
pub fn measure(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), INK)
        .size()
        .x
}

/// Rounded status pill ("Translated", "Not approved", …).
pub fn pill(ui: &mut Ui, label: &str, fg: Color32, bg: Color32, border: Option<Color32>) {
    let mut frame = Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 3));
    if let Some(color) = border {
        frame = frame.stroke(Stroke::new(1.0, color));
    }
    frame.show(ui, |ui| {
        ui.label(semi(label, 12.0, fg));
    });
}

/// Filter chip: accent-filled when active, white with border otherwise.
pub fn chip(ui: &mut Ui, label: &str, active: bool) -> Response {
    let (fill, fg, stroke) = if active {
        (ACCENT, Color32::WHITE, ACCENT)
    } else {
        (SURFACE, MUTED, BORDER)
    };
    ui.add(
        Button::new(semi(label, 13.0, fg))
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(18)),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_name_maps_common_codes() {
        assert_eq!(locale_name("fr"), "French");
        assert_eq!(locale_name("en-US"), "English");
        assert_eq!(locale_name("pt-BR"), "Portuguese");
        assert_eq!(locale_name("zh-Hans"), "Chinese");
        assert_eq!(locale_name("xx-YY"), "xx-YY");
    }
}
