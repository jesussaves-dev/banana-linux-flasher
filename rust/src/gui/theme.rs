//! The "Banana Blast" look: colours, fonts, scale and hand-drawn controls.

use std::sync::Arc;

use egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Margin, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
    pos2, vec2,
};

pub const BG: Color32 = Color32::BLACK;
pub const INK: Color32 = Color32::WHITE;
pub const MUTED: Color32 = Color32::from_rgb(0x92, 0x92, 0x92);
pub const FAINT: Color32 = Color32::from_rgb(0x6d, 0x6d, 0x6d);
pub const BORDER: Color32 = Color32::from_rgb(0x49, 0x49, 0x49);
pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x00, 0xb6);
pub const CYAN: Color32 = Color32::from_rgb(0x00, 0xdb, 0xff);
pub const LABEL: Color32 = Color32::from_rgb(0xff, 0xdb, 0x00);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x24, 0x24);
pub const LOG_BG: Color32 = Color32::from_rgb(0x0a, 0x0a, 0x0a);
pub const LOG_TEXT: Color32 = Color32::from_rgb(0xdb, 0xdb, 0xdb);
const DISABLED: Color32 = Color32::from_rgb(0x12, 0x12, 0x12);

/// The bands under the header, one unit each.
const CHROME: [Color32; 7] = [
    Color32::from_rgb(0xff, 0xff, 0xff),
    Color32::from_rgb(0xb6, 0xff, 0xff),
    Color32::from_rgb(0x00, 0xdb, 0xff),
    Color32::from_rgb(0x24, 0x49, 0xdb),
    Color32::from_rgb(0xff, 0x6d, 0x00),
    Color32::from_rgb(0xff, 0xb6, 0x00),
    Color32::from_rgb(0xff, 0xff, 0x49),
];

pub const WINDOW: Vec2 = vec2(860.0, 820.0);
pub const MIN_WINDOW: Vec2 = vec2(780.0, 700.0);

const PIXEL: &str = "pixel";
const STRONG: &str = "strong";

pub fn pixel(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(PIXEL.into()))
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

pub fn install(ctx: &egui::Context) {
    // Also supplies the characters that the other fonts do not have.
    const FALLBACK: &str = "Hack";
    let mut fonts = FontDefinitions::empty();
    for (name, family, data) in [
        (
            FALLBACK,
            FontFamily::Monospace,
            &include_bytes!("../../../docs/fonts/Hack-Regular.ttf")[..],
        ),
        (
            "Chakra Petch",
            FontFamily::Proportional,
            &include_bytes!("../../../docs/fonts/ChakraPetch-Regular.ttf")[..],
        ),
        (
            "Chakra Petch SemiBold",
            FontFamily::Name(STRONG.into()),
            &include_bytes!("../../../docs/fonts/ChakraPetch-SemiBold.ttf")[..],
        ),
        (
            "Press Start 2P",
            FontFamily::Name(PIXEL.into()),
            &include_bytes!("../../../docs/fonts/PressStart2P-Regular.ttf")[..],
        ),
    ] {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
        fonts.families.insert(family, vec![name.into(), FALLBACK.into()]);
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(style);
}

fn style(style: &mut egui::Style) {
    use egui::TextStyle::{Body, Button, Monospace, Small};
    style.text_styles.insert(Body, FontId::proportional(13.5));
    style.text_styles.insert(Button, FontId::proportional(13.5));
    style.text_styles.insert(Small, FontId::proportional(12.0));
    style.text_styles.insert(Monospace, FontId::monospace(12.0));
    style.spacing.item_spacing = Vec2::ZERO;
    style.spacing.button_padding = vec2(10.0, 8.0);
    style.spacing.scroll = egui::style::ScrollStyle::solid();

    let visuals = &mut style.visuals;
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.window_stroke = Stroke::new(2.0, BORDER);
    visuals.window_corner_radius = CornerRadius::ZERO;
    visuals.menu_corner_radius = CornerRadius::ZERO;
    visuals.popup_shadow = egui::Shadow::NONE;
    visuals.extreme_bg_color = LOG_BG;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::BLACK);
    let widgets = &mut visuals.widgets;
    for (widget, border, text) in [
        (&mut widgets.noninteractive, BORDER, INK),
        (&mut widgets.inactive, BORDER, INK),
        (&mut widgets.hovered, MUTED, INK),
        (&mut widgets.active, CYAN, INK),
        (&mut widgets.open, CYAN, INK),
    ] {
        widget.bg_fill = Color32::from_rgb(0x24, 0x24, 0x24);
        widget.weak_bg_fill = LOG_BG;
        widget.bg_stroke = Stroke::new(1.0, border);
        widget.fg_stroke = Stroke::new(1.0, text);
        widget.corner_radius = CornerRadius::ZERO;
        widget.expansion = 0.0;
    }
}

/// `BANANA_UI_SCALE`, if it is a positive finite number.
pub fn scale_override(value: Option<&str>) -> Option<f32> {
    let scale: f32 = value?.trim().parse().ok()?;
    (scale.is_finite() && scale > 0.0).then(|| scale.clamp(0.75, 3.0))
}

/// Physical pixels per point: the monitor's own scale, reduced (never below 1)
/// when the window would not fit the screen.
pub fn fit_scale(native: f32, screen: Vec2, fixed: Option<f32>) -> f32 {
    if let Some(scale) = fixed {
        return scale;
    }
    let native = native.clamp(1.0, 3.0);
    let usable = usable(native, screen);
    (usable.x / WINDOW.x).min(usable.y / WINDOW.y).clamp(1.0, native)
}

/// Window size and minimum size in points at the given scale.
pub fn window_size(scale: f32, native: f32, screen: Vec2) -> (Vec2, Vec2) {
    let usable = usable(native.clamp(1.0, 3.0), screen) / scale;
    (WINDOW.min(usable), MIN_WINDOW.min(usable))
}

/// Physical pixels left for the window next to frames and a task bar.
fn usable(native: f32, screen: Vec2) -> Vec2 {
    (screen - vec2(32.0, 96.0) * native).max(Vec2::splat(320.0))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Main,
    Ghost,
}

const SHADOW: f32 = 5.0;
const SKEW: f32 = 6.0;

fn slab(rect: Rect) -> Vec<Pos2> {
    vec![
        pos2(rect.left() + SKEW, rect.top()),
        rect.right_top(),
        pos2(rect.right() - SKEW, rect.bottom()),
        rect.left_bottom(),
    ]
}

/// A slanted slab with a hard offset shadow.
pub fn button(ui: &mut Ui, text: &str, kind: Kind, enabled: bool) -> Response {
    let text = text.to_uppercase();
    let galley = ui.painter().layout_no_wrap(text, pixel(10.67), INK);
    let face = galley.size() + vec2(18.0, 10.0) * 2.0 + vec2(SKEW, 0.0);
    // Two units above the face are for the hover lift.
    let size = face + vec2(SHADOW + 1.0, SHADOW + 3.0);
    let sense = if enabled { Sense::click() } else { Sense::empty() };
    let (area, response) = ui.allocate_exact_size(size, sense);

    let (fill, shadow, edge, ink) = match (enabled, kind) {
        (false, _) => (DISABLED, DISABLED, BORDER, FAINT),
        (true, Kind::Main) => (ACCENT, CYAN, ACCENT, Color32::BLACK),
        (true, Kind::Ghost) => (BG, ACCENT, CYAN, CYAN),
    };
    let pressed = response.is_pointer_button_down_on();
    let lit = response.hovered() || response.has_focus();
    let base = Rect::from_min_size(area.min + vec2(0.0, 2.0), face);
    let face = if pressed {
        base.translate(Vec2::splat(SHADOW - 1.0))
    } else if response.hovered() {
        base.translate(vec2(0.0, -2.0))
    } else {
        base
    };
    let painter = ui.painter();
    if !pressed {
        let shadow = if lit { LABEL } else { shadow };
        let points = slab(base.translate(Vec2::splat(SHADOW)));
        painter.add(Shape::convex_polygon(points, shadow, Stroke::NONE));
    }
    painter.add(Shape::convex_polygon(slab(face.shrink(1.5)), fill, Stroke::new(3.0, edge)));
    painter.galley_with_override_text_color(
        Align2::CENTER_CENTER.anchor_size(face.center() + vec2(0.0, 1.0), galley.size()).min,
        galley,
        ink,
    );
    if enabled { response.on_hover_cursor(CursorIcon::PointingHand) } else { response }
}

/// A radio button line. Returns whether it was chosen.
pub fn choice(ui: &mut Ui, selected: bool, text: &str, enabled: bool) -> bool {
    let ink = match (enabled, selected) {
        (_, true) => ACCENT,
        (true, false) => INK,
        (false, false) => FAINT,
    };
    let galley = ui.painter().layout_no_wrap(text.into(), FontId::proportional(13.5), ink);
    let sense = if enabled { Sense::click() } else { Sense::empty() };
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 27.0, 27.0), sense);
    let center = pos2(rect.left() + 11.0, rect.center().y);
    let edge = if response.has_focus() || response.hovered() { CYAN } else { BORDER };
    ui.painter().circle(center, 7.5, LOG_BG, Stroke::new(1.0, edge));
    if selected {
        ui.painter().circle_filled(center, 5.0, ACCENT);
    }
    let text = pos2(rect.left() + 23.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text, galley, ink);
    response.clicked()
}

/// Drawn, because the character is in none of the bundled fonts.
pub fn warning_sign(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(13.0, 14.0), Sense::hover());
    let at = |x, y| rect.min + vec2(x, y);
    let stroke = Stroke::new(1.0, MUTED);
    let outline = vec![at(6.5, 2.0), at(12.0, 12.0), at(1.0, 12.0)];
    ui.painter().add(Shape::closed_line(outline, stroke));
    ui.painter().line_segment([at(6.5, 5.5), at(6.5, 8.5)], stroke);
    ui.painter().line_segment([at(6.5, 9.5), at(6.5, 10.5)], stroke);
}

/// The marker of a drop-down list.
pub fn arrow(ui: &Ui, rect: Rect) {
    let center = rect.center();
    let points = vec![center + vec2(-5.0, -2.5), center + vec2(5.0, -2.5), center + vec2(0.0, 2.5)];
    ui.painter().add(Shape::convex_polygon(points, CYAN, Stroke::NONE));
}

/// `fraction` is between 0 and 1.
pub fn progress(ui: &mut Ui, fraction: f32, done: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, LOG_BG);
    let mut bar = rect.shrink(1.0);
    bar.set_width(bar.width() * fraction.clamp(0.0, 1.0));
    ui.painter().rect_filled(bar, 0.0, if done { CYAN } else { ACCENT });
    ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
}

pub fn panel() -> Frame {
    Frame::new().fill(BG).stroke(Stroke::new(2.0, BORDER)).inner_margin(Margin::symmetric(18, 11))
}

/// An outlined card with a numbered pink badge and a yellow heading.
pub fn card(ui: &mut Ui, step: u8, title: &str, content: impl FnOnce(&mut Ui)) {
    panel().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            Frame::new().fill(ACCENT).inner_margin(Margin::symmetric(8, 5)).show(ui, |ui| {
                ui.label(RichText::new(step.to_string()).font(pixel(12.0)).color(Color32::BLACK));
            });
            ui.add_space(12.0);
            heading(ui, title);
        });
        ui.add_space(4.0);
        content(ui);
    });
    ui.add_space(10.0);
}

pub fn heading(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title.to_uppercase()).font(pixel(12.5)).color(LABEL));
}

pub fn small(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text).size(12.0).color(color)
}

pub fn chrome_rule(ui: &mut Ui) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), CHROME.len() as f32), Sense::hover());
    for (row, color) in CHROME.into_iter().enumerate() {
        let min = rect.min + vec2(0.0, row as f32);
        ui.painter().rect_filled(Rect::from_min_size(min, vec2(rect.width(), 1.0)), 0.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: Vec2 = vec2(1920.0, 1080.0);
    const UHD: Vec2 = vec2(3840.0, 2160.0);

    #[test]
    fn scale_follows_the_monitor_when_the_window_fits() {
        assert_eq!(fit_scale(1.0, FHD, None), 1.0);
        assert_eq!(fit_scale(2.0, UHD, None), 2.0);
        assert_eq!(fit_scale(0.5, FHD, None), 1.0);
        assert_eq!(fit_scale(8.0, vec2(20_000.0, 20_000.0), None), 3.0);
    }

    #[test]
    fn scale_shrinks_to_fit_but_not_below_one() {
        let scale = fit_scale(1.5, FHD, None);
        assert!(scale > 1.0 && scale < 1.5, "{scale}");
        let (size, _) = window_size(scale, 1.5, FHD);
        assert!(size.y * scale <= 1080.0 - 96.0 * 1.5 + 0.1);
        assert_eq!(fit_scale(2.0, vec2(1280.0, 720.0), None), 1.0);
    }

    #[test]
    fn window_and_minimum_never_exceed_a_small_screen() {
        let (size, min) = window_size(1.0, 1.0, vec2(1024.0, 600.0));
        assert_eq!(size, vec2(860.0, 504.0));
        assert_eq!(min, vec2(780.0, 504.0));
    }

    #[test]
    fn override_is_clamped_and_nonsense_is_ignored() {
        assert_eq!(scale_override(Some(" 1.5 ")), Some(1.5));
        assert_eq!(scale_override(Some("9")), Some(3.0));
        assert_eq!(scale_override(Some("0.1")), Some(0.75));
        for bad in ["", "0", "-1", "nan", "inf", "big"] {
            assert_eq!(scale_override(Some(bad)), None, "{bad}");
        }
        assert_eq!(scale_override(None), None);
        assert_eq!(fit_scale(1.0, FHD, Some(2.5)), 2.5);
    }
}
