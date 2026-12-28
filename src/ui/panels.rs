//! Side panel, tab strip, histogram and log.
use super::*;

impl ViewerApp {
    // ── Side panel ──────────────────────────────────────────────────────────

    pub(super) fn side_panel(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();

        // Poll pending FITS file dialog result (outside section closure)
        if let Some(rx) = &self.pending_fits_path {
            if let Ok(result) = rx.try_recv() {
                if let Some(path) = result {
                    self.start_fits(path);
                }
                self.pending_fits_path = None;
            }
        }

        section(ui, "Camera", &pal, |ui| {
            // Current source status line
            ui.label(egui::RichText::new(self.source_label()).size(13.0).color(pal.accent));

            if let Some(err) = &self.camera_error {
                ui.label(egui::RichText::new(err).color(pal.status_err).small());
            }

            // Source-specific settings
            if let CameraSource::FitsFile(_) = &self.camera_source {
                ui.add_space(4.0);
                let mut fps = self.fits_fps.load(Ordering::Relaxed);
                let changed = widgets::tip(ui, "Rate at which frames of the FITS file are replayed (loops)", |ui| {
                    widgets::styled_slider_u32(ui, &mut fps, 1..=60, "Playback FPS", &pal).changed()
                });
                if changed {
                    self.fits_fps.store(fps, Ordering::Relaxed);
                }
                // Transport: scrub, single-step and pause a multi-frame file.
                let nframes = self.fits_frames.as_ref().map_or(0, |f| f.num_frames());
                if nframes > 1 && matches!(self.capture_state, CaptureState::Fits { .. }) {
                    let pos = self.fits_playback.pos.load(Ordering::Relaxed).min(nframes - 1);
                    let mut frame_no = pos as u32 + 1;
                    let scrubbed = widgets::tip(ui, "Drag to jump to a frame of the file", |ui| {
                        widgets::styled_slider_u32(ui, &mut frame_no, 1..=nframes as u32, "Frame", &pal).changed()
                    });
                    if scrubbed && frame_no as usize != pos + 1 {
                        self.fits_seek(frame_no as i64 - 1);
                    }
                    let paused = self.fits_playback.paused.load(Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        if widgets::tip(ui, "Previous frame (,)", |ui| widgets::styled_button(ui, "\u{25C0}", &pal).clicked()) {
                            self.fits_step(-1);
                        }
                        let (label, tip) = if paused { ("Play", "Resume playback") } else { ("Pause", "Hold the current frame") };
                        if widgets::tip(ui, tip, |ui| widgets::styled_button(ui, label, &pal).clicked()) {
                            if paused { self.play_or_resume(); } else { self.pause_or_stop(); }
                        }
                        if widgets::tip(ui, "Next frame (.)", |ui| widgets::styled_button(ui, "\u{25B6}", &pal).clicked()) {
                            self.fits_step(1);
                        }
                        ui.label(egui::RichText::new(format!("{} / {}", pos + 1, nframes)).monospace().size(12.0).color(pal.text_secondary));
                    });
                }
            }

            // Everything about choosing a source — device lists, manual
            // addresses, FITS files — lives in the Connect dialog.
            ui.add_space(6.0);
            let tip = format!("Choose a camera, INDI server, or FITS file ({})", ui.ctx().format_shortcut(&SC_CONNECT));
            if widgets::tip(ui, &tip, |ui| widgets::styled_button(ui, "Connect\u{2026}", &pal).clicked()) {
                self.connect_dialog_open = true;
            }
        });

        ui.add_space(4.0);

        #[cfg(has_focuser)]
        {
            self.focuser_section(ui);
            ui.add_space(4.0);
        }

        section(ui, "Display", &pal, |ui| {
            let cmap_options: Vec<(ColormapKind, &str)> = ColormapKind::ALL.iter().map(|&k| (k, k.name())).collect();
            let label_w = 65.0;
            egui::Grid::new("display_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Colormap"); });
                let changed = widgets::tip(ui, "False-color palette applied to the scaled pixel values", |ui| {
                    widgets::combo_box(ui, "colormap", "", &mut self.colormap.kind, &cmap_options, &pal).changed()
                });
                if changed {
                    self.colormap = Colormap::new(self.colormap.kind);
                }
                ui.end_row();

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Scale"); });
                widgets::tip(ui, "How the display min/max are chosen.\nFull Range: the sensor bit depth.\nAuto: this frame's min and max.\nZScale: robust range that ignores outliers (DS9-style).\nManual: set below, or drag the lines on the histogram.", |ui| {
                    widgets::combo_box(ui, "scale_mode", "", &mut self.scale_mode, ScaleMode::ALL, &pal).changed();
                });
                ui.end_row();

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Transfer"); });
                widgets::tip(ui, "Linear (with gamma), or asinh to compress a high dynamic range so faint detail and bright cores both stay visible", |ui| {
                    widgets::combo_box(ui, "transfer_fn", "", &mut self.display_params.transfer, imageview::TransferFn::ALL, &pal).changed();
                });
                ui.end_row();

                let gamma_label = match self.display_params.transfer {
                    imageview::TransferFn::Linear => "Gamma",
                    imageview::TransferFn::Asinh => "Alpha",
                };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label(gamma_label); });
                ui.horizontal(|ui| {
                    // Asinh softening benefits from much larger values than gamma:
                    // faint-end boost is alpha/asinh(alpha), so alpha ~1000 gives ~130x.
                    let log_max = match self.display_params.transfer {
                        imageview::TransferFn::Linear => 1.0,
                        imageview::TransferFn::Asinh => 3.0,
                    };
                    let mut log_gamma = self.display_params.gamma.log10().min(log_max);
                    let gamma_tip = match self.display_params.transfer {
                        imageview::TransferFn::Linear => "Gamma: below 1 brightens faint detail, above 1 darkens it (log-spaced slider)",
                        imageview::TransferFn::Asinh => "Asinh softening: larger values boost the faint end more strongly (log-spaced slider)",
                    };
                    widgets::tip(ui, gamma_tip, |ui| {
                        ui.allocate_ui(egui::vec2(100.0, widgets::CONTROL_H), |ui| {
                            widgets::styled_slider_bare(ui, &mut log_gamma, -1.0..=log_max, &pal).changed();
                        });
                    });
                    self.display_params.gamma = 10.0_f32.powf(log_gamma);
                    ui.label(egui::RichText::new(format!("{:.2}", self.display_params.gamma)).monospace().size(12.0));
                });
                ui.end_row();

                if matches!(self.display_params.transfer, imageview::TransferFn::Asinh) {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.set_width(label_w); ui.label("Offset"); });
                    ui.horizontal(|ui| {
                        let was_auto = self.asinh_auto_offset;
                        widgets::tip(ui, "Asinh pivot: the stretch is linear below this level and logarithmic above it.\nAuto tracks the frame median, a robust sky-background estimate.", |ui| {
                            widgets::styled_checkbox(ui, &mut self.asinh_auto_offset, "Auto", &pal).changed();
                        });
                        if self.asinh_auto_offset {
                            // Refresh immediately on toggle rather than waiting
                            // for the next frame (matters for paused sources).
                            if !was_auto {
                                if let Some(f) = &self.current_frame {
                                    self.display_params.asinh_offset = f.hist.percentile(0.5);
                                }
                            }
                        } else {
                            let (off_lo, off_hi) = (self.display_params.scale_min, self.display_params.scale_max);
                            ui.allocate_ui(egui::vec2(100.0, widgets::CONTROL_H), |ui| {
                                widgets::styled_slider_bare(ui, &mut self.display_params.asinh_offset, off_lo..=off_hi, &pal).changed();
                            });
                        }
                        ui.label(egui::RichText::new(format!("{:.1}", self.display_params.asinh_offset)).monospace().size(12.0));
                    });
                    ui.end_row();
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 8.0);
                let tip = "Set the limits and stretch for the best view of this frame (T): \
                           black just under the sky background, white at the 99.9th percentile, \
                           asinh pivoted on the background. Switches Scale to Manual; adjust from there.";
                if widgets::tip(ui, tip, |ui| widgets::styled_button(ui, "Auto Stretch", &pal).clicked()) {
                    self.auto_stretch();
                }
                let reset_label = match self.display_params.transfer {
                    imageview::TransferFn::Linear => "Reset Gamma",
                    imageview::TransferFn::Asinh => "Reset Alpha",
                };
                if widgets::tip(ui, "Back to 1.0 (no stretch)", |ui| widgets::styled_button(ui, reset_label, &pal).clicked()) {
                    self.display_params.gamma = 1.0;
                }
            });
            if self.scale_mode == ScaleMode::Manual {
                ui.add_space(4.0);
                let (range_lo, range_hi) = if self.bg_subtract_enabled {
                    self.bg_hist_range.unwrap_or((-1000.0, 1000.0))
                } else {
                    let max = self.current_frame.as_ref().map(|f| ((1u64 << f.bit_depth) - 1) as f32).unwrap_or(65535.0);
                    (0.0, max)
                };
                // One row per limit: a slider for coarse moves and an exact
                // entry beside it (the slider is coarse over a 16-bit range).
                let step = ((range_hi - range_lo) / 2000.0).max(0.01) as f64;
                let range_row = |ui: &mut egui::Ui, label: &str, value: &mut f32, tip: &str| {
                    widgets::tip(ui, tip, |ui| {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(egui::vec2(label_w, 20.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(label);
                            });
                            ui.allocate_ui(egui::vec2(100.0, widgets::CONTROL_H), |ui| {
                                widgets::styled_slider_bare(ui, value, range_lo..=range_hi, &pal).changed();
                            });
                            widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(value).range(range_lo..=range_hi).speed(step).max_decimals(1), &pal);
                        });
                    });
                };
                let dp = &mut self.display_params;
                range_row(ui, "Min", &mut dp.scale_min, "Pixel value mapped to the bottom of the colormap. Drag the slider, type a value, or drag the red line on the histogram.");
                range_row(ui, "Max", &mut dp.scale_max, "Pixel value mapped to the top of the colormap. Drag the slider, type a value, or drag the blue line on the histogram.");
                if dp.scale_max < dp.scale_min {
                    dp.scale_max = dp.scale_min;
                }
            } else {
                ui.label(format!("Range: {:.0} – {:.0}", self.display_params.scale_min, self.display_params.scale_max));
            }
            ui.add_space(6.0);
            widgets::tip(ui, "Pixel-coordinate ticks along the image edges", |ui| {
                widgets::styled_checkbox(ui, &mut self.display_params.show_axes, "Show Axes", &pal).changed();
            });
            widgets::tip(ui, "Colormap strip labeled with the current display range", |ui| {
                widgets::styled_checkbox(ui, &mut self.display_params.show_colorbar, "Show Colorbar", &pal).changed();
            });
        });

        ui.add_space(4.0);

        section(ui, "Background", &pal, |ui| {
            let can_bg = self.fits_frames.as_ref().is_some_and(|f| f.num_frames() > 1);
            let was_enabled = self.bg_subtract_enabled;
            if can_bg {
                widgets::tip(ui, "Subtract a per-pixel temporal percentile taken across every frame of the FITS file (computed on first use)", |ui| {
                    widgets::styled_checkbox(ui, &mut self.bg_subtract_enabled, "Subtract Background", &pal).changed();
                });
            } else {
                ui.add_enabled_ui(false, |ui| {
                    widgets::styled_checkbox(ui, &mut self.bg_subtract_enabled, "Subtract Background", &pal);
                });
                ui.label(egui::RichText::new("Load a multi-frame FITS to enable").weak().small());
            }
            if can_bg && self.bg_subtract_enabled {
                if self.pending_bg.is_some() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0));
                        ui.label(egui::RichText::new("Computing background…").small().color(pal.text_secondary));
                    });
                }
                let old_pct = self.bg_percentile;
                let mut pct_int = (self.bg_percentile * 100.0).round() as u32;
                widgets::tip(ui, "Percentile across frames taken as each pixel's background; lower rejects more of the moving stars", |ui| {
                    widgets::styled_slider_u32(ui, &mut pct_int, 10..=50, "Percentile", &pal).changed();
                });
                self.bg_percentile = pct_int as f32 / 100.0;
                if self.bg_percentile != old_pct {
                    self.recompute_background();
                }
            }
            if !was_enabled && self.bg_subtract_enabled {
                self.scale_mode = ScaleMode::Auto;
                self.bg_hist_range = None;
                if self.bg_computed_pct != Some(self.bg_percentile) {
                    self.recompute_background();
                }
            }
            if was_enabled && !self.bg_subtract_enabled {
                self.bg_hist_range = None;
            }
        });

        ui.add_space(4.0);

        section(ui, "Statistics", &pal, |ui| {
            let lw = 65.0;
            egui::Grid::new("stats_grid").num_columns(2).spacing([8.0, 3.0]).show(ui, |ui| {
                stat_row(ui, lw, "FPS", &format!("{:.1}", self.fps), &pal);
                #[cfg(feature = "gev")]
                if matches!(self.capture_state, CaptureState::Gev { .. }) {
                    stat_row(ui, lw, "Rx rate", &format!("{:.1} MB/s", self.gev_rate_mbps), &pal);
                }
                stat_row(ui, lw, "Dropped", &format!("{}", self.dropped_total()), &pal);
                if let Some(frame) = &self.current_frame {
                    stat_row(ui, lw, "Size", &format!("{} x {}", frame.width, frame.height), &pal);
                    stat_row(ui, lw, "Bit depth", &format!("{}", frame.bit_depth), &pal);
                    stat_row(ui, lw, "Mean", &format!("{:.1}", frame.mean), &pal);
                    stat_row(ui, lw, "Std Dev", &format!("{:.1}", frame.stddev), &pal);
                }
            });
            ui.add_space(4.0);
            if let (Some((px, py)), Some(val)) = (self.cursor_pixel, self.cursor_value) {
                ui.label(egui::RichText::new(format!("({}, {}) = {:.0}", px, py, val)).monospace());
            } else {
                ui.label(egui::RichText::new("Hover the image for a pixel value").small().color(pal.text_secondary));
            }
            #[cfg(feature = "starsolve")]
            if let Some((ra, dec)) = self.cursor_sky() {
                ui.label(egui::RichText::new(format_ra_dec(ra, dec)).monospace());
            }
        });
    }

    // ── Bottom panel tabs ───────────────────────────────────────────────────

    pub(super) fn bottom_panel_tabs(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        // The strip must measure exactly its own height: a collapsed panel
        // is sized from its content, so any extra allocation here pushes the
        // whole strip below the window. Restored at the end, since the tab
        // contents draw in this same ui and would inherit the change.
        let item_spacing_y = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;

        let avail = ui.available_rect_before_wrap();
        let bar_rect = egui::Rect::from_min_size(avail.min, egui::vec2(avail.width(), 28.0));
        ui.painter().rect_filled(bar_rect, egui::CornerRadius::ZERO, pal.tab_bar);

        ui.scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                // Unread warnings and errors show as a count on the Log tab.
                let unread = self.unread_log().count();
                let unread_err = self.unread_log().any(|e| matches!(e.level, LogLevel::Error));
                let badge_font = egui::FontId::new(10.0, egui::FontFamily::Proportional);
                let badge_w = |ui: &egui::Ui| {
                    ui.painter().layout_no_wrap(unread.to_string(), badge_font.clone(), pal.tab_active_text).size().x + 10.0
                };

                for tab in BottomTab::all() {
                    let label = tab.name();
                    let is_active = self.bottom_tab == tab && self.bottom_panel_open;
                    let badge = (tab == BottomTab::Log && unread > 0).then(|| badge_w(ui));
                    let font = egui::FontId::new(12.0, egui::FontFamily::Proportional);
                    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), pal.tab_active_text);
                    let tab_w = galley.size().x + 24.0 + badge.map_or(0.0, |w| w + 4.0);
                    let tab_rect = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::vec2(tab_w, 28.0),
                    );
                    let resp = ui.allocate_rect(tab_rect, egui::Sense::click());

                    if is_active {
                        ui.painter().rect_filled(tab_rect, egui::CornerRadius::ZERO, pal.tab_active_bg);
                        ui.painter().hline(
                            tab_rect.x_range(),
                            tab_rect.min.y,
                            egui::Stroke::new(2.0, pal.accent),
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(tab_rect, egui::CornerRadius::ZERO, pal.tab_hover_bg);
                    }

                    let text_color = if is_active { pal.tab_active_text } else { pal.tab_inactive_text };
                    let text_pos = match badge {
                        Some(w) => egui::Pos2::new(tab_rect.center().x - (w + 4.0) / 2.0, tab_rect.center().y),
                        None => tab_rect.center(),
                    };
                    ui.painter().text(text_pos, egui::Align2::CENTER_CENTER, label, font, text_color);
                    if let Some(w) = badge {
                        let color = if unread_err { pal.status_err } else { pal.status_warn };
                        let center = egui::Pos2::new(text_pos.x + galley.size().x / 2.0 + 4.0 + w / 2.0, tab_rect.center().y);
                        let rect = egui::Rect::from_center_size(center, egui::vec2(w, 14.0));
                        ui.painter().rect_filled(rect, egui::CornerRadius::same(7), color);
                        ui.painter().text(center, egui::Align2::CENTER_CENTER, unread.to_string(), badge_font.clone(), egui::Color32::WHITE);
                    }

                    if resp.clicked() {
                        self.bottom_tab = tab;
                        self.bottom_panel_open = true;
                    }
                }

                // Collapse / expand chevron at the far right of the strip.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    let glyph = if self.bottom_panel_open { "\u{25BC}" } else { "\u{25B2}" };
                    let tip = if self.bottom_panel_open { "Collapse the panel (B)" } else { "Expand the panel (B)" };
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, egui::CornerRadius::same(4), pal.tab_hover_bg);
                    }
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(9.0), pal.tab_inactive_text);
                    if resp.on_hover_text(tip).clicked() {
                        self.bottom_panel_open = !self.bottom_panel_open;
                    }
                });
            });
        });

        ui.allocate_rect(bar_rect, egui::Sense::hover());
        ui.spacing_mut().item_spacing.y = item_spacing_y;
    }

    pub(super) fn histogram_content(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        if self.current_frame.is_none() { return; }
        let has_rgb = self.current_frame.as_ref().is_some_and(|f| f.channel_hists.is_some()) && !self.bg_subtract_enabled;

        // ── Toolbar: Log Y, RGB, x-range ────────────────────────────────────
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            widgets::tip(ui, "Plot log₁₀(count + 1) so faint tails stay visible beside the sky peak", |ui| {
                widgets::styled_checkbox(ui, &mut self.hist_log_y, "Log Y", &pal).changed();
            });
            if has_rgb {
                ui.add_space(8.0);
                widgets::tip(ui, "Overlay per-channel R/G/B histograms of the raw Bayer mosaic (G sits ~2× higher: it covers half the sensor)", |ui| {
                    widgets::styled_checkbox(ui, &mut self.hist_rgb, "RGB", &pal).changed();
                });
            }
            ui.add_space(12.0);
            ui.label(egui::RichText::new("X axis").color(pal.text_secondary));
            widgets::tip(ui, "Full range: the sensor bit depth.\nFit data: the span of pixel values in this frame.\nDisplay range: the current scale min–max.", |ui| {
                widgets::combo_box(ui, "hist_x_range", "", &mut self.hist_x_range, HistXRange::ALL, &pal).changed();
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new("drag the red / blue lines to set a manual display range")
                        .size(11.0)
                        .color(pal.text_secondary),
                );
            });
        });

        // ── Curves for the selected window ──────────────────────────────────
        // Everything derived from the frame is pulled into locals here so the
        // borrow ends before the drag handler below mutates display state.
        let Some(frame) = &self.current_frame else { return };
        let hist = &frame.hist;
        let full_lo = hist.edges.first().copied().unwrap_or(0.0) as f64;
        let full_hi = hist.edges.last().copied().unwrap_or(65535.0) as f64;
        let bit_max = ((1u64 << frame.bit_depth) - 1) as f64;
        let smin = self.display_params.scale_min as f64;
        let smax = self.display_params.scale_max as f64;
        let manual = self.scale_mode == ScaleMode::Manual;

        let pad = |lo: f64, hi: f64| {
            let w = (hi - lo).max(1.0);
            (lo - w * 0.03, hi + w * 0.03)
        };
        let (lo, hi) = match self.hist_x_range {
            HistXRange::Full => (full_lo, full_hi),
            HistXRange::Data => {
                // Fit the bulk of the data (0.1–99.9 %), not its extremes: one
                // saturated or hot pixel would otherwise stretch the axis to
                // full scale and leave the histogram a sliver.
                let (data_lo, data_hi) = pad(hist.data_min as f64, hist.data_max as f64);
                let (p_lo, p_hi) = (hist.percentile(0.001) as f64, hist.percentile(0.999) as f64);
                let w = (p_hi - p_lo).max(16.0);
                let (mut lo, mut hi) = ((p_lo - w * 0.25).max(data_lo), (p_hi + w * 0.25).min(data_hi));
                // Keep user-placed lines reachable while fitted to the data.
                if manual { lo = lo.min(smin); hi = hi.max(smax); }
                (lo, hi)
            }
            HistXRange::Display => pad(smin, smax),
        };
        let (lo, hi) = (lo.max(full_lo), hi.min(full_hi));
        let (lo, hi) = if hi <= lo { (full_lo, full_hi) } else { (lo, hi) };

        let log_y = self.hist_log_y;
        let main_line = hist_line(hist, lo, hi, log_y);
        let rgb_lines: Vec<(&'static str, egui::Color32, Vec<[f64; 2]>)> = if has_rgb && self.hist_rgb {
            frame.channel_hists.as_ref().map_or(Vec::new(), |chs| {
                vec![
                    ("R", egui::Color32::from_rgb(235, 87, 87), hist_line(&chs[0], lo, hi, log_y)),
                    ("G", egui::Color32::from_rgb(76, 187, 106), hist_line(&chs[1], lo, hi, log_y)),
                    ("B", egui::Color32::from_rgb(96, 165, 250), hist_line(&chs[2], lo, hi, log_y)),
                ]
            })
        } else {
            Vec::new()
        };

        let plot_height = ui.available_height().max(80.0);
        let y_label = if log_y { "log₁₀(count+1)" } else { "" };

        // A single coarse "nice" step (~4-5 lines) across whatever window is
        // shown keeps the histogram surgical instead of graph-papery.
        let grid_step = {
            let raw = ((hi - lo) / 4.0).max(1e-6);
            let mag = 10f64.powf(raw.log10().floor());
            let norm = raw / mag;
            let nice = if norm < 1.5 { 1.0 } else if norm < 3.0 { 2.0 } else if norm < 7.0 { 5.0 } else { 10.0 };
            nice * mag
        };

        // One grab zone, in screen pixels, shared by the hover highlight, the
        // drag start, and the resize cursor, so the three always agree and the
        // target stays the same size at any panel width or x-range.
        const GRAB_PX: f64 = 12.0;
        let mut near_line = false;
        let plot_resp = egui_plot::Plot::new("histogram")
            .height(plot_height)
            .y_axis_label(y_label)
            .show_axes([true, false])
            .allow_drag(false).allow_zoom(false).allow_scroll(false).allow_boxed_zoom(false)
            .show_grid([true, false])
            .x_grid_spacer(egui_plot::uniform_grid_spacer(move |_| [grid_step, grid_step * 5.0, grid_step * 10.0]))
            .x_axis_label("Pixel Value")
            .include_x(lo)
            .include_x(hi)
            .include_y(0.0)
            .set_margin_fraction(egui::vec2(0.01, 0.0))
            .show(ui, |plot_ui| {
                plot_ui.line(
                    egui_plot::Line::new("histogram", egui_plot::PlotPoints::from(main_line))
                        .color(pal.plot_line)
                        .width(1.0)
                        .fill(0.0)
                        .fill_alpha(0.35),
                );
                for (name, color, pts) in rgb_lines {
                    plot_ui.line(
                        egui_plot::Line::new(name, egui_plot::PlotPoints::from(pts))
                            .color(color)
                            .width(1.0),
                    );
                }

                // Display-range lines, in every scale mode: dimmed when the
                // mode sets them automatically, solid once they are manual.
                // Dragging either one switches to Manual, so showing them is
                // what makes that discoverable.
                let grab_radius_data = GRAB_PX * plot_ui.transform().dvalue_dpos()[0].abs();
                let dragging_min = matches!(self.hist_drag, Some(HistDrag::Min));
                let dragging_max = matches!(self.hist_drag, Some(HistDrag::Max));
                let mut near_min = dragging_min;
                let mut near_max = dragging_max;
                if !dragging_min && !dragging_max {
                    if let Some(ptr) = plot_ui.pointer_coordinate() {
                        let dist_min = (ptr.x - smin).abs();
                        let dist_max = (ptr.x - smax).abs();
                        if dist_min < grab_radius_data && dist_min <= dist_max { near_min = true; }
                        else if dist_max < grab_radius_data { near_max = true; }
                    }
                }
                near_line = near_min || near_max;
                let line_style = |near: bool, bright: egui::Color32, base: (u8, u8, u8)| -> (egui::Color32, f32) {
                    if near {
                        (bright, 4.0)
                    } else if manual {
                        (egui::Color32::from_rgba_unmultiplied(base.0, base.1, base.2, 200), 3.0)
                    } else {
                        (egui::Color32::from_rgba_unmultiplied(base.0, base.1, base.2, 110), 2.0)
                    }
                };
                let (min_c, min_w) = line_style(near_min, egui::Color32::from_rgb(252, 85, 85), (220, 50, 50));
                plot_ui.vline(egui_plot::VLine::new("scale_min", smin).color(min_c).width(min_w).style(egui_plot::LineStyle::Solid));
                let (max_c, max_w) = line_style(near_max, egui::Color32::from_rgb(96, 165, 250), (59, 130, 246));
                plot_ui.vline(egui_plot::VLine::new("scale_max", smax).color(max_c).width(max_w).style(egui_plot::LineStyle::Solid));
            });

        // ── Drag handling ───────────────────────────────────────────────────
        if near_line || self.hist_drag.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if plot_resp.response.dragged_by(egui::PointerButton::Primary) {
            if let Some(ptr) = plot_resp.response.hover_pos() {
                let transform = plot_resp.transform;
                let plot_x = transform.value_from_position(ptr).x;
                let grab_radius_data = GRAB_PX * transform.dvalue_dpos()[0].abs();
                if plot_resp.response.drag_started() {
                    let dist_min = (plot_x - smin).abs();
                    let dist_max = (plot_x - smax).abs();
                    if dist_min < grab_radius_data && dist_min <= dist_max { self.hist_drag = Some(HistDrag::Min); }
                    else if dist_max < grab_radius_data { self.hist_drag = Some(HistDrag::Max); }
                }
                let (drag_lo, drag_hi) = if self.bg_subtract_enabled {
                    self.bg_hist_range.map(|(lo, hi)| (lo as f64, hi as f64)).unwrap_or((-1000.0, 1000.0))
                } else {
                    (0.0, bit_max)
                };
                match self.hist_drag {
                    Some(HistDrag::Min) => {
                        self.scale_mode = ScaleMode::Manual;
                        self.display_params.scale_min = plot_x.max(drag_lo).min(self.display_params.scale_max as f64 - 1.0) as f32;
                    }
                    Some(HistDrag::Max) => {
                        self.scale_mode = ScaleMode::Manual;
                        self.display_params.scale_max = plot_x.max(self.display_params.scale_min as f64 + 1.0).min(drag_hi) as f32;
                    }
                    None => {}
                }
            }
        }
        if plot_resp.response.drag_stopped() { self.hist_drag = None; }
    }

    pub(super) fn log_content(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        // Showing the tab acknowledges everything in it.
        self.log_seen = self.log.len();
        if widgets::styled_button(ui, "Clear", &pal).clicked() {
            self.log.clear();
        }
        ui.add_space(4.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for entry in self.log.iter().rev() {
                    let color = match entry.level {
                        LogLevel::Info => pal.text_secondary,
                        LogLevel::Warn => pal.status_warn,
                        LogLevel::Error => pal.status_err,
                    };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&entry.timestamp).monospace().size(11.0).color(pal.text_secondary));
                        ui.label(egui::RichText::new(&entry.message).size(12.0).color(color));
                    });
                }
            });
    }
}

/// Curve points, one per drawn bin, for the histogram bins overlapping `[lo, hi]`.
///
/// The stored histogram has `histogram::NUM_BINS` bins over its full range;
/// bins are merged `k` at a time so the curve carries about 300 points across
/// the visible window whatever the zoom. Merged y values are summed counts,
/// so the y scale is per drawn point, not per stored bin.
fn hist_line(h: &histogram::Histogram, lo: f64, hi: f64, log_y: bool) -> Vec<[f64; 2]> {
    const TARGET_POINTS: usize = 300;
    let n = h.counts.len();
    if n == 0 || h.edges.len() != n + 1 { return Vec::new(); }
    let e0 = h.edges[0] as f64;
    let bw = (h.edges[n] as f64 - e0) / n as f64;
    if !(bw > 0.0) { return Vec::new(); }
    let first = (((lo - e0) / bw).floor().max(0.0) as usize).min(n - 1);
    let last = (((hi - e0) / bw).ceil().max(0.0) as usize).min(n).max(first + 1);
    let k = ((last - first) / TARGET_POINTS).max(1);
    let mut pts = Vec::with_capacity((last - first) / k + 1);
    let mut i = first;
    while i < last {
        let j = (i + k).min(last);
        let c: u64 = h.counts[i..j].iter().sum();
        let y = if log_y { (c as f64 + 1.0).log10() } else { c as f64 };
        // One point at the bin centre. Drawing each bin as a flat step turns a
        // steep flank into a fine staircase, which reads as an outline as
        // thick as a step is wide.
        pts.push([e0 + (i + j) as f64 * 0.5 * bw, y]);
        i = j;
    }
    pts
}
