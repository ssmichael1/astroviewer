//! Plate solve controls, calibration and results.
use super::*;

impl ViewerApp {
    pub(super) fn plate_solve_content(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal();
        // ── Top bar: solve toggle + database + FOV + status + reset ─────────
        ui.horizontal(|ui| {
            // Master switch for the whole pipeline: extraction and solving.
            let was_enabled = self.solve_enabled;
            widgets::tip(ui, "Run centroid extraction and plate solving on live frames.\nOff: frames skip the solver thread entirely, freeing the CPU; centroid and star overlays clear.", |ui| {
                widgets::styled_checkbox(ui, &mut self.solve_enabled, "Solve", &pal).changed();
            });
            if was_enabled && !self.solve_enabled {
                self.reset_solve();
            }
            // Overlay switches live beside the pipeline that produces them.
            widgets::tip(ui, "Marks at extracted star centroids, cyan (faint) to yellow (bright); zoom in for the shape ellipse. Hold H to hide all overlays", |ui| {
                widgets::styled_checkbox(ui, &mut self.show_centroids, "Centroids", &pal).changed();
            });
            widgets::tip(
                ui,
                "Mark each centroid by what the catalog says about it:\n\
                 +  used in the solve\n\
                 ×  catalog star, not used in the solve\n\
                 amber ring  bright, but no catalog star there\n\
                 side ticks  faint, no catalog star found\n\
                 Hold H to hide all overlays",
                |ui| {
                widgets::styled_checkbox(ui, &mut self.show_matched_stars, "Matched", &pal).changed();
            });
            widgets::tip(ui, "Labels for named bright stars in the solved field (needs Centroids and Matched)", |ui| {
                widgets::styled_checkbox(ui, &mut self.show_star_names, "Names", &pal).changed();
            });
            ui.separator();

            // Database
            if self.gen_rx.is_some() {
                ui.add(egui::Spinner::new().size(14.0));
                let secs = self.gen_started.map_or(0.0, |t| t.elapsed().as_secs_f32());
                ui.label(egui::RichText::new(format!("Building star database… {:.0}s", secs))
                    .color(pal.status_warn));
            } else if let Some(load) = self.db_load.as_ref() {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(egui::RichText::new(format!("Loading star database… {:.0}s", load.started.elapsed().as_secs_f32()))
                    .color(pal.status_warn));
            } else if self.solver_db.is_none() {
                if widgets::tip(ui, "Load a tetra3 pattern database (.bin)", |ui| widgets::styled_button(ui, "Load Database...", &pal).clicked()) {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Database", &["bin"])
                        .pick_file()
                    {
                        self.load_solver_db(&path, false);
                    }
                }
                // Offer to build the default database from the bundled catalog.
                if self.solver_catalog_path.is_some()
                    && widgets::tip(ui, "Generate the default 5–50° database from the bundled Gaia catalog (one time, cached)", |ui| {
                        widgets::styled_button(ui, "Build default DB", &pal).clicked()
                    })
                {
                    self.start_solver_generation();
                }
            } else {
                ui.label(egui::RichText::new("DB").color(pal.status_ok));
                if widgets::styled_button(ui, "Unload", &pal).clicked() {
                    self.solver_db = None;
                    self.reset_solve();
                }
            }

            ui.separator();

            // Camera model
            if self.camera_model.is_none() {
                if widgets::tip(ui, "Load a camera model (.bin): focal length and distortion from a prior calibration", |ui| widgets::styled_button(ui, "Load Calib...", &pal).clicked()) {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Camera Model", &["bin"])
                        .pick_file()
                    {
                        match tetra3::CameraModel::load_from_file(&path) {
                            Ok(cam) => {
                                self.add_log(LogEntry::info(format!(
                                    "Camera model: f={:.1}px, {}x{}, FOV {:.2}°",
                                    cam.focal_length_px, cam.image_width, cam.image_height, cam.fov_deg(),
                                )));
                                self.fov_estimate_deg = cam.fov_deg() as f32;
                                self.camera_model = Some(cam);
                                self.camera_model_path = Some(path);
                            }
                            Err(e) => self.add_log(LogEntry::error(format!("Camera model load failed: {}", e))),
                        }
                    }
                }
            } else {
                ui.label(egui::RichText::new("Cal").color(pal.status_ok));
                if widgets::styled_button(ui, "Unload", &pal).clicked() {
                    self.camera_model = None;
                    self.camera_model_path = None;
                }
            }

            ui.separator();

            // FOV
            ui.label("FOV:");
            widgets::value_box(ui, widgets::VALUE_W, egui::DragValue::new(&mut self.fov_estimate_deg)
                .range(1.0..=60.0).speed(0.5).suffix("°").fixed_decimals(1), &pal)
                .on_hover_text("Estimated horizontal field of view. Bounds the pattern search until the first solve locks, then tracks the solved value.");

            ui.separator();

            // Solve status
            if self.solver_db.is_some() {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(75.0, 18.0), egui::Sense::hover());
                let (text, color) = if !self.solve_enabled {
                    ("Off", pal.text_secondary)
                // A lock stays "Locked" while the next frame solves; flipping
                // to an amber "Solving" between every pair of good solutions
                // read as trouble.
                } else if self.last_solve.as_ref().is_some_and(|s| s.is_ok()) {
                    ("Locked", pal.status_ok)
                } else if self.solve_busy {
                    ("Solving...", pal.status_warn)
                } else {
                    ("Searching...", pal.text_secondary)
                };
                ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), color);
            }

            ui.separator();

            // Centroid count (always shown, even when overlay is off)
            if self.centroid_count > 0 {
                ui.label(egui::RichText::new(format!("{} stars", self.centroid_count)).color(pal.text_secondary));
            }

            // Reset defaults (far right)
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::tip(ui, "Restore every extraction parameter to its default.\nDouble-click a parameter's name to reset just that one.", |ui| widgets::styled_button(ui, "Reset", &pal).clicked()) {
                    self.centroid_config = tetra3::CentroidExtractionConfig::default();
                }
            });
        });

        // ── Loaded database details ─────────────────────────────────────────
        if let Some(db) = self.solver_db.as_ref() {
            let p = &db.props;
            let name = self
                .solver_db_path
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "database".to_string());

            ui.add_space(3.0);
            egui::Frame::new()
                .fill(pal.bg_surface)
                .stroke(egui::Stroke::new(1.0, pal.section_border))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin { left: 8, right: 8, top: 5, bottom: 5 })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let dim = |ui: &mut egui::Ui, s: String| {
                        ui.label(egui::RichText::new(s).size(12.0).color(pal.text_secondary));
                    };
                    let sep = |ui: &mut egui::Ui| {
                        ui.label(egui::RichText::new("•").size(12.0).color(pal.border));
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(&name).size(12.0).strong().color(pal.text_primary));
                        sep(ui);
                        dim(ui, format!("{} patterns", p.num_patterns));
                        sep(ui);
                        dim(ui, format!("{} stars", db.star_vectors.len()));
                        sep(ui);
                        dim(ui, format!("FOV {:.1}–{:.1}°", p.min_fov_rad.to_degrees(), p.max_fov_rad.to_degrees()));
                        sep(ui);
                        dim(ui, format!("mag ≤ {:.1}", p.star_max_magnitude));
                        sep(ui);
                        dim(ui, format!("err {:.4} / {} bins", p.pattern_max_error, p.pattern_bins));
                        sep(ui);
                        dim(ui, format!("verify {}/FOV", p.verification_stars_per_fov));
                        sep(ui);
                        dim(ui, format!("epoch {} · PM {:.0}", p.epoch_equinox, p.epoch_proper_motion_year));
                    });
                    if let Some(cam) = self.camera_model.as_ref() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new("calib").size(12.0).strong().color(pal.text_primary));
                            sep(ui);
                            dim(ui, format!("f = {:.1} px", cam.focal_length_px));
                            sep(ui);
                            dim(ui, format!("{}×{}", cam.image_width, cam.image_height));
                            sep(ui);
                            dim(ui, format!("FOV {:.2}°", cam.fov_deg()));
                        });
                    }
                });
        }

        // ── Centroid parameters (compact horizontal grid) ───────────────────
        ui.add_space(2.0);
        let total_w = ui.available_width();
        let col_w = (total_w / 3.0 - 4.0).max(100.0);
        let label_w = 92.0;
        let slider_w = (col_w - label_w - 8.0).max(40.0);

        // Name on the left, value right-aligned in a mono column so the numbers
        // line up into a scannable column directly before each slider.
        // Double-clicking a name resets just that parameter (applied after the
        // rows, once each slider has written its value back).
        let reset_param: std::cell::Cell<Option<&'static str>> = std::cell::Cell::new(None);
        let param_label = |ui: &mut egui::Ui, name: &'static str, value: &str| {
            ui.allocate_ui(egui::vec2(label_w, widgets::CONTROL_H), |ui| {
                ui.set_min_width(label_w);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let name_resp = ui.add(egui::Label::new(egui::RichText::new(name).size(12.0).color(pal.text_secondary)).sense(egui::Sense::click()));
                    if name_resp.double_clicked() {
                        reset_param.set(Some(name));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(value).size(12.0).monospace().color(pal.text_primary));
                    });
                });
            });
        };

        // Row 1
        ui.horizontal(|ui| {
            widgets::tip(ui, "Detection threshold: a star's matched-filter signal-to-noise ratio must exceed this; higher keeps only brighter stars", |ui| {
                param_label(ui, "SNR", &format!("{:.1}", self.centroid_config.sigma_threshold));
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_bare(ui, &mut self.centroid_config.sigma_threshold, 2.0..=20.0, &pal).changed();
                });
            });

            // The measured width rides in the tooltip so the slider can be
            // matched to the optics from a real frame.
            let psf_tip = match self.psf_sigma_estimate {
                Some(m) => format!("Expected star width: Gaussian σ in pixels (FWHM / 2.355). Sets the detection kernel and measurement window. Measured on the last frame: {m:.2} px"),
                None => "Expected star width: Gaussian σ in pixels (FWHM / 2.355). Sets the detection kernel and measurement window".to_string(),
            };
            widgets::tip(ui, &psf_tip, |ui| {
                param_label(ui, "PSF σ", &format!("{:.1}", self.centroid_config.psf_sigma));
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_bare(ui, &mut self.centroid_config.psf_sigma, 0.5..=10.0, &pal).changed();
                });
            });

            let mut v = self.centroid_config.max_pixels as f32;
            widgets::tip(ui, "Largest region accepted; rejects trails, glare and stray-light blobs (log-spaced slider)", |ui| {
                param_label(ui, "Max px", &format!("{}", self.centroid_config.max_pixels));
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_log_bare(ui, &mut v, 10.0..=100000.0, &pal).changed();
                });
            });
            self.centroid_config.max_pixels = v as usize;
        });

        // Row 2
        ui.horizontal(|ui| {
            let mut v = self.centroid_config.max_centroids.unwrap_or(0) as f32;
            let val = if self.centroid_config.max_centroids.is_none() { "all".into() } else { format!("{}", v.round() as usize) };
            widgets::tip(ui, "Keep only the N brightest centroids for solving; 0 = all", |ui| {
                param_label(ui, "Max stars", &val);
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_bare(ui, &mut v, 0.0..=500.0, &pal).changed();
                });
            });
            self.centroid_config.max_centroids = if (v as usize) == 0 { None } else { Some(v.round() as usize) };

            let mut v = self.centroid_config.bg_block_size as f32;
            widgets::tip(ui, "Background and noise grid cell size in pixels; roughly 1–3% of the image width", |ui| {
                param_label(ui, "BG cell", &format!("{} px", self.centroid_config.bg_block_size));
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_bare(ui, &mut v, 8.0..=256.0, &pal).changed();
                });
            });
            self.centroid_config.bg_block_size = (v.round() as u32).max(1);

            let mut v = self.centroid_config.max_elongation.unwrap_or(0.0);
            let val = if self.centroid_config.max_elongation.is_none() { "off".into() } else { format!("{:.1}", v) };
            widgets::tip(ui, "Reject detections whose major/minor axis ratio exceeds this (trails, close doubles); below 1 = off", |ui| {
                param_label(ui, "Max elong", &val);
                ui.allocate_ui(egui::vec2(slider_w, widgets::CONTROL_H), |ui| {
                    widgets::styled_slider_bare(ui, &mut v, 0.0..=10.0, &pal).changed();
                });
            });
            // A ratio below 1 cannot occur, and tetra3 rejects it as a limit.
            self.centroid_config.max_elongation = if v < 1.0 { None } else { Some(v) };
        });

        // Row 3
        ui.horizontal(|ui| {
            widgets::tip(ui, "Reject detections much narrower than the PSF (hot pixels, cosmic rays). Turn off for severely undersampled stars", |ui| {
                widgets::styled_checkbox(ui, &mut self.centroid_config.reject_hot_pixels, "Reject hot pixels", &pal).changed();
            });
        });

        if let Some(name) = reset_param.get() {
            let def = tetra3::CentroidExtractionConfig::default();
            let cfg = &mut self.centroid_config;
            match name {
                "SNR" => cfg.sigma_threshold = def.sigma_threshold,
                "PSF σ" => cfg.psf_sigma = def.psf_sigma,
                "Max px" => cfg.max_pixels = def.max_pixels,
                "Max stars" => cfg.max_centroids = def.max_centroids,
                "BG cell" => cfg.bg_block_size = def.bg_block_size,
                "Max elong" => cfg.max_elongation = def.max_elongation,
                _ => {}
            }
        }

        if let Some(ref err) = self.extract_error {
            ui.add_space(2.0);
            ui.label(egui::RichText::new(format!("Extraction failed: {err}")).color(pal.status_err));
        }

        // ── Solve results ───────────────────────────────────────────────────
        if let Some(ref result) = self.last_solve {
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            match result {
                Ok(sol) => {
                    ui.horizontal_wrapped(|ui| {
                        let mono = egui::FontId::monospace(12.0);
                        let dim = pal.text_secondary;
                        let sp = 10.0;
                        let crval = sol.crval_rad;
                        ui.label(egui::RichText::new("RA").color(dim));
                        ui.label(egui::RichText::new(format!("{:.4}°", crval[0].to_degrees())).font(mono.clone()));
                        ui.add_space(sp);
                        ui.label(egui::RichText::new("Dec").color(dim));
                        ui.label(egui::RichText::new(format!("{:.4}°", crval[1].to_degrees())).font(mono.clone()));
                        ui.add_space(sp);
                        ui.label(egui::RichText::new("FOV").color(dim));
                        ui.label(egui::RichText::new(format!("{:.2}°", sol.fov_rad.to_degrees())).font(mono.clone()));
                        ui.add_space(sp);
                        let ifov = sol.fov_rad.to_degrees() as f64
                            / sol.camera_model.image_width.max(1) as f64
                            * 3600.0;
                        ui.label(egui::RichText::new("IFOV").color(dim));
                        ui.label(egui::RichText::new(format!("{:.2}\"/px", ifov)).font(mono.clone()));
                        ui.add_space(sp);
                        ui.label(egui::RichText::new("Rot").color(dim));
                        ui.label(egui::RichText::new(format!("{:.2}°", sol.theta_rad.to_degrees())).font(mono.clone()));
                        ui.add_space(sp);
                        ui.label(egui::RichText::new("Stars").color(dim));
                        ui.label(egui::RichText::new(format!("{}", sol.num_matches)).font(mono.clone()));
                        ui.add_space(sp);
                        if let Some(f) = &self.last_field_match {
                            let ident = ui.label(egui::RichText::new("Identified").color(dim));
                            let count = ui.label(
                                egui::RichText::new(format!("{}/{}", f.identified, f.states.len()))
                                    .font(mono.clone()),
                            );
                            let tip = format!(
                                "Centroids with a catalog star within {:.1} px, out of all detected.\n\
                                 The solve itself uses only the brightest {}; residual of all pairs {:.2} px.",
                                f.radius_px,
                                self.solver_db.as_ref().map_or(0, |db| db.props.verification_stars_per_fov),
                                f.rms_px,
                            );
                            ident.on_hover_text(&tip);
                            count.on_hover_text(&tip);
                            ui.add_space(sp);
                        }
                        ui.label(egui::RichText::new("RMSE").color(dim));
                        ui.label(egui::RichText::new(format!("{:.1}\"", sol.rmse_rad.to_degrees() * 3600.0)).font(mono.clone()));
                        ui.add_space(sp);
                        ui.label(egui::RichText::new("Extract").color(dim));
                        ui.label(egui::RichText::new(format!("{:.0}ms", self.centroid_time_ms)).font(mono.clone()));
                        ui.add_space(sp);
                        ui.label(egui::RichText::new("Solve").color(dim));
                        ui.label(egui::RichText::new(format!("{:.0}ms", sol.solve_time_ms)).font(mono));
                    });
                }
                Err(fail) => {
                    let msg = match fail.status {
                        tetra3::SolveStatus::NoMatch => "No match",
                        tetra3::SolveStatus::Timeout => "Timed out",
                        tetra3::SolveStatus::TooFew => "Too few stars",
                        tetra3::SolveStatus::InvalidConfig => "Invalid solver config",
                    };
                    ui.label(egui::RichText::new(msg).color(pal.status_err));
                }
            }
        }
    }
}
