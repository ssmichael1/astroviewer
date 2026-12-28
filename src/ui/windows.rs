//! Source connection dialog and magnified ROI window.
use super::*;

impl ViewerApp {
    /// The Connect window: every backend's discovered devices plus inline
    /// address entry for addressed backends (GigE by IP, INDI server), all
    /// grouped under one roof so the Source menu and side panel stay small.
    pub(super) fn connect_dialog(&mut self, ctx: &egui::Context) {
        if !self.connect_dialog_open {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.connect_dialog_open = false;
            return;
        }
        let pal = self.pal();
        let mut keep_open = true;
        // Actions are collected during the UI pass and applied after it, so
        // the closure never re-enters &mut self.
        let mut connect: Option<CameraSource> = None;
        let mut manual_err: Option<String> = None;
        let mut refresh = false;
        let mut open_fits = false;

        egui::Window::new("Connect to Source")
            .open(&mut keep_open)
            .collapsible(false)
            .resizable(false)
            .default_width(300.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;

                if let Some(err) = &self.camera_error {
                    ui.label(egui::RichText::new(err).color(pal.status_err).small());
                }

                for b in sources::backends() {
                    ui.add_space(2.0);
                    connect_group_header(ui, b.name, &pal);

                    let mut any = false;
                    for d in self.discovered.iter().filter(|d| d.backend == b.name) {
                        any = true;
                        let text = d.title();
                        let is_current = self.camera_source == d.source;
                        if ui.selectable_label(is_current, egui::RichText::new(text).size(13.0)).clicked() {
                            connect = Some(d.source.clone());
                        }
                    }
                    if !any && b.discover.is_some() {
                        ui.label(egui::RichText::new("none found").italics().size(12.0).color(pal.text_secondary));
                    }

                    if let Some(spec) = &b.manual {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(spec.label).size(13.0));
                            let input = self.manual_inputs.entry(b.scheme).or_default();
                            let resp = ui.add(
                                egui::TextEdit::singleline(input)
                                    .hint_text(spec.hint)
                                    .desired_width(150.0),
                            );
                            let submitted =
                                resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if widgets::styled_button(ui, "Connect", &pal).clicked() || submitted {
                                match (spec.make_source)(input) {
                                    Ok(src) => connect = Some(src),
                                    Err(e) => manual_err = Some(e),
                                }
                            }
                        });
                    }
                }

                ui.add_space(2.0);
                connect_group_header(ui, "Files", &pal);
                let dialog_pending = self.pending_fits_path.is_some();
                if !dialog_pending && widgets::styled_button(ui, "Open FITS\u{2026}", &pal).clicked() {
                    open_fits = true;
                }

                ui.add_space(6.0);
                ui.separator();
                if widgets::styled_button(ui, "\u{27F3} Refresh", &pal).clicked() {
                    refresh = true;
                }
            });

        self.connect_dialog_open = keep_open;
        if let Some(e) = manual_err {
            self.camera_error = Some(e);
        }
        if refresh {
            self.refresh_sources();
        }
        if open_fits {
            self.open_fits_dialog();
            self.connect_dialog_open = false;
        }
        if let Some(src) = connect {
            self.camera_error = None;
            self.open_source(src);
            if self.camera_error.is_none() {
                self.connect_dialog_open = false;
            }
        }
    }

    pub(super) fn show_zoom_window(&mut self, ctx: &egui::Context) {
        let roi = match self.image_viewer.roi_rect {
            Some(r) => r,
            None => return,
        };
        let frame = match &self.current_frame {
            Some(f) => f,
            None => return,
        };

        let [x0, y0, x1, y1] = roi;
        let roi_w = (x1 - x0 + 1) as usize;
        let roi_h = (y1 - y0 + 1) as usize;
        if roi_w < 2 || roi_h < 2 { return; }

        // Recolor and re-upload only when the frame, ROI, or display params
        // changed — repaints happen far more often than any of those.
        let key = ZoomKey {
            frame_serial: self.frame_serial,
            roi,
            scale_min: self.display_params.scale_min,
            scale_max: self.display_params.scale_max,
            gamma: self.display_params.gamma,
            asinh_offset: self.display_params.asinh_offset,
            transfer: self.display_params.transfer,
            colormap: self.colormap.kind,
        };
        if self.zoom_key != Some(key) || self.zoom_texture.is_none() {
            self.zoom_key = Some(key);

            // Build zoomed RGBA from the ROI sub-region
            let npix = roi_w * roi_h;
            self.zoom_rgba.resize(npix * 4, 255);

            let range = self.display_params.scale_max - self.display_params.scale_min;
            let inv_range = if range > 0.0 { 1.0 / range } else { 1.0 };
            let inv_gamma = if self.display_params.gamma != 0.0 { 1.0 / self.display_params.gamma } else { 1.0 };
            let apply_gamma = (self.display_params.gamma - 1.0).abs() > 1e-4;
            let asinh_alpha = self.display_params.gamma;
            // Mirrors the pivoted asinh in ImageViewer::update_rgba.
            let (asinh_o, asinh_lo, asinh_norm): (f32, f32, f32) = if matches!(self.display_params.transfer, imageview::TransferFn::Asinh) {
                let o = ((self.display_params.asinh_offset - self.display_params.scale_min) * inv_range).clamp(0.0, 1.0);
                let lo = (-asinh_alpha * o).asinh();
                let hi = (asinh_alpha * (1.0 - o)).asinh();
                let norm = if hi > lo { 1.0 / (hi - lo) } else { 1.0 };
                (o, lo, norm)
            } else { (0.0, 0.0, 1.0) };

            for ry in 0..roi_h {
                for rx in 0..roi_w {
                    let src_idx = ((y0 as usize + ry) * frame.width as usize) + (x0 as usize + rx);
                    let val = frame.mono.value_at(src_idx).unwrap_or(0.0);
                    let mut t = ((val - self.display_params.scale_min) * inv_range).clamp(0.0, 1.0);
                    match self.display_params.transfer {
                        imageview::TransferFn::Linear => { if apply_gamma { t = t.powf(inv_gamma); } }
                        imageview::TransferFn::Asinh => { t = (((asinh_alpha * (t - asinh_o)).asinh() - asinh_lo) * asinh_norm).clamp(0.0, 1.0); }
                    }
                    let rgb = self.colormap.lookup(t);
                    let off = (ry * roi_w + rx) * 4;
                    self.zoom_rgba[off] = rgb[0];
                    self.zoom_rgba[off + 1] = rgb[1];
                    self.zoom_rgba[off + 2] = rgb[2];
                    self.zoom_rgba[off + 3] = 255;
                }
            }

            let color_image = egui::ColorImage::from_rgba_unmultiplied(
                [roi_w, roi_h],
                &self.zoom_rgba,
            );
            match &mut self.zoom_texture {
                Some(tex) => tex.set(color_image, egui::TextureOptions::NEAREST),
                None => {
                    self.zoom_texture = Some(ctx.load_texture(
                        "zoom_image",
                        color_image,
                        egui::TextureOptions::NEAREST,
                    ));
                }
            }
        }

        // Close on Escape or X key
        // X is a bare key: ignore it while a text field or drag value has focus.
        let typing = ctx.egui_wants_keyboard_input();
        let close_key = ctx.input(|i| {
            i.key_pressed(egui::Key::Escape) || (!typing && i.key_pressed(egui::Key::X))
        });
        if close_key {
            self.image_viewer.roi_rect = None;
            self.zoom_texture = None;
            return;
        }

        let title = format!("Zoom  ({},{})–({},{})  {}×{}", x0, y0, x1, y1, roi_w, roi_h);
        let mut open = true;
        let overlay_items = if self.overlays_hidden { Vec::new() } else { self.overlay_items.clone() };
        let img_w = frame.width as f32;
        let img_h = frame.height as f32;
        let img_cx = img_w / 2.0;
        let img_cy = img_h / 2.0;

        egui::Window::new(title)
            .open(&mut open)
            .default_size([400.0, 400.0])
            .resizable(true)
            .show(ctx, |ui| {
                if let Some(tex) = &self.zoom_texture {
                    let avail = ui.available_size();
                    let aspect = roi_w as f32 / roi_h as f32;
                    let (w, h) = if avail.x / avail.y > aspect {
                        (avail.y * aspect, avail.y)
                    } else {
                        (avail.x, avail.x / aspect)
                    };
                    let image = egui::Image::new(tex)
                        .fit_to_exact_size(egui::vec2(w, h))
                        .texture_options(egui::TextureOptions::NEAREST);
                    let resp = ui.add(image);
                    let img_rect = resp.rect;

                    // Draw overlays in zoom window coordinate space
                    let scale_x = w / roi_w as f32;
                    let scale_y = h / roi_h as f32;

                    let to_screen = |ox: f32, oy: f32| -> egui::Pos2 {
                        // ox, oy are image-center origin
                        let px = ox + img_cx - x0 as f32;
                        let py = oy + img_cy - y0 as f32;
                        egui::Pos2::new(
                            img_rect.min.x + px * scale_x,
                            img_rect.min.y + py * scale_y,
                        )
                    };

                    let max_mass = overlay_items.iter().filter_map(|item| {
                        if let overlays::OverlayItem::Centroid { mass, .. } = item { Some(*mass) } else { None }
                    }).fold(0.0_f32, f32::max);

                    overlays::draw_overlays(ui.painter(), &overlay_items, to_screen, scale_x, max_mass, 2.0, &self.display_params.overlay_colors);

                    // Pixel info on hover
                    if let Some(pos) = resp.hover_pos() {
                        let rx = (pos.x - img_rect.min.x) / scale_x;
                        let ry = (pos.y - img_rect.min.y) / scale_y;
                        let px = (x0 as f32 + rx) as u32;
                        let py = (y0 as f32 + ry) as u32;
                        if px < img_w as u32 && py < img_h as u32 {
                            let idx = (py * img_w as u32 + px) as usize;
                            if let Some(val) = frame.mono.value_at(idx) {
                                self.cursor_pixel = Some((px, py));
                                self.cursor_value = Some(val);
                            }
                        }
                    }
                }
            });

        if !open {
            self.image_viewer.roi_rect = None;
            self.zoom_texture = None;
        }
    }
}
