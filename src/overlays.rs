//! Measurement data is built once per extraction. Both views apply the current
//! filters, density and selection to that immutable data on every repaint.
mod gpu;

#[cfg(test)]
pub(crate) fn check_marker_pipeline(state: &eframe::egui_wgpu::RenderState) {
    gpu::Markers::new(state).expect("star marker pipeline");
}

use crate::{
    starmatch::{CentroidState as State, FieldMatch, Projection},
    widgets::{self, Palette},
};
use egui::{pos2, vec2, Color32 as Color, FontId, Painter, Pos2, Rect, Stroke, Ui, Vec2};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Preset {
    Minimal,
    #[default]
    Inspection,
    Focus,
    Astrometry,
}
#[derive(Clone, Copy, PartialEq, Default)]
enum Density {
    Sparse,
    #[default]
    Auto,
    All,
}

pub const HFR_HELP: &str = "HFR means half-flux radius. AstroViewer averages the distance from the star’s center in pixels, weighting each pixel by its brightness above the local background. Smaller values generally mean sharper focus.";

const MARKERS: [(Option<State>, &str, &str); 5] = [
                (Some(State::Solved), "Solve reference", "A catalog star used to fit the plate solution."),
                (Some(State::Identified), "Catalog match", "Matched to the catalog after solving. This detection did not contribute to the fit."),
                (Some(State::Unmatched), "Bright unmatched", "A bright detection with no assigned catalog match. Possible causes include blended stars, a hot pixel or a moving object."),
                (Some(State::Faint), "Faint unmatched", "A fainter detection without a catalog match. It may be below the catalog’s brightness limit."),
                (None, "Unclassified", "A detected centroid before matching or with classification turned off."),
            ];

pub fn marker_reference(ui: &mut Ui, pal: &Palette, night: bool) {
    for (state, text, tip) in MARKERS {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.), egui::Sense::hover());
            let color = marker_color(state, pal, true, night);
            key_symbol(ui.painter(), rect.center(), 5., color, state);
            ui.vertical(|ui| {
                ui.strong(text);
                ui.label(tip);
            });
        });
        ui.add_space(5.);
    }
}

pub struct Settings {
    pub enabled: bool,
    preset: Preset,
    pub classify: bool,
    solved: bool,
    identified: bool,
    unmatched: bool,
    faint: bool,
    names: bool,
    ellipses: bool,
    pub hfr: bool,
    heat: bool,
    predictions: bool,
    vectors: bool,
    factor: u32,
    opacity: u32,
    density: Density,
    size: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self::preset(Preset::Inspection)
    }
}
impl Settings {
    fn preset(p: Preset) -> Self {
        let focus = p == Preset::Focus;
        let astro = p == Preset::Astrometry;
        Self {
            enabled: true,
            preset: p,
            classify: matches!(p, Preset::Inspection | Preset::Astrometry),
            solved: true,
            identified: true,
            unmatched: true,
            faint: !astro,
            names: true,
            ellipses: focus,
            hfr: focus && cfg!(feature = "focus"),
            heat: focus && cfg!(feature = "focus"),
            predictions: astro,
            vectors: astro,
            factor: 10,
            opacity: match p {
                Preset::Minimal => 50,
                Preset::Inspection => 100,
                _ => 70,
            },
            density: if p == Preset::Minimal {
                Density::Sparse
            } else {
                Density::Auto
            },
            size: if p == Preset::Minimal { 1 } else { 2 },
        }
    }
    fn select_preset(&mut self, preset: Preset) {
        // Names are an independent sky layer, not a marker style.
        *self = Self {
            names: self.names,
            ..Self::preset(preset)
        };
    }

    pub fn names_visible(&self) -> bool {
        self.enabled && self.names
    }

    pub fn set_names(&mut self, visible: bool) {
        self.names = visible;
        self.enabled = true;
    }

    pub fn controls(&mut self, ui: &mut Ui, pal: &Palette, night: bool) {
        ui.horizontal(|ui| {
            widgets::styled_checkbox(ui, &mut self.enabled, "Overlays", pal).on_hover_text(
                "Click a star to pin it. Esc clears the pin. Hold H to hide overlays.",
            );
            let mut visible = self.names_visible();
            if widgets::styled_checkbox(ui, &mut visible, "Star names", pal).changed() {
                self.set_names(visible);
            }
        });
        if !self.enabled {
            return;
        }

        let mut preset = self.preset;
        let response = widgets::combo_box(
            ui,
            "overlay_preset",
            "Preset",
            &mut preset,
            &[
                (Preset::Minimal, "Minimal"),
                (Preset::Inspection, "Inspection"),
                (Preset::Focus, "Focus"),
                (Preset::Astrometry, "Astrometry"),
            ],
            pal,
        );
        if response.changed() {
            self.select_preset(preset);
        }
        response.on_hover_ui(|ui| self.legend(ui, pal, night));
        egui::CollapsingHeader::new("Advanced")
            .id_salt("overlay_details")
            .show_unindented(ui, |ui| {
                self.advanced_controls(ui, pal, night);
            });
    }

    pub fn legend(&self, ui: &mut Ui, pal: &Palette, night: bool) {
        ui.horizontal_wrapped(|ui| self.legend_items(ui, pal, night));
    }

    fn legend_items(&self, ui: &mut Ui, pal: &Palette, night: bool) {
        ui.strong("Overlay key");
        // Allocate the icon and caption together so they wrap as a unit.
        let mut item = |text: &str, tip: &str, draw: &dyn Fn(&Painter, Pos2)| {
            let label = ui.painter().layout_no_wrap(
                text.into(),
                FontId::proportional(12.),
                pal.text_primary,
            );
            let (rect, response) =
                ui.allocate_exact_size(vec2(26. + label.size().x, 22.), egui::Sense::hover());
            draw(ui.painter(), rect.left_center() + vec2(10., 0.));
            ui.painter().galley(
                rect.left_center() + vec2(22., -label.size().y / 2.),
                label,
                pal.text_primary,
            );
            response.on_hover_text(tip);
        };
        for (state, text, tip) in MARKERS {
            if state.is_some() && (!self.classify || !self.visible(state)) {
                continue;
            }
            let color = if self.heat {
                pal.text_primary
            } else {
                marker_color(state, pal, self.preset == Preset::Inspection, night)
            };
            item(text, tip, &|p, c| {
                key_symbol(p, c, 4., color, state);
            });
        }
        let ink = Stroke::new(1.5, pal.overlay_prediction);
        if self.predictions {
            item(
                "Catalog position",
                "Predicted position of the associated catalog star.",
                &|p, c| prediction_ring(p, c, 7., ink),
            );
        }
        if self.vectors {
            item(
                &format!("Residual ×{}", self.factor),
                "Arrow from measured to predicted position. Only its length is scaled.",
                &|p, c| p.arrow(c - vec2(7., 0.), vec2(14., 0.), ink),
            );
        }
        if self.ellipses {
            item(
                "3σ shape",
                "Measured shape of the detection, shown when zoomed in.",
                &|p, c| {
                    p.add(egui::Shape::ellipse_stroke(
                        c,
                        vec2(8., 4.),
                        Stroke::new(1.5, pal.text_primary),
                    ));
                },
            );
        }
        if self.heat {
            let tip = format!("{HFR_HELP}\nColors span 30% below to 30% above the median.");
            for (ratio, text) in [(0.7, "Low HFR"), (1., "Median"), (1.3, "High HFR")] {
                item(text, &tip, &|p, c| {
                    p.circle_filled(c, 5., heat_color(ratio, 1., night));
                });
            }
        }
        if self.hfr || self.heat {
            ui.label("HFR (px)").on_hover_text(HFR_HELP);
        }
    }

    fn advanced_controls(&mut self, ui: &mut Ui, pal: &Palette, _night: bool) {
        widgets::styled_checkbox(ui, &mut self.classify, "Classify detections", pal)
            .on_hover_text("Upright cross = solve reference\nDiagonal cross = additional match\nDiamond = bright unmatched\nSide ticks = faint unmatched");
        if self.classify {
            egui::Grid::new("star_filters")
                .spacing([8., 4.])
                .show(ui, |ui| {
                    widgets::styled_checkbox(ui, &mut self.solved, "Solve refs", pal);
                    widgets::styled_checkbox(ui, &mut self.identified, "Catalog", pal);
                    ui.end_row();
                    widgets::styled_checkbox(ui, &mut self.unmatched, "Unmatched", pal);
                    widgets::styled_checkbox(ui, &mut self.faint, "Faint", pal);
                    ui.end_row();
                });
        }
        widgets::styled_checkbox(ui, &mut self.ellipses, "Shape ellipses (3σ)", pal);
        #[cfg(feature = "focus")]
        {
            widgets::styled_checkbox(ui, &mut self.hfr, "HFR values", pal).on_hover_text(
                format!("{HFR_HELP}\nZoom in for all labels. Hover or pin for one measurement at any scale."),
            );
            widgets::styled_checkbox(ui, &mut self.heat, "HFR heatmap", pal).on_hover_text(
                format!("{HFR_HELP}\nCool colors fall below the median, warm colors above. Night mode uses brightness."),
            );
            if self.heat {
                ui.horizontal(|ui| {
                    for (t, label) in [(0.7, "−30%"), (1., "Median"), (1.3, "+30%")] {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(9.), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(r.center(), 4., heat_color(t, 1., _night));
                        ui.small(label);
                    }
                });
            }
        }
        widgets::styled_checkbox(ui, &mut self.predictions, "Catalog positions", pal);
        widgets::styled_checkbox(ui, &mut self.vectors, "Residual vectors", pal)
            .on_hover_text("Measured → predicted. Only the arrow is magnified.");
        if self.vectors {
            widgets::combo_box(
                ui,
                "residual_scale",
                "Vectors",
                &mut self.factor,
                &[(1, "1×"), (5, "5×"), (10, "10×"), (25, "25×")],
                pal,
            );
        }
        widgets::styled_slider_u32(ui, &mut self.opacity, 10..=100, "Opacity %", pal);
        widgets::combo_box(
            ui,
            "overlay_density",
            "Density",
            &mut self.density,
            &[
                (Density::Sparse, "Sparse"),
                (Density::Auto, "Automatic"),
                (Density::All, "All (up to 4000)"),
            ],
            pal,
        );
        widgets::combo_box(
            ui,
            "marker_size",
            "Size",
            &mut self.size,
            &[(1, "Small"), (2, "Medium"), (3, "Large")],
            pal,
        );
    }
    fn visible(&self, state: Option<State>) -> bool {
        !self.classify
            || match state {
                None => true,
                Some(State::Solved) => self.solved,
                Some(State::Identified) => self.identified,
                Some(State::Faint) => self.faint,
                Some(State::Unmatched) => self.unmatched,
            }
    }
}

#[derive(Default)]
pub struct Layer {
    markers: Option<gpu::Markers>,
    pub settings: Settings,
    scene: Scene,
    pub pinned: Option<usize>,
    pin_left: bool,
}
#[derive(Clone, Default)]
pub struct Scene {
    pub stars: Vec<Star>,
    names: Vec<(Pos2, &'static str)>,
    median: Option<f32>,
    size: [u32; 2],
}

#[derive(Clone)]
pub struct Star {
    at: Pos2,
    flux: f32,
    shape: Option<(f32, f32, f32)>,
    state: Option<State>,
    catalog: Option<Projection>,
    name: Option<&'static str>,
    hfr: Option<f32>,
}
impl Scene {
    pub fn build(
        centroids: &[tetra3::Centroid],
        field: Option<&FieldMatch>,
        sol: Option<&tetra3::Solution>,
        size: [u32; 2],
        #[cfg(feature = "focus")] focus: Option<&crate::focus::FocusSample>,
    ) -> Self {
        let mut scene = Self {
            size,
            ..Default::default()
        };
        let mut hfr = HashMap::<_, f32>::new();
        #[cfg(feature = "focus")]
        if let Some(sample) = focus {
            scene.median = sample.hfr_px;
            for s in &sample.stars {
                hfr.insert((s.x.to_bits(), s.y.to_bits()), s.hfr);
            }
        }
        let peak = centroids.first().and_then(|c| c.mass).unwrap_or(1.).max(1.);
        scene.stars = centroids
            .iter()
            .enumerate()
            .map(|(i, c)| Star {
                at: pos2(c.x, c.y),
                flux: (c.mass.unwrap_or(0.) / peak).clamp(0., 1.).sqrt(),
                shape: c.shape.map(measured_ellipse),
                state: field.map(|f| f.states[i]),
                catalog: field.and_then(|f| f.projections[i]),
                name: None,
                hfr: hfr.remove(&(c.x.to_bits(), c.y.to_bits())),
            })
            .collect();
        if let Some(sol) = sol {
            let radius = field.map_or(3., |f| f.radius_px.max(3.));
            for s in crate::bright_stars::NAMED_STARS {
                let Some((x, y)) = sol.world_to_pixel(s.ra_deg, s.dec_deg) else {
                    continue;
                };
                let p = pos2(x as f32, y as f32);
                if !p.is_finite()
                    || x.abs() >= size[0] as f64 / 2.
                    || y.abs() >= size[1] as f64 / 2.
                {
                    continue;
                }
                // Always keep the name, even when its nearest
                // centroid is filtered out, crowded or beyond the draw cap.
                let anchor = if let Some(i) = scene.nearest(p, radius) {
                    scene.stars[i].name.get_or_insert(s.name);
                    // At high zoom even a small projection residual is visible.
                    scene.stars[i].at
                } else {
                    p
                };
                scene.names.push((anchor, s.name));
            }
        }
        // Preserve brightness order within each priority tier.
        scene.stars.sort_by_key(|s| match s.state {
            _ if s.name.is_some() => 0,
            Some(State::Solved | State::Unmatched) => 1,
            Some(State::Faint) => 3,
            _ => 2,
        });
        scene
    }
    fn nearest(&self, p: Pos2, r: f32) -> Option<usize> {
        let mut best = r * r;
        let mut hit = None;
        for (i, s) in self.stars.iter().enumerate() {
            let d = p.distance_sq(s.at);
            if d < best {
                best = d;
                hit = Some(i);
            }
        }
        hit
    }
}

impl Layer {
    pub fn has_names(&self) -> bool {
        !self.scene.names.is_empty()
    }

    pub fn clear(&mut self) {
        self.scene = Scene::default();
        self.pinned = None;
    }
    pub fn install(&mut self, scene: Scene) {
        self.pinned = self.pinned.and_then(|i| {
            if self.scene.size != scene.size {
                return None;
            }
            let old = &self.scene.stars[i];
            match old.catalog {
                Some(c) => scene
                    .stars
                    .iter()
                    .position(|s| s.catalog.is_some_and(|v| v.id == c.id)),
                None => scene.nearest(old.at, 3.),
            }
        });
        self.scene = scene;
    }
}
/// Extract ellipse parameters from a 2x2 covariance matrix.
/// Returns (semi_major, semi_minor, angle_radians).
#[cfg(feature = "starsolve")]
fn measured_ellipse(cov: tetra3::Matrix2) -> (f32, f32, f32) {
    // Eigenvalues of 2x2 symmetric matrix [[a, b], [b, c]]:
    // λ = ((a+c) ± sqrt((a-c)² + 4b²)) / 2
    let a = cov[(0, 0)];
    let b = cov[(0, 1)];
    let c = cov[(1, 1)];

    let trace = a + c;
    let det = a * c - b * b;
    let disc = ((trace * trace - 4.0 * det).max(0.0)).sqrt();

    let lambda1 = (trace + disc) / 2.0;
    let lambda2 = (trace - disc) / 2.0;

    // Semi-axes are sqrt of eigenvalues (std dev), scaled for visibility
    let scale = 3.0; // ~3-sigma ellipse
    let semi_major = lambda1.max(0.0).sqrt() * scale;
    let semi_minor = lambda2.max(0.0).sqrt() * scale;

    // Angle of major axis eigenvector
    let angle = if b.abs() > 1e-10 {
        (lambda1 - a).atan2(b)
    } else if a >= c {
        0.0
    } else {
        std::f32::consts::FRAC_PI_2
    };

    (semi_major, semi_minor, angle)
}

// Focus window selection historically floors each radius at 1.5 px.
#[cfg(feature = "focus")]
pub fn cov_to_ellipse(cov: tetra3::Matrix2) -> (f32, f32, f32) {
    let (a, b, t) = measured_ellipse(cov);
    (a.max(1.5), b.max(1.5), t)
}

/// Screen-space occupancy for markers and labels. Small cells also protect
/// stellar cores from the text of a neighbouring detection.
struct Grid {
    origin: Pos2,
    stride: usize,
    rows: usize,
    occupied: Vec<bool>,
}

impl Grid {
    const CELL: f32 = 5.;

    fn new(bounds: Rect) -> Self {
        let origin = (bounds.min / Self::CELL).floor();
        let size = (bounds.max / Self::CELL).floor() - origin;
        let stride = size.x as usize + 1;
        let rows = size.y as usize + 1;
        Self {
            origin,
            stride,
            rows,
            occupied: vec![false; stride * rows],
        }
    }

    // Each marker touches a few contiguous cells per row. Clip at the viewport
    // edges so panning never increases the allocation.
    fn spans(&self, r: Rect) -> impl Iterator<Item = std::ops::Range<usize>> {
        let stride = self.stride;
        let cell = |p: Pos2| {
            let offset = (p / Self::CELL).floor() - self.origin;
            (
                (offset.x as usize).min(stride - 1),
                (offset.y as usize).min(self.rows - 1),
            )
        };
        let (left, top) = cell(r.min);
        let (right, bottom) = cell(r.max);
        (top..=bottom).map(move |row| row * stride + left..row * stride + right + 1)
    }

    fn free(&self, r: Rect) -> bool {
        self.spans(r)
            .all(|span| !self.occupied[span].contains(&true))
    }

    fn occupy(&mut self, r: Rect) {
        for span in self.spans(r) {
            self.occupied[span].fill(true);
        }
    }
}

pub struct View<'a> {
    pub response: &'a egui::Response,
    pub center: Pos2,
    pub scale: f32,
    pub size: [u32; 2],
    pub pal: &'a Palette,
    pub night: bool,
    pub solution: Option<&'a tetra3::Solution>,
}
impl View<'_> {
    fn screen(&self, at: Pos2) -> Pos2 {
        self.center + at.to_vec2() * self.scale
    }
}

impl Layer {
    pub fn init_gpu(&mut self, state: &eframe::egui_wgpu::RenderState) {
        self.markers = gpu::Markers::new(state);
    }

    pub fn draw(&mut self, ui: &Ui, v: View<'_>) {
        self.draw_main(ui, v, false);
    }

    pub fn draw_main(&mut self, ui: &Ui, v: View<'_>, gpu_enabled: bool) {
        let cfg = &self.settings;
        if !cfg.enabled || v.size != self.scene.size {
            return;
        }
        let bounds = v.response.rect.intersect(ui.clip_rect());
        if !bounds.is_positive() {
            return;
        }
        let p = ui.painter_at(bounds);
        // Grow the clear centre and the stroke together so a magnified
        // stellar core can't swallow the short arms of a fit-view reticle.
        let detail = ((v.scale - 0.3) / 1.7).clamp(0., 1.);
        let inspection = cfg.preset == Preset::Inspection;
        let size_factor = [0.75, 1., 1.25][cfg.size as usize - 1];
        let base_radius = (4. + 3. * detail + (v.scale - 1.).clamp(0., 15.)) * size_factor;
        // Reserve the larger marker footprint for labels across preset changes.
        let inspection_radius = base_radius.max(5. * size_factor);
        let radius = if inspection {
            inspection_radius
        } else {
            base_radius
        };
        let width = if inspection { 2. } else { 1. + detail };
        // Keep navigation state separate for the main image and ROI window.
        let scale_id = v.response.id.with("inspection_scale");
        let zoomed = ui.data_mut(|data| {
            let previous = data.get_temp::<f32>(scale_id);
            data.insert_temp(scale_id, v.scale);
            previous.is_some_and(|old| old != v.scale)
        });
        let navigating = zoomed
            || v.response.dragged()
            || (v.response.hovered()
                && ui.input(|i| i.smooth_scroll_delta.y != 0. || i.zoom_delta() != 1.));
        if zoomed || v.response.drag_stopped() {
            ui.ctx().request_repaint();
        }
        let pointer = v.response.hover_pos().filter(|_| !navigating);

        let mut distance = f32::INFINITY;
        let mut hover = None;
        let mut visible = Vec::new();
        let mut grid = Grid::new(bounds);
        // Reserve the pin first, then the named and brighter stars. Hit-test
        // only markers that survive the density filter and draw limit.
        for i in self
            .pinned
            .into_iter()
            .chain((0..self.scene.stars.len()).filter(|&i| Some(i) != self.pinned))
        {
            let s = &self.scene.stars[i];
            let c = v.screen(s.at);
            if !bounds.contains(c) || !cfg.visible(s.state) {
                continue;
            }
            let state = if cfg.classify { s.state } else { None };
            let priority = self.pinned == Some(i)
                || s.name.is_some()
                || matches!(state, Some(State::Solved | State::Unmatched));
            // Keep hit targets and spacing stable when a marker expands on hover.
            let extent = symbol_extent(radius, state, 0.) + width * 0.5 + 1.;
            let thin_faint = inspection && state == Some(State::Faint) && v.scale < 1.;
            let gap = if cfg.density == Density::Sparse || thin_faint {
                extent * 2.
            } else {
                extent
            };
            let area = Rect::from_center_size(c, Vec2::splat(gap * 2.));
            if !priority && cfg.density != Density::All && !grid.free(area) {
                continue;
            }
            grid.occupy(area);
            if let Some(pos) = pointer {
                let d = pos.distance_sq(c);
                if d <= (extent + 3.).powi(2) && d < distance {
                    distance = d;
                    hover = Some(i);
                }
            }
            visible.push((i, c, state, extent));
            if visible.len() == gpu::LIMIT {
                break;
            }
        }
        if hover.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if v.response.clicked() && !v.response.double_clicked() && !navigating {
            self.pinned = hover;
            if let Some(i) = hover {
                // Pick a corner once. Tracking across the midpoint must not move
                // the panel out from under a pointer heading for the copy link.
                self.pin_left = v.screen(self.scene.stars[i].at).x > bounds.center().x;
            }
        }
        let active = self
            .pinned
            .filter(|&i| visible.iter().any(|m| m.0 == i))
            .or(hover);
        let mut labels = Vec::new();
        let alpha = cfg.opacity as f32 / 100.;
        // Share one instance buffer for the main view only. The ROI and
        // legend remain independent egui draws. Reserve the marker layer
        // before selection brackets, measurements and text.
        let mut batch = self.markers.as_ref()
            .filter(|_| gpu_enabled && !visible.is_empty())
            .map(|gpu| (p.add(egui::Shape::Noop), gpu.batch(bounds, ui.ctx().pixels_per_point())));
        for (i, c, state, extent) in visible {
            let star = &self.scene.stars[i];
            let selected = Some(i) == active;
            let mut color = marker_color(state, v.pal, inspection, v.night);
            if cfg.heat {
                if let (Some(h), Some(m)) = (star.hfr, self.scene.median) {
                    color = heat_color(h, m, v.night);
                } else if !selected {
                    color = color.gamma_multiply(0.4);
                }
            }
            if !v.night && !cfg.heat {
                color = color.lerp_to_gamma(Color::WHITE, 0.22 * detail);
            }
            // Inspection encodes brightness by shape. Keep even low-flux
            // catalog matches opaque and outlined on stretched backgrounds.
            let contrast = if inspection { 1. } else { detail };
            let visibility = 1. - 0.34 * (1. - star.flux) * (1. - contrast);
            let stroke = Stroke::new(width, color.gamma_multiply(alpha * visibility));
            let compact = if inspection && !selected && hover != Some(i) {
                1. - detail
            } else {
                0.
            };
            let outer = symbol_extent(radius, state, compact);
            let outline = (210. * alpha * contrast) as u8;
            if let Some((_, batch)) = &mut batch {
                batch.push(c, radius, outer, stroke, state, outline);
            } else {
                if contrast > 0. {
                    let edge = Stroke::new(width + 2., Color::from_black_alpha(outline));
                    symbol(&p, c, radius, outer, edge, state);
                }
                symbol(&p, c, radius, outer, stroke, state);
            }
            let mut offset = extent + 2.;
            if cfg.ellipses && v.scale >= 1. {
                if let Some((a, b, t)) = star.shape {
                    let (a, b) = (a * v.scale, b * v.scale);
                    if b >= 3. && a.is_finite() {
                        let rot = egui::emath::Rot2::from_angle(t);
                        let points = (0..32)
                            .map(|j| {
                                c + rot
                                    * (Vec2::angled(j as f32 * std::f32::consts::TAU / 32.)
                                        * vec2(a, b))
                            })
                            .collect();
                        p.add(egui::Shape::closed_line(points, stroke));
                        offset = offset.max(a + 3.);
                    }
                }
            }
            if let Some(cat) = star.catalog {
                let predicted = v.screen(pos2(cat.x, cat.y));
                let ink = Stroke::new(width, v.pal.overlay_prediction.gamma_multiply(alpha));
                if cfg.predictions {
                    prediction_ring(&p, predicted, radius + 2., ink);
                }
                if cfg.vectors {
                    let delta = (predicted - c) * cfg.factor as f32;
                    if delta.length() >= 0.75 {
                        p.arrow(c, delta, ink);
                    }
                }
            }
            if selected {
                let r = extent + 2.;
                for dx in [-1., 1.] {
                    for dy in [-1., 1.] {
                        let corner = c + vec2(dx, dy) * r;
                        p.add(egui::Shape::line(
                            vec![
                                corner - vec2(dx * 4., 0.),
                                corner,
                                corner - vec2(0., dy * 4.),
                            ],
                            Stroke::new(1.5, v.pal.overlay_label),
                        ));
                    }
                }
                offset += 3.;
            }
            if let Some(h) = star.hfr.filter(|_| cfg.hfr && (selected || v.scale >= 3.)) {
                labels.push((c, offset, h, selected));
            }
        }
        if let Some((slot, batch)) = batch {
            p.set(slot, egui::Shape::Callback(batch.callback()));
        }
        if cfg.names && !self.scene.names.is_empty() {
            // Reserve named cores first. Their labels stay on the same side
            // as faint detections come and go during playback.
            let mut names = Grid::new(bounds);
            for &(at, _) in &self.scene.names {
                let c = v.screen(at);
                if bounds.contains(c) {
                    names.occupy(Rect::from_center_size(c, Vec2::splat(6.)));
                }
            }
            for &(at, name) in &self.scene.names {
                let c = v.screen(at);
                if !bounds.contains(c) {
                    continue;
                }
                let selected = active.is_some_and(|i| self.scene.stars[i].name == Some(name));
                label(
                    &p,
                    &mut grid,
                    Some(&mut names),
                    c,
                    // Leave room for a saturated core at high magnification.
                    (inspection_radius + 4.)
                        .max((10. * v.scale).min(bounds.width().min(bounds.height()) * 0.25)),
                    name,
                    FontId::new(13. + 2. * detail, crate::strong_family()),
                    v.pal.overlay_label,
                    selected,
                    alpha.sqrt(),
                );
            }
        }
        for (c, offset, h, selected) in labels {
            label(
                &p,
                &mut grid,
                None,
                c,
                offset,
                &format!("{h:.2}"),
                FontId::monospace(11.),
                v.pal.overlay_dim,
                selected,
                alpha,
            );
        }
        if let Some(i) = active {
            let anchor = if self.pinned == Some(i) {
                Anchor::Pinned {
                    left: self.pin_left,
                }
            } else if let Some(pos) = pointer {
                Anchor::Hover(pos)
            } else {
                return;
            };
            inspect(ui, &p, &v, &self.scene.stars[i], anchor);
        }
    }
}

fn marker_color(state: Option<State>, pal: &Palette, inspection: bool, night: bool) -> Color {
    match state {
        None => pal.overlay_dim,
        Some(State::Solved) if inspection && !night => Color::from_rgb(80, 255, 150),
        Some(State::Identified) if inspection && !night => Color::from_rgb(75, 216, 255),
        Some(State::Faint) if inspection && !night => Color::from_rgb(187, 206, 222),
        Some(State::Solved) => pal.overlay_matched,
        Some(State::Identified) => pal.overlay_catalog,
        Some(State::Unmatched) => pal.overlay_bright,
        Some(State::Faint) => pal.overlay_faint,
    }
}

fn heat_color(h: f32, median: f32, night: bool) -> Color {
    let t = ((h / median.max(0.001) - 1.) / 0.3).clamp(-1., 1.);
    if night {
        return Color::from_rgb((170. + 80. * t) as u8, 35, 25);
    }
    let (a, b) = if t < 0. {
        ([85., 222., 165.], [75., 167., 255.])
    } else {
        ([85., 222., 165.], [255., 119., 64.])
    };
    let ch = |i: usize| (a[i] + (b[i] - a[i]) * t.abs()) as u8;
    Color::from_rgb(ch(0), ch(1), ch(2))
}
fn prediction_ring(p: &Painter, center: Pos2, radius: f32, ink: Stroke) {
    let point = |n: i32| center + Vec2::angled(n as f32 * std::f32::consts::TAU / 16.) * radius;
    for k in (0..16).step_by(2) {
        p.line_segment([point(k), point(k + 1)], ink);
    }
}

fn key_symbol(p: &Painter, c: Pos2, r: f32, color: Color, state: Option<State>) {
    let outer = symbol_extent(r, state, 0.);
    symbol(
        p,
        c,
        r,
        outer,
        Stroke::new(4., Color::from_black_alpha(210)),
        state,
    );
    symbol(p, c, r, outer, Stroke::new(2., color), state);
}

// Shorten only the outer ends of the arms, leaving the central opening clear.
fn symbol_extent(r: f32, state: Option<State>, compact: f32) -> f32 {
    let arm = (r * 0.85).clamp(3., 10.);
    match state {
        Some(State::Solved) => r + arm * (1. - 0.30 * compact),
        Some(State::Identified) => r + arm * (1. - 0.40 * compact),
        Some(State::Faint) => r + arm * 0.7 * (1. - 0.25 * compact),
        Some(State::Unmatched) => r * (1. - 0.15 * compact),
        None => r,
    }
}

fn symbol(p: &Painter, c: Pos2, r: f32, outer: f32, ink: Stroke, state: Option<State>) {
    match state {
        None => {
            p.circle_stroke(c, r, ink);
        }
        Some(State::Unmatched) => {
            p.add(egui::Shape::closed_line(
                vec![
                    c + Vec2::X * outer,
                    c + Vec2::Y * outer,
                    c - Vec2::X * outer,
                    c - Vec2::Y * outer,
                ],
                ink,
            ));
        }
        Some(State::Faint) => {
            for sign in [-1., 1.] {
                p.line_segment([c + vec2(sign * r, 0.), c + vec2(sign * outer, 0.)], ink);
            }
        }
        Some(other) => {
            let angle = if other == State::Solved {
                0.
            } else {
                std::f32::consts::FRAC_PI_4
            };
            for i in 0..4 {
                let dir = Vec2::angled(angle + i as f32 * std::f32::consts::FRAC_PI_2);
                p.line_segment([c + dir * r, c + dir * outer], ink);
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn label(
    p: &Painter,
    grid: &mut Grid,
    mut names: Option<&mut Grid>,
    c: Pos2,
    offset: f32,
    text: &str,
    font: FontId,
    color: Color,
    selected: bool,
    alpha: f32,
) {
    let ink = color.gamma_multiply(if selected { 1. } else { alpha });
    let g = p.layout_no_wrap(text.to_owned(), font, ink);
    let size = g.size();
    let mut placement = None;
    for (x, y) in [
        (1., -1.),
        (1., 1.),
        (-1., -1.),
        (-1., 1.),
        (0., -1.),
        (0., 1.),
        (1., 0.),
        (-1., 0.),
    ] {
        let center = c + vec2(x, y) * (size * 0.5 + Vec2::splat(offset + 3.));
        let rect = Rect::from_center_size(center, size).expand(1.);
        if !p.clip_rect().contains_rect(rect) || names.as_ref().is_some_and(|n| !n.free(rect)) {
            continue;
        }
        // Only measurement labels move to avoid transient markers.
        if names.is_some() || grid.free(rect) {
            placement = Some(rect);
            break;
        }
    }
    if let Some(rect) = placement {
        let is_name = names.is_some();
        grid.occupy(rect);
        if let Some(names) = names.as_mut() {
            names.occupy(rect);
        }
        if selected || is_name {
            p.line_segment(
                [
                    c + (rect.center() - c).normalized() * offset.min(12.),
                    rect.clamp(c),
                ],
                Stroke::new(1., ink),
            );
        }
        p.rect_filled(
            rect,
            2,
            Color::from_black_alpha(if is_name { 205 } else { 145 }),
        );
        p.galley(rect.min + Vec2::splat(1.), g, ink);
    }
}

#[derive(Clone, Copy)]
enum Anchor {
    Hover(Pos2),
    Pinned { left: bool },
}

impl Anchor {
    fn origin(self, bounds: Rect, size: Vec2) -> Pos2 {
        let last = (bounds.max - size).max(bounds.min);
        match self {
            Self::Pinned { left } => pos2(if left { bounds.left() } else { last.x }, bounds.top()),
            Self::Hover(cursor) => {
                const GAP: f32 = 18.;
                let mut origin = cursor + Vec2::splat(GAP);
                if origin.x > last.x {
                    origin.x = cursor.x - GAP - size.x;
                }
                if origin.y > last.y {
                    origin.y = cursor.y - GAP - size.y;
                }
                origin.clamp(bounds.min, last)
            }
        }
    }
}

fn inspection_text(v: &View<'_>, s: &Star, pinned: bool) -> String {
    use std::fmt::Write;
    let state = match s.state {
        Some(State::Solved) => "Solve reference",
        Some(State::Identified) => "Catalog match",
        Some(State::Unmatched) => "Unmatched",
        Some(State::Faint) => "Faint",
        None => "Centroid",
    };
    let mut text = String::new();
    if pinned {
        text.push_str("Pinned · ");
        if let Some(name) = s.name {
            let _ = write!(text, "{name} · ");
        }
        text.push_str(state);
    } else {
        text.push_str(s.name.unwrap_or(state));
    }
    if let Some(cat) = s.catalog {
        let _ = write!(text, "  {:.2} mag", cat.mag);
    }
    if pinned || v.solution.is_none() {
        let [w, h] = v.size;
        let _ = write!(
            text,
            "\nPixel  {:.2}, {:.2}",
            s.at.x + (w - 1) as f32 / 2.,
            s.at.y + (h - 1) as f32 / 2.
        );
    }
    if let Some(sol) = v.solution {
        let (ra, dec) = sol.pixel_to_world(s.at.x as f64, s.at.y as f64);
        let _ = write!(
            text,
            "\n{}",
            crate::format_ra_dec(ra, dec).replace("  Dec", "\nDec")
        );
    }
    let shape = s.shape.filter(|(_, b, _)| *b > 0.);
    if let Some((a, b, _)) = shape {
        let _ = write!(text, "\nFWHM ≈ {:.2} px", 2.35482 * (a * b).sqrt() / 3.);
    }
    if let Some(h) = s.hfr {
        let gap = if shape.is_some() && !pinned {
            "  "
        } else {
            "\n"
        };
        let _ = write!(text, "{gap}HFR {h:.2} px");
    }
    if pinned {
        if let Some((a, b, _)) = shape {
            let _ = write!(text, "\nElong.   {:.2}×", a / b);
        }
        if let Some(cat) = s.catalog {
            let _ = write!(
                text,
                "\nResidual {:.3} px",
                s.at.distance(pos2(cat.x, cat.y))
            );
        }
    }
    text
}

// tetra3's merged Gaia catalog encodes Hipparcos gap-fill IDs as negatives.
// Small positive IDs may also come from a standalone catalog.
fn catalog_id(raw: i64) -> (&'static str, u64) {
    let catalog = match raw {
        ..=-1 => "HIP",
        0..=999_999 => "ID",
        _ => "Gaia",
    };
    (catalog, raw.unsigned_abs())
}

fn inspect(ui: &Ui, p: &Painter, v: &View<'_>, s: &Star, anchor: Anchor) {
    let pinned = matches!(anchor, Anchor::Pinned { .. });
    let bounds = p.clip_rect().shrink(6.);
    if bounds.width() <= 16. || bounds.height() <= 16. {
        return;
    }
    let font = FontId::monospace(12.);
    let info = p.layout(
        inspection_text(v, s, pinned),
        font.clone(),
        v.pal.text_primary,
        bounds.width() - 16.,
    );
    let link = s.catalog.filter(|_| pinned).map(|cat| {
        let (catalog, number) = catalog_id(cat.id);
        let label = p.layout(
            format!("{catalog}  {number}"),
            font,
            v.pal.accent,
            bounds.width() - 16.,
        );
        (number, label)
    });
    let mut size = info.size() + Vec2::splat(16.);
    if let Some((_, label)) = &link {
        size.x = size.x.max(label.size().x + 16.);
        size.y += label.size().y + 8.;
    }
    let origin = anchor.origin(bounds, size);
    let rect = Rect::from_min_size(origin, size);
    p.rect_filled(rect, 5, v.pal.panel_fill);
    p.rect_stroke(
        rect,
        5,
        Stroke::new(1., v.pal.border_hover),
        egui::StrokeKind::Inside,
    );
    p.galley(origin + Vec2::splat(8.), info, v.pal.text_primary);
    if pinned {
        ui.interact(
            rect.intersect(bounds),
            v.response.id.with("pinned_inspector"),
            egui::Sense::click(),
        );
    }
    if let Some((number, label)) = link {
        let row = Rect::from_min_max(
            pos2(rect.left(), rect.bottom() - label.size().y - 12.),
            rect.max,
        );
        let id = v.response.id.with(("catalog_id", number));
        let response = ui
            .interact(row.intersect(bounds), id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let now = ui.input(|i| i.time);
        if response.clicked() {
            ui.ctx().copy_text(number.to_string());
            ui.data_mut(|d| d.insert_temp(id, now));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        let copied = ui.data(|d| d.get_temp::<f64>(id).is_some_and(|t| now - t < 1.));
        let pos = row.min + vec2(8., 4.);
        if copied {
            p.text(
                pos,
                egui::Align2::LEFT_TOP,
                "ID copied",
                FontId::monospace(12.),
                v.pal.accent,
            );
        } else {
            p.galley(pos, label, v.pal.accent);
        }
        response.on_hover_text(format!(
            "Click to copy the decimal ID\nHexadecimal  0x{number:X}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(id: i64, x: f32) -> Scene {
        let field = FieldMatch {
            states: vec![State::Solved, State::Faint],
            projections: vec![
                Some(Projection {
                    id,
                    x: x + 0.3,
                    y: 0.4,
                    mag: 3.,
                }),
                None,
            ],
            ..Default::default()
        };
        let star = |x| tetra3::Centroid {
            x,
            y: 0.,
            mass: Some(10.),
            cov: None,
            shape: None,
        };
        Scene::build(
            &[star(x), star(20.)],
            Some(&field),
            None,
            [200, 200],
            #[cfg(feature = "focus")]
            None,
        )
    }
    #[test]
    fn named_star_survives_fit_view_density_and_filters() {
        // Auva is below the old magnitude-2 cutoff.
        let star = crate::bright_stars::NAMED_STARS
            .iter()
            .find(|s| s.name == "Auva")
            .unwrap();
        let mut sol = crate::wcs::tests::synthetic_solution(1000, 1000, false, 0., [0., 0.]);
        sol.crval_rad = [star.ra_deg.to_radians(), star.dec_deg.to_radians()];
        let ctx = egui::Context::default();
        crate::install_style(&ctx);
        let mut layer = Layer::default();
        let mut scene = Scene::build(
            &[],
            None,
            Some(&sol),
            [1000, 1000],
            #[cfg(feature = "focus")]
            None,
        );
        assert!(scene.names.iter().any(|(_, name)| *name == "Auva"));
        let mut crowded = Vec::new();
        for x in -6..=6 {
            for y in -4..=4 {
                crowded.push(tetra3::Centroid {
                    x: x as f32 * 40.,
                    y: y as f32 * 40.,
                    mass: Some(1.),
                    cov: None,
                    shape: None,
                });
            }
        }
        let show = |layer: &mut Layer, scale: f32| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let response = ui.allocate_rect(
                    Rect::from_min_size(Pos2::ZERO, Vec2::splat(250.)),
                    egui::Sense::click(),
                );
                layer.draw(
                    ui,
                    View {
                        response: &response,
                        center: pos2(125., 125.),
                        scale,
                        size: [1000, 1000],
                        pal: &Palette::dark(),
                        night: false,
                        solution: Some(&sol),
                    },
                );
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Auva" => Some(t.pos),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        layer.install(scene);
        let anchor = show(&mut layer, 0.25);
        assert_eq!(anchor.len(), 1);
        // Leave the bright core clear even when it spans 50 screen points.
        let zoomed = show(&mut layer, 2.5);
        assert_eq!(zoomed.len(), 1);
        assert!(zoomed[0].x >= 125. + 25.);
        let transient = tetra3::Centroid {
            x: (anchor[0].x + 8. - 125.) * 4.,
            y: (anchor[0].y + 5. - 125.) * 4.,
            mass: Some(1.),
            cov: None,
            shape: None,
        };
        layer.install(Scene::build(
            &[transient],
            None,
            Some(&sol),
            [1000, 1000],
            #[cfg(feature = "focus")]
            None,
        ));
        assert_eq!(show(&mut layer, 0.25), anchor);
        scene = Scene::build(
            &crowded,
            None,
            Some(&sol),
            [1000, 1000],
            #[cfg(feature = "focus")]
            None,
        );
        let named = scene
            .stars
            .iter_mut()
            .find(|s| s.name == Some("Auva"))
            .unwrap();
        named.state = Some(State::Faint);
        layer.install(scene);
        layer.settings.select_preset(Preset::Astrometry);
        layer.settings.density = Density::All;
        assert_eq!(show(&mut layer, 0.25), anchor);
        layer.settings.names = false;
        layer.settings.select_preset(Preset::Inspection);
        assert!(show(&mut layer, 0.25).is_empty());
    }

    #[test]
    fn advanced_controls_start_collapsed() {
        let ctx = egui::Context::default();
        crate::install_style(&ctx);
        let mut settings = Settings::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            settings.controls(ui, &Palette::dark(), false)
        });
        out.textures_delta.clear();
        let has = |text: &str| {
            out.shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==text))
        };
        assert!(has("Star names") && has("Inspection") && has("Advanced"));
        assert!(!has("Residual vectors") && !has("Classify detections"));
    }

    #[test]
    fn inspection_hover_shows_symbol_key() {
        let ctx = egui::Context::default();
        crate::install_style(&ctx);
        let mut settings = Settings::default();
        let mut draw = |time, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| settings.controls(ui, &Palette::dark(), false),
            );
            out.textures_delta.clear();
            out.shapes
        };
        let shapes = draw(0., vec![]);
        let pos = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Inspection" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        draw(0.1, vec![egui::Event::PointerMoved(pos)]);
        draw(1., vec![]);
        let shapes = draw(1.2, vec![]);
        for label in [
            "Solve reference",
            "Catalog match",
            "Bright unmatched",
            "Faint unmatched",
            "Unclassified",
        ] {
            assert!(
                shapes
                    .iter()
                    .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()==label)),
                "missing {label}"
            );
        }
    }

    #[test]
    fn legend_wraps_and_tracks_filters_and_measurements() {
        let ctx = egui::Context::default();
        let mut settings = Settings::preset(Preset::Astrometry);
        settings.unmatched = false;
        settings.heat = true;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(275.);
            let left = ui.min_rect().left();
            let top = ui.cursor().top();
            settings.legend(ui, &Palette::dark(), false);
            assert!(ui.min_rect().right() <= left + 276.);
            assert!(ui.cursor().top() > top + 44.);
        });
        out.textures_delta.clear();
        let has = |label| {
            out.shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()==label))
        };
        assert!(has("Catalog match") && has("Catalog position") && has("Residual ×10"));
        assert!(!has("Bright unmatched") && !has("Faint unmatched"));
        assert!(has("HFR (px)"));
    }

    #[test]
    fn compact_inspection_geometry_preserves_arm_origins() {
        for (state, ratio) in [
            (State::Solved, 0.70),
            (State::Identified, 0.60),
            (State::Faint, 0.75),
            (State::Unmatched, 0.85),
        ] {
            let start = if state == State::Unmatched { 0. } else { 5. };
            let length = |compact| symbol_extent(5., Some(state), compact) - start;
            assert!((length(1.) / length(0.) - ratio).abs() < 1e-5);
            assert!((length(0.5) - (length(0.) + length(1.)) / 2.).abs() < 1e-5);
        }
        assert_eq!(symbol_extent(5., None, 1.), 5.);
    }

    #[test]
    fn inspection_at_fit_outlines_all_markers_and_thins_faint_ticks() {
        let ctx = egui::Context::default();
        let mut layer = Layer::default();
        layer.install(scene(12, 0.));
        let lines = |layer: &mut Layer| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let response = ui.allocate_rect(
                    Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.)),
                    egui::Sense::click(),
                );
                layer.draw(
                    ui,
                    View {
                        response: &response,
                        center: pos2(100., 100.),
                        scale: 0.23,
                        size: [200, 200],
                        pal: &Palette::dark(),
                        night: false,
                        solution: None,
                    },
                );
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::LineSegment { stroke, .. } => Some(stroke),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // Four reference arms and their outlines. The nearby tick pair is hidden.
        assert_eq!(lines(&mut layer).len(), 8);
        layer.settings.density = Density::All;
        assert_eq!(lines(&mut layer).len(), 12);
        layer.scene.stars[0].state = Some(State::Identified);
        layer.scene.stars[0].flux = 0.;
        let cyan = |s: &&Stroke| s.color.b() > 200 && s.color.r() < 100;
        let strokes = lines(&mut layer);
        assert_eq!(
            strokes
                .iter()
                .filter(cyan)
                .filter(|s| s.width >= 2. && s.color.a() == 255)
                .count(),
            4
        );
        assert_eq!(
            strokes
                .iter()
                .filter(|s| s.width >= 4. && s.color.a() >= 200)
                .count(),
            6
        );
        layer.settings.opacity = 50;
        assert!(lines(&mut layer).iter().all(|s| s.color.a() <= 128));
    }

    #[test]
    fn hover_flips_at_every_edge() {
        let bounds = Rect::from_min_max(pos2(40., 60.), pos2(600., 500.));
        let size = vec2(200., 96.);
        for x in [41., 599.] {
            for y in [61., 499.] {
                let cursor = pos2(x, y);
                let card = Rect::from_min_size(Anchor::Hover(cursor).origin(bounds, size), size);
                assert!(bounds.contains_rect(card));
                assert_eq!((cursor - card.clamp(cursor)).abs(), Vec2::splat(18.));
            }
        }
    }

    #[test]
    fn hover_tracks_pointer_and_pinned_id_copies_without_dismissing() {
        let ctx = egui::Context::default();
        crate::install_style(&ctx);
        let mut layer = Layer::default();
        let mut stars = scene(4573412435280434560, 0.);
        stars.stars[0].name = Some("Sarin");
        stars.stars[0].hfr = Some(3.21);
        stars.stars[0].shape = Some((4., 3., 0.));
        layer.install(stars);
        let center = pos2(180., 180.);
        let draw = |layer: &mut Layer, pos, button: Option<bool>, scale| {
            let mut events = Vec::new();
            if ctx.input(|i| i.pointer.hover_pos()) != Some(pos) {
                events.push(egui::Event::PointerMoved(pos));
            }
            if let Some(pressed) = button {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let mut out = ctx.run_ui(
                egui::RawInput {
                    time: Some(ctx.input(|i| i.time) + 0.25),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.allocate_rect(
                        Rect::from_min_size(Pos2::ZERO, vec2(640., 400.)),
                        egui::Sense::click_and_drag(),
                    );
                    layer.draw(
                        ui,
                        View {
                            response: &response,
                            center,
                            scale,
                            size: [200, 200],
                            pal: &Palette::dark(),
                            night: false,
                            solution: None,
                        },
                    );
                },
            );
            out.textures_delta.clear();
            out
        };
        let locate = |out: &egui::FullOutput, part: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains(part) => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
        };
        let arm = |out: &egui::FullOutput| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::LineSegment { points, stroke } if stroke.width == 2. => {
                        Some(points[0].distance(points[1]))
                    }
                    _ => None,
                })
                .unwrap()
        };
        let away = pos2(50., 50.);
        let fit = draw(&mut layer, away, None, 0.23);
        let expanded = draw(&mut layer, center, None, 0.23);
        assert!((arm(&expanded) - 4.25).abs() < 0.001);
        assert!((arm(&fit) / arm(&expanded) - 0.70).abs() < 0.001);
        layer.pinned = Some(0);
        assert_eq!(arm(&draw(&mut layer, away, None, 0.23)), arm(&expanded));
        layer.pinned = None;
        assert!((arm(&draw(&mut layer, away, None, 2.)) - 6.8).abs() < 0.001);
        draw(&mut layer, center, None, 1.);
        let hover = draw(&mut layer, center, None, 1.);
        let card = locate(&hover, "Sarin  3.00 mag").unwrap();
        assert!(card.left() > center.x && card.top() > center.y);
        assert!(locate(&hover, "HFR 3.21 px").is_some());
        assert!(locate(&hover, "Residual").is_none());
        let moved = draw(&mut layer, center + vec2(5., 0.), None, 1.);
        assert_eq!(locate(&moved, "Sarin").unwrap().left(), card.left() + 5.);
        let zoom = draw(&mut layer, center, None, 2.);
        assert!(locate(&zoom, "Sarin").is_none());
        draw(&mut layer, center + vec2(40., 20.), Some(true), 2.);
        let dragging = draw(&mut layer, center, None, 2.);
        assert!(locate(&dragging, "Sarin").is_none());
        draw(&mut layer, center, Some(false), 2.);
        assert!(layer.pinned.is_none());
        draw(&mut layer, center, Some(true), 2.);
        let pin = draw(&mut layer, center, Some(false), 2.);
        assert!(locate(&pin, "Pinned").is_some());
        assert!(locate(&pin, "Residual").is_some());
        let target = locate(&pin, "Gaia  4573412435280434560").unwrap().center();
        let mut help = draw(&mut layer, target, None, 2.);
        for _ in 0..6 {
            if locate(&help, "Hexadecimal").is_some() {
                break;
            }
            help = draw(&mut layer, target, None, 2.);
        }
        assert!(locate(&help, &format!("0x{:X}", 4573412435280434560_u64)).is_some());
        draw(&mut layer, target, Some(true), 2.);
        let copy = draw(&mut layer, target, Some(false), 2.);
        assert_eq!(layer.pinned, Some(0));
        assert!(copy.platform_output.commands.iter().any(
            |cmd| matches!(cmd, egui::OutputCommand::CopyText(s) if s == "4573412435280434560")
        ));
        assert!(locate(&copy, "ID copied").is_some());
        assert_eq!(catalog_id(-12345), ("HIP", 12345));
    }

    #[test]
    fn pin_tracks_identity_and_clears_on_loss() {
        let mut layer = Layer::default();
        layer.install(scene(12, 0.));
        layer.pinned = Some(0);
        layer.install(scene(12, 18.));
        assert_eq!(layer.pinned, Some(0));
        layer.install(scene(15, 18.));
        assert_eq!(layer.pinned, None);
    }
    #[test]
    fn occupied_cells_reject_overlapping_labels() {
        let bounds = Rect::from_min_max(pos2(-5., -5.), pos2(90., 50.));
        let mut grid = Grid::new(bounds);
        let rect = Rect::from_min_size(pos2(12., 8.), vec2(30., 12.));
        grid.occupy(rect);
        assert!(!grid.free(rect.translate(vec2(24., -6.))));
        assert!(grid.free(rect.translate(vec2(40., 0.))));
    }
    #[test]
    fn filters_only_apply_after_a_comparison() {
        let mut cfg = Settings::preset(Preset::Astrometry);
        assert!(!cfg.visible(Some(State::Faint)));
        assert!(cfg.visible(None));
        assert!(cfg.visible(Some(State::Solved)));
        cfg.classify = false;
        assert!(cfg.visible(Some(State::Faint)));
        assert_ne!(heat_color(1., 2., true), heat_color(3., 2., true));
    }
    #[test]
    fn both_views_respect_clipping_and_pointer_coordinates() {
        let ctx = egui::Context::default();
        crate::install_style(&ctx);
        let mut layer = Layer::default();
        layer.install(scene(12, 0.));
        layer.settings = Settings::preset(Preset::Astrometry);
        let center = pos2(100., 100.);
        for (scale, tip) in [(0.5, 0.), (4., 18.), (32., 32.)] {
            layer.pinned = None;
            let pos = center + vec2(tip, 0.);
            let mut warm = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                },
                |ui| {
                    ui.allocate_rect(
                        Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.)),
                        egui::Sense::click(),
                    );
                },
            );
            warm.textures_delta.clear();
            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        let r = ui.allocate_rect(
                            Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.)),
                            egui::Sense::click(),
                        );
                        layer.draw(
                            ui,
                            View {
                                response: &r,
                                center,
                                scale,
                                size: [200, 200],
                                pal: &Palette::dark(),
                                night: false,
                                solution: None,
                            },
                        );
                    },
                );
                output.textures_delta.clear();
            }
            assert_eq!(layer.pinned, Some(0));
        }
    }
}
