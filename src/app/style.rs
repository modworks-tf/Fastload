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
    add_icon_font(ctx);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        style.spacing.menu_margin = Margin::same(6);
        // Scroll bars take their own space beside the content instead of
        // floating over it (and over the buttons at the right of mod cards).
        style.spacing.scroll = egui::style::ScrollStyle {
            bar_inner_margin: 6.0,
            ..egui::style::ScrollStyle::solid()
        };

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
        v.popup_shadow = egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(120),
        };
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

/// The secondary action next to [`primary_button`], the same size.
pub fn secondary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_owned()).strong())
        .corner_radius(6.0)
        .min_size(Vec2::new(140.0, 32.0))
}

/// Lays out buttons of a known total width centred in the available space.
pub fn centered_row<R>(
    ui: &mut egui::Ui,
    total_width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - total_width) / 2.0).max(0.0));
        add(ui)
    })
    .inner
}

/// Icons from Font Awesome Free (solid), in `assets/icons.ttf`. That file
/// holds only these glyphs; `assets/subset_icons.py` rebuilds it when one is
/// added. See AGENTS.md.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// folder-open
    Folder,
    /// pen
    Pencil,
    /// wrench: fixes in the right-click menu.
    Wrench,
    /// power-off: turning a mod on or off.
    Power,
    /// trash-can
    Trash,
    /// filter: the Filter button.
    Funnel,
    /// plus
    Plus,
    /// circle-notch, turned by [`spinner`].
    Spinner,
    /// check
    Check,
}

impl Icon {
    #[cfg(test)]
    pub const ALL: [Icon; 9] = [
        Icon::Folder,
        Icon::Pencil,
        Icon::Wrench,
        Icon::Power,
        Icon::Trash,
        Icon::Funnel,
        Icon::Plus,
        Icon::Spinner,
        Icon::Check,
    ];

    /// Its character in the icon font.
    pub fn glyph(self) -> char {
        match self {
            Icon::Folder => '\u{f07c}',
            Icon::Pencil => '\u{f304}',
            Icon::Wrench => '\u{f0ad}',
            Icon::Power => '\u{f011}',
            Icon::Trash => '\u{f2ed}',
            Icon::Funnel => '\u{f0b0}',
            Icon::Plus => '+',
            Icon::Spinner => '\u{f1ce}',
            Icon::Check => '\u{f00c}',
        }
    }
}

/// The icon font, from Font Awesome Free.
pub const ICON_FONT: &[u8] = include_bytes!("../../assets/icons.ttf");
const ICON_FAMILY: &str = "icons";

/// The font icons are drawn with, at `size` points.
pub fn icon_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(ICON_FAMILY.into()))
}

/// Adds the icon font to egui's fonts.
fn add_icon_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        ICON_FAMILY.to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(ICON_FONT)),
    );
    fonts
        .families
        .insert(egui::FontFamily::Name(ICON_FAMILY.into()), vec![ICON_FAMILY.to_owned()]);
    ctx.set_fonts(fonts);
}

/// A loading icon that turns, centred on `center`. Keeps the screen redrawing
/// while it shows.
pub fn spinner(ui: &egui::Ui, center: egui::Pos2, size: f32, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(Icon::Spinner.glyph().to_string(), icon_font(size), color);
    let angle = (ui.input(|i| i.time) * std::f64::consts::TAU * 1.2 % std::f64::consts::TAU) as f32;
    // Turns about its own middle.
    let half = galley.size() / 2.0;
    let rotated = egui::emath::Rot2::from_angle(angle) * half;
    let shape = egui::epaint::TextShape::new(center - rotated, galley, color).with_angle(angle);
    ui.painter().add(shape);
    ui.ctx().request_repaint();
}

/// What the Apply button shows.
pub enum ApplyState {
    /// Changes to apply.
    Ready,
    /// Nothing new to apply; the hover text says what's in TF2.
    Done(String),
    /// Can't apply, and why ("Close TF2 to apply").
    Blocked(&'static str),
    /// Work is running: what the button says, and the whole description.
    Busy(&'static str, String),
}

/// The sidebar's Apply button, the full width of the sidebar. It says when
/// TF2 is up to date or why it can't apply, and turns a loading icon on its
/// right while work runs.
pub fn apply_button(ui: &mut egui::Ui, state: &ApplyState) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 38.0);
    let enabled = matches!(state, ApplyState::Ready);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let response = match state {
        ApplyState::Ready => response
            .on_hover_text("Build the mods that are on into one VPK in tf/custom")
            .on_hover_cursor(egui::CursorIcon::PointingHand),
        ApplyState::Done(what) => response.on_hover_text(format!(
            "{what}. Nothing new to apply since the last Apply."
        )),
        ApplyState::Blocked(_) => response,
        ApplyState::Busy(_, what) => response.on_hover_text(what.as_str()),
    };
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let hovered = response.hovered() && enabled;
    let (fill, stroke, text_color) = match state {
        ApplyState::Ready if hovered => (
            Color32::from_rgb(0x2E, 0xBA, 0xFF),
            Stroke::NONE,
            Color32::BLACK,
        ),
        ApplyState::Ready => (ACCENT, Stroke::NONE, Color32::BLACK),
        ApplyState::Busy(..) => (
            ACCENT.gamma_multiply(0.22),
            Stroke::new(1.0, ACCENT.gamma_multiply(0.6)),
            TEXT,
        ),
        ApplyState::Done(_) | ApplyState::Blocked(_) => {
            (CARD, Stroke::new(1.0, BORDER), TEXT_WEAK)
        }
    };
    let painter = ui.painter();
    painter.rect(rect, 7.0, fill, stroke, StrokeKind::Inside);
    let label = match state {
        ApplyState::Ready => "Apply",
        ApplyState::Done(_) => "Up to date",
        ApplyState::Blocked(why) => why,
        ApplyState::Busy(button, _) => button,
    };
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(15.0),
        text_color,
    );
    let icon_at = egui::pos2(rect.right() - 19.0, rect.center().y);
    match state {
        ApplyState::Busy(..) => spinner(ui, icon_at, 15.0, ACCENT),
        ApplyState::Done(_) => paint_icon(
            painter,
            Icon::Check,
            egui::Rect::from_center_size(icon_at, Vec2::splat(13.0)),
            Color32::from_rgb(0x6C, 0xC9, 0x7E),
        ),
        _ => {}
    }
    response
}

/// A row in a menu: an icon, a label, and a highlight on hover, the full
/// width of the menu. `color` tints both, for things like a red "Are you sure?".
pub fn menu_item(
    ui: &mut egui::Ui,
    icon: Icon,
    text: &str,
    color: Option<Color32>,
) -> egui::Response {
    let width = ui.available_width().max(160.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 30.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        if response.hovered() && enabled {
            ui.painter().rect_filled(rect, 5.0, CARD_HOVER);
        }
        let color = match color {
            _ if !enabled => TEXT_WEAK.gamma_multiply(0.6),
            Some(color) => color,
            None if response.hovered() => TEXT,
            None => Color32::from_rgb(0xC9, 0xCD, 0xD4),
        };
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 17.0, rect.center().y),
            Vec2::splat(14.0),
        );
        paint_icon(ui.painter(), icon, icon_rect, color);
        ui.painter().text(
            egui::pos2(rect.left() + 34.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(14.0),
            color,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small grey heading over a group of menu rows.
pub fn menu_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(text).color(TEXT_WEAK).size(11.5).strong());
    });
}

/// A thin line between groups of menu rows.
pub fn menu_separator(ui: &mut egui::Ui) {
    ui.add_space(3.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, BORDER));
    ui.add_space(3.0);
}

/// A coloured chip that turns on and off, with a count after its label.
pub fn toggle_chip(ui: &mut egui::Ui, text: &str, count: usize, color: Color32, on: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.0);
    let label = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), color);
    let number = ui.painter().layout_no_wrap(count.to_string(), font, color.gamma_multiply(0.7));
    let size = Vec2::new(label.size().x + number.size().x + 26.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (fill, stroke) = match (on, response.hovered()) {
            (true, _) => (color.gamma_multiply(0.28), color.gamma_multiply(0.95)),
            (false, true) => (color.gamma_multiply(0.14), color.gamma_multiply(0.6)),
            (false, false) => (color.gamma_multiply(0.06), color.gamma_multiply(0.3)),
        };
        ui.painter().rect(rect, 13.0, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
        let y = rect.center().y;
        let label_pos = egui::pos2(rect.left() + 11.0, y - label.size().y / 2.0);
        let number_pos = egui::pos2(label_pos.x + label.size().x + 5.0, y - number.size().y / 2.0);
        ui.painter().galley(label_pos, label, color);
        ui.painter().galley(number_pos, number, color);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A button with an icon and an optional label, styled like other buttons.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, label: Option<&str>) -> egui::Response {
    let pad = ui.spacing().button_padding;
    let icon_size = Vec2::new(14.0, 14.0);
    let galley = label.map(|text| {
        egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        )
    });
    let text_width = galley.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let size = Vec2::new(
        pad.x * 2.0 + icon_size.x + text_width,
        ui.spacing().interact_size.y,
    );
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            StrokeKind::Inside,
        );
        let color = visuals.text_color();
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + pad.x, rect.center().y - icon_size.y / 2.0),
            icon_size,
        );
        paint_icon(ui.painter(), icon, icon_rect, color);
        if let Some(galley) = galley {
            let pos = egui::pos2(
                icon_rect.right() + 6.0,
                rect.center().y - galley.size().y / 2.0,
            );
            ui.painter().galley(pos, galley, color);
        }
    }
    response
}

/// Draws an icon centred in `r`, sized to fit it.
pub fn paint_icon(painter: &egui::Painter, icon: Icon, r: egui::Rect, color: Color32) {
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        icon.glyph(),
        icon_font(r.height().min(r.width()) * 0.92),
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every icon has its glyph in the bundled subset of Font Awesome. When
    /// one is missing, run `assets/subset_icons.py` with it added.
    #[test]
    fn the_icon_font_has_every_icon() {
        let ctx = egui::Context::default();
        add_icon_font(&ctx);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.fonts_mut(|fonts| {
                for icon in Icon::ALL {
                    assert!(
                        fonts.has_glyph(&icon_font(14.0), icon.glyph()),
                        "{icon:?} isn't in assets/icons.ttf"
                    );
                }
            });
        });
        // Nothing draws these, so egui wants them dropped on purpose.
        output.textures_delta.clear();
    }
}
