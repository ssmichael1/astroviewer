use eframe::egui;
use super::{focus_ring, Palette, CONTROL_H};

/// A modern styled combo box / dropdown.
pub fn combo_box<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    current: &mut T,
    options: &[(T, &str)],
    pal: &Palette,
) -> egui::Response {
    let selected = options.iter().position(|(v, _)| *v == *current);
    let labels: Vec<&str> = options.iter().map(|(_, l)| *l).collect();
    let popup_id = ui.make_persistent_id(id);
    let mut inner = |ui: &mut egui::Ui| {
        let (response, pick) = combo_core(ui, popup_id, selected, &labels, pal, false);
        if let Some(i) = pick {
            *current = options[i].0;
        }
        response
    };
    if !label.is_empty() {
        ui.horizontal(|ui| {
            ui.label(label);
            inner(ui)
        })
        .inner
    } else {
        inner(ui)
    }
}

/// Combo box over a run-time list of labels (device names, camera enum
/// entries). `selected` is the current index, if any; returns the index the
/// user picked this frame.
#[allow(dead_code)] // used only by the GigE and INDI panels
pub fn combo_box_dyn(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: Option<usize>,
    labels: &[&str],
    pal: &Palette,
) -> Option<usize> {
    let popup_id = ui.make_persistent_id(id);
    combo_core(ui, popup_id, selected, labels, pal, false).1
}

use crate::colormaps::ColormapKind;

pub fn colormap_combo(ui: &mut egui::Ui, current: &mut ColormapKind, pal: &Palette) -> egui::Response {
    let maps = ColormapKind::ALL;
    let labels: Vec<_> = maps.iter().map(ColormapKind::name).collect();
    let selected = maps.iter().position(|kind| kind == current);
    let (response, pick) = combo_core(ui, ui.make_persistent_id("colormap"), selected, &labels, pal, true);
    if let Some(i) = pick {
        *current = maps[i];
    }
    response
}

fn preview(painter: &egui::Painter, i: usize, right: f32, y: f32, tint: egui::Color32) {
    static LUTS: std::sync::OnceLock<Vec<[[u8; 3]; 256]>> = std::sync::OnceLock::new();
    let maps = LUTS.get_or_init(|| ColormapKind::ALL.iter().map(ColormapKind::build_lut).collect());
    let mut mesh = egui::Mesh::default();
    for x in 0..48 {
        let [r,g,b] = maps[i][x * 255 / 47];
        let pos = egui::pos2(right - 48.0 + x as f32, y - 5.0);
        let color = if tint == egui::Color32::WHITE {
            egui::Color32::from_rgb(r, g, b)
        } else {
            // Night mode keeps the preview's luminance in the red band.
            tint.gamma_multiply((0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0)
        };
        mesh.add_colored_rect(egui::Rect::from_min_size(pos, egui::vec2(1.0, 10.0)), color);
    }
    painter.add(mesh);
}

fn combo_core(
    ui: &mut egui::Ui,
    popup_id: egui::Id,
    selected: Option<usize>,
    labels: &[&str],
    pal: &Palette,
    previews: bool,
) -> (egui::Response, Option<usize>) {
    let mut picked = None;
    let current_label = selected.and_then(|i| labels.get(i).copied()).unwrap_or("—");
    let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);

    let desired_width = if previews { 168.0 } else { ui.available_width().clamp(80.0, 168.0) };
    let height = CONTROL_H;

    let border_color = if is_open { pal.combo_border_open } else { pal.combo_border };

    let (rect, mut response) = ui.allocate_exact_size(
        egui::vec2(desired_width, height),
        egui::Sense::click(),
    );
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, current_label));

    let bg = if !enabled {
        pal.bg_surface
    } else if response.hovered() || is_open {
        pal.combo_hover_bg
    } else {
        pal.combo_bg
    };

    let painter = ui.painter();
    painter.rect(
        rect,
        egui::CornerRadius::same(4),
        bg,
        egui::Stroke::new(1.0, border_color),
        egui::StrokeKind::Inside,
    );
    focus_ring(painter, &response, rect, egui::CornerRadius::same(4), pal);

    let text_rect = rect.shrink2(egui::vec2(10.0, 0.0));
    painter.text(
        egui::pos2(text_rect.min.x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        current_label,
        egui::FontId::proportional(13.0),
        if enabled { pal.combo_text } else { pal.text_secondary },
    );

    if previews {
        if let Some(i) = selected {
            preview(painter, i, rect.right() - 28.0, rect.center().y, pal.preview_tint);
        }
    }

    // Chevron
    let arrow_x = rect.max.x - 14.0;
    let arrow_y = rect.center().y;
    let arrow_size = 4.0;
    painter.line_segment(
        [
            egui::pos2(arrow_x - arrow_size, arrow_y - arrow_size * 0.6),
            egui::pos2(arrow_x, arrow_y + arrow_size * 0.6),
        ],
        egui::Stroke::new(1.5, pal.combo_chevron),
    );
    painter.line_segment(
        [
            egui::pos2(arrow_x, arrow_y + arrow_size * 0.6),
            egui::pos2(arrow_x + arrow_size, arrow_y - arrow_size * 0.6),
        ],
        egui::Stroke::new(1.5, pal.combo_chevron),
    );

    // The popup is anchored to the button response and driven entirely by the
    // new (egui 0.32+) `Popup` API: it toggles open on click, keeps itself alive
    // each frame, and closes on click (inside or outside) or Escape.
    let popup_frame = egui::Frame::new()
        .fill(pal.combo_popup_bg)
        .stroke(egui::Stroke::new(1.0, pal.combo_popup_border))
        .corner_radius(egui::CornerRadius::same(4))
        .shadow(egui::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 30),
        })
        .inner_margin(egui::Margin::symmetric(2, 2));

    egui::Popup::from_toggle_button_response(&response)
        .id(popup_id)
        .gap(2.0)
        .width(desired_width)
        .frame(popup_frame)
        .show(|ui| {
            ui.set_width(desired_width - 4.0);
            for (i, &label) in labels.iter().enumerate() {
                let is_selected = Some(i) == selected;
                let item_rect = ui.available_rect_before_wrap();
                let item_rect = egui::Rect::from_min_size(
                    item_rect.min,
                    egui::vec2(desired_width - 4.0, CONTROL_H),
                );
                let resp = ui.allocate_rect(item_rect, egui::Sense::click());

                let item_bg = if resp.hovered() {
                    pal.combo_item_hover_bg
                } else if is_selected {
                    pal.combo_item_selected_bg
                } else {
                    egui::Color32::TRANSPARENT
                };
                let text_color = if resp.hovered() {
                    pal.combo_item_hover_text
                } else {
                    pal.combo_text
                };

                if item_bg != egui::Color32::TRANSPARENT {
                    ui.painter().rect_filled(item_rect, egui::CornerRadius::same(4), item_bg);
                }
                ui.painter().text(
                    egui::pos2(item_rect.min.x + 10.0, item_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::proportional(13.0),
                    text_color,
                );

                if previews {
                    preview(ui.painter(), i, item_rect.right() - 10.0, item_rect.center().y, pal.preview_tint);
                }
                if resp.clicked() {
                    picked = Some(i);
                    // `CloseOnClick` (the default) closes the popup for us.
                }
            }
        });

    if picked.is_some() {
        response.mark_changed();
    }
    (response, picked)
}
