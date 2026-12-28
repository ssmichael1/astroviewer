//! ToupTek camera controls.
use super::*;

impl ViewerApp {
    /// Render the curated ToupTek controls: exposure (+auto/target), gain, and
    /// speed always; Cooling, Corrections, Filter Wheel, and Focuser groups
    /// only when the model has the hardware; and a collapsed Advanced section
    /// for the capability-gated option table. The toupcam SDK has no runtime
    /// control discovery, so anything shown here is hand-picked; options not
    /// listed stay at their SDK defaults.
    #[cfg(feature = "toupcam")]
    pub(super) fn toupcam_controls_content(&mut self, ui: &mut egui::Ui) {
        use camera::toupcam::{CorrectionAction, ToupCmd};
        let pal = self.pal();
        let log_tx = self.log_tx.clone();
        let CaptureState::Toupcam { ref handle, ref mut controls } = self.capture_state else { return };

        let label_w = 120.0_f32;
        let value_w = 80.0_f32;
        let slider_w = (ui.available_width() * 0.5 - label_w - value_w - 90.0).max(60.0);

        ui.add_space(6.0);
        egui::Grid::new("toup_controls")
            .num_columns(4)
            .spacing([4.0, 8.0])
            .show(ui, |ui| {
                // ── Exposure: log slider + unit-aware entry + Auto ──────────
                ctrl_label(ui, label_w, "Exposure");
                let old_exp = controls.exposure_us;
                // Slider capped at 10 s so the log scale stays usable; the
                // entry field still accepts the full range.
                let slider_max = (controls.exposure_max as f32).min(10_000_000.0);
                let mut v = controls.exposure_us as f32;
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_log_bare(
                        ui, &mut v,
                        (controls.exposure_min as f32).max(1.0)..=slider_max,
                        &pal,
                    ).changed();
                });
                let mut v_us = v.round() as f64;
                let speed = (v_us * 0.005).max(1.0);
                let dv = egui::DragValue::new(&mut v_us)
                    .range(controls.exposure_min as f64..=controls.exposure_max as f64)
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
                widgets::value_box(ui, value_w, dv, &pal);
                controls.exposure_us = (v_us.round() as u32)
                    .clamp(controls.exposure_min, controls.exposure_max);
                if controls.exposure_us != old_exp {
                    let _ = handle.cmd_tx.send(ToupCmd::SetExposure(controls.exposure_us));
                }
                let mut auto = controls.auto_exposure;
                if widgets::styled_checkbox(ui, &mut auto, "Auto", &pal).changed() {
                    controls.auto_exposure = auto;
                    let _ = handle.cmd_tx.send(ToupCmd::SetAutoExposure(auto));
                }
                ui.end_row();

                // ── Auto-exposure target brightness (only meaningful in auto)
                if controls.auto_exposure {
                    ctrl_label(ui, label_w, "AE Target");
                    let old = controls.auto_expo_target;
                    let mut t = controls.auto_expo_target as f32;
                    ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                        widgets::styled_slider_bare(ui, &mut t, 16.0..=220.0, &pal).changed();
                    });
                    controls.auto_expo_target = t.round() as u16;
                    widgets::value_box(ui, value_w, egui::DragValue::new(&mut controls.auto_expo_target).range(16..=220), &pal);
                    if controls.auto_expo_target != old {
                        let _ = handle.cmd_tx.send(ToupCmd::SetAutoExpoTarget(controls.auto_expo_target));
                    }
                    ui.end_row();
                }

                // ── Gain (percent, 100 = 1×) ────────────────────────────────
                ctrl_label(ui, label_w, "Gain");
                let old_gain = controls.gain;
                let mut g = controls.gain as f32;
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_bare(
                        ui, &mut g,
                        controls.gain_min as f32..=(controls.gain_max.max(controls.gain_min + 1)) as f32,
                        &pal,
                    ).changed();
                });
                controls.gain = g.round() as u16;
                widgets::value_box(ui, value_w, egui::DragValue::new(&mut controls.gain)
                    .range(controls.gain_min..=controls.gain_max.max(controls.gain_min + 1))
                    .suffix(" %"), &pal);
                if controls.gain != old_gain {
                    let _ = handle.cmd_tx.send(ToupCmd::SetGain(controls.gain));
                }
                ui.end_row();

                // ── Frame-speed level (USB/link bandwidth tier) ─────────────
                if controls.max_speed > 0 {
                    ctrl_label(ui, label_w, "Speed Level");
                    let old = controls.speed;
                    let mut s = controls.speed as f32;
                    ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                        widgets::styled_slider_bare(ui, &mut s, 0.0..=controls.max_speed as f32, &pal).changed();
                    });
                    controls.speed = s.round() as u16;
                    widgets::value_box(ui, value_w, egui::DragValue::new(&mut controls.speed)
                        .range(0..=controls.max_speed)
                        .suffix(format!(" / {}", controls.max_speed)), &pal);
                    if controls.speed != old {
                        let _ = handle.cmd_tx.send(ToupCmd::SetSpeed(controls.speed));
                    }
                    ui.end_row();
                }

                // ── Capture mode: free-running video vs software trigger ────
                if controls.has_soft_trigger {
                    ctrl_label(ui, label_w, "Capture Mode");
                    let mut mode = controls.trigger_mode as i32;
                    if widgets::combo_box(
                        ui, "toup_trig_mode", "", &mut mode,
                        &[(0, "Video"), (1, "Triggered")], &pal,
                    ).changed() {
                        controls.trigger_mode = mode != 0;
                        let _ = handle.cmd_tx.send(ToupCmd::SetTriggerMode(controls.trigger_mode));
                    }
                    if controls.trigger_mode
                        && widgets::styled_button(ui, "Snap", &pal)
                            .on_hover_text("Fire one software-triggered exposure")
                            .clicked()
                    {
                        let _ = handle.cmd_tx.send(ToupCmd::Snap);
                    }
                    ui.end_row();
                }

                // ── Sensor readout resolution (restarts the stream) ─────────
                if controls.resolutions.len() > 1 {
                    ctrl_label(ui, label_w, "Resolution");
                    let labels: Vec<String> = controls
                        .resolutions
                        .iter()
                        .map(|(w, h)| format!("{} × {}", w, h))
                        .collect();
                    let opts: Vec<(u32, &str)> = labels
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (i as u32, s.as_str()))
                        .collect();
                    let mut sel = controls.resolution_index;
                    if widgets::combo_box(ui, "toup_resolution", "", &mut sel, &opts, &pal).changed() {
                        controls.resolution_index = sel;
                        let _ = handle.cmd_tx.send(ToupCmd::SetResolution(sel));
                        // ROI resets to the new full frame; telemetry corrects.
                        if let Some(&(w, h)) = controls.resolutions.get(sel as usize) {
                            controls.roi = (0, 0, w, h);
                            controls.roi_edit = controls.roi;
                        }
                    }
                    ui.end_row();
                }

                // ── Software 2×2 superpixel binning (color sensors) ─────────
                if controls.is_color {
                    ctrl_label(ui, label_w, "Superpixel");
                    let mut sp = controls.superpixel;
                    if widgets::styled_checkbox(ui, &mut sp, "2×2 mono bin", &pal).changed() {
                        controls.superpixel = sp;
                        let _ = handle.cmd_tx.send(ToupCmd::SetSuperpixel(sp));
                    }
                    ui.label(
                        egui::RichText::new("exact CFA average, ½ res")
                            .size(11.0).color(pal.text_secondary),
                    ).on_hover_text(
                        "Averages each 2×2 Bayer cell into one mono pixel — removes the \
                         mosaic checkerboard without interpolation. Applies to display, \
                         statistics, and recording.",
                    );
                    ui.end_row();
                }

                // ── Cooling (TEC-equipped models only) ──────────────────────
                if controls.has_tec {
                    ctrl_label(ui, label_w, "Cooler");
                    let mut on = controls.tec_on;
                    if widgets::styled_checkbox(ui, &mut on, "TEC on", &pal).changed() {
                        controls.tec_on = on;
                        let _ = handle.cmd_tx.send(ToupCmd::SetOption(toupcam::Opt::TEC, on as i32));
                    }
                    ui.end_row();

                    ctrl_label(ui, label_w, "Target Temp");
                    let old_target = controls.tec_target_c;
                    let mut t = controls.tec_target_c;
                    let (tec_lo, tec_hi) = controls.tec_range;
                    ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                        widgets::styled_slider_bare(ui, &mut t, tec_lo..=tec_hi, &pal).changed();
                    });
                    widgets::value_box(ui, value_w, egui::DragValue::new(&mut t)
                        .range(tec_lo..=tec_hi)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" °C"), &pal);
                    if (t - old_target).abs() >= 0.05 {
                        controls.tec_target_c = t;
                        let _ = handle.cmd_tx.send(ToupCmd::SetOption(
                            toupcam::Opt::TEC_TARGET,
                            (t * 10.0).round() as i32,
                        ));
                    }
                    ui.end_row();
                }

                // ── Read-only telemetry ─────────────────────────────────────
                if let Some(temp) = controls.temperature_c {
                    ctrl_label(ui, label_w, "Sensor Temp");
                    ui.label(
                        egui::RichText::new(format!("{:.1} °C", temp))
                            .monospace().size(12.0).color(pal.text_secondary),
                    );
                    ui.end_row();
                }
                if let Some(mw) = controls.power_mw {
                    ctrl_label(ui, label_w, "Power Draw");
                    ui.label(
                        egui::RichText::new(format!("{:.1} W", mw as f32 / 1000.0))
                            .monospace().size(12.0).color(pal.text_secondary),
                    );
                    ui.end_row();
                }
                if let Some(v) = controls.tec_voltage {
                    ctrl_label(ui, label_w, "TEC Drive");
                    let text = match controls.tec_voltage_max {
                        Some(max) => format!("{:.1} V / {:.1} V max", v, max),
                        None => format!("{:.1} V", v),
                    };
                    ui.label(
                        egui::RichText::new(text)
                            .monospace().size(12.0).color(pal.text_secondary),
                    );
                    ui.end_row();
                }
                if let Some((rh, t)) = controls.chamber_ht {
                    ctrl_label(ui, label_w, "Chamber");
                    ui.label(
                        egui::RichText::new(format!("{:.1} %RH  {:.1} °C", rh, t))
                            .monospace().size(12.0).color(pal.text_secondary),
                    );
                    ui.end_row();
                }
                if let Some((rh, t)) = controls.env_ht {
                    ctrl_label(ui, label_w, "Ambient");
                    ui.label(
                        egui::RichText::new(format!("{:.1} %RH  {:.1} °C", rh, t))
                            .monospace().size(12.0).color(pal.text_secondary),
                    );
                    ui.end_row();
                }
            });

        // ── Advanced: curated, capability-gated SDK options ─────────────────
        if !controls.advanced.is_empty() {
            use camera::toupcam::AdvKind;
            ui.add_space(6.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Advanced").strong().color(pal.accent),
            )
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("toup_advanced")
                    .num_columns(3)
                    .spacing([4.0, 8.0])
                    .show(ui, |ui| {
                        for c in controls.advanced.iter_mut() {
                            ctrl_label(ui, label_w, c.label);
                            let old = c.value;
                            match c.kind {
                                AdvKind::Bool => {
                                    let mut on = c.value != 0;
                                    if widgets::styled_checkbox(ui, &mut on, "", &pal).changed() {
                                        c.value = on as i32;
                                    }
                                }
                                AdvKind::Int { min, max } => {
                                    let mut v = c.value as f32;
                                    ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                                        widgets::styled_slider_bare(ui, &mut v, min as f32..=max as f32, &pal).changed();
                                    });
                                    c.value = v.round() as i32;
                                    widgets::value_box(ui, value_w, egui::DragValue::new(&mut c.value).range(min..=max), &pal);
                                }
                                AdvKind::Enum(variants) => {
                                    widgets::combo_box(ui, c.label, "", &mut c.value, variants, &pal).changed();
                                }
                            }
                            if c.value != old {
                                let _ = handle.cmd_tx.send(ToupCmd::SetOption(c.opt, c.value));
                            }
                            ui.end_row();
                        }
                    });
            });
        }

        // ── Hardware sensor ROI (reduces readout region on-camera) ──────────
        {
            let (full_w, full_h) = controls
                .resolutions
                .get(controls.resolution_index as usize)
                .copied()
                .unwrap_or((controls.roi.2, controls.roi.3));
            ui.add_space(6.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Sensor ROI").strong().color(pal.accent),
            )
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("toup_roi").num_columns(5).spacing([6.0, 8.0]).show(ui, |ui| {
                    ctrl_label(ui, label_w, "Active");
                    let (x, y, w, h) = controls.roi;
                    ui.label(
                        egui::RichText::new(format!("{} × {} @ ({}, {})", w, h, x, y))
                            .monospace().size(12.0).color(pal.text_secondary),
                    );
                    ui.end_row();

                    let e = &mut controls.roi_edit;
                    ctrl_label(ui, label_w, "Offset");
                    widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut e.0).range(0..=full_w.saturating_sub(8)).speed(2).prefix("x "), &pal);
                    widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut e.1).range(0..=full_h.saturating_sub(8)).speed(2).prefix("y "), &pal);
                    ui.end_row();

                    ctrl_label(ui, label_w, "Size");
                    widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut e.2).range(8..=full_w).speed(2).prefix("w "), &pal);
                    widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut e.3).range(8..=full_h).speed(2).prefix("h "), &pal);
                    if widgets::styled_button(ui, "Apply", &pal).on_hover_text("Set the sensor readout region (values rounded to even)").clicked() {
                        // SDK constraints: offsets/sizes even, minimum 8×8,
                        // region inside the frame.
                        e.0 = (e.0 & !1).min(full_w.saturating_sub(8));
                        e.1 = (e.1 & !1).min(full_h.saturating_sub(8));
                        e.2 = (e.2 & !1).clamp(8, full_w - e.0);
                        e.3 = (e.3 & !1).clamp(8, full_h - e.1);
                        let _ = handle.cmd_tx.send(ToupCmd::SetRoi(e.0, e.1, e.2, e.3));
                    }
                    if widgets::styled_button(ui, "Full Frame", &pal).clicked() {
                        *e = (0, 0, full_w, full_h);
                        let _ = handle.cmd_tx.send(ToupCmd::SetRoi(0, 0, 0, 0));
                    }
                    ui.end_row();
                });
            });
        }

        // ── Corrections: on-camera flat/dark/fixed-pattern pipelines ────────
        if !controls.corrections.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Corrections").strong().color(pal.accent),
            )
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("toup_corrections")
                    .num_columns(5)
                    .spacing([6.0, 8.0])
                    .show(ui, |ui| {
                        for c in controls.corrections.iter_mut() {
                            let kind = c.kind;
                            ctrl_label(ui, label_w, kind.label());
                            let mut on = c.enabled;
                            if widgets::styled_checkbox(ui, &mut on, "Apply", &pal).changed() {
                                c.enabled = on;
                                let _ = handle.cmd_tx.send(ToupCmd::Correction(
                                    kind, CorrectionAction::Enable(on),
                                ));
                            }
                            if widgets::styled_button(ui, "Capture", &pal).on_hover_text(kind.capture_hint()).clicked() {
                                let _ = log_tx.try_send(LogEntry::info(format!(
                                    "{}: {}", kind.label(), kind.capture_hint(),
                                )));
                                let _ = handle.cmd_tx.send(ToupCmd::Correction(
                                    kind, CorrectionAction::Capture,
                                ));
                                c.enabled = true; // a successful capture auto-applies
                            }
                            if widgets::styled_button(ui, "Import…", &pal).clicked() {
                                if let Some(path) = rfd::FileDialog::new().pick_file() {
                                    let _ = handle.cmd_tx.send(ToupCmd::Correction(
                                        kind,
                                        CorrectionAction::Import(path.to_string_lossy().into_owned()),
                                    ));
                                    c.enabled = true;
                                }
                            }
                            if widgets::styled_button(ui, "Export…", &pal).clicked() {
                                let default = format!(
                                    "{}.dat",
                                    kind.label().to_lowercase().replace(' ', "_")
                                );
                                if let Some(path) = rfd::FileDialog::new().set_file_name(default).save_file() {
                                    let _ = handle.cmd_tx.send(ToupCmd::Correction(
                                        kind,
                                        CorrectionAction::Export(path.to_string_lossy().into_owned()),
                                    ));
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        }

        // ── Filter wheel (models with an integrated/connected wheel) ────────
        if let Some(fw) = controls.filter_wheel.as_mut() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Filter Wheel").strong().color(pal.accent),
            )
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("toup_wheel").num_columns(3).spacing([6.0, 8.0]).show(ui, |ui| {
                    ctrl_label(ui, label_w, "Position");
                    match fw.position {
                        Some(pos) => {
                            let labels: Vec<String> =
                                (0..fw.slots).map(|i| format!("Slot {}", i + 1)).collect();
                            let opts: Vec<(u32, &str)> = labels
                                .iter()
                                .enumerate()
                                .map(|(i, s)| (i as u32, s.as_str()))
                                .collect();
                            let mut sel = pos.min(fw.slots.saturating_sub(1));
                            if widgets::combo_box(ui, "toup_wheel_pos", "", &mut sel, &opts, &pal).changed() {
                                let _ = handle.cmd_tx.send(ToupCmd::SetFilterPosition(sel));
                                fw.position = None; // shows "moving" until telemetry updates
                            }
                        }
                        None => {
                            ui.label(
                                egui::RichText::new("moving…")
                                    .color(pal.text_secondary).italics(),
                            );
                        }
                    }
                    if widgets::styled_button(ui, "Home", &pal).on_hover_text("Reset / re-home the wheel").clicked() {
                        let _ = handle.cmd_tx.send(ToupCmd::ResetFilterWheel);
                        fw.position = None;
                    }
                    ui.end_row();
                });
            });
        }

        // The focuser port is driven from the side panel's Focuser section,
        // through the app's backend-agnostic focuser slot.

        // ── ST4 autoguider port: manual pulse for cable/mount testing ───────
        if controls.has_st4 {
            use toupcam::GuideDirection;
            ui.add_space(6.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Guide (ST4)").strong().color(pal.accent),
            )
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("toup_st4").num_columns(2).spacing([6.0, 8.0]).show(ui, |ui| {
                    ctrl_label(ui, label_w, "Pulse Length");
                    widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut controls.guide_ms)
                            .range(10..=10_000)
                            .speed(10)
                            .suffix(" ms"), &pal);
                    ui.end_row();

                    ctrl_label(ui, label_w, "Pulse");
                    ui.horizontal(|ui| {
                        for (label, dir) in [
                            ("N", GuideDirection::North),
                            ("S", GuideDirection::South),
                            ("E", GuideDirection::East),
                            ("W", GuideDirection::West),
                        ] {
                            if widgets::styled_button(ui, label, &pal).clicked() {
                                let _ = handle.cmd_tx.send(ToupCmd::Guide(dir, controls.guide_ms));
                            }
                        }
                        if widgets::styled_button(ui, "Stop", &pal).on_hover_text("Cancel any pulse in progress").clicked() {
                            let _ = handle.cmd_tx.send(ToupCmd::Guide(GuideDirection::Stop, 0));
                        }
                    });
                    ui.end_row();
                });
            });
        }

        // ── Static device identity ───────────────────────────────────────────
        if !controls.info_rows.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Camera Info").strong().color(pal.accent),
            )
            .default_open(false)
            .show(ui, |ui| {
                egui::Grid::new("toup_info").num_columns(2).spacing([6.0, 6.0]).show(ui, |ui| {
                    for (label, value) in &controls.info_rows {
                        ctrl_label(ui, label_w, label);
                        ui.label(
                            egui::RichText::new(value)
                                .monospace().size(12.0).color(pal.text_secondary),
                        );
                        ui.end_row();
                    }
                });
            });
        }
    }
}
