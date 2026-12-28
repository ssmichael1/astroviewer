use eframe::egui;
use super::{Palette, CONTROL_H};

/// Mapping from slider position [0,1] to value and back.
enum SliderMapping {
    Linear,
    Logarithmic,
}

/// Core slider drawing with configurable mapping.
fn slider_core(
    ui: &mut egui::Ui,
    value: &mut f64,
    min: f64,
    max: f64,
    label: &str,
    fmt: &str,
    mapping: &SliderMapping,
    pal: &Palette,
) -> egui::Response {
    let old = *value;

    let mut response = ui.horizontal(|ui| {
        if !label.is_empty() {
            ui.label(label);
        }

        let avail = ui.available_width();
        let desired_width = if fmt == "none" {
            // No value text — fill available width
            avail.max(40.0)
        } else {
            (avail - super::VALUE_W - ui.spacing().item_spacing.x).clamp(40.0, 160.0)
        };
        let handle_r = 5.0;
        let height = CONTROL_H;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(desired_width, height),
            egui::Sense::click_and_drag(),
        );

        let track_left = rect.min.x + handle_r;
        let track_right = rect.max.x - handle_r;
        let track_width = track_right - track_left;

        if response.dragged() || response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let t = ((pos.x - track_left) / track_width).clamp(0.0, 1.0) as f64;
                *value = match mapping {
                    SliderMapping::Linear => min + t * (max - min),
                    SliderMapping::Logarithmic => {
                        let log_min = min.max(1e-10).ln();
                        let log_max = max.ln();
                        (log_min + t * (log_max - log_min)).exp()
                    }
                };
            }
        }

        // Arrow keys nudge the value while hovered or keyboard-focused.
        if response.hovered() || response.has_focus() {
            let step = (max - min) * 0.01; // 1% per keypress
            if ui.input(|i| i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp)) {
                *value = (*value + step).min(max);
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown)) {
                *value = (*value - step).max(min);
            }
        }

        let t = match mapping {
            SliderMapping::Linear => ((*value - min) / (max - min)).clamp(0.0, 1.0) as f32,
            SliderMapping::Logarithmic => {
                let log_min = min.max(1e-10).ln();
                let log_max = max.ln();
                (((*value).max(1e-10).ln() - log_min) / (log_max - log_min)).clamp(0.0, 1.0) as f32
            }
        };

        let painter = ui.painter_at(rect);
        let track_y = rect.center().y;
        let track_h = 3.0;
        let track_rect = egui::Rect::from_min_max(
            egui::pos2(track_left, track_y - track_h / 2.0),
            egui::pos2(track_right, track_y + track_h / 2.0),
        );
        let enabled = ui.is_enabled();
        painter.rect_filled(track_rect, egui::CornerRadius::same(2), pal.slider_track);
        painter.hline(track_rect.x_range(), track_rect.min.y,
            egui::Stroke::new(1.0, pal.slider_track_top));

        let filled_rect = egui::Rect::from_min_max(
            track_rect.min,
            egui::pos2(track_left + t * track_width, track_rect.max.y),
        );
        if filled_rect.width() > 1.0 {
            painter.rect_filled(filled_rect, egui::CornerRadius::same(2), if enabled { pal.accent } else { pal.border });
        }

        let handle_x = track_left + t * track_width;
        let hc = egui::pos2(handle_x, track_y);
        let hovered = response.hovered() || response.dragged() || response.has_focus();

        painter.circle_filled(egui::pos2(hc.x, hc.y + 1.0), handle_r, pal.slider_handle_shadow);
        let hbg = if hovered { pal.slider_handle_hover } else { pal.slider_handle };
        painter.circle_filled(hc, handle_r, hbg);
        let hborder = if response.dragged() { pal.accent_dark }
            else if hovered { pal.accent }
            else { pal.border };
        painter.circle_stroke(hc, handle_r, egui::Stroke::new(1.5, hborder));
        painter.circle_filled(egui::pos2(hc.x - 1.0, hc.y - 2.0), 2.5, pal.slider_handle_highlight);

        if fmt != "none" {
            let display = match fmt {
                "d" => format!("{}", *value as i64),
                "1" => format!("{:.1}", *value),
                _ => format!("{:.2}", *value),
            };
            ui.add_sized([super::VALUE_W, CONTROL_H], egui::Label::new(egui::RichText::new(display).monospace().size(12.0)));
        }
        response
    })
    .inner;

    if *value != old {
        response.mark_changed();
    }
    response
}

/// Styled slider for f32 values (linear).
#[allow(dead_code)]
pub fn styled_slider(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    label: &str,
    pal: &Palette,
) -> egui::Response {
    let mut v = *value as f64;
    let response = slider_core(ui, &mut v, *range.start() as f64, *range.end() as f64, label, "2", &SliderMapping::Linear, pal);
    *value = v as f32;
    response
}

/// Styled logarithmic slider for f32 values (integer display).
#[allow(dead_code)]
pub fn styled_slider_log(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    label: &str,
    pal: &Palette,
) -> egui::Response {
    let mut v = *value as f64;
    let response = slider_core(ui, &mut v, *range.start() as f64, *range.end() as f64, label, "d", &SliderMapping::Logarithmic, pal);
    *value = v.round() as f32;
    response
}

/// Styled logarithmic slider for f32 values (decimal display).
#[allow(dead_code)]
pub fn styled_slider_log_f(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    label: &str,
    pal: &Palette,
) -> egui::Response {
    let mut v = *value as f64;
    let response = slider_core(ui, &mut v, *range.start() as f64, *range.end() as f64, label, "2", &SliderMapping::Logarithmic, pal);
    *value = v as f32;
    response
}

/// Styled slider for f32 — no value text, fills available width.
pub fn styled_slider_bare(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    pal: &Palette,
) -> egui::Response {
    let mut v = *value as f64;
    let response = slider_core(ui, &mut v, *range.start() as f64, *range.end() as f64, "", "none", &SliderMapping::Linear, pal);
    *value = v as f32;
    response
}

/// Styled logarithmic slider — no value text, fills available width.
#[allow(dead_code)]
pub fn styled_slider_log_bare(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    pal: &Palette,
) -> egui::Response {
    let mut v = *value as f64;
    let response = slider_core(ui, &mut v, *range.start() as f64, *range.end() as f64, "", "none", &SliderMapping::Logarithmic, pal);
    *value = v.round() as f32;
    response
}

/// Styled slider for u32 values.
pub fn styled_slider_u32(
    ui: &mut egui::Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    label: &str,
    pal: &Palette,
) -> egui::Response {
    let mut v = *value as f64;
    let response = slider_core(ui, &mut v, *range.start() as f64, *range.end() as f64, label, "d", &SliderMapping::Linear, pal);
    *value = v.round() as u32;
    response
}

/// Bare slider over an `f64` range, linear or logarithmic, filling the
/// available width. For camera features whose range exceeds `f32` precision.
#[allow(dead_code)] // used only by the GigE panel
pub fn styled_slider_f64(
    ui: &mut egui::Ui,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    logarithmic: bool,
    pal: &Palette,
) -> egui::Response {
    let mapping = if logarithmic { SliderMapping::Logarithmic } else { SliderMapping::Linear };
    slider_core(ui, value, *range.start(), *range.end(), "", "none", &mapping, pal)
}
