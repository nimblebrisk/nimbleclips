//! Colours, spacing and shared widgets.
//! The accent colour is personalised per user and stored in the egui context so
//! every widget can read it; `set_theme` installs it from the saved config.

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, Response, RichText, Sense, Stroke, TextStyle, Ui,
    Vec2,
};
use egui::epaint::PathShape;
use std::{borrow::Cow, f32::consts::TAU, sync::OnceLock};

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
pub const BG: Color32 = Color32::from_rgb(0x0a, 0x0e, 0x17);
pub const BAR: Color32 = Color32::from_rgb(0x0e, 0x15, 0x22);
pub const CARD: Color32 = Color32::from_rgb(0x13, 0x1b, 0x2a);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x1c, 0x2a, 0x3f);
pub const CONTROL: Color32 = Color32::from_rgb(0x18, 0x23, 0x36);
pub const CONTROL_HOVER: Color32 = Color32::from_rgb(0x25, 0x35, 0x4e);
pub const LINE: Color32 = Color32::from_rgb(0x2c, 0x3b, 0x52);
pub const TEXT: Color32 = Color32::from_rgb(0xe2, 0xe6, 0xf0);
pub const STRONG: Color32 = Color32::from_rgb(0xf4, 0xf6, 0xfb);
pub const MUTED: Color32 = Color32::from_rgb(0x9d, 0xab, 0xc2);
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
    Frame::new()
        .fill(BAR.lerp_to_gamma(color, 0.09))
        .stroke(Stroke::new(1.0, BAR.lerp_to_gamma(color, 0.34)))
        .inner_margin(Margin::symmetric(16, 8))
}

/// The dim bar background.
pub fn bar() -> Frame {
    Frame::new().fill(BAR).inner_margin(Margin::symmetric(16, 10))
}

/// The strip behind the brand and top-level navigation.
pub fn masthead(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let backdrop = ui.painter().add(egui::Shape::Noop);
    let output = ui.horizontal(|ui| {
        ui.set_min_width(ui.available_width());
        contents(ui);
    });
    let rect = output.response.rect;
    let painter = ui.painter_at(rect);
    let tint = accent(ui);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), BAR.lerp_to_gamma(tint, 0.15));
    mesh.colored_vertex(rect.right_top(), BAR.lerp_to_gamma(tint, 0.05));
    mesh.colored_vertex(rect.right_bottom(), BAR);
    mesh.colored_vertex(rect.left_bottom(), BAR.lerp_to_gamma(tint, 0.045));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().set(backdrop, mesh);
    if rect.width() >= 820.0 {
        // These traces occupy the reserved space to the right of the tabs.
        let end = rect.right_top() + Vec2::new(-2.0, 12.0);
        for (offset, length, mix) in [(0.0, 116.0, 0.7), (6.0, 89.0, 0.47), (12.0, 57.0, 0.3)] {
            let right = end + Vec2::new(0.0, offset);
            let bevel = right - Vec2::new(length - 10.0, 0.0);
            let points = vec![bevel - Vec2::new(9.0, -9.0), bevel, right];
            painter.add(PathShape::line(points, Stroke::new(1.0, LINE.lerp_to_gamma(tint, mix))));
        }
    }
}

/// A heading and a bordered panel with an accent at its leading edge.
pub fn section(ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong().color(TEXT));
    let response = card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
    });
    let rect = response.response.rect;
    let bar = Rect::from_min_size(rect.min + Vec2::new(10.0, 1.0), Vec2::new(34.0, 2.0));
    ui.painter().rect_filled(bar, 1, accent(ui).lerp_to_gamma(STRONG, 0.2));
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

/// Side-by-side choices that wrap with the available width.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for &(option, label) in options {
            if ui.add(MenuButton::new(label).selected(*value == option)).clicked() {
                *value = option;
            }
        }
    });
}

pub fn primary(text: impl Into<Cow<'static, str>>) -> MenuButton<'static> {
    MenuButton::new(text).primary()
}

pub fn nav_item(ui: &mut Ui, selected: bool, label: &str, count: Option<usize>) -> Response {
    ui.add(MenuButton::new(label).selected(selected).row(ui.available_width(), count))
}

#[derive(Clone, Copy)]
pub enum Icon {
    Brand,
    Library,
    Settings,
    Log,
}

impl Icon {
    pub fn paint(self, painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
        let origin = center - Vec2::splat(size / 2.0);
        let point = |x, y| origin + Vec2::new(x * size, y * size);
        let stroke = Stroke::new(1.4, color);
        let line = |a, b| painter.line_segment([a, b], stroke);
        let path = |points: &[(f32, f32)]| {
            painter.add(PathShape::line(points.iter().map(|&(x, y)| point(x, y)).collect(), stroke));
        };
        match self {
            Self::Brand => {
                path(&[(0.36, 0.10), (0.10, 0.10), (0.10, 0.36)]);
                path(&[(0.64, 0.10), (0.90, 0.10), (0.90, 0.36)]);
                path(&[(0.90, 0.64), (0.90, 0.90), (0.64, 0.90)]);
                path(&[(0.36, 0.90), (0.10, 0.90), (0.10, 0.64)]);
                path(&[(0.39, 0.31), (0.69, 0.50), (0.39, 0.69), (0.39, 0.31)]);
            }
            Self::Library => {
                for y in [0.13, 0.57] {
                    for x in [0.13, 0.57] {
                        let rect = Rect::from_min_max(point(x, y), point(x + 0.30, y + 0.30));
                        painter.rect_stroke(rect, 1, stroke, egui::StrokeKind::Inside);
                    }
                }
            }
            Self::Settings => {
                for (y, x) in [(0.20, 0.39), (0.50, 0.65), (0.80, 0.47)] {
                    line(point(0.09, y), point(0.91, y));
                    painter.circle_filled(point(x, y), 2.1, color);
                }
            }
            Self::Log => {
                for (y, end) in [(0.22, 0.90), (0.50, 0.73), (0.78, 0.83)] {
                    line(point(0.11, y), point(0.19, y));
                    line(point(0.35, y), point(end, y));
                }
            }
        }
    }
}

/// A native egui button with a bevel and a highlight that follows the pointer.
pub struct MenuButton<'a> {
    label: Cow<'a, str>,
    icon: Option<Icon>,
    count: Option<usize>,
    min_size: Vec2,
    padding: f32,
    width: Option<f32>,
    row: bool,
    selected: Option<bool>,
    tone: Option<Color32>,
    primary: bool,
}

impl<'a> MenuButton<'a> {
    pub fn new(label: impl Into<Cow<'a, str>>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            count: None,
            min_size: Vec2::new(0.0, 32.0),
            padding: 12.0,
            width: None,
            row: false,
            selected: None,
            tone: None,
            primary: false,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    pub fn tone(mut self, color: Color32) -> Self {
        self.tone = Some(color);
        self
    }

    pub fn min_size(mut self, size: Vec2) -> Self {
        self.min_size = size.max(self.min_size);
        self
    }

    pub fn compact(mut self) -> Self {
        self.padding = 5.0;
        self.min_size.y = 28.0;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    fn row(mut self, width: f32, count: Option<usize>) -> Self {
        self.row = true;
        self.count = count;
        self.width(width).min_size(Vec2::new(0.0, 34.0))
    }
}

impl egui::Widget for MenuButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let label = self.label.as_ref();
        let selected = self.selected == Some(true);
        let tint = self.tone.unwrap_or_else(|| accent(ui));
        let enabled = ui.is_enabled();
        let contrast = tint.lerp_to_gamma(STRONG, 0.42);
        let text = if self.primary || selected { STRONG } else { self.tone.map_or(TEXT, |_| contrast) };
        let font = FontId::proportional(13.5);
        let count = self.count.map(|n| ui.painter().layout_no_wrap(n.to_string(), FontId::monospace(11.0), MUTED));
        let before = 12.0
            + if self.icon.is_some() {
                23.0
            } else if self.row {
                3.0
            } else {
                0.0
            };
        let after = self.padding + count.as_ref().map_or(0.0, |g| g.size().x + 10.0);
        let available = ui.available_width();
        let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, text);
        // In a wrapping row, the next line gives an ordinary button its natural width.
        // Fixed-width rows and tabs stay in their column.
        let max_width =
            self.width.unwrap_or_else(|| ui.max_rect().width()).min(if self.row { available } else { f32::INFINITY });
        job.wrap = egui::text::TextWrapping::truncate_at_width((max_width - before - after).max(0.0));
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let width = self.width.unwrap_or(galley.size().x + before + after).max(self.min_size.x).min(max_width);
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, self.min_size.y), Sense::click());
        response.widget_info(|| match self.selected {
            Some(selected) => egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label),
            None => egui::WidgetInfo::labeled(egui::Role::Button, enabled, label),
        });
        if ui.is_rect_visible(rect) && rect.width() >= 2.0 {
            let painter = ui.painter_at(rect);
            let face = rect.shrink(0.8);
            let bevel = 8.0_f32.min(face.width() / 2.0);
            let corners = [
                face.left_top(),
                face.right_top() - Vec2::new(bevel, 0.0),
                face.right_top() + Vec2::new(0.0, bevel),
                face.right_bottom(),
                face.left_bottom(),
            ];
            let pressed = response.is_pointer_button_down_on();
            let active = enabled && (self.primary || selected || pressed);
            let focus = response.has_focus();
            let fill = if self.row && !active { BAR } else { CONTROL };
            let fill = fill.lerp_to_gamma(
                tint,
                if pressed {
                    0.38
                } else if active {
                    0.24
                } else {
                    0.0
                },
            );
            let edge = if focus {
                STRONG
            } else if active {
                LINE.lerp_to_gamma(contrast, 0.55)
            } else if self.row && !response.hovered() {
                fill
            } else {
                LINE
            };
            painter.add(PathShape::convex_polygon(corners.to_vec(), fill, Stroke::new(1.0, edge)));
            if let Some(pointer) = response.hover_pos() {
                paint_highlight(&painter, face, &corners, pointer, fill, contrast);
            }
            if selected {
                let indicator = Rect::from_min_size(face.left_center() + Vec2::new(2.0, -7.0), Vec2::new(2.0, 14.0));
                painter.rect_filled(indicator, 1, contrast);
            }
            let x = if self.row {
                rect.left() + before
            } else {
                rect.center().x - galley.size().x / 2.0 + (before - after) / 2.0
            };
            if let Some(icon) = self.icon {
                icon.paint(&painter, egui::pos2(x - 13.0, rect.center().y), 15.0, contrast);
            }
            let y = rect.center().y - galley.size().y / 2.0;
            painter.galley(egui::pos2(x, y), galley, text);
            if let Some(count) = count {
                let pos = rect.right_center() - Vec2::new(10.0 + count.size().x, count.size().y / 2.0);
                painter.galley(pos, count, MUTED);
            }
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

/// Only a hovered button builds this small mesh. All vertices stay within the
/// beveled outline, including when the pointer approaches an edge or corner.
fn paint_highlight(
    painter: &egui::Painter,
    face: Rect,
    corners: &[Pos2; 5],
    pointer: Pos2,
    fill: Color32,
    tint: Color32,
) {
    let hot = face.clamp(pointer);
    let hot = hot.lerp(face.center(), 0.08);
    // Project points in the clipped corner back onto the bevel.
    let diagonal = corners[2].x - corners[1].x;
    let cut = (hot.x - corners[1].x - (hot.y - face.top())).clamp(0.0, diagonal);
    let hot = hot + Vec2::new(-cut, cut) * 0.5;
    let mut mesh =
        egui::Mesh { vertices: Vec::with_capacity(11), indices: Vec::with_capacity(45), ..Default::default() };
    mesh.colored_vertex(hot, fill.lerp_to_gamma(tint, 0.54));
    let glow = fill.lerp_to_gamma(tint, 0.28);
    for &corner in corners {
        mesh.colored_vertex(hot.lerp(corner, 0.36), glow);
    }
    for &corner in corners {
        mesh.colored_vertex(corner, fill);
    }
    for i in 0..5 {
        let a = i + 1;
        let b = (i + 1) % 5 + 1;
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 5, b + 5);
        mesh.add_triangle(a, b + 5, b);
    }
    painter.add(mesh);
    let left = (hot.x - 13.0).max(face.left() + 2.0);
    let right = (hot.x + 13.0).min(face.right() - 2.0);
    if right > left {
        painter.line_segment(
            [egui::pos2(left, face.bottom() - 1.0), egui::pos2(right, face.bottom() - 1.0)],
            Stroke::new(1.0, tint),
        );
    }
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

/// Hue and brightness picker for the accent. Opening the picker leaves the saved
/// colour intact, including its saturation.
pub fn color_wheel(ui: &mut Ui, color: &mut Color32) {
    let (mut hue, mut saturation, mut value, _) = hsva_of(*color);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])).monospace().color(STRONG));
        ui.label(RichText::new(format!("Hue {:.0}° · Brightness {:.0}%", hue, value * 100.0)).small().color(MUTED));
    });
    let width = ui.available_width();
    let mut brightness_changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = (width - 88.0).clamp(36.0, 132.0);
        brightness_changed = ui
            .add(
                egui::Slider::new(&mut value, 0.35..=1.0)
                    .clamping(egui::SliderClamping::Edits)
                    .text("Brightness")
                    .show_value(false),
            )
            .changed();
    });

    let size = width.clamp(1.0, 176.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click_and_drag());
    let center = rect.center();
    let outer = size * 0.46;
    let inner = outer * 0.56;
    let mut picked = false;
    if let Some(pos) = response.interact_pointer_pos() {
        let offset = pos - center;
        let distance = offset.length();
        if distance > inner && distance <= outer {
            hue = offset.y.atan2(offset.x).to_degrees().rem_euclid(360.0);
            saturation = 1.0;
            value = value.max(0.35);
            picked = true;
        }
    }
    if brightness_changed || picked {
        *color = hsv_to_rgb(hue, saturation, value);
    }
    if !ui.is_rect_visible(rect) {
        return;
    }

    const SECTORS: usize = 96;
    static RING: OnceLock<[(Vec2, Color32); SECTORS]> = OnceLock::new();
    let ring = RING.get_or_init(|| {
        std::array::from_fn(|i| {
            let fraction = i as f32 / SECTORS as f32;
            let (sin, cos) = (fraction * TAU).sin_cos();
            (Vec2::new(cos, sin), hsv_to_rgb(fraction * 360.0, 1.0, 1.0))
        })
    });
    let painter = ui.painter_at(rect);
    let mut mesh = egui::Mesh {
        vertices: Vec::with_capacity(SECTORS * 2),
        indices: Vec::with_capacity(SECTORS * 6),
        ..Default::default()
    };
    for &(dir, tint) in ring {
        mesh.colored_vertex(center + dir * inner, tint);
        mesh.colored_vertex(center + dir * outer, tint);
    }
    for i in 0..SECTORS as u32 {
        let here = i * 2;
        let next = ((i + 1) % SECTORS as u32) * 2;
        mesh.add_triangle(here, here + 1, next);
        mesh.add_triangle(here + 1, next + 1, next);
    }
    painter.add(mesh);
    painter.circle_filled(center, inner * 0.77, *color);
    let (sin, cos) = hue.to_radians().sin_cos();
    let marker = center + Vec2::new(cos, sin) * ((inner + outer) / 2.0);
    painter.circle_stroke(marker, 4.2, Stroke::new(2.0, BAR));
    painter.circle_stroke(marker, 3.2, Stroke::new(1.2, STRONG));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_accent_picker_preserves_the_saved_colour() {
        let ctx = egui::Context::default();
        for saved in [DEFAULT_ACCENT, Color32::from_rgb(22, 39, 67)] {
            let mut color = saved;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| color_wheel(ui, &mut color));
            output.textures_delta.clear();
            assert_eq!(color, saved);
        }
    }

    #[test]
    fn button_highlight_tracks_the_pointer_and_stays_inside() {
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut rect = Rect::NOTHING;
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                rect = ui.add(MenuButton::new("Settings").width(112.0)).rect;
            });
            output.textures_delta.clear();
            (output, rect)
        };
        let (idle, rect) = frame(Vec::new());
        assert!(!idle.shapes.iter().any(|shape| matches!(shape.shape, egui::Shape::Mesh(_))));
        let (left, _) = frame(vec![egui::Event::PointerMoved(rect.left_top() + Vec2::new(12.0, 8.0))]);
        let (right, _) = frame(vec![egui::Event::PointerMoved(rect.right_bottom() - Vec2::new(12.0, 6.0))]);
        let hot = |output: egui::FullOutput| {
            let mesh = output
                .shapes
                .into_iter()
                .find_map(|shape| match shape.shape {
                    egui::Shape::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .expect("hover highlight");
            assert!(mesh.vertices.iter().all(|vertex| rect.contains(vertex.pos)));
            mesh.vertices[0].pos
        };
        let left = hot(left);
        let right = hot(right);
        assert!(left.x < right.x && left.y < right.y);
    }
}
