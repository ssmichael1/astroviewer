//! GenICam feature controls.
use super::*;

impl ViewerApp {
    /// Render the GigE camera's GenICam-derived controls, grouped by the
    /// camera's own categories in collapsible sections, with a substring
    /// filter. Writable floats/ints → sliders, enums → combo, bools →
    /// checkbox, commands → button; read-only features render as telemetry
    /// text. Controls disabled by an `Auto` mode re-enable automatically once
    /// the capture thread pushes a fresh snapshot.
    #[cfg(feature = "gev")]
    pub(super) fn gev_controls_content(&mut self, ui: &mut egui::Ui) {
        use camera::gev::{GevCmd, GevControlKind};
        let pal = self.pal();
        if !matches!(self.capture_state, CaptureState::Gev { .. }) { return }

        // Filter box — the full GenICam tree can run to hundreds of features.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.gev_filter)
                    .min_size(egui::vec2(0.0, widgets::CONTROL_H))
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text("Filter features…")
                    .desired_width(180.0),
            );
            if !self.gev_filter.is_empty() && widgets::styled_button(ui, "✕", &pal).clicked() {
                self.gev_filter.clear();
            }
        });
        let filter = self.gev_filter.trim().to_lowercase();
        let filtering = !filter.is_empty();
        let matches = |c: &camera::gev::GevControl| {
            !filtering
                || c.display.to_lowercase().contains(&filter)
                || c.name.to_lowercase().contains(&filter)
        };

        let CaptureState::Gev { ref handle, ref mut controls } = self.capture_state else { return };

        // Categories in first-seen (XML tree) order.
        let mut cats: Vec<String> = Vec::new();
        for c in controls.iter() {
            if !cats.contains(&c.category) { cats.push(c.category.clone()); }
        }

        for cat in &cats {
            if !controls.iter().any(|c| &c.category == cat && matches(c)) {
                continue;
            }
            ui.add_space(2.0);
            let mut header = egui::CollapsingHeader::new(
                egui::RichText::new(cat).strong().color(pal.accent),
            )
            .default_open(gev_category_default_open(cat));
            if filtering {
                header = header.open(Some(true)); // reveal matches; reverts when cleared
            }
            header.show(ui, |ui| {
                ui.spacing_mut().slider_width = 120.0;
                egui::Grid::new(format!("gev_ctrl_{cat}"))
                    .num_columns(3)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for c in controls.iter_mut().filter(|c| &c.category == cat && matches(c)) {
                            let lbl = ui.label(egui::RichText::new(&c.display).color(pal.text_secondary));
                            let mut hover = c.name.clone();
                            if c.needs_restart {
                                hover.push_str("\nChanging this briefly stops and restarts the stream");
                            }
                            lbl.on_hover_text(hover);
                            let unit = c.unit.clone();
                            let unit_lbl = move |ui: &mut egui::Ui| {
                                ui.label(egui::RichText::new(unit).small().color(pal.text_secondary));
                            };
                            let ro_text = |ui: &mut egui::Ui, text: String| {
                                ui.label(egui::RichText::new(text).monospace().color(pal.text_primary));
                            };
                            // `needs_restart` controls (PixelFormat, Width/Height, binning)
                            // read as read-only *while acquiring*, but we apply them by
                            // stopping/restarting the stream — so keep them editable.
                            let enabled = c.writable || c.needs_restart;
                            match &c.kind {
                                GevControlKind::Float if enabled => {
                                    let old = c.fvalue;
                                    let mut v = c.fvalue;
                                    let range = c.fmin..=c.fmax.max(c.fmin + 1.0);
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui(egui::vec2(120.0, widgets::CONTROL_H), |ui| {
                                            widgets::styled_slider_f64(ui, &mut v, range.clone(), *range.start() > 0.0, &pal);
                                        });
                                        let speed = (v.abs() * 0.005).max(0.01);
                                        widgets::value_box(ui, 72.0, egui::DragValue::new(&mut v).range(range.clone()).speed(speed), &pal);
                                    });
                                    unit_lbl(ui);
                                    if (v - old).abs() > f64::EPSILON {
                                        c.fvalue = v;
                                        let _ = handle.cmd_tx.send(GevCmd::SetFloat(c.name.clone(), v));
                                    }
                                }
                                GevControlKind::Float | GevControlKind::ReadOnly => {
                                    ro_text(ui, format_telemetry(c.fvalue));
                                    unit_lbl(ui);
                                }
                                GevControlKind::Integer if enabled => {
                                    let old = c.value;
                                    let mut v = c.value;
                                    let range = c.min..=c.max.max(c.min + 1);
                                    ui.horizontal(|ui| {
                                        // The slider works in f64; only a real drag writes back, so
                                        // values beyond 2^53 are not disturbed by the round trip.
                                        let mut f = v as f64;
                                        ui.allocate_ui(egui::vec2(120.0, widgets::CONTROL_H), |ui| {
                                            if widgets::styled_slider_f64(ui, &mut f, *range.start() as f64..=*range.end() as f64, false, &pal).changed() {
                                                v = (f.round() as i64).clamp(*range.start(), *range.end());
                                            }
                                        });
                                        widgets::value_box(ui, 72.0, egui::DragValue::new(&mut v).range(range.clone()), &pal);
                                    });
                                    unit_lbl(ui);
                                    if v != old {
                                        c.value = v;
                                        let _ = handle.cmd_tx.send(GevCmd::SetInt(c.name.clone(), v));
                                    }
                                }
                                GevControlKind::Integer => {
                                    ro_text(ui, c.value.to_string());
                                    unit_lbl(ui);
                                }
                                GevControlKind::IpV4 if enabled => {
                                    // Octets in human order; `ip_swapped` says how the
                                    // camera packs them into the integer.
                                    let mut oct = if c.ip_swapped {
                                        (c.value as u32).to_le_bytes()
                                    } else {
                                        (c.value as u32).to_be_bytes()
                                    };
                                    let mut edited = false;
                                    let mut active = false;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        for (k, o) in oct.iter_mut().enumerate() {
                                            if k > 0 {
                                                ui.label(egui::RichText::new(".").monospace());
                                            }
                                            let r = widgets::value_box(ui, 36.0, egui::DragValue::new(o).speed(1), &pal);
                                            edited |= r.changed();
                                            active |= r.has_focus() || r.dragged();
                                        }
                                    });
                                    ui.label("");
                                    if edited {
                                        c.value = if c.ip_swapped {
                                            u32::from_le_bytes(oct)
                                        } else {
                                            u32::from_be_bytes(oct)
                                        } as i64;
                                    }
                                    // Write only once the user is done editing — sending
                                    // per keystroke would set half-typed addresses.
                                    let dirty_id = egui::Id::unique(("gev_ip_dirty", &c.name));
                                    let mut dirty: bool =
                                        ui.data(|d| d.get_temp(dirty_id)).unwrap_or(false);
                                    dirty |= edited;
                                    if dirty && !active {
                                        let _ = handle.cmd_tx.send(GevCmd::SetInt(c.name.clone(), c.value));
                                        dirty = false;
                                    }
                                    ui.data_mut(|d| d.insert_temp(dirty_id, dirty));
                                }
                                GevControlKind::IpV4 => {
                                    let o = if c.ip_swapped {
                                        (c.value as u32).to_le_bytes()
                                    } else {
                                        (c.value as u32).to_be_bytes()
                                    };
                                    ro_text(ui, format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3]));
                                    ui.label("");
                                }
                                GevControlKind::MacAddr => {
                                    let b = (c.value as u64).to_be_bytes();
                                    let m: [u8; 6] = if c.ip_swapped {
                                        [b[7], b[6], b[5], b[4], b[3], b[2]]
                                    } else {
                                        [b[2], b[3], b[4], b[5], b[6], b[7]]
                                    };
                                    ro_text(ui, format!(
                                        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                                        m[0], m[1], m[2], m[3], m[4], m[5]
                                    ));
                                    ui.label("");
                                }
                                GevControlKind::Enumeration(opts) if enabled => {
                                    let opts = opts.clone();
                                    let idx = c.value as usize;
                                    let mut pick: Option<(usize, String)> = None;
                                    let labels: Vec<&str> = opts.iter().map(String::as_str).collect();
                                    let sel = (idx < opts.len()).then_some(idx);
                                    if let Some(i) = widgets::combo_box_dyn(ui, ("gev_enum", &c.name), sel, &labels, &pal) {
                                        pick = Some((i, opts[i].clone()));
                                    }
                                    ui.label("");
                                    if let Some((i, sym)) = pick {
                                        c.value = i as i64;
                                        let _ = handle.cmd_tx.send(GevCmd::SetEnum(c.name.clone(), sym));
                                    }
                                }
                                GevControlKind::Enumeration(opts) => {
                                    let cur = opts.get(c.value as usize).cloned().unwrap_or_default();
                                    ro_text(ui, cur);
                                    ui.label("");
                                }
                                GevControlKind::Boolean if enabled => {
                                    let mut on = c.value != 0;
                                    let resp = widgets::styled_checkbox(ui, &mut on, "", &pal);
                                    ui.label("");
                                    if resp.changed() {
                                        c.value = on as i64;
                                        let _ = handle.cmd_tx.send(GevCmd::SetBool(c.name.clone(), on));
                                    }
                                }
                                GevControlKind::Boolean => {
                                    ro_text(ui, if c.value != 0 { "On".into() } else { "Off".into() });
                                    ui.label("");
                                }
                                GevControlKind::Command => {
                                    if widgets::styled_button(ui, "Execute", &pal).clicked() {
                                        let _ = handle.cmd_tx.send(GevCmd::Execute(c.name.clone()));
                                    }
                                    ui.label("");
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        }
    }
}

/// Categories worth showing expanded by default; the rest (device info,
/// transport layer, …) start collapsed.
#[cfg(feature = "gev")]
fn gev_category_default_open(cat: &str) -> bool {
    let c = cat.to_ascii_lowercase();
    c.contains("acquisition") || c.contains("image") || c.contains("analog") || c.contains("gain")
}
