//! Camera controls tab and SVBony control implementation.
use super::*;

#[cfg(feature = "gev")]
mod gige_controls;
#[cfg(feature = "indi")]
mod indi_controls;
#[cfg(feature = "toupcam")]
mod toup_controls;

impl ViewerApp {
    pub(super) fn controls_content(&mut self, ui: &mut egui::Ui) {
        #[cfg(feature = "gev")]
        if matches!(self.capture_state, CaptureState::Gev { .. }) {
            self.gev_controls_content(ui);
            return;
        }
        #[cfg(feature = "toupcam")]
        if matches!(self.capture_state, CaptureState::Toupcam { .. }) {
            self.toupcam_controls_content(ui);
            return;
        }
        #[cfg(feature = "indi")]
        if matches!(self.capture_state, CaptureState::Indi { .. }) {
            self.indi_controls_content(ui);
            return;
        }
        #[cfg(feature = "svbony")]
        {
            let pal = self.pal();
            if let CaptureState::SVBony { ref handle, ref mut control_values } = self.capture_state {
                let n = handle.controls.len();
                let mid = (n + 1) / 2;
                let label_w = 120.0_f32;
                let value_w = 80.0_f32;
                let auto_w = 65.0_f32;

                // Two-column layout
                ui.columns(2, |cols| {
                    let col_w = cols[0].available_width();
                    let slider_w = (col_w - label_w - value_w - auto_w - 24.0).max(60.0);
                    cols[0].spacing_mut().item_spacing.y = 8.0;
                    for idx in 0..mid {
                        Self::draw_control(&mut cols[0], &handle.controls[idx], &mut control_values[idx],
                            &handle.cmd_tx, label_w, slider_w, value_w, auto_w, &pal);
                    }
                    let col_w = cols[1].available_width();
                    let slider_w = (col_w - label_w - value_w - auto_w - 24.0).max(60.0);
                    cols[1].spacing_mut().item_spacing.y = 8.0;
                    for idx in mid..n {
                        Self::draw_control(&mut cols[1], &handle.controls[idx], &mut control_values[idx],
                            &handle.cmd_tx, label_w, slider_w, value_w, auto_w, &pal);
                    }
                });
                return;
            }
        }
        // No camera connected (or non-SVBony build).
        let pal = self.pal();
        ui.vertical_centered(|ui| {
            ui.add_space(20.0);
            ui.label(egui::RichText::new("No camera connected").color(pal.text_secondary));
            ui.label(egui::RichText::new("Exposure, gain and the camera's other controls appear here once one is open.").small().color(pal.text_secondary));
            ui.add_space(8.0);
            let tip = format!("Choose a camera or INDI server ({})", ui.ctx().format_shortcut(&SC_CONNECT));
            if widgets::tip(ui, &tip, |ui| widgets::styled_button(ui, "Connect\u{2026}", &pal).clicked()) {
                self.connect_dialog_open = true;
            }
        });
    }

    #[cfg(feature = "svbony")]
    fn draw_control(
        ui: &mut egui::Ui,
        caps: &svbony::ControlCaps,
        cv: &mut (svbony::ControlType, i64, bool),
        cmd_tx: &Sender<camera::svbony::CameraCmd>,
        label_w: f32,
        slider_w: f32,
        value_w: f32,
        auto_w: f32,
        pal: &widgets::Palette,
    ) {
        let old_val = cv.1;
        let old_auto = cv.2;

        if !caps.is_writable {
            // Read-only control
            egui::Grid::new(egui::Id::unique("ctrl").with(&caps.name))
                .num_columns(2).spacing([4.0, 4.0]).show(ui, |ui| {
                ctrl_label(ui, label_w, &caps.name);
                ui.label(egui::RichText::new(format_control_value(caps.control_type, cv.1))
                    .monospace().size(12.0).color(pal.text_secondary));
                ui.end_row();
            });
        } else if caps.max_value - caps.min_value <= 1 {
            // Boolean toggle
            egui::Grid::new(egui::Id::unique("ctrl").with(&caps.name))
                .num_columns(2).spacing([4.0, 4.0]).show(ui, |ui| {
                ctrl_label(ui, label_w, "");
                let mut on = cv.1 != 0;
                if widgets::styled_checkbox(ui, &mut on, &caps.name, pal).changed() {
                    cv.1 = if on { 1 } else { 0 };
                }
                ui.end_row();
            });
        } else {
            let is_exposure = caps.control_type == svbony::ControlType::Exposure;
            egui::Grid::new(egui::Id::unique("ctrl").with(&caps.name))
                .num_columns(4).spacing([4.0, 4.0]).show(ui, |ui| {
                // Label
                ctrl_label(ui, label_w, &caps.name);
                // Slider
                let mut v = cv.1 as f32;
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    if is_exposure {
                        let max_us = (caps.max_value as f32).min(10_000_000.0);
                        widgets::styled_slider_log_bare(ui, &mut v, (caps.min_value as f32).max(1.0)..=max_us, pal).changed();
                    } else {
                        widgets::styled_slider_bare(ui, &mut v, caps.min_value as f32..=caps.max_value as f32, pal).changed();
                    }
                });
                cv.1 = v.round() as i64;
                // Value display
                if is_exposure {
                    let mut v_us = cv.1 as f64;
                    let speed = (v_us * 0.005).max(1.0);
                    let dv = egui::DragValue::new(&mut v_us)
                        .range(caps.min_value as f64..=(caps.max_value as f64).min(10_000_000.0))
                        .speed(speed)
                        .custom_formatter(|v, _| {
                            if v >= 1_000_000.0 { format!("{:.2} s", v / 1_000_000.0) }
                            else if v >= 1_000.0 { format!("{:.1} ms", v / 1_000.0) }
                            else { format!("{:.0} µs", v) }
                        })
                        .custom_parser(|s| {
                            let s = s.trim();
                            if let Some(n) = s.strip_suffix("ms").and_then(|n| n.trim().parse::<f64>().ok()) {
                                Some(n * 1_000.0)
                            } else if let Some(n) = s.strip_suffix("µs").or_else(|| s.strip_suffix("us")).and_then(|n| n.trim().parse::<f64>().ok()) {
                                Some(n)
                            } else if let Some(n) = s.strip_suffix('s').and_then(|n| n.trim().parse::<f64>().ok()) {
                                Some(n * 1_000_000.0)
                            } else {
                                s.parse::<f64>().ok()
                            }
                        });
                    widgets::value_box(ui, value_w, dv, pal);
                    cv.1 = v_us.round() as i64;
                } else if caps.control_type == svbony::ControlType::TargetTemperature {
                    // SDK stores temperature in tenths of a °C.
                    let mut v_c = cv.1 as f64 / 10.0;
                    let dv = egui::DragValue::new(&mut v_c)
                        .range(caps.min_value as f64 / 10.0..=caps.max_value as f64 / 10.0)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" °C");
                    widgets::value_box(ui, value_w, dv, pal);
                    cv.1 = (v_c * 10.0).round() as i64;
                } else {
                    let dv = egui::DragValue::new(&mut cv.1)
                        .range(caps.min_value..=caps.max_value);
                    widgets::value_box(ui, value_w, dv, pal);
                }
                // Auto checkbox
                if caps.is_auto_supported {
                    ui.allocate_ui(egui::vec2(auto_w, widgets::CONTROL_H), |ui| {
                        let mut auto = cv.2;
                        if widgets::styled_checkbox(ui, &mut auto, "Auto", pal).changed() { cv.2 = auto; }
                    });
                }
                ui.end_row();
            });
        }

        if cv.1 != old_val || cv.2 != old_auto {
            let _ = cmd_tx.send(camera::svbony::CameraCmd::SetControl(cv.0, cv.1, cv.2));
        }
    }
}

#[cfg(feature = "svbony")]
fn format_control_value(ctrl: svbony::ControlType, value: i64) -> String {
    match ctrl {
        svbony::ControlType::CurrentTemperature | svbony::ControlType::TargetTemperature => {
            format!("{:.1} °C", value as f64 / 10.0)
        }
        svbony::ControlType::Exposure => {
            if value >= 1_000_000 { format!("{:.1} s", value as f64 / 1_000_000.0) }
            else if value >= 1_000 { format!("{:.1} ms", value as f64 / 1_000.0) }
            else { format!("{} µs", value) }
        }
        _ => format!("{}", value),
    }
}

/// Format a camera float for telemetry display: integers plain, otherwise
/// precision scaled to magnitude.
#[cfg(any(feature = "gev", feature = "indi"))]
fn format_telemetry(v: f64) -> String {
    let a = v.abs();
    if v == v.trunc() && a < 1e7 {
        format!("{v:.0}")
    } else if a >= 1000.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.3}")
    } else {
        format!("{v:.5}")
    }
}
