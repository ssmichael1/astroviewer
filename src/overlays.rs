use egui::{Color32, Pos2, Stroke};

/// Overlay items drawn on top of the image.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum OverlayItem {
    /// Detected star centroid with covariance ellipse
    Centroid {
        /// Pixel x (image-center origin, +X right)
        x: f32,
        /// Pixel y (image-center origin, +Y down)
        y: f32,
        /// Brightness (sum of pixel values in blob)
        mass: f32,
        /// Semi-major axis (pixels), from covariance eigenvalue
        semi_major: f32,
        /// Semi-minor axis (pixels), from covariance eigenvalue
        semi_minor: f32,
        /// Rotation angle of major axis (radians, from +X axis)
        angle: f32,
        /// What the catalog comparison found, which picks the symbol.
        mark: CentroidMark,
    },
    /// Catalog star projected onto image (from plate solve)
    CatalogStar {
        x: f32,
        y: f32,
        name: Option<String>,
        mag: f32,
    },
    /// Generic marker
    Marker {
        x: f32,
        y: f32,
        kind: MarkerKind,
        label: Option<String>,
    },
}

/// What is known about a centroid, which picks its symbol.
///
/// Every symbol is drawn clear of the star: nothing is painted within
/// [`CLEAR_RADIUS`] screen pixels of the centroid, so a star one or two
/// pixels wide stays visible under its mark. The shape ellipse is added only
/// once the view is zoomed in far enough for it to clear the star as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub enum CentroidMark {
    /// No catalog comparison (no solution, or the matched overlay is off):
    /// a thin brightness-colored ring.
    #[default]
    Plain,
    /// Used in the solve: an upright cross.
    Solved,
    /// A catalog star the solve did not use: a fainter diagonal cross.
    Identified,
    /// Bright but absent from the catalog: a ring in the warning color.
    Unmatched,
    /// Faint and not found in the catalog: two faded side ticks.
    Faint,
}

/// Radius, in screen pixels, around a centroid that no symbol paints into.
pub const CLEAR_RADIUS: f32 = 3.0;

/// The shape ellipse is drawn once its minor axis reaches this many screen
/// pixels; below that it would sit on the star it describes. Equal to the
/// clear radius, so the ellipse takes over exactly where the fixed-size
/// marks would start to look small against the magnified star.
pub const ELLIPSE_MIN_RADIUS: f32 = CLEAR_RADIUS;

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum MarkerKind {
    Crosshair,
    /// Crosshair whose arms stop short of the center, leaving the star's
    /// core pixels unobscured; the value is the inner gap radius in image pixels.
    GappedCrosshair(f32),
    /// The same, turned 45° and fainter: a catalog star the solve did not use.
    GappedSaltire(f32),
    Circle(f32), // radius in pixels
    Diamond(f32),
    Label, // text-only, no symbol
}

/// Convert tetra3rs centroid to overlay item.
#[cfg(feature = "starsolve")]
pub fn centroid_to_overlay(c: &tetra3::Centroid) -> OverlayItem {
    // The ellipse shows the star's shape (intensity second moments), not the
    // position covariance in `cov`, which is far smaller than a pixel.
    let (semi_major, semi_minor, angle) = if let Some(shape) = c.shape {
        cov_to_ellipse(shape)
    } else {
        (2.0, 2.0, 0.0)
    };

    OverlayItem::Centroid {
        x: c.x,
        y: c.y,
        mass: c.mass.unwrap_or(0.0),
        semi_major,
        semi_minor,
        angle,
        mark: CentroidMark::Plain,
    }
}

/// A centroid's overlay item, marked by what the catalog comparison found.
/// `state` is `None` when there is nothing to compare against (no solution,
/// or the matched overlay is off).
#[cfg(feature = "starsolve")]
pub fn centroid_overlay(
    c: &tetra3::Centroid,
    state: Option<crate::starmatch::CentroidState>,
) -> OverlayItem {
    use crate::starmatch::CentroidState as S;
    let mut item = centroid_to_overlay(c);
    if let OverlayItem::Centroid { mark, .. } = &mut item {
        *mark = match state {
            Some(S::Solved) => CentroidMark::Solved,
            Some(S::Identified) => CentroidMark::Identified,
            Some(S::Unmatched) => CentroidMark::Unmatched,
            Some(S::Faint) => CentroidMark::Faint,
            None => CentroidMark::Plain,
        };
    }
    item
}

/// Extract ellipse parameters from a 2x2 covariance matrix.
/// Returns (semi_major, semi_minor, angle_radians).
#[cfg(feature = "starsolve")]
pub fn cov_to_ellipse(cov: tetra3::Matrix2) -> (f32, f32, f32) {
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

    (semi_major.max(1.5), semi_minor.max(1.5), angle)
}

/// Colors for the overlay layer, taken from the active theme so the Night
/// palette is not broken by green and yellow marks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayColors {
    /// Centroid ellipse for the faintest star …
    pub dim: Color32,
    /// … and for the brightest; intermediate masses interpolate.
    pub bright: Color32,
    pub matched: Color32,
    /// A bright detection with no catalog star under it.
    pub unmatched: Color32,
    pub catalog: Color32,
    pub label: Color32,
}

impl Default for OverlayColors {
    fn default() -> Self {
        OverlayColors {
            dim: Color32::from_rgb(0, 200, 255),
            bright: Color32::from_rgb(255, 255, 0),
            matched: Color32::from_rgb(50, 255, 50),
            unmatched: Color32::from_rgb(255, 150, 40),
            catalog: Color32::from_rgb(50, 205, 50),
            label: Color32::from_rgb(255, 255, 0),
        }
    }
}

/// Draw overlay items onto the image area.
/// `to_screen` converts pixel coords (image-center origin) to screen coords.
pub fn draw_overlays(
    painter: &egui::Painter,
    items: &[OverlayItem],
    to_screen: impl Fn(f32, f32) -> Pos2,
    pixels_to_screen_scale: f32,
    max_mass: f32,
    stroke_scale: f32,
    colors: &OverlayColors,
) {
    for item in items {
        match item {
            OverlayItem::Centroid { x, y, mass, semi_major, semi_minor, angle, mark } => {
                let center = to_screen(*x, *y);

                // Color based on brightness: dim=cyan → bright=yellow
                let t = if max_mass > 0.0 {
                    (mass / max_mass).sqrt().clamp(0.0, 1.0)
                } else {
                    0.5
                };
                let by_brightness = lerp_color(colors.dim, colors.bright, t);

                // Scale ellipse axes from image pixels to screen pixels
                let smaj = *semi_major * pixels_to_screen_scale;
                let smin = *semi_minor * pixels_to_screen_scale;

                // Arms grow with magnification so the marks keep pace with the
                // stars instead of shrinking to specks beside them.
                let grow = pixels_to_screen_scale.clamp(1.0, 2.5);
                // Line weight follows too: a hairline that reads well against
                // a one-pixel star is lost beside a magnified one. From 1 px
                // when the frame is shown reduced to 2 px at 2x and beyond,
                // with the faded states brought up to nearly full strength,
                // since zoomed in there is no crowding to avoid.
                let zoomed = ((pixels_to_screen_scale - 0.75) / 1.25).clamp(0.0, 1.0);
                let line = stroke_scale * (1.0 + zoomed);
                let fade = |at_fit: f32| at_fit + (0.95 - at_fit) * zoomed;

                // The shape ellipse, once it is large enough to clear the star.
                let clear = CLEAR_RADIUS * stroke_scale;
                let r0 = if smin >= ELLIPSE_MIN_RADIUS * stroke_scale {
                    let (color, width) = match mark {
                        CentroidMark::Unmatched => (colors.unmatched, 1.5),
                        CentroidMark::Faint => (colors.dim.gamma_multiply(fade(0.45)), 1.0),
                        _ => (by_brightness, 1.0),
                    };
                    draw_ellipse(painter, center, smaj, smin, *angle, color, width * line);
                    // Crosses start outside the ellipse.
                    smaj + 2.0 * stroke_scale
                } else {
                    // Zoomed out: a mark that stays off the star stands in.
                    match mark {
                        CentroidMark::Plain => {
                            painter.circle_stroke(center, clear, Stroke::new(line, by_brightness));
                        }
                        CentroidMark::Unmatched => {
                            painter.circle_stroke(center, clear, Stroke::new(line, colors.unmatched));
                        }
                        CentroidMark::Faint => {
                            let stroke = Stroke::new(line, colors.dim.gamma_multiply(fade(0.6)));
                            gapped_arms(painter, center, clear, 1.5 * stroke_scale, &[(-1.0, 0.0), (1.0, 0.0)], stroke);
                        }
                        CentroidMark::Solved | CentroidMark::Identified => {}
                    }
                    clear
                };

                match mark {
                    CentroidMark::Solved => {
                        // Brightness-colored like every other centroid mark:
                        // the shape says "solved", not a second hue.
                        let stroke = Stroke::new(line, by_brightness);
                        gapped_arms(painter, center, r0, 2.5 * grow * stroke_scale, &UPRIGHT, stroke);
                    }
                    CentroidMark::Identified => {
                        let stroke = Stroke::new(line, by_brightness.gamma_multiply(fade(0.55)));
                        gapped_arms(painter, center, r0, 2.0 * grow * stroke_scale, &DIAGONAL, stroke);
                    }
                    _ => {}
                }
            }
            OverlayItem::CatalogStar { x, y, name, mag } => {
                let center = to_screen(*x, *y);
                let radius = (6.0 - mag).clamp(2.0, 8.0);
                painter.circle_stroke(center, radius, Stroke::new(1.5, colors.catalog));
                if let Some(name) = name {
                    painter.text(
                        Pos2::new(center.x + radius + 3.0, center.y),
                        egui::Align2::LEFT_CENTER,
                        name,
                        egui::FontId::proportional(10.0),
                        colors.catalog,
                    );
                }
            }
            OverlayItem::Marker { x, y, kind, label } => {
                let center = to_screen(*x, *y);
                match kind {
                    MarkerKind::Crosshair => {
                        let s = 4.5 * stroke_scale;
                        let stroke = Stroke::new(1.0 * stroke_scale, colors.matched);
                        painter.line_segment([Pos2::new(center.x - s, center.y), Pos2::new(center.x + s, center.y)], stroke);
                        painter.line_segment([Pos2::new(center.x, center.y - s), Pos2::new(center.x, center.y + s)], stroke);
                    }
                    MarkerKind::GappedCrosshair(gap) => {
                        // Inner radius tracks image zoom but never shrinks below a
                        // legible gap; arms extend a fixed screen length beyond it.
                        let r0 = (gap * pixels_to_screen_scale).max(CLEAR_RADIUS * stroke_scale);
                        let stroke = Stroke::new(stroke_scale, colors.matched.gamma_multiply(0.55));
                        gapped_arms(painter, center, r0, 4.0 * stroke_scale, &UPRIGHT, stroke);
                    }
                    MarkerKind::GappedSaltire(gap) => {
                        let r0 = (gap * pixels_to_screen_scale).max(CLEAR_RADIUS * stroke_scale);
                        let stroke = Stroke::new(stroke_scale, colors.matched.gamma_multiply(0.4));
                        gapped_arms(painter, center, r0, 3.0 * stroke_scale, &DIAGONAL, stroke);
                    }
                    MarkerKind::Circle(r) => {
                        painter.circle_stroke(center, *r, Stroke::new(1.0, colors.label));
                    }
                    MarkerKind::Diamond(s) => {
                        let s = *s;
                        let stroke = Stroke::new(1.0, colors.label);
                        let pts = [
                            Pos2::new(center.x, center.y - s),
                            Pos2::new(center.x + s, center.y),
                            Pos2::new(center.x, center.y + s),
                            Pos2::new(center.x - s, center.y),
                            Pos2::new(center.x, center.y - s),
                        ];
                        for w in pts.windows(2) {
                            painter.line_segment([w[0], w[1]], stroke);
                        }
                    }
                    MarkerKind::Label => {} // text-only, no symbol drawn
                }
                if let Some(label) = label {
                    let (pos, align) = match kind {
                        MarkerKind::Label => (
                            Pos2::new(center.x + 6.0, center.y - 6.0),
                            egui::Align2::LEFT_BOTTOM,
                        ),
                        _ => (
                            Pos2::new(center.x + 10.0, center.y),
                            egui::Align2::LEFT_CENTER,
                        ),
                    };
                    painter.text(
                        pos,
                        align,
                        label,
                        egui::FontId::proportional(10.0),
                        colors.label,
                    );
                }
            }
        }
    }
}

const UPRIGHT: [(f32, f32); 4] = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)];
const DIAGONAL: [(f32, f32); 4] = {
    let d = std::f32::consts::FRAC_1_SQRT_2;
    [(-d, -d), (d, -d), (-d, d), (d, d)]
};

/// Short arms pointing outward along `dirs`, starting `r0` from `center` and
/// `len` long, so the center itself is left untouched.
fn gapped_arms(painter: &egui::Painter, center: Pos2, r0: f32, len: f32, dirs: &[(f32, f32)], stroke: Stroke) {
    let r1 = r0 + len;
    for &(dx, dy) in dirs {
        painter.line_segment(
            [
                Pos2::new(center.x + dx * r0, center.y + dy * r0),
                Pos2::new(center.x + dx * r1, center.y + dy * r1),
            ],
            stroke,
        );
    }
}

/// Map brightness fraction [0,1] to a color: dim cyan → bright yellow
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()), ch(a.a(), b.a()))
}

/// Draw an axis-aligned ellipse rotated by `angle` radians.
fn draw_ellipse(painter: &egui::Painter, center: Pos2, semi_major: f32, semi_minor: f32, angle: f32, color: Color32, width: f32) {
    let n_segments = 24;
    let cos_a = angle.cos();
    let sin_a = angle.sin();

    let mut points = Vec::with_capacity(n_segments + 1);
    for i in 0..=n_segments {
        let theta = 2.0 * std::f32::consts::PI * i as f32 / n_segments as f32;
        let ex = semi_major * theta.cos();
        let ey = semi_minor * theta.sin();
        // Rotate by angle
        let rx = ex * cos_a - ey * sin_a;
        let ry = ex * sin_a + ey * cos_a;
        points.push(Pos2::new(center.x + rx, center.y + ry));
    }

    for w in points.windows(2) {
        painter.line_segment([w[0], w[1]], Stroke::new(width, color));
    }
}
