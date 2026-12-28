use eframe::egui;
use super::{focus_ring, Palette, CONTROL_H};

/// A contemporary styled push button.
pub fn styled_button(ui: &mut egui::Ui, label: &str, pal: &Palette) -> egui::Response {
    let height = CONTROL_H;
    let font = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), egui::Color32::BLACK);
    let width = galley.size().x + 24.0;

    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, height),
        egui::Sense::click(),
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));

    let painter = ui.painter();
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();

    let bg = if pressed {
        pal.button_bg_pressed
    } else if hovered {
        pal.button_bg_hover
    } else {
        pal.button_bg
    };

    let border_c = if hovered { pal.border_hover } else { pal.border };
    let enabled = ui.is_enabled();

    painter.rect_filled(rect, egui::CornerRadius::same(4), if enabled { bg } else { pal.bg_surface });
    painter.rect_stroke(rect, egui::CornerRadius::same(4), egui::Stroke::new(1.0, border_c), egui::StrokeKind::Inside);
    focus_ring(painter, &response, rect, egui::CornerRadius::same(4), pal);

    // The bevel reads as "pressable", so a disabled button goes flat.
    if !pressed && enabled {
        painter.hline(
            rect.shrink2(egui::vec2(2.0, 0.0)).x_range(),
            rect.max.y,
            egui::Stroke::new(1.0, pal.button_shadow),
        );
        painter.hline(
            rect.shrink2(egui::vec2(2.0, 0.0)).x_range(),
            rect.min.y + 1.0,
            egui::Stroke::new(1.0, pal.button_highlight),
        );
    }

    let text_color = if !enabled { pal.text_secondary } else if hovered { pal.accent } else { pal.text_primary };
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, font, text_color);

    response
}

/// A filled, accent-colored button for the single primary action in a context
/// (e.g. Play). It is the one bright control so the eye lands on it first.
pub fn primary_button(ui: &mut egui::Ui, label: &str, pal: &Palette) -> egui::Response {
    let height = CONTROL_H;
    // Semibold "strong" family (installed in main) so the primary action reads
    // with weight, not just color.
    let font = egui::FontId::new(13.0, egui::FontFamily::Name("strong".into()));
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), egui::Color32::BLACK);
    let width = galley.size().x + 28.0;

    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));

    let painter = ui.painter();
    let bg = if !ui.is_enabled() {
        pal.border
    } else if response.is_pointer_button_down_on() {
        pal.accent_dark
    } else if response.hovered() {
        pal.accent_light
    } else {
        pal.accent
    };

    painter.rect_filled(rect, egui::CornerRadius::same(4), bg);
    focus_ring(painter, &response, rect, egui::CornerRadius::same(4), pal);
    // Text sits on the accent fill — use the on-accent color (check_mark doubles
    // as "contrasting mark on accent" across all palettes).
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, font, pal.check_mark);

    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}
