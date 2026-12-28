//! Application layout, menu actions, shortcuts and shared panel helpers.
use super::*;

#[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam", feature = "indi"))]
mod controls;
#[cfg(any(feature = "focus", has_focuser))]
mod focusing;
mod panels;
#[cfg(feature = "starsolve")]
mod plate_solve;
mod windows;

/// Semibold, letter-spaced uppercase eyebrow text — the section headers'
/// voice. Tracking gives the small caps room to breathe instead of reading
/// as a cramped run.
fn eyebrow_job(title: &str, pal: &widgets::Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &title.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::new(11.0, strong_family()),
            color: pal.section_header_text,
            extra_letter_spacing: 1.2,
            ..Default::default()
        },
    );
    job
}

/// Eyebrow labeling one backend's group in the Connect dialog.
fn connect_group_header(ui: &mut egui::Ui, title: &str, pal: &widgets::Palette) {
    ui.label(eyebrow_job(title, pal));
}

fn section(ui: &mut egui::Ui, title: &str, pal: &widgets::Palette, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(pal.section_body_fill)
        .stroke(egui::Stroke::new(1.0, pal.section_border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin { left: 1, right: 1, top: 1, bottom: 1 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let header_h = 24.0;
            let header_rect = {
                let avail = ui.available_rect_before_wrap();
                let rect = egui::Rect::from_min_size(avail.min, egui::vec2(avail.width(), header_h));
                ui.painter().rect_filled(rect, egui::CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 }, pal.section_header_fill);
                ui.painter().hline(rect.x_range(), rect.max.y, egui::Stroke::new(1.0, pal.section_border));
                rect
            };
            let galley = ui.painter().layout_job(eyebrow_job(title, pal));
            let gy = header_rect.center().y - galley.size().y / 2.0;
            ui.painter().galley(egui::pos2(header_rect.min.x + 10.0, gy), galley, pal.section_header_text);
            ui.allocate_space(egui::vec2(0.0, header_h));
            egui::Frame::new()
                .inner_margin(egui::Margin { left: 9, right: 9, top: 8, bottom: 8 })
                .show(ui, |ui| { ui.spacing_mut().item_spacing.y = 5.0; content(ui); });
        });
}

#[cfg(any(feature = "svbony", feature = "toupcam"))]
fn ctrl_label(ui: &mut egui::Ui, width: f32, text: &str) {
    ui.allocate_ui(egui::vec2(width, ui.spacing().interact_size.y), |ui| {
        ui.set_max_width(width);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true), |ui| {
            ui.label(egui::RichText::new(text).size(13.0));
        });
    });
}

/// One row of the Statistics panel: a dim, right-aligned label and a monospace
/// value — the same dim-label + mono-value register as the Plate Solve readout.
fn stat_row(ui: &mut egui::Ui, label_width: f32, label: &str, value: &str, pal: &widgets::Palette) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.set_width(label_width);
        ui.label(egui::RichText::new(label).color(pal.text_secondary));
    });
    ui.label(egui::RichText::new(value).monospace().color(pal.text_primary));
    ui.end_row();
}

// ── Keyboard shortcuts ──────────────────────────────────────────────────────
// One definition each, shared by the handler in `ui()` and the menu hints, so
// the two can never disagree. `format_shortcut` renders COMMAND as ⌘ on macOS
// and Ctrl elsewhere.

const SC_OPEN: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
const SC_CONNECT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::K);
const SC_QUIT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Q);
const SC_PLAY: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Space);
// Recording writes files, so it takes a modifier: a stray `R` must not start one.
const SC_RECORD: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::R);
const SC_ZOOM_IN: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Equals);
const SC_ZOOM_IN_PLUS: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Plus);
const SC_ZOOM_OUT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Minus);
const SC_ZOOM_FIT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::F);
const SC_ZOOM_ACTUAL: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Num1);
const SC_AXES: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::A);
const SC_COLORBAR: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::C);
const SC_COLORMAP: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::M);
const SC_SCALE_MODE: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::D);
const SC_AUTO_STRETCH: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::T);
const SC_FRAME_PREV: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Comma);
const SC_FRAME_NEXT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Period);
const SC_SIDE_PANEL: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::S);
const SC_BOTTOM_PANEL: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::B);
/// Held, not toggled: overlays are hidden while this key is down, to blink
/// between the marks and the stars under them.
const KEY_HIDE_OVERLAYS: egui::Key = egui::Key::H;

// ── Main update loop ────────────────────────────────────────────────────────

impl eframe::App for ViewerApp {
    fn on_exit(&mut self) {
        self.stop_capture();
        #[cfg(feature = "starsolve")]
        self.save_config();
        self.ui_config().save();
        #[cfg(has_focuser)]
        if let Some(mut f) = self.focuser.take() {
            f.stop();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_frame();
        self.poll_log();
        #[cfg(feature = "gev")]
        self.update_gev_rate();
        self.poll_fits_load();
        self.poll_bg();
        self.poll_network_discovery();
        if self.pending_network_discovery.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
        #[cfg(feature = "starsolve")]
        self.poll_solver_generation();
        #[cfg(feature = "starsolve")]
        self.poll_solver_load();
        self.apply_theme(&ctx);

        if QUIT_REQUESTED.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Remember where the window is, for next launch. Read every frame
        // rather than at exit because the viewport info is gone by then.
        if let (Some(inner), Some(outer)) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().outer_rect)) {
            if inner.width() > 100.0 && inner.height() > 100.0 && outer.min.x.is_finite() && outer.min.y.is_finite() {
                self.window_geometry = Some(([inner.width(), inner.height()], [outer.min.x, outer.min.y]));
            }
        }

        if self.pending_fits_load.is_some() || self.pending_bg.is_some() { ctx.request_repaint(); }
        // While capturing, frames wake the UI instantly via the pump thread;
        // this slow tick only keeps telemetry, logs, and INDI property updates
        // flowing between frames.
        if self.capture_running || self.recording.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(200)); }
        #[cfg(has_focuser)]
        if self.focuser.as_ref().is_some_and(|f| f.moving) { ctx.request_repaint_after(std::time::Duration::from_millis(50)); }
        #[cfg(feature = "eaf")]
        if self.eaf_scan.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
        // Keep repainting while the database builds so the elapsed timer ticks
        // and completion is detected promptly.
        #[cfg(feature = "starsolve")]
        if self.gen_rx.is_some() { ctx.request_repaint(); }
        #[cfg(feature = "starsolve")]
        if self.db_load.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }

        let pal = self.pal();

        // One-time prompt offering to build the default database on first run.
        #[cfg(feature = "starsolve")]
        if self.show_build_prompt {
            let (mut build, mut later) = (false, false);
            egui::Window::new("Star database")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(&ctx, |ui| {
                    ui.label("No star database found.");
                    ui.label("Build it now from the bundled catalog?");
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Takes ~10 s to a few minutes (one time). Cached afterward.")
                            .size(12.0)
                            .color(pal.text_secondary),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if widgets::styled_button(ui, "Build now", &pal).clicked() { build = true; }
                        if widgets::styled_button(ui, "Later", &pal).clicked() { later = true; }
                    });
                });
            if build { self.start_solver_generation(); }
            if later { self.show_build_prompt = false; }
        }

        // Keyboard shortcuts. Consumed here, ahead of the widgets; the bare-key
        // ones stay quiet while any widget has keyboard focus (text fields,
        // drag values) so typing never trips them.
        let typing = ctx.egui_wants_keyboard_input();
        self.overlays_hidden = !typing && ctx.input(|i| i.key_down(KEY_HIDE_OVERLAYS));
        let (sc_open, sc_connect, sc_quit, sc_side, sc_bottom, sc_play, sc_record) = ctx.input_mut(|i| (
            i.consume_shortcut(&SC_OPEN),
            i.consume_shortcut(&SC_CONNECT),
            i.consume_shortcut(&SC_QUIT),
            !typing && i.consume_shortcut(&SC_SIDE_PANEL),
            !typing && i.consume_shortcut(&SC_BOTTOM_PANEL),
            !typing && i.consume_shortcut(&SC_PLAY),
            i.consume_shortcut(&SC_RECORD),
        ));
        // View and playback keys: bare, so quiet while typing.
        if !typing {
            let (zin, zout, zfit, zact, axes, cbar, cmap, smode, stretch, prev, next) = ctx.input_mut(|i| (
                i.consume_shortcut(&SC_ZOOM_IN) || i.consume_shortcut(&SC_ZOOM_IN_PLUS),
                i.consume_shortcut(&SC_ZOOM_OUT),
                i.consume_shortcut(&SC_ZOOM_FIT),
                i.consume_shortcut(&SC_ZOOM_ACTUAL),
                i.consume_shortcut(&SC_AXES),
                i.consume_shortcut(&SC_COLORBAR),
                i.consume_shortcut(&SC_COLORMAP),
                i.consume_shortcut(&SC_SCALE_MODE),
                i.consume_shortcut(&SC_AUTO_STRETCH),
                i.consume_shortcut(&SC_FRAME_PREV),
                i.consume_shortcut(&SC_FRAME_NEXT),
            ));
            if zin { self.image_viewer.zoom_by(imageview::ZOOM_STEP); }
            if zout { self.image_viewer.zoom_by(1.0 / imageview::ZOOM_STEP); }
            if zfit { self.image_viewer.zoom_fit(); }
            if zact { self.image_viewer.zoom_actual(); }
            if axes { self.display_params.show_axes = !self.display_params.show_axes; }
            if cbar { self.display_params.show_colorbar = !self.display_params.show_colorbar; }
            if cmap { self.cycle_colormap(); }
            if smode { self.cycle_scale_mode(); }
            if stretch { self.auto_stretch(); }
            if prev { self.fits_step(-1); }
            if next { self.fits_step(1); }
        }
        if sc_side { self.side_panel_open = !self.side_panel_open; }
        if sc_bottom { self.bottom_panel_open = !self.bottom_panel_open; }
        if sc_open && self.pending_fits_path.is_none() { self.open_fits_dialog(); }
        if sc_connect { self.connect_dialog_open = true; }
        if sc_quit { ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
        if sc_play {
            if self.capture_running {
                self.pause_or_stop();
            } else if !matches!(self.camera_source, CameraSource::None) {
                self.play_or_resume();
            }
        }
        if sc_record {
            if self.recording.is_some() { self.stop_recording(); } else { self.start_recording(); }
        }

        // Menu bar
        egui::Panel::top("menu_bar")
            .frame(egui::Frame::new()
                .fill(pal.toolbar_fill)
                .inner_margin(egui::Margin { left: 4, right: 4, top: 2, bottom: 2 })
                .stroke(egui::Stroke::new(1.0, pal.toolbar_border))
            )
            .show(ui, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    // ── File ────────────────────────────────────────────
                    ui.menu_button("File", |ui| {
                        let dialog_pending = self.pending_fits_path.is_some();
                        if ui.add_enabled(!dialog_pending, egui::Button::new("Open FITS...").shortcut_text(ctx.format_shortcut(&SC_OPEN))).clicked() {
                            self.open_fits_dialog();
                            ui.close();
                        }
                        ui.separator();
                        if self.recording.is_some() {
                            if ui.add(egui::Button::new("Stop Recording").shortcut_text(ctx.format_shortcut(&SC_RECORD))).clicked() {
                                self.stop_recording();
                                ui.close();
                            }
                        } else {
                            if ui.add(egui::Button::new("Start Recording").shortcut_text(ctx.format_shortcut(&SC_RECORD))).clicked() {
                                self.start_recording();
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.add(egui::Button::new("Quit").shortcut_text(ctx.format_shortcut(&SC_QUIT))).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });

                    // ── View ────────────────────────────────────────────
                    ui.menu_button("View", |ui| {
                        if ui.add(egui::Button::new("Zoom In").shortcut_text(ctx.format_shortcut(&SC_ZOOM_IN))).clicked() {
                            self.image_viewer.zoom_by(imageview::ZOOM_STEP);
                        }
                        if ui.add(egui::Button::new("Zoom Out").shortcut_text(ctx.format_shortcut(&SC_ZOOM_OUT))).clicked() {
                            self.image_viewer.zoom_by(1.0 / imageview::ZOOM_STEP);
                        }
                        if ui.add(egui::Button::new("Zoom to Fit").shortcut_text(ctx.format_shortcut(&SC_ZOOM_FIT))).clicked() {
                            self.image_viewer.zoom_fit();
                            ui.close();
                        }
                        if ui.add(egui::Button::new("Actual Pixels (1:1)").shortcut_text(ctx.format_shortcut(&SC_ZOOM_ACTUAL))).clicked() {
                            self.image_viewer.zoom_actual();
                            ui.close();
                        }
                        ui.separator();
                        ui.menu_button("Colormap", |ui| {
                            for &kind in ColormapKind::ALL {
                                if menu_radio(ui, self.colormap.kind == kind, kind.name()) {
                                    self.colormap = Colormap::new(kind);
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.add(egui::Button::new("Next Colormap").shortcut_text(ctx.format_shortcut(&SC_COLORMAP))).clicked() {
                                self.cycle_colormap();
                            }
                        });
                        ui.menu_button("Scale Mode", |ui| {
                            for &(mode, name) in ScaleMode::ALL {
                                if menu_radio(ui, self.scale_mode == mode, name) {
                                    self.scale_mode = mode;
                                    ui.close();
                                }
                            }
                            ui.separator();
                            if ui.add(egui::Button::new("Next Scale Mode").shortcut_text(ctx.format_shortcut(&SC_SCALE_MODE))).clicked() {
                                self.cycle_scale_mode();
                            }
                            if ui.add(egui::Button::new("Auto Stretch").shortcut_text(ctx.format_shortcut(&SC_AUTO_STRETCH))).clicked() {
                                self.auto_stretch();
                                ui.close();
                            }
                        });
                        ui.menu_button("Transfer Function", |ui| {
                            for &(tf, name) in imageview::TransferFn::ALL {
                                if menu_radio(ui, self.display_params.transfer == tf, name) {
                                    self.display_params.transfer = tf;
                                    ui.close();
                                }
                            }
                        });
                        ui.separator();
                        if menu_check_sc(ui, self.side_panel_open, "Side Panel", ctx.format_shortcut(&SC_SIDE_PANEL)) {
                            self.side_panel_open = !self.side_panel_open;
                        }
                        if menu_check_sc(ui, self.bottom_panel_open, "Bottom Panel", ctx.format_shortcut(&SC_BOTTOM_PANEL)) {
                            self.bottom_panel_open = !self.bottom_panel_open;
                        }
                        ui.separator();
                        if menu_check_sc(ui, self.display_params.show_axes, "Show Axes", ctx.format_shortcut(&SC_AXES)) {
                            self.display_params.show_axes = !self.display_params.show_axes;
                        }
                        if menu_check_sc(ui, self.display_params.show_colorbar, "Show Colorbar", ctx.format_shortcut(&SC_COLORBAR)) {
                            self.display_params.show_colorbar = !self.display_params.show_colorbar;
                        }
                        #[cfg(feature = "starsolve")]
                        {
                            ui.separator();
                            if menu_check(ui, self.show_centroids, "Show Centroids") {
                                self.show_centroids = !self.show_centroids;
                            }
                            if menu_check(ui, self.show_matched_stars, "Show Matched Stars") {
                                self.show_matched_stars = !self.show_matched_stars;
                            }
                            if menu_check(ui, self.show_star_names, "Show Star Names") {
                                self.show_star_names = !self.show_star_names;
                            }
                        }
                    });

                    // ── Source ──────────────────────────────────────────
                    // One flat, kind-tagged list across all camera backends;
                    // non-enumerable sources (FITS, GigE-by-IP) have their own
                    // entries. Everything opens through open_source().
                    ui.menu_button("Source", |ui| {
                        let play_sc = ctx.format_shortcut(&SC_PLAY);
                        if self.capture_running {
                            if ui.add(egui::Button::new("Stop").shortcut_text(play_sc)).clicked() {
                                self.stop_capture();
                                ui.close();
                            }
                        } else {
                            if ui.add(egui::Button::new("Play").shortcut_text(play_sc)).clicked() {
                                let source = self.camera_source.clone();
                                self.open_source(source);
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.add(egui::Button::new("Connect\u{2026}").shortcut_text(ctx.format_shortcut(&SC_CONNECT))).clicked() {
                            self.connect_dialog_open = true;
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Refresh Sources").clicked() {
                            self.refresh_sources();
                        }
                        let sources = self.discovered_source_list();
                        if sources.is_empty() {
                            ui.add_enabled(false, egui::Button::new("No cameras found"));
                        }
                        for (source, label) in sources {
                            let is_this = self.camera_source == source;
                            if menu_radio(ui, is_this, &label) && !is_this {
                                self.open_source(source);
                                ui.close();
                            }
                        }
                        ui.separator();
                        let dialog_pending = self.pending_fits_path.is_some();
                        if ui.add_enabled(!dialog_pending, egui::Button::new("Open FITS...").shortcut_text(ctx.format_shortcut(&SC_OPEN))).clicked() {
                            self.open_fits_dialog();
                            ui.close();
                        }
                    });

                    // ── Theme ───────────────────────────────────────────
                    ui.menu_button("Theme", |ui| {
                        for &(theme, name) in widgets::UiTheme::ALL {
                            if menu_radio(ui, self.ui_theme == theme, name) {
                                self.ui_theme = theme;
                                ui.close();
                            }
                        }
                    });
                });
            });

        // Top toolbar
        egui::Panel::top("toolbar")
            .exact_size(38.0)
            .frame(egui::Frame::new()
                .fill(pal.toolbar_fill)
                .inner_margin(egui::Margin { left: 10, right: 10, top: 4, bottom: 6 })
                .stroke(egui::Stroke::new(1.0, pal.toolbar_border))
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // Toggle side panel
                    let sidebar_icon = if self.side_panel_open { "\u{25E8}" } else { "\u{25E7}" };
                    let sidebar_btn = ui.add(egui::Button::new(
                        egui::RichText::new(sidebar_icon).size(16.0)
                    ).min_size(egui::vec2(28.0, 0.0)));
                    if sidebar_btn.clicked() {
                        self.side_panel_open = !self.side_panel_open;
                    }
                    sidebar_btn.on_hover_text(format!("Toggle side panel ({})", ctx.format_shortcut(&SC_SIDE_PANEL)));
                    ui.separator();
                    let play_sc = ctx.format_shortcut(&SC_PLAY);
                    if self.capture_running {
                        if widgets::styled_button(ui, "\u{23F9}  Stop", &pal)
                            .on_hover_text(format!("Stop capture ({play_sc})"))
                            .clicked()
                        {
                            self.pause_or_stop();
                        }
                    } else if widgets::tip(
                        ui,
                        &if matches!(self.camera_source, CameraSource::None) {
                            format!("No source selected: opens the Connect dialog ({play_sc})")
                        } else {
                            format!("Start capture from the selected source ({play_sc})")
                        },
                        |ui| widgets::primary_button(ui, "\u{25B6}  Play", &pal).clicked(),
                    ) {
                        self.play_or_resume();
                    }
                    ui.separator();
                    // The record/stop control. Red record semantics (filled
                    // circle to start, filled square to stop) so idle vs.
                    // recording is unmistakable; sized to match the other
                    // transport buttons via the shared icon_button helper.
                    let rec_red = pal.status_err;
                    if self.recording.is_some() {
                        // Blinking "armed" indicator to the left of the button.
                        // Honor reduced-motion: hold the dot solid if requested.
                        let reduced_motion = ui.style().animation_time <= 0.0;
                        let alpha = if reduced_motion {
                            255
                        } else {
                            let t = ui.input(|i| i.time);
                            (((t * 3.0).sin() * 0.5 + 0.5) * 200.0) as u8 + 55
                        };
                        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 26.0), egui::Sense::hover());
                        ui.painter().circle_filled(
                            dot_rect.center(),
                            4.0,
                            egui::Color32::from_rgba_unmultiplied(220, 40, 40, alpha),
                        );
                        let tip = format!("Stop recording ({})", ctx.format_shortcut(&SC_RECORD));
                        if widgets::tip(ui, &tip, |ui| widgets::icon_button(ui, "\u{25A0}", rec_red, "Stop", &pal).clicked()) {
                            self.stop_recording();
                        }
                    } else {
                        let tip = format!(
                            "Record incoming frames to a FITS file in {} ({})",
                            Self::recordings_dir().display(),
                            ctx.format_shortcut(&SC_RECORD),
                        );
                        if widgets::tip(ui, &tip, |ui| widgets::icon_button(ui, "\u{25CF}", rec_red, "Record", &pal).clicked()) {
                            self.start_recording();
                        }
                    }
                    // Display settings (colormap, scale, theme) live in the
                    // DISPLAY panel + View/Theme menus; the toolbar stays a
                    // transport bar. fps reads on the right.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.label(egui::RichText::new(format!("{:.1} fps", self.fps)).monospace().size(13.0).color(pal.accent))
                            .on_hover_text("Frames per second reaching the display");
                        // Zoom group (laid out right to left). Scroll or pinch
                        // over the image zooms at the cursor; these are the
                        // discoverable, clickable equivalents.
                        if self.current_frame.is_some() {
                            ui.separator();
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let fmt = |sc: &egui::KeyboardShortcut| ctx.format_shortcut(sc);
                            if widgets::tip(ui, &format!("One image pixel per screen pixel ({})", fmt(&SC_ZOOM_ACTUAL)), |ui| widgets::styled_button(ui, "1:1", &pal).clicked()) {
                                self.image_viewer.zoom_actual();
                            }
                            if widgets::tip(ui, &format!("Fit the whole frame in view ({}, or double-click the image)", fmt(&SC_ZOOM_FIT)), |ui| widgets::styled_button(ui, "Fit", &pal).clicked()) {
                                self.image_viewer.zoom_fit();
                            }
                            if widgets::tip(ui, &format!("Zoom in ({}, or scroll over the image)", fmt(&SC_ZOOM_IN)), |ui| widgets::styled_button(ui, "+", &pal).clicked()) {
                                self.image_viewer.zoom_by(imageview::ZOOM_STEP);
                            }
                            let pct = self.image_viewer.zoom_percent();
                            let pct_text = if pct < 10.0 { format!("{pct:.1}%") } else { format!("{pct:.0}%") };
                            let color = if self.image_viewer.is_zoomed() { pal.text_primary } else { pal.text_secondary };
                            ui.add_sized([52.0, 18.0], egui::Label::new(egui::RichText::new(pct_text).monospace().size(12.0).color(color)))
                                .on_hover_text("Display scale: 100% is one image pixel per screen pixel.\nDrag the image to pan when zoomed in.");
                            if widgets::tip(ui, &format!("Zoom out ({})", fmt(&SC_ZOOM_OUT)), |ui| widgets::styled_button(ui, "\u{2212}", &pal).clicked()) {
                                self.image_viewer.zoom_by(1.0 / imageview::ZOOM_STEP);
                            }
                        }
                    });
                });
            });

        // Status bar — rendered before side panel so it spans the full window width
        let unread_count = self.unread_log().count();
        let unread_err = self.unread_log().any(|e| matches!(e.level, LogLevel::Error));
        let unread_last = self.unread_log().last().map(|e| e.message.clone());
        let mut open_log = false;
        egui::Panel::bottom("status_bar")
            .exact_size(22.0)
            .frame(egui::Frame::new()
                .fill(pal.statusbar_fill)
                .inner_margin(egui::Margin { left: 10, right: 10, top: 2, bottom: 2 })
                .stroke(egui::Stroke::new(1.0, pal.statusbar_border))
            )
            .show(ui, |ui| {
                let dim = pal.text_secondary;
                let small = 11.0;
                let sep = |ui: &mut egui::Ui| {
                    ui.label(egui::RichText::new("·").size(small).color(dim));
                };
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    if let Some(rec) = &self.recording {
                        ui.label(egui::RichText::new(format!(
                            "\u{25CF} REC {} · {} frames",
                            rec.path.file_name().unwrap_or_default().to_string_lossy(), rec.written.load(Ordering::Relaxed)
                        )).size(small).monospace().color(pal.status_err));
                        sep(ui);
                    }

                    // Source · dimensions · bit depth
                    ui.label(egui::RichText::new(self.source_label()).size(small).monospace().color(dim));
                    if let Some(frame) = &self.current_frame {
                        sep(ui);
                        ui.label(egui::RichText::new(format!("{}×{}", frame.width, frame.height))
                            .size(small).monospace().color(pal.text_primary));
                        sep(ui);
                        ui.label(egui::RichText::new(format!("{}-bit", frame.bit_depth))
                            .size(small).monospace().color(pal.text_primary));
                    }

                    // Right group: solve status + cursor readout
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        // Unread warnings and errors: count plus the latest
                        // message, clickable through to the Log tab.
                        if let Some(last) = unread_last {
                            let color = if unread_err { pal.status_err } else { pal.status_warn };
                            let mut msg = last.clone();
                            if msg.chars().count() > 60 {
                                msg = msg.chars().take(57).collect::<String>() + "…";
                            }
                            let text = format!("\u{26A0} {}  {}", unread_count, msg);
                            let r = ui.add(egui::Label::new(egui::RichText::new(text).size(small).color(color)).sense(egui::Sense::click()));
                            if r.on_hover_text("Open the Log tab").clicked() {
                                open_log = true;
                            }
                            sep(ui);
                        }
                        #[cfg(feature = "starsolve")]
                        {
                            // solve_busy also covers extraction-only jobs; only
                            // call it solving when the solver is actually on.
                            // The last result wins over "busy", so a steady
                            // lock does not flicker amber between frames.
                            if self.last_solve.as_ref().is_some_and(|s| s.is_ok()) {
                                ui.label(egui::RichText::new("Solved").size(small).monospace()
                                    .color(pal.status_ok));
                            } else if self.solve_enabled && self.solve_busy {
                                ui.label(egui::RichText::new("Solving…").size(small).monospace()
                                    .color(pal.status_warn));
                            }
                        }
                        if let (Some((px, py)), Some(val)) = (self.cursor_pixel, self.cursor_value) {
                            ui.label(egui::RichText::new(format!("({}, {}) = {:.0}", px, py, val))
                                .size(small).monospace().color(pal.text_primary));
                            #[cfg(feature = "starsolve")]
                            if let Some((ra, dec)) = self.cursor_sky() {
                                sep(ui);
                                ui.label(egui::RichText::new(format_ra_dec(ra, dec))
                                    .size(small).monospace().color(pal.text_primary))
                                    .on_hover_text("Sky position under the cursor, from the last plate solve");
                            }
                        }
                    });
                });
            });

        if open_log {
            self.bottom_tab = BottomTab::Log;
            self.bottom_panel_open = true;
        }

        // Side panel — rendered before bottom panel so it extends full height to status bar
        if self.side_panel_open {
            // egui grows a panel to fit its content, and the first layout
            // passes (grids before their column widths are known) overshoot
            // by a fixed amount. Adopting that made the panel 50 pt wider on
            // every launch, so hold it at the restored width until the
            // layout has settled.
            let settling = self.side_panel_settle > 0;
            self.side_panel_settle = self.side_panel_settle.saturating_sub(1);
            let mut panel = egui::Panel::left("controls")
                .resizable(true).default_size(self.side_panel_width);
            if settling {
                panel = panel.max_size(self.side_panel_width);
            }
            let resp = panel
                .frame(egui::Frame::new()
                    .fill(pal.panel_fill)
                    .inner_margin(egui::Margin { left: 6, right: 6, top: 8, bottom: 6 })
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| { self.side_panel(ui); });
                });
            if !settling {
                self.side_panel_width = resp.response.rect.width();
            }
        }

        // Bottom tabbed panel — rendered after side panel so it only spans the image area
        // Collapsed, only the tab strip remains. egui's switched panel keeps
        // the two sizes under separate ids, animates between them, and lets
        // a drag on the handle past the strip height collapse the panel.
        let frame = egui::Frame::new().fill(pal.panel_fill).inner_margin(egui::Margin::ZERO);
        let expanded = egui::Panel::bottom("bottom_panel")
            .resizable(true)
            .default_size(self.bottom_panel_height)
            .size_range(120.0..=900.0)
            .frame(frame);
        let collapsed = egui::Panel::bottom("bottom_panel_collapsed").resizable(false).exact_size(28.0).frame(frame);
        // The tab strip inside may flip the flag itself (chevron, tab click);
        // the panel's own drag-to-collapse reports through `open`. Whichever
        // changed this frame wins.
        let before = self.bottom_panel_open;
        let mut open = before;
        let resp = egui::Panel::show_switched(ui, &mut open, collapsed, expanded, |ui, show_expanded| {
                // egui stores a panel's height from its content each frame, so
                // a tab with little in it would shrink the panel and that size
                // would stick. Claim the full height whatever the tab holds.
                ui.set_min_height(ui.available_height());
                self.bottom_panel_tabs(ui);
                if !show_expanded {
                    return;
                }

                egui::Frame::new()
                    .fill(pal.panel_fill)
                    .inner_margin(egui::Margin { left: 4, right: 4, top: 0, bottom: 4 })
                    .show(ui, |ui| {
                        match self.bottom_tab {
                            BottomTab::Histogram => self.histogram_content(ui),
                            BottomTab::Controls => {
                                #[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam", feature = "indi"))]
                                {
                                    egui::ScrollArea::vertical().show(ui, |ui| {
                                        self.controls_content(ui);
                                    });
                                }
                                #[cfg(not(any(feature = "svbony", feature = "gev", feature = "toupcam", feature = "indi")))]
                                ui.label("Camera support not compiled in");
                            }
                            #[cfg(feature = "starsolve")]
                            BottomTab::PlateSolve => self.plate_solve_content(ui),
                            #[cfg(feature = "focus")]
                            BottomTab::Focus => self.focus_content(ui),
                            BottomTab::Log => self.log_content(ui),
                        }
                    });
            });
        if self.bottom_panel_open == before {
            self.bottom_panel_open = open;
        }
        if self.bottom_panel_open && open {
            self.bottom_panel_height = resp.response.rect.height();
        }

        // Update display params with current palette colors
        self.display_params.axes_text_color = pal.axes_text;
        self.display_params.axes_stroke_color = pal.axes_stroke;
        self.display_params.overlay_colors = overlays::OverlayColors {
            dim: pal.overlay_dim,
            bright: pal.overlay_bright,
            matched: pal.overlay_matched,
            unmatched: pal.status_warn,
            catalog: pal.overlay_catalog,
            label: pal.overlay_label,
        };
        self.display_params.roi_color = pal.roi_outline;

        // Central panel
        egui::CentralPanel::default()
            .frame(egui::Frame::new()
                .fill(pal.image_bg)
                .inner_margin(egui::Margin { left: 4, right: 4, top: 12, bottom: 4 })
            )
            .show(ui, |ui| {
            if let Some(frame) = &self.current_frame {
                let resp = self.image_viewer.show(ui, &frame.mono, self.frame_serial, frame.width, frame.height, &self.display_params, &self.colormap, if self.overlays_hidden { &[] } else { &self.overlay_items });
                self.cursor_pixel = resp.hovered_pixel;
                self.cursor_value = resp.hovered_value;
            } else {
                let pal2 = self.pal();
                let source = self.source_label();
                let has_source = !matches!(self.camera_source, CameraSource::None);
                let cmap_name = self.colormap.kind.name();
                let dialog_pending = self.pending_fits_path.is_some();
                let mut open = false;
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.30).max(24.0));
                    ui.label(egui::RichText::new("AstroViewer")
                        .font(egui::FontId::new(30.0, strong_family()))
                        .color(pal2.text_secondary));
                    ui.add_space(8.0);
                    let hint = if has_source {
                        format!("Press Play to start  {}", source)
                    } else {
                        "Open a FITS file or connect a camera to begin".to_string()
                    };
                    ui.label(egui::RichText::new(hint).size(13.0).color(pal2.text_secondary));
                    ui.add_space(18.0);
                    if !dialog_pending && widgets::primary_button(ui, "Open FITS\u{2026}", &pal2).clicked() {
                        open = true;
                    }
                    ui.add_space(12.0);
                    ui.label(egui::RichText::new(format!("Colormap  {}", cmap_name))
                        .size(11.0).monospace().color(pal2.text_secondary));
                });
                if open {
                    self.open_fits_dialog();
                }
            }
        });

        // Zoom popup window
        self.show_zoom_window(&ctx);

        // Connect-to-source window
        self.connect_dialog(&ctx);
        self.poll_recording();
    }
}

/// `RA 06h 41m 12.3s  Dec +23° 28' 09"` from degrees.
#[cfg(feature = "starsolve")]
fn format_ra_dec(ra_deg: f64, dec_deg: f64) -> String {
    // Round in the smallest displayed unit first so 59.95 s carries cleanly.
    let ra_ds = ((ra_deg.rem_euclid(360.0) / 15.0 * 36000.0).round() as i64).rem_euclid(24 * 36000);
    let (h, m, s) = (ra_ds / 36000, ra_ds / 600 % 60, (ra_ds % 600) as f64 / 10.0);
    let dec_s = (dec_deg.abs() * 3600.0).round() as i64;
    let sign = if dec_deg < 0.0 { '-' } else { '+' };
    format!(
        "RA {h:02}h {m:02}m {s:04.1}s  Dec {sign}{:02}\u{00B0} {:02}' {:02}\"",
        dec_s / 3600, dec_s / 60 % 60, dec_s % 60,
    )
}

/// Menu item with checkmark prefix for toggles.
#[cfg_attr(not(feature = "starsolve"), allow(dead_code))]
fn menu_check(ui: &mut egui::Ui, checked: bool, label: &str) -> bool {
    let prefix = if checked { "\u{2713}  " } else { "    " };
    ui.button(format!("{prefix}{label}")).clicked()
}

/// `menu_check` with a right-aligned shortcut hint.
fn menu_check_sc(ui: &mut egui::Ui, checked: bool, label: &str, shortcut: String) -> bool {
    let prefix = if checked { "\u{2713}  " } else { "    " };
    ui.add(egui::Button::new(format!("{prefix}{label}")).shortcut_text(shortcut)).clicked()
}

/// Menu item with dot prefix for radio-style selections.
fn menu_radio(ui: &mut egui::Ui, selected: bool, label: &str) -> bool {
    let prefix = if selected { "\u{2022}  " } else { "    " };
    ui.button(format!("{prefix}{label}")).clicked()
}
