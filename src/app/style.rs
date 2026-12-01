//! Fastload's look: a dark theme with the logo's blue as the accent, plus a
//! few widgets the default egui set doesn't have.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, StrokeKind, Vec2};

pub const ACCENT: Color32 = Color32::from_rgb(0x02, 0xA9, 0xFF);
/// The window background.
pub const BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1C);
/// The sidebar, a step darker than the window.
pub const SIDEBAR: Color32 = Color32::from_rgb(0x10, 0x12, 0x16);
/// Mod cards and other raised surfaces.
pub const CARD: Color32 = Color32::from_rgb(0x1D, 0x20, 0x27);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x23, 0x27, 0x30);
pub const BORDER: Color32 = Color32::from_rgb(0x2A, 0x2E, 0x38);
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEC);
pub const TEXT_WEAK: Color32 = Color32::from_rgb(0x8A, 0x90, 0x9C);

/// Applies the theme to every egui style (dark and light alike, so the
/// look doesn't depend on the system theme).
pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        style.spacing.menu_margin = Margin::same(6);

        use egui::{FontId, TextStyle};
        style
            .text_styles
            .insert(TextStyle::Body, FontId::proportional(14.5));
        style
            .text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        style
            .text_styles
            .insert(TextStyle::Heading, FontId::proportional(21.0));
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(11.5));
        style
            .text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.0));

        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = SIDEBAR;
        v.faint_bg_color = CARD;
        v.override_text_color = None;
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, ACCENT);

        let radius = CornerRadius::same(6);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = CARD;
        w.noninteractive.weak_bg_fill = CARD;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = radius;
        for (state, fill, stroke) in [
            (&mut w.inactive, Color32::from_rgb(0x27, 0x2B, 0x34), BORDER),
            (
                &mut w.hovered,
                Color32::from_rgb(0x31, 0x36, 0x41),
                Color32::from_rgb(0x3D, 0x43, 0x50),
            ),
            (&mut w.active, Color32::from_rgb(0x38, 0x3E, 0x4B), ACCENT),
            (&mut w.open, Color32::from_rgb(0x31, 0x36, 0x41), BORDER),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, stroke);
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.corner_radius = radius;
            state.expansion = 0.0;
        }
    });
}

/// An on/off switch. Returns a response that reports `changed()` on toggle.
pub fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(38.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), *on, ""));

    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(response.id, *on);
        let off_track = if response.hovered() {
            Color32::from_rgb(0x46, 0x4C, 0x59)
        } else {
            Color32::from_rgb(0x3A, 0x3F, 0x4A)
        };
        let track = lerp_color(off_track, ACCENT, t);
        let radius = rect.height() / 2.0;
        ui.painter()
            .rect(rect, radius, track, Stroke::NONE, StrokeKind::Inside);
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        ui.painter()
            .circle_filled(egui::pos2(x, rect.center().y), radius - 3.0, Color32::WHITE);
    }
    response
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// The frame around each mod.
pub fn card(hovered: bool, enabled: bool) -> egui::Frame {
    let stroke = if hovered {
        Color32::from_rgb(0x3A, 0x40, 0x4D)
    } else {
        BORDER
    };
    let fill = if hovered { CARD_HOVER } else { CARD };
    egui::Frame::new()
        .fill(if enabled {
            fill
        } else {
            fill.gamma_multiply(0.75)
        })
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(12, 10))
}

/// A section heading in the Settings page.
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(egui::RichText::new(title).size(16.0).strong().color(TEXT));
    ui.add_space(2.0);
}

/// A full-width accent button for the main action.
pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(
        egui::RichText::new(text.to_owned())
            .strong()
            .color(Color32::BLACK),
    )
    .fill(ACCENT)
    .corner_radius(6.0)
    .min_size(Vec2::new(140.0, 32.0))
}
