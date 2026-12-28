//! Focus measurements, V-curve plot and focuser controls.
use super::*;

#[cfg(has_focuser)]
enum FocuserUiAction {
    #[cfg(feature = "eaf")]
    Refresh,
    #[cfg(feature = "eaf")]
    Connect(usize),
    Disconnect,
}

impl ViewerApp {
    /// The Focus tab: the current HFR in digits large enough to read from the
    /// telescope, the best value since the last reset, and a trend of the
    /// last few hundred frames. Focusing is watching a number move as the
    /// knob turns, so the history and the best-so-far matter as much as the
    /// current value.
    #[cfg(feature = "focus")]
    pub(super) fn focus_content(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        let dim = pal.text_secondary;
        let good = pal.status_ok;
        let warn = pal.status_warn;

        // ── Top bar ─────────────────────────────────────────────────────────
        ui.horizontal(|ui| {
            if widgets::tip(ui, "Forget the trend and the best-so-far. Do this after a large focuser move or a filter change.", |ui| {
                widgets::styled_button(ui, "Reset", &pal).clicked()
            }) {
                self.focus_history.reset();
            }
            ui.separator();
            widgets::tip(ui, "Measure only stars inside the zoom ROI (draw one by dragging on the image). Off, or with no ROI drawn: the brightest stars anywhere in the frame.", |ui| {
                widgets::styled_checkbox(ui, &mut self.focus_use_roi, "ROI only", &pal).changed();
            });
            widgets::tip(ui, "Write each measured star's HFR next to it on the image. A gradient of values across the frame shows tilt or field curvature.", |ui| {
                widgets::styled_checkbox(ui, &mut self.focus_show_labels, "Label stars", &pal).changed();
            });
            ui.separator();
            widgets::tip(ui, "HFR: half flux radius of the brightest stars, smaller is better. Sharpness: whole-frame contrast, larger is better; useful far from focus when no stars are detected.", |ui| {
                widgets::combo_box(ui, "focus_plot", "Plot", &mut self.focus_plot,
                    &[
                        (FocusPlot::Hfr, "HFR"),
                        (FocusPlot::Sharpness, "Sharpness"),
                        #[cfg(has_focuser)]
                        (FocusPlot::VCurve, "V-curve"),
                    ], &pal).changed();
            });
            ui.separator();
            // Pipeline state, so a silent readout explains itself.
            let (text, color) = if !self.solve_enabled {
                ("Solve is off: enable it in the Plate Solve tab", warn)
            } else if self.focus_use_roi && self.image_viewer.roi_rect.is_none() {
                ("ROI only: drag a region on the image", warn)
            } else if self.focus_last.as_ref().is_some_and(|s| s.hfr_px.is_none()) {
                ("No measurable stars: too faint, saturated, or elongated", dim)
            } else {
                ("", dim)
            };
            if !text.is_empty() {
                ui.label(egui::RichText::new(text).color(color));
            }
        });
        #[cfg(has_focuser)]
        self.autofocus_bar(ui);
        ui.add_space(4.0);

        let latest = self.focus_history.latest().copied();
        let best = self.focus_history.best().copied();
        // Arcseconds per pixel from the last solve, when locked.
        let arcsec_per_px: Option<f64> = self.last_solve.as_ref().and_then(|s| s.as_ref().ok()).map(|sol| {
            sol.fov_rad.to_degrees() as f64 / sol.camera_model.image_width.max(1) as f64 * 3600.0
        });

        ui.horizontal_top(|ui| {
            // ── Readout column ──────────────────────────────────────────────
            ui.vertical(|ui| {
                ui.set_width(210.0);
                let big = egui::FontId::monospace(44.0);
                let mid = egui::FontId::monospace(20.0);
                let small = egui::FontId::proportional(12.0);

                ui.label(egui::RichText::new("HFR").color(dim).font(small.clone()));
                let hfr = latest.and_then(|p| p.hfr_px);
                let hfr_txt = hfr.map_or("--.--".to_string(), |h| format!("{:.2}", h));
                let hfr_color = match (hfr, best.and_then(|b| b.hfr_px)) {
                    (Some(h), Some(b)) if h <= b * 1.02 => good,
                    (Some(_), _) => pal.text_primary,
                    (None, _) => dim,
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(hfr_txt).font(big).color(hfr_color));
                    ui.vertical(|ui| {
                        ui.add_space(14.0);
                        ui.label(egui::RichText::new("px").color(dim).font(small.clone()));
                        if let (Some(h), Some(spp)) = (hfr, arcsec_per_px) {
                            ui.label(egui::RichText::new(format!("{:.2}\"", h as f64 * spp)).color(dim).font(small.clone()));
                        }
                    });
                });

                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Best").color(dim).font(small.clone()));
                    let best_txt = best.and_then(|b| b.hfr_px).map_or("--.--".to_string(), |h| format!("{:.2}", h));
                    ui.label(egui::RichText::new(best_txt).font(mid).color(good));
                    if let Some(p) = best.and_then(|b| b.focuser_pos) {
                        ui.label(egui::RichText::new(format!("@ {}", p)).color(dim).font(small.clone()));
                    }
                });

                ui.add_space(6.0);
                let stat = |ui: &mut egui::Ui, k: &str, v: String| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(k).color(dim).font(small.clone()));
                        ui.label(egui::RichText::new(v).font(egui::FontId::monospace(12.0)));
                    });
                };
                let (n, cand) = self.focus_last.as_ref().map_or((0, 0), |s| (s.stars.len(), s.candidates));
                stat(ui, "Stars", format!("{} of {}", n, cand));
                stat(ui, "Sharpness", latest.map_or("--".to_string(), |p| format!("{:.2}", p.sharpness)));
                if let Some(p) = latest.and_then(|p| p.focuser_pos) {
                    stat(ui, "Focuser", format!("{}", p));
                }
            });

            ui.separator();

            // ── Trend plot ──────────────────────────────────────────────────
            #[cfg(has_focuser)]
            if self.focus_plot == FocusPlot::VCurve {
                self.vcurve_plot(ui);
                return;
            }
            let (points, best_line, y_label): (Vec<[f64; 2]>, Option<f64>, &str) = match self.focus_plot {
                FocusPlot::Hfr => (
                    self.focus_history.iter().filter_map(|p| p.hfr_px.map(|h| [p.t, h as f64])).collect(),
                    best.and_then(|b| b.hfr_px).map(|h| h as f64),
                    "HFR (px)",
                ),
                FocusPlot::Sharpness => (
                    self.focus_history.iter().map(|p| [p.t, p.sharpness as f64]).collect(),
                    None,
                    "Sharpness",
                ),
                #[cfg(has_focuser)]
                FocusPlot::VCurve => unreachable!(),
            };
            let plot_height = ui.available_height().max(60.0);
            egui_plot::Plot::new("focus_trend")
                .height(plot_height)
                .y_axis_label(y_label)
                .x_axis_label("Time (s)")
                .show_axes([true, true])
                .allow_drag(false).allow_zoom(false).allow_scroll(false).allow_boxed_zoom(false)
                .show_grid([false, true])
                .include_y(0.0)
                .set_margin_fraction(egui::vec2(0.02, 0.1))
                .show(ui, |plot_ui| {
                    if let Some(b) = best_line {
                        plot_ui.hline(egui_plot::HLine::new("best", b).color(good).width(1.0).style(egui_plot::LineStyle::dashed_dense()));
                    }
                    if !points.is_empty() {
                        plot_ui.line(egui_plot::Line::new(y_label, egui_plot::PlotPoints::from(points)).color(pal.plot_line).width(1.5));
                    }
                });
        });
    }

    /// The autofocus row of the Focus tab: sweep parameters, Start/Abort,
    /// and the run's status.
    #[cfg(all(feature = "focus", has_focuser))]
    fn autofocus_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        let running = self.autofocus.as_ref().is_some_and(|a| a.is_running());
        let can_start = self.focuser.is_some() && self.solve_enabled && !running && self.live_focus_stream();
        let mut start = false;
        let mut abort = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Autofocus").strong().color(pal.accent));
            ui.add_enabled_ui(!running, |ui| {
                let field = |ui: &mut egui::Ui, tip: &str, label: &str, dv: egui::DragValue<'_>| {
                    widgets::tip(ui, tip, |ui| {
                        ui.label(egui::RichText::new(label).color(pal.text_secondary));
                        widgets::value_box(ui, widgets::VALUE_W, dv, &pal);
                    });
                };
                field(ui, "Focuser steps between sweep points. Aim for the HFR to roughly double from the centre to the ends of the sweep.", "Step",
                    egui::DragValue::new(&mut self.af_cfg.step).range(1..=100_000).speed(10));
                field(ui, "Sweep points each side of the current position.", "Points/side",
                    egui::DragValue::new(&mut self.af_cfg.points_per_side).range(1..=20));
                field(ui, "Frames measured at each point; their median is used.", "Frames/pt",
                    egui::DragValue::new(&mut self.af_cfg.frames_per_point).range(1..=20));
                field(ui, "Frames discarded after each move, so a frame partly exposed while the motor was turning is not measured. Raise this for long exposures.", "Settle",
                    egui::DragValue::new(&mut self.af_cfg.settle_frames).range(0..=10));
                field(ui, "Backlash margin: every position is approached from this many steps below, moving upward, so play in the drive cancels out.", "Overshoot",
                    egui::DragValue::new(&mut self.af_cfg.overshoot).range(0..=100_000).speed(10));
            });
            ui.separator();
            if running {
                if widgets::tip(ui, "Stop the run and return the focuser to where it started", |ui| widgets::styled_button(ui, "Abort", &pal).clicked()) {
                    abort = true;
                }
            } else {
                ui.add_enabled_ui(can_start, |ui| {
                    if widgets::tip(ui, "Sweep the focuser through the range, fit the V-curve, and move to its minimum", |ui| widgets::primary_button(ui, "Start", &pal).clicked()) {
                        start = true;
                    }
                });
            }
            let (text, color) = if self.focuser.is_none() {
                ("Connect a focuser in the side panel".to_string(), pal.status_warn)
            } else if !self.solve_enabled && !running {
                ("Needs Solve on".to_string(), pal.status_warn)
            } else if !running && !self.live_focus_stream() {
                ("Waiting for live camera frames".to_string(), pal.status_warn)
            } else if let Some(af) = &self.autofocus {
                let (done, total) = af.progress();
                let color = match af.outcome() {
                    Some(autofocus::Outcome::Focused { .. }) => pal.status_ok,
                    Some(_) => pal.status_warn,
                    None => pal.text_primary,
                };
                let text = if af.sweeping() {
                    format!("{} \u{2014} {done}/{total}", af.status())
                } else {
                    af.status().to_string()
                };
                (text, color)
            } else {
                (String::new(), pal.text_secondary)
            };
            if !text.is_empty() {
                ui.label(egui::RichText::new(text).color(color));
            }
        });
        if start {
            self.start_autofocus();
        }
        if abort {
            self.abort_autofocus();
        }
    }

    /// HFR against focuser position: the sweep points, the fitted hyperbola,
    /// its minimum, and where the focuser is now.
    #[cfg(all(feature = "focus", has_focuser))]
    fn vcurve_plot(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        let good = pal.status_ok;
        let Some(af) = self.autofocus.as_ref() else {
            ui.label(egui::RichText::new("No autofocus run yet").color(pal.text_secondary));
            return;
        };
        let pts: Vec<[f64; 2]> = af.points().iter().map(|p| [p.position as f64, p.hfr as f64]).collect();
        let fit = af.fit().copied();
        let fit_line: Option<Vec<[f64; 2]>> = fit.and_then(|f| {
            let lo = af.points().iter().map(|p| p.position).min()? as f64;
            let hi = af.points().iter().map(|p| p.position).max()? as f64;
            let n = 100;
            Some((0..=n).map(|i| {
                let x = lo + (hi - lo) * i as f64 / n as f64;
                [x, f.eval(x)]
            }).collect())
        });
        let current = self.focuser.as_ref().map(|f| f.position as f64);
        let target = af.current_target().map(|t| t as f64);
        let plot_height = ui.available_height().max(60.0);
        egui_plot::Plot::new("focus_vcurve")
            .height(plot_height)
            .y_axis_label("HFR (px)")
            .x_axis_label("Focuser position")
            .show_axes([true, true])
            .allow_drag(false).allow_zoom(false).allow_scroll(false).allow_boxed_zoom(false)
            .show_grid([true, true])
            .include_y(0.0)
            .set_margin_fraction(egui::vec2(0.05, 0.1))
            .show(ui, |plot_ui| {
                if let Some(line) = fit_line {
                    plot_ui.line(egui_plot::Line::new("fit", egui_plot::PlotPoints::from(line)).color(pal.plot_line).width(1.5));
                }
                if let Some(f) = fit {
                    plot_ui.vline(egui_plot::VLine::new("minimum", f.vertex).color(good).width(1.0).style(egui_plot::LineStyle::dashed_dense()));
                }
                if let Some(t) = target.filter(|_| af.is_running()) {
                    plot_ui.vline(egui_plot::VLine::new("target", t).color(pal.text_secondary).width(1.0).style(egui_plot::LineStyle::dotted_dense()));
                }
                if let Some(c) = current {
                    plot_ui.vline(egui_plot::VLine::new("focuser", c).color(pal.accent).width(1.0));
                }
                if !pts.is_empty() {
                    plot_ui.points(egui_plot::Points::new("HFR", egui_plot::PlotPoints::from(pts)).radius(4.0).color(pal.accent));
                }
            });
    }

    #[cfg(has_focuser)]
    /// Side-panel Focuser section: a device picker when nothing is open;
    /// otherwise position, a target field with Move/Halt, and jog buttons.
    pub(super) fn focuser_section(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        let mut action: Option<FocuserUiAction> = None;
        section(ui, "Focuser", &pal, |ui| {
            let label_w = 65.0;
            match self.focuser.as_mut() {
                None => {
                    #[cfg(feature = "eaf")]
                    {
                        let names: Vec<String> = self.eaf_devices.iter().map(|d| format!("{} #{}", d.name, d.id)).collect();
                        let opts: Vec<(usize, &str)> = names.iter().enumerate().map(|(i, n)| (i, n.as_str())).collect();
                        let scanning = self.eaf_scan.is_some();
                        ui.horizontal(|ui| {
                            if scanning {
                                ui.label(egui::RichText::new("Scanning\u{2026}").color(pal.text_secondary));
                            } else if opts.is_empty() {
                                ui.label(egui::RichText::new("No EAF found").color(pal.text_secondary));
                            } else {
                                widgets::combo_box(ui, "eaf_pick", "", &mut self.eaf_selected, &opts, &pal).changed();
                                if widgets::tip(ui, "Open the selected focuser", |ui| widgets::styled_button(ui, "Open", &pal).clicked()) {
                                    action = Some(FocuserUiAction::Connect(self.eaf_selected));
                                }
                            }
                            ui.add_enabled_ui(!scanning, |ui| {
                                if widgets::tip(ui, "Scan USB again for EAF focusers", |ui| widgets::styled_button(ui, "Refresh", &pal).clicked()) {
                                    action = Some(FocuserUiAction::Refresh);
                                }
                            });
                        });
                    }
                    #[cfg(not(feature = "eaf"))]
                    ui.label(egui::RichText::new("None. A ToupTek camera's focuser port appears here when the camera is opened.").color(pal.text_secondary).small());
                }
                Some(f) => {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(f.name()).size(13.0).color(pal.accent));
                        if let Some(t) = f.temperature_c {
                            widgets::tip(ui, "Temperature at the focuser; note it with a good focus and refocus when it drifts", |ui| {
                                ui.label(egui::RichText::new(format!("{t:.1} \u{b0}C")).color(pal.text_secondary));
                            });
                        }
                        if f.hand_control {
                            ui.label(egui::RichText::new("hand control").color(pal.status_warn).small());
                        }
                    });
                    let max_step = f.max_step();
                    egui::Grid::new("focuser_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Position"); });
                        let pos_text = match (f.moving, f.last_target) {
                            (true, Some(t)) => format!("{} \u{2192} {}", f.position, t),
                            (true, None) => format!("{} (moving)", f.position),
                            (false, _) => f.position.to_string(),
                        };
                        ui.label(egui::RichText::new(pos_text).monospace().size(12.0));
                        ui.end_row();

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Target"); });
                        ui.horizontal(|ui| {
                            widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut f.target).range(0..=max_step).speed(10), &pal);
                            if widgets::tip(ui, "Move to the target position", |ui| widgets::styled_button(ui, "Move", &pal).clicked()) {
                                let t = f.target;
                                f.move_to(t);
                            }
                            if widgets::tip(ui, "Stop the focuser where it is", |ui| widgets::styled_button(ui, "Halt", &pal).clicked()) {
                                f.halt();
                            }
                        });
                        ui.end_row();

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Jog"); });
                        ui.horizontal(|ui| {
                            if widgets::tip(ui, "Step inward by the jog size", |ui| widgets::styled_button(ui, "\u{2212}", &pal).clicked()) {
                                let t = (f.position - f.jog).max(0);
                                f.target = t;
                                f.move_to(t);
                            }
                            widgets::tip(ui, "Jog size, steps", |ui| {
                                widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut f.jog).range(1..=max_step).speed(5), &pal);
                            });
                            if widgets::tip(ui, "Step outward by the jog size", |ui| widgets::styled_button(ui, "+", &pal).clicked()) {
                                let t = (f.position + f.jog).min(max_step);
                                f.target = t;
                                f.move_to(t);
                            }
                        });
                        ui.end_row();
                    });
                    if !f.is_camera_bound() {
                        ui.add_space(4.0);
                        if widgets::tip(ui, "Close the focuser", |ui| widgets::styled_button(ui, "Disconnect", &pal).clicked()) {
                            action = Some(FocuserUiAction::Disconnect);
                        }
                    }
                }
            }
        });
        match action {
            #[cfg(feature = "eaf")]
            Some(FocuserUiAction::Refresh) => self.refresh_eaf_devices(),
            #[cfg(feature = "eaf")]
            Some(FocuserUiAction::Connect(i)) => self.connect_eaf(i),
            Some(FocuserUiAction::Disconnect) => self.disconnect_focuser(),
            None => {}
        }
    }
}
