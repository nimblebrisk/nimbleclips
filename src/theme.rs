//! Colours, spacing and neon-styled widgets.
//! The accent colour is personalised per user and stored in the egui context so
//! every widget can read it; `set_theme` installs it from the saved config.

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, TextStyle, Ui,
    Vec2,
};
use egui::epaint::PathShape;
use std::f32::consts::TAU;

/// Default neon accent: electric blue.
pub const DEFAULT_ACCENT: Color32 = Color32::from_rgb(0x5b, 0x7c, 0xfa);
/// Kept so existing call sites keep compiling; equals the default accent.
pub const ACCENT: Color32 = DEFAULT_ACCENT;

/// Key for the accent colour stored in egui context memory.
#[allow(deprecated)]
fn theme_id() -> egui::Id {
    egui::Id::new("nimbleclips_theme")
}

/// User's personal neon accent. Lives in egui context memory.
#[derive(Clone, Copy)]
pub struct Theme {
    pub accent: Color32,
}

impl Theme {
    pub fn default() -> Self {
        Self { accent: DEFAULT_ACCENT }
    }
}

/// Remember the user's accent colour in the egui context.
pub fn set_theme(ctx: &egui::Context, theme: Theme) {
    ctx.data_mut(|d| d.insert_persisted(theme_id(), theme));
}

/// The current neon accent colour.
pub fn accent(ui: &Ui) -> Color32 {
    ui.ctx().data_mut(|d| d.get_persisted::<Theme>(theme_id())).map(|t| t.accent).unwrap_or(DEFAULT_ACCENT)
}

/// HSV -> RGB, with full saturation for glowing neon colours.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> Color32 {
    let h = h.rem_euclid(360.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let byte = |t: f32| ((t + m) * 255.0).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(byte(r), byte(g), byte(b))
}

/// Hue/sat/value/alpha of a colour.
fn hsva_of(color: Color32) -> (f32, f32, f32, f32) {
    let r = color[0] as f32 / 255.0;
    let g = color[1] as f32 / 255.0;
    let b = color[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let v = max;
    let s = if max == 0.0 { 0.0 } else { (max - min) / max };
    let h = if max == min {
        0.0
    } else if max == r {
        60.0 * ((g - b) / (max - min)).rem_euclid(6.0)
    } else if max == g {
        60.0 * (2.0 + (b - r) / (max - min))
    } else {
        60.0 * (4.0 + (r - g) / (max - min))
    };
    (h.rem_euclid(360.0), s, v, color[3] as f32 / 255.0)
}

/// Base palette: very dark so neon colours pop.
pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0c, 0x12);
pub const BAR: Color32 = Color32::from_rgb(0x12, 0x14, 0x1e);
pub const CARD: Color32 = Color32::from_rgb(0x18, 0x1a, 0x26);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x22, 0x26, 0x36);
pub const CONTROL: Color32 = Color32::from_rgb(0x20, 0x24, 0x34);
pub const CONTROL_HOVER: Color32 = Color32::from_rgb(0x2e, 0x34, 0x48);
pub const LINE: Color32 = Color32::from_rgb(0x2c, 0x32, 0x46);
pub const TEXT: Color32 = Color32::from_rgb(0xe2, 0xe6, 0xf0);
pub const STRONG: Color32 = Color32::from_rgb(0xf4, 0xf6, 0xfb);
pub const MUTED: Color32 = Color32::from_rgb(0x8c, 0x94, 0xa8);
pub const RED: Color32 = Color32::from_rgb(0xf0, 0x5d, 0x66);
pub const GREEN: Color32 = Color32::from_rgb(0x3f, 0xc0, 0x7f);
pub const YELLOW: Color32 = Color32::from_rgb(0xf2, 0xb8, 0x45);

pub const RADIUS: u8 = 10;

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        for (style, size) in
            [(TextStyle::Small, 11.5), (TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Heading, 20.0)]
        {
            s.text_styles.insert(style, FontId::proportional(size));
        }
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.combo_width = 120.0;
        s.spacing.icon_width = 18.0;

        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.extreme_bg_color = Color32::from_rgb(0x07, 0x08, 0x0c);
        v.faint_bg_color = CARD;
        v.selection.bg_fill = DEFAULT_ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.hyperlink_color = DEFAULT_ACCENT;
        v.menu_corner_radius = CornerRadius::same(RADIUS);
        v.window_corner_radius = CornerRadius::same(RADIUS);

        let w = &mut v.widgets;
        for (state, fill, text) in [
            (&mut w.noninteractive, CARD, TEXT),
            (&mut w.inactive, CONTROL, TEXT),
            (&mut w.hovered, CONTROL_HOVER, STRONG),
            (&mut w.active, CONTROL_HOVER, STRONG),
            (&mut w.open, CONTROL_HOVER, STRONG),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.fg_stroke = Stroke::new(1.0, text);
            state.bg_stroke = Stroke::new(1.0, LINE);
            state.corner_radius = CornerRadius::same(8);
            state.expansion = 0.0;
        }
        w.hovered.bg_stroke = Stroke::new(1.0, DEFAULT_ACCENT.gamma_multiply(0.6));
    });
}

/// Draw a soft neon glow around `inner` that stays inside `inner`'s bounds: the glow
/// expands outward from `inner`, so the caller must give `inner` padding inside its
/// clip rect (e.g. shrink the widget rect before passing it).
pub fn neon_glow(painter: &egui::Painter, inner: Rect, color: Color32, spread: f32) {
    let mut alpha = 110u8;
    let mut width = 1.0f32;
    let mut r = inner;
    for _ in 0..4 {
        r = r.expand(spread * 0.35);
        let glow = Color32::from_rgba_unmultiplied(color[0], color[1], color[2], alpha);
        painter.rect_stroke(r, RADIUS as f32, Stroke::new(width, glow), egui::StrokeKind::Inside);
        alpha = (alpha as f32 * 0.4) as u8;
        width += 1.5;
    }
}

/// A rounded block that groups related things.
pub fn card() -> Frame {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).corner_radius(RADIUS).inner_margin(Margin::symmetric(16, 12))
}

/// The bar background tinted towards `color`, for banners.
pub fn banner(color: Color32) -> Frame {
    Frame::new().fill(color).inner_margin(Margin::symmetric(16, 10))
}

/// The dim bar background.
pub fn bar() -> Frame {
    Frame::new().fill(BAR).inner_margin(Margin::symmetric(16, 10))
}

/// A heading followed by a full-width neon card that glows with the accent.
pub fn section(ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title.to_uppercase()).small().strong().color(MUTED));
    let card_response = card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
    });
    let glow = card_response.response.rect.shrink(6.0);
    neon_glow(ui.painter(), glow, accent(ui), 3.0);
    ui.add_space(6.0);
}

fn labels(ui: &mut Ui, title: &str, hint: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(title).color(STRONG));
        if !hint.is_empty() {
            ui.label(RichText::new(hint).small().color(MUTED));
        }
    });
}

/// One setting: name and explanation on the left, its control on the right.
pub fn row(ui: &mut Ui, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    const LABEL_W: f32 = 250.0;
    if ui.available_width() < 620.0 {
        labels(ui, title, hint);
        ui.horizontal_wrapped(control);
    } else {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(Vec2::new(LABEL_W, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(LABEL_W);
                labels(ui, title, hint);
            });
            ui.add_space(12.0);
            ui.horizontal_wrapped(control);
        });
    }
}

pub fn divider(ui: &mut Ui) {
    ui.add_space(2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, LINE);
    ui.add_space(2.0);
}

/// An on/off switch that glows with the accent when on.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    // Outer rect has padding so the neon glow stays inside this widget's clip rect.
    let (outer, mut response) = ui.allocate_exact_size(Vec2::new(56.0, 32.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *on, ""));
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let color = accent(ui);
    let off = if response.hovered() { CONTROL_HOVER } else { CONTROL };
    let fill = off.lerp_to_gamma(color, t);
    let pill_rect = Rect::from_center_size(outer.center(), Vec2::new(44.0, 24.0));
    ui.painter().rect_filled(pill_rect, 12.0, fill);
    if *on {
        neon_glow(ui.painter(), outer.shrink(9.0), color, 6.0);
    }
    let x = egui::lerp((pill_rect.left() + 12.0)..=(pill_rect.right() - 12.0), t);
    ui.painter().circle_filled(egui::pos2(x, pill_rect.center().y), 9.0, Color32::WHITE);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A setting that is simply on or off.
pub fn switch_row(ui: &mut Ui, title: &str, hint: &str, on: &mut bool) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            switch(ui, on);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| labels(ui, title, hint));
        });
    });
}

/// Side-by-side choices where the selected one glows with the accent.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    let color = accent(ui);
    Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(10).inner_margin(3).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for &(option, label) in options {
                let selected = *value == option;
                let text_color = if selected { Color32::WHITE } else { MUTED };
                let fill = if selected { color } else { Color32::TRANSPARENT };
                let button = egui::Button::new(RichText::new(label).color(text_color)).fill(fill).stroke(if selected {
                    Stroke::new(1.0, color)
                } else {
                    Stroke::NONE
                });
                if ui.add(button).clicked() {
                    *value = option;
                }
            }
        });
    });
}

/// The main action of a screen: a neon button in the accent colour.
pub fn primary(ui: &Ui, text: impl Into<String>) -> egui::Button<'static> {
    let color = accent(ui);
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE)).fill(color).stroke(Stroke::NONE)
}

/// An entry in a sidebar list, with an optional count on the right.
pub fn nav_item(ui: &mut Ui, selected: bool, label: &str, count: Option<usize>) -> Response {
    let color = accent(ui);
    // Extra height so the neon glow stays inside this item's clip rect instead of
    // being cut off at the edges or bleeding into neighbouring rows.
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
    let fill = match (selected, response.hovered()) {
        (true, _) => color.gamma_multiply(0.18),
        (false, true) => CARD_HOVER,
        _ => Color32::TRANSPARENT,
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, fill);
    if selected {
        neon_glow(&painter, rect.shrink(8.0), color, 5.0);
        let mark = egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 10.0), Vec2::new(3.0, 14.0));
        painter.rect_filled(mark, 2.0, color);
    }
    let mut right = rect.right() - 10.0;
    if let Some(n) = count {
        let used = painter.text(
            egui::pos2(right, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            n,
            FontId::proportional(12.0),
            MUTED,
        );
        right = used.left() - 8.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        label.to_string(),
        FontId::proportional(14.0),
        if selected { STRONG } else { TEXT },
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(right - rect.left() - 12.0);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    painter.galley(egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0), galley, TEXT);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small coloured pill, e.g. the state of a check.
pub fn pill(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new().fill(color.gamma_multiply(0.16)).corner_radius(20).inner_margin(Margin::symmetric(9, 2)).show(
        ui,
        |ui| {
            ui.label(RichText::new(text).small().strong().color(color));
        },
    );
}

/// Hue/saturation/value colour wheel. Picking a colour updates `color` in place.
pub fn color_wheel(ui: &mut Ui, color: &mut Color32) -> Response {
    let (mut hue, _s, mut value, _a) = hsva_of(*color);

    // Readouts and brightness slider at the top.
    ui.add_space(4.0);
    ui.label(RichText::new(format!("Hue {:.0}°  Brightness {:.0}%", hue, value * 100.0)).small().color(MUTED));
    ui.add_space(2.0);
    ui.label(RichText::new(format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])).monospace().color(STRONG));
    ui.add_space(6.0);

    // Brightness slider.
    ui.add(egui::Slider::new(&mut value, 0.35..=1.0).text("Brightness"));
    *color = hsv_to_rgb(hue, 1.0, value);

    ui.add_space(8.0);

    // Wheel below the controls.
    let desired = Vec2::new(210.0, 185.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let wheel = rect.shrink(10.0);
    let center = wheel.center();
    let outer = wheel.width() * 0.44;
    let inner = outer * 0.52;

    // Sectors of the hue wheel.
    let sectors = 96;
    for i in 0..sectors {
        let a1 = i as f32 / sectors as f32 * TAU;
        let a2 = ((i + 1) as f32 / sectors as f32) * TAU;
        let fill = hsv_to_rgb(a1 / TAU * 360.0, 1.0, 1.0);
        let points = vec![
            center,
            Pos2::new(center.x + a1.cos() * outer, center.y + a1.sin() * outer),
            Pos2::new(center.x + a2.cos() * outer, center.y + a2.sin() * outer),
        ];
        painter.add(egui::epaint::Shape::Path(PathShape {
            points,
            closed: true,
            fill,
            stroke: Stroke::new(0.0, Color32::TRANSPARENT).into(),
        }));
    }
    // Inner circle turns the disc into a ring; painted with the current colour.
    painter.circle_filled(center, inner, *color);

    // Interaction: drag on the wheel to pick hue.
    if let Some(pos) = response.interact_pointer_pos() {
        let offset = pos - center;
        let dist = offset.length();
        if dist > inner && dist <= outer {
            let h = offset.y.atan2(offset.x).to_degrees().rem_euclid(360.0);
            hue = h;
            *color = hsv_to_rgb(hue, 1.0, value);
        }
        if response.dragged() {
            ui.ctx().request_repaint();
        }
    }

    response
}
