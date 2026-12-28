//! Offline viewer documentation. No file access or additional event loop.
use super::*;
use egui::{RichText, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Guide,
    Overlays,
    Shortcuts,
    About,
}

impl Page {
    const ALL: [Self; 4] = [Self::Guide, Self::Overlays, Self::Shortcuts, Self::About];

    fn title(self) -> &'static str {
        match self {
            Self::Guide => "Quick Guide",
            Self::Overlays => "Overlay Reference",
            Self::Shortcuts => "Keyboard Shortcuts",
            Self::About => "About AstroViewer",
        }
    }
}

impl ViewerApp {
    pub(super) fn help_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Help", |ui| {
            for page in Page::ALL {
                if page == Page::About {
                    ui.separator();
                }
                if ui.button(page.title()).clicked() {
                    self.help_page = Some(page);
                    ui.close();
                }
            }
        });
    }

    pub(super) fn help_window(&mut self, ctx: &egui::Context) {
        let Some(page) = self.help_page else { return };
        let mut open = true;
        let pal = self.pal();
        egui::Window::new(page.title())
            .open(&mut open)
            .collapsible(false)
            .default_size([510., 465.])
            .min_width(275.)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 5.;
                match page {
                    Page::Guide => guide(ui, &pal),
                    Page::Shortcuts => shortcuts(ui, &pal),
                    Page::About => about(ui, &pal),
                    Page::Overlays => {
                        heading(ui, &pal, "Inspection markers");
                        #[cfg(feature = "starsolve")]
                        {
                            overlays::marker_reference(ui, &pal, self.ui_theme == widgets::UiTheme::Night);
                            heading(ui, &pal, "Inspect a detection");
                            ui.label("Enable Solve and Overlays in Plate Solve. Hover over a marker for details or click to pin it. Press Esc to clear the pin. Hold H to see the underlying image.");
                            ui.label("The sidebar controls marker size, opacity and density under Overlays → Advanced. Choose All to show up to 4,000 markers. Star names appear only for stars on the built-in list.");
                            heading(ui, &pal, "Astrometry");
                            ui.label("Dashed rings mark predicted catalog positions. Arrows point from measured centers toward predictions. The vector scale enlarges the arrows. The inspector reports the actual distance in pixels.");
                            heading(ui, &pal, "Shape and focus");
                            ui.label("Zoom in to see 3σ ellipses showing the size and orientation of detections.");
                            #[cfg(feature = "focus")]
                            {
                                ui.label(overlays::HFR_HELP);
                                ui.label("The HFR heatmap uses blue for smaller radii, green for the median and orange for larger radii. Night mode uses shades of red.");
                            }
                        }
                        #[cfg(not(feature = "starsolve"))]
                        {
                            ui.label("This build does not include plate solving. Use a build with the starsolve feature to display star markers.");
                            ui.label("An upright cross marks a solve reference. A diagonal cross marks an additional catalog match. Diamonds and side ticks mark bright and faint unmatched detections. Circles mark unclassified detections.");
                        }
                    }
                }
            });
        if !open {
            self.help_page = None;
        }
    }
}

fn heading(ui: &mut Ui, pal: &widgets::Palette, text: &str) {
    ui.add_space(5.);
    ui.label(RichText::new(text).strong().color(pal.accent));
}

fn guide(ui: &mut Ui, pal: &widgets::Palette) {
    for (title, body) in [
        ("Open a source", "Choose File → Open FITS… to view a file. For a camera, open Connect and choose an available source. Use Play to resume a stopped source."),
        ("Review a sequence", "In Camera, adjust Playback FPS or pause the file. Drag the Frame slider to seek, or use the arrow buttons to step through individual frames."),
        ("Bring out detail", "Start with Auto Stretch in Display. Try Asinh to see faint detail alongside bright stars. For a fixed range, choose Manual and adjust Min and Max or drag the limits in Histogram."),
        ("Explore the image", "Scroll or pinch to zoom at the pointer. Drag to pan and double-click to fit. Right-drag a rectangle for a separate zoom window. The status bar shows the pixel position and value."),
        ("Record frames", "Use Record to start a FITS recording and press it again to finish. Hover over Record to see the destination folder."),
    ] {
        heading(ui, pal, title);
        ui.label(body);
    }
    #[cfg(feature = "starsolve")]
    {
        heading(ui, pal, "Identify stars");
        ui.label("In Plate Solve, load a star database if needed, set the approximate horizontal field of view and enable Solve and Overlays. The overlay key explains the symbols. See Help → Overlay Reference for details.");
    }
    #[cfg(feature = "focus")]
    {
        heading(ui, pal, "Refine focus");
        ui.label("Use the Focus tab to track median HFR while adjusting focus. Look for the lowest stable value. Hover over Median HFR for its definition.");
    }
}

fn shortcuts(ui: &mut Ui, pal: &widgets::Palette) {
    use egui::{Key, KeyboardShortcut, Modifiers};
    let bare = |key| KeyboardShortcut::new(Modifiers::NONE, key);
    let group = |ui: &mut Ui, name, keys: &[(KeyboardShortcut, &str)]| {
        heading(ui, pal, name);
        egui::Grid::new(name).spacing([18., 5.]).show(ui, |ui| {
            for (shortcut, action) in keys {
                ui.monospace(ui.ctx().format_shortcut(shortcut));
                ui.label(*action);
                ui.end_row();
            }
        });
    };
    group(
        ui,
        "Files and playback",
        &[
            (SC_OPEN, "Open FITS"),
            (SC_CONNECT, "Connect to a source"),
            (SC_PLAY, "Play or stop"),
            (SC_RECORD, "Start or stop recording"),
            (SC_FRAME_PREV, "Previous FITS frame"),
            (SC_FRAME_NEXT, "Next FITS frame"),
            (SC_QUIT, "Quit AstroViewer"),
        ],
    );
    group(
        ui,
        "Image and panels",
        &[
            (SC_ZOOM_IN, "Zoom in"),
            (SC_ZOOM_IN_PLUS, "Zoom in"),
            (SC_ZOOM_OUT, "Zoom out"),
            (SC_ZOOM_FIT, "Fit image"),
            (SC_ZOOM_ACTUAL, "Actual pixels (1:1)"),
            (bare(Key::X), "Close zoom window"),
            (SC_SIDE_PANEL, "Toggle sidebar"),
            (SC_BOTTOM_PANEL, "Toggle bottom panel"),
        ],
    );
    group(
        ui,
        "Display",
        &[
            (SC_COLORMAP, "Next colormap"),
            (SC_SCALE_MODE, "Next scale mode"),
            (SC_AUTO_STRETCH, "Auto Stretch"),
            (SC_AXES, "Toggle axes"),
            (SC_COLORBAR, "Toggle colorbar"),
            #[cfg(feature = "starsolve")]
            (bare(KEY_HIDE_OVERLAYS), "Hide overlays while held"),
        ],
    );
    ui.separator();
    ui.label("Esc closes Help, Connect or the zoom window. Single-key shortcuts pause while editing a value.");
    #[cfg(feature = "starsolve")]
    ui.label("Esc also clears a pinned star.");
}

fn about(ui: &mut Ui, pal: &widgets::Palette) {
    ui.heading("AstroViewer");
    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
    ui.label("FITS image viewer and astronomical capture tools");
    ui.separator();
    heading(ui, pal, "Build");
    let profile = if cfg!(debug_assertions) {
        "Debug"
    } else {
        "Release"
    };
    ui.monospace(format!(
        "{profile}  ·  {}  ·  {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    heading(ui, pal, "Enabled features");
    let mut features = vec!["FITS playback and recording"];
    for (enabled, name) in [
        (cfg!(feature = "starsolve"), "Plate solving"),
        (cfg!(feature = "focus"), "Focus analysis"),
        (cfg!(all(feature = "focus", has_focuser)), "Autofocus"),
        (cfg!(feature = "svbony"), "SVBony"),
        (cfg!(feature = "toupcam"), "ToupTek"),
        (cfg!(feature = "gev"), "GigE Vision"),
        (cfg!(feature = "indi"), "INDI"),
        (cfg!(feature = "eaf"), "ZWO EAF"),
    ] {
        if enabled {
            features.push(name);
        }
    }
    ui.label(features.join("  ·  "));
    heading(ui, pal, "Core dependencies");
    ui.label("eframe, egui and egui_plot for the interface and plots");
    ui.label("fitskit for FITS files and Rayon for parallel processing");
    #[cfg(feature = "starsolve")]
    ui.label("tetra3 for centroid extraction and plate solving");
}
