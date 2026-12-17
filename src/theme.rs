//! Colours, spacing and the few widgets the window is built from.

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Margin, Response, RichText, Sense, Stroke, TextStyle, Ui, Vec2,
};

pub const BG: Color32 = Color32::from_rgb(0x0f, 0x11, 0x16);
pub const BAR: Color32 = Color32::from_rgb(0x14, 0x17, 0x1e);
pub const CARD: Color32 = Color32::from_rgb(0x19, 0x1d, 0x26);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x20, 0x25, 0x31);
pub const CONTROL: Color32 = Color32::from_rgb(0x24, 0x29, 0x36);
pub const CONTROL_HOVER: Color32 = Color32::from_rgb(0x2e, 0x35, 0x45);
pub const LINE: Color32 = Color32::from_rgb(0x28, 0x2e, 0x3b);
pub const TEXT: Color32 = Color32::from_rgb(0xd9, 0xdd, 0xe7);
pub const STRONG: Color32 = Color32::from_rgb(0xf4, 0xf6, 0xfb);
pub const MUTED: Color32 = Color32::from_rgb(0x8c, 0x94, 0xa8);
pub const ACCENT: Color32 = Color32::from_rgb(0x5b, 0x7c, 0xfa);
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
        v.extreme_bg_color = Color32::from_rgb(0x0b, 0x0d, 0x11);
        v.faint_bg_color = CARD;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.hyperlink_color = ACCENT;
        v.slider_trailing_fill = true;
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
        w.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
    });
}

/// A rounded block that groups related things.
pub fn card() -> Frame {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).corner_radius(RADIUS).inner_margin(Margin::symmetric(16, 12))
}

/// The bar background tinted towards `color`, for banners.
pub fn banner(color: Color32) -> Frame {
    Frame::new().fill(BAR.lerp_to_gamma(color, 0.22)).inner_margin(Margin::symmetric(16, 10))
}

pub fn bar() -> Frame {
    Frame::new().fill(BAR).inner_margin(Margin::symmetric(16, 10))
}

/// A heading followed by a full-width card.
pub fn section(ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title.to_uppercase()).small().strong().color(MUTED));
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
    });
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
/// Narrow windows put the control underneath instead.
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

/// An on/off switch.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(40.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *on, ""));
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let off = if response.hovered() { CONTROL_HOVER } else { CONTROL };
    ui.painter().rect_filled(rect, 11.0, off.lerp_to_gamma(ACCENT, t));
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 8.0, Color32::WHITE);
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

/// Side-by-side choices where one is selected.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) {
    Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(10).inner_margin(3).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for &(option, label) in options {
                let selected = *value == option;
                let color = if selected { Color32::WHITE } else { MUTED };
                let button = egui::Button::new(RichText::new(label).color(color))
                    .fill(if selected { ACCENT } else { Color32::TRANSPARENT })
                    .stroke(Stroke::NONE);
                if ui.add(button).clicked() {
                    *value = option;
                }
            }
        });
    });
}

/// The main action of a screen.
pub fn primary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE)).fill(ACCENT).stroke(Stroke::NONE)
}

/// An entry in a sidebar list, with an optional count on the right.
pub fn nav_item(ui: &mut Ui, selected: bool, label: &str, count: Option<usize>) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let fill = match (selected, response.hovered()) {
        (true, _) => ACCENT.gamma_multiply(0.22),
        (false, true) => CARD_HOVER,
        _ => Color32::TRANSPARENT,
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, fill);
    if selected {
        let mark = egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 8.0), Vec2::new(3.0, 16.0));
        painter.rect_filled(mark, 2.0, ACCENT);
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

/// A small coloured label, e.g. the state of a check.
pub fn pill(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new().fill(color.gamma_multiply(0.16)).corner_radius(20).inner_margin(Margin::symmetric(9, 2)).show(
        ui,
        |ui| {
            ui.label(RichText::new(text).small().strong().color(color));
        },
    );
}
