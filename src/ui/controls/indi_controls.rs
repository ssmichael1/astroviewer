//! INDI capture and device property controls.
use super::*;

impl ViewerApp {
    /// Render the INDI device's properties: a device picker with connection
    /// state, a capture block (exposure, Single / Live), then the generic
    /// property vectors grouped by the driver's own groups — the same
    /// collapsible-grid pattern as the GigE panel.
    #[cfg(feature = "indi")]
    pub(super) fn indi_controls_content(&mut self, ui: &mut egui::Ui) {
        use camera::indi::{BlobMode, IndiCmd, IndiProperty, IndiValue, PropState};
        let pal = self.pal();
        if !matches!(self.capture_state, CaptureState::Indi { .. }) { return }

        // Filter box first — self.indi_filter can't be borrowed once
        // capture_state is destructured below.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.indi_filter)
                    .min_size(egui::vec2(0.0, widgets::CONTROL_H))
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text("Filter properties…")
                    .desired_width(180.0),
            );
            if !self.indi_filter.is_empty() && widgets::styled_button(ui, "✕", &pal).clicked() {
                self.indi_filter.clear();
            }
        });
        let filter = self.indi_filter.trim().to_lowercase();
        let filtering = !filter.is_empty();

        let CaptureState::Indi {
            ref handle, ref mut props, ref mut device, ref mut exposure_s, ref mut live,
        } = self.capture_state else { return };

        if props.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(20.0);
                ui.label(egui::RichText::new("Waiting for INDI properties…").color(pal.text_secondary));
            });
            return;
        }

        // Device row: picker + connection state.
        let mut devices: Vec<String> = Vec::new();
        for p in props.iter() {
            if !devices.contains(&p.device) { devices.push(p.device.clone()); }
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Device").color(pal.text_secondary));
            {
                let labels: Vec<&str> = devices.iter().map(String::as_str).collect();
                let sel = devices.iter().position(|d| *d == *device);
                if let Some(i) = widgets::combo_box_dyn(ui, "indi_device", sel, &labels, &pal) {
                    *device = devices[i].clone();
                }
            }
            // Item names differ by dialect: INDI uses CONNECT/DISCONNECT,
            // INDIGO (protocol 2.0) CONNECTED/DISCONNECTED — read them from
            // the property definition instead of assuming.
            let conn = props.iter().find(|p| {
                p.device == *device && p.name == camera::indi::PROP_CONNECTION
            });
            let connected = conn.is_some_and(|p| {
                p.elements.iter().any(|el| {
                    (el.name == "CONNECT" || el.name == "CONNECTED")
                        && matches!(el.value, IndiValue::Switch(true))
                })
            });
            let indigo_names = conn
                .is_some_and(|p| p.elements.iter().any(|el| el.name == "CONNECTED"));
            let (on_item, off_item) = if indigo_names {
                ("CONNECTED", "DISCONNECTED")
            } else {
                ("CONNECT", "DISCONNECT")
            };
            if connected {
                ui.label(egui::RichText::new("● connected")
                    .color(pal.status_ok).small());
                if widgets::styled_button(ui, "Disconnect", &pal).clicked() {
                    let _ = handle.cmd_tx.send(IndiCmd::SetSwitch {
                        device: device.clone(),
                        property: camera::indi::PROP_CONNECTION.to_string(),
                        values: vec![(on_item.into(), false), (off_item.into(), true)],
                    });
                }
            } else if widgets::styled_button(ui, "Connect", &pal).clicked() {
                let _ = handle.cmd_tx.send(IndiCmd::Connect { device: device.clone() });
                let _ = handle.cmd_tx.send(IndiCmd::EnableBlob {
                    device: device.clone(), mode: BlobMode::Also,
                });
            }
        });

        // Capture block — INDI exposures are one-shot; Live re-triggers on
        // each received frame.
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Exposure (s)").color(pal.text_secondary));
            widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(exposure_s).speed(0.1).range(0.001..=3600.0), &pal);
            if *live {
                if widgets::styled_button(ui, "Stop Live", &pal).clicked() {
                    let _ = handle.cmd_tx.send(IndiCmd::StopLive);
                    *live = false;
                }
            } else {
                if widgets::styled_button(ui, "Single", &pal).clicked() {
                    let _ = handle.cmd_tx.send(IndiCmd::EnableBlob {
                        device: device.clone(), mode: BlobMode::Also,
                    });
                    let _ = handle.cmd_tx.send(IndiCmd::StartExposure {
                        device: device.clone(), seconds: *exposure_s, live: false,
                    });
                }
                if widgets::styled_button(ui, "Live", &pal).clicked() {
                    let _ = handle.cmd_tx.send(IndiCmd::EnableBlob {
                        device: device.clone(), mode: BlobMode::Also,
                    });
                    let _ = handle.cmd_tx.send(IndiCmd::StartExposure {
                        device: device.clone(), seconds: *exposure_s, live: true,
                    });
                    *live = true;
                }
            }
            let exposing = props.iter().any(|p| {
                p.device == *device
                    && p.name == camera::indi::PROP_EXPOSURE
                    && p.state == PropState::Busy
            });
            if exposing {
                ui.label(egui::RichText::new("exposing…").color(pal.accent).small());
            }
        });

        // Property groups (CONNECTION is handled by the device row above).
        let matches = |p: &IndiProperty| {
            !filtering
                || p.label.to_lowercase().contains(&filter)
                || p.name.to_lowercase().contains(&filter)
                || p.elements.iter().any(|el| el.label.to_lowercase().contains(&filter))
        };
        let mut groups: Vec<String> = Vec::new();
        for p in props.iter().filter(|p| p.device == *device) {
            if !groups.contains(&p.group) { groups.push(p.group.clone()); }
        }

        for group in &groups {
            if !props.iter().any(|p| {
                p.device == *device && &p.group == group
                    && p.name != camera::indi::PROP_CONNECTION && matches(p)
            }) {
                continue;
            }
            ui.add_space(2.0);
            let title = if group.is_empty() { "Other" } else { group.as_str() };
            let mut header = egui::CollapsingHeader::new(
                egui::RichText::new(title).strong().color(pal.accent),
            )
            .default_open(group.contains("Main"));
            if filtering {
                header = header.open(Some(true)); // reveal matches; reverts when cleared
            }
            header.show(ui, |ui| {
                egui::Grid::new(format!("indi_prop_{group}"))
                    .num_columns(3)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for prop in props.iter_mut().filter(|p| {
                            p.device == *device && &p.group == group
                                && p.name != camera::indi::PROP_CONNECTION
                        }) {
                            if !matches(prop) { continue }
                            indi_property_rows(ui, prop, &handle.cmd_tx, &pal);
                        }
                    });
            });
        }
    }
}

/// Render the grid rows for one INDI property vector (label | widget | state).
/// Numbers and text commit the *whole* vector at end-of-edit — INDI expects
/// full-vector writes, and per-tick sends would spam the wire. Switches send
/// immediately; a OneOfMany switch vector renders as a single combo row.
#[cfg(feature = "indi")]
fn indi_property_rows(
    ui: &mut egui::Ui,
    prop: &mut camera::indi::IndiProperty,
    cmd_tx: &Sender<camera::indi::IndiCmd>,
    pal: &widgets::Palette,
) {
    use camera::indi::{IndiCmd, IndiValue, PropPerm, PropState, SwitchRule};

    let writable = prop.perm != PropPerm::Ro;
    let state_dot = |ui: &mut egui::Ui, state: PropState| {
        let (color, name) = match state {
            PropState::Idle => (pal.text_secondary, "idle"),
            PropState::Ok => (pal.status_ok, "ok"),
            PropState::Busy => (pal.status_warn, "busy"),
            PropState::Alert => (pal.status_err, "alert"),
        };
        ui.label(egui::RichText::new("●").color(color).small()).on_hover_text(name);
    };
    let ro_text = |ui: &mut egui::Ui, text: String| {
        ui.label(egui::RichText::new(text).monospace().color(pal.text_primary));
    };

    // Vectors are homogeneous by protocol; the first element sets the type.
    let Some(first) = prop.elements.first() else { return };

    // OneOfMany switch vectors are radio groups → single combo row.
    if matches!(first.value, IndiValue::Switch(_)) && prop.rule == Some(SwitchRule::OneOfMany) {
        ui.label(egui::RichText::new(&prop.label).color(pal.text_secondary))
            .on_hover_text(&prop.name);
        let on_idx = prop.elements.iter()
            .position(|el| matches!(el.value, IndiValue::Switch(true)));
        let cur = on_idx.map(|i| prop.elements[i].label.clone()).unwrap_or_default();
        if writable {
            let pick = {
                let labels: Vec<&str> = prop.elements.iter().map(|el| el.label.as_str()).collect();
                widgets::combo_box_dyn(ui, ("indi_sw", &prop.device, &prop.name), on_idx, &labels, pal)
            };
            if let Some(i) = pick {
                for (j, el) in prop.elements.iter_mut().enumerate() {
                    el.value = IndiValue::Switch(i == j);
                }
                let _ = cmd_tx.send(IndiCmd::SetSwitch {
                    device: prop.device.clone(),
                    property: prop.name.clone(),
                    values: indi_switch_payload(prop),
                });
            }
        } else {
            ro_text(ui, cur);
        }
        state_dot(ui, prop.state);
        ui.end_row();
        return;
    }

    let n = prop.elements.len();
    let (pdev, pname, plabel, pstate) =
        (prop.device.clone(), prop.name.clone(), prop.label.clone(), prop.state);
    let mut commit_numbers = false;
    let mut commit_texts = false;
    let mut commit_switches = false;

    for idx in 0..n {
        let el_label = {
            let el = &prop.elements[idx];
            if n == 1 || el.label == plabel {
                plabel.clone()
            } else {
                format!("{} · {}", plabel, el.label)
            }
        };
        let hover = format!("{}.{}", pname, prop.elements[idx].name);
        ui.label(egui::RichText::new(el_label).color(pal.text_secondary)).on_hover_text(hover);

        let el = &mut prop.elements[idx];
        match &mut el.value {
            IndiValue::Number { value, min, max, step, .. } => {
                if writable {
                    let id = egui::Id::unique(("indi_num", &pdev, &pname, &el.name));
                    let speed = if *step > 0.0 {
                        *step
                    } else if *max > *min {
                        (*max - *min) / 1000.0
                    } else {
                        0.1
                    };
                    let mut dv = egui::DragValue::new(value).speed(speed);
                    if *max > *min { dv = dv.range(*min..=*max); }
                    let r = widgets::value_box(ui, widgets::VALUE_W, dv, pal);
                    let mut dirty: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
                    dirty |= r.changed();
                    let active = r.dragged() || r.has_focus();
                    if dirty && !active {
                        commit_numbers = true;
                        dirty = false;
                    }
                    ui.data_mut(|d| d.insert_temp(id, dirty));
                } else {
                    ro_text(ui, format_telemetry(*value));
                }
            }
            IndiValue::Switch(on) => {
                if writable {
                    let mut v = *on;
                    if widgets::styled_checkbox(ui, &mut v, "", pal).changed() {
                        *on = v;
                        commit_switches = true;
                    }
                } else {
                    ro_text(ui, if *on { "On".into() } else { "Off".into() });
                }
            }
            IndiValue::Text(t) => {
                if writable {
                    // Edit a temp buffer while focused; commit on Enter so
                    // half-typed values never hit the wire.
                    let id = egui::Id::unique(("indi_text", &pdev, &pname, &el.name));
                    let mut buf: String = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| t.clone());
                    let r = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(160.0));
                    if r.lost_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) && buf != *t {
                            *t = buf;
                            commit_texts = true;
                        }
                        ui.data_mut(|d| d.remove::<String>(id));
                    } else if r.has_focus() {
                        ui.data_mut(|d| d.insert_temp(id, buf));
                    }
                } else {
                    ro_text(ui, t.clone());
                }
            }
            IndiValue::Light(s) => state_dot(ui, *s),
            IndiValue::Blob { format, size } => {
                let text = if *size > 0 {
                    format!("{} ({} bytes)", format, size)
                } else if format.is_empty() {
                    "—".to_string()
                } else {
                    format.clone()
                };
                ro_text(ui, text);
            }
        }
        if idx == 0 { state_dot(ui, pstate); } else { ui.label(""); }
        ui.end_row();
    }

    if commit_numbers {
        let values = prop.elements.iter().filter_map(|el| match el.value {
            IndiValue::Number { value, .. } => Some((el.name.clone(), value)),
            _ => None,
        }).collect();
        let _ = cmd_tx.send(IndiCmd::SetNumber {
            device: pdev.clone(), property: pname.clone(), values,
        });
    }
    if commit_texts {
        let values = prop.elements.iter().filter_map(|el| match &el.value {
            IndiValue::Text(t) => Some((el.name.clone(), t.clone())),
            _ => None,
        }).collect();
        let _ = cmd_tx.send(IndiCmd::SetText {
            device: pdev.clone(), property: pname.clone(), values,
        });
    }
    if commit_switches {
        let _ = cmd_tx.send(IndiCmd::SetSwitch {
            device: pdev, property: pname, values: indi_switch_payload(prop),
        });
    }
}

/// All switch elements of a property as (name, on) pairs — INDI switch writes
/// send the full vector so the driver can apply its rule atomically.
#[cfg(feature = "indi")]
fn indi_switch_payload(prop: &camera::indi::IndiProperty) -> Vec<(String, bool)> {
    prop.elements.iter().filter_map(|el| match el.value {
        camera::indi::IndiValue::Switch(on) => Some((el.name.clone(), on)),
        _ => None,
    }).collect()
}
