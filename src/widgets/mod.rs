mod button;
mod checkbox;
mod combo_box;
mod slider;
mod themes;
mod transport;

pub use transport::{aperture, transport_button, zoom_control, Icon};

pub use button::{primary_button, styled_button};
pub use checkbox::styled_checkbox;
#[allow(unused_imports)]
pub use combo_box::{combo_box, combo_box_dyn, colormap_combo};
#[allow(unused_imports)]
pub use slider::{styled_slider, styled_slider_bare, styled_slider_f64, styled_slider_log, styled_slider_log_bare, styled_slider_log_f, styled_slider_u32};

use eframe::egui;

// ── UI Theme / Palette System ──────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UiTheme {
    Dark,
    Light,
    Night,
}

impl UiTheme {
    pub const ALL: &'static [(UiTheme, &'static str)] = &[
        (UiTheme::Dark, "Dark"),
        (UiTheme::Light, "Light"),
        (UiTheme::Night, "Night"),
    ];

    pub fn palette(self) -> Palette {
        match self {
            UiTheme::Dark => Palette::dark(),
            UiTheme::Light => Palette::light(),
            UiTheme::Night => Palette::night(),
        }
    }

    /// Whether this theme uses a dark surround (everything except Light).
    pub fn is_dark(self) -> bool {
        !matches!(self, UiTheme::Light)
    }
}

/// Complete color palette for the UI.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Palette {
    // Accent colors
    pub accent: egui::Color32,
    pub accent_dark: egui::Color32,
    pub accent_light: egui::Color32,

    // Borders
    pub border: egui::Color32,
    pub border_hover: egui::Color32,

    // Text
    pub text_primary: egui::Color32,
    pub text_secondary: egui::Color32,

    // Backgrounds
    pub bg_raised: egui::Color32,
    pub bg_hover: egui::Color32,
    pub bg_surface: egui::Color32,

    // Text-input / DragValue backgrounds (egui extreme/faint bg)
    pub extreme_bg: egui::Color32,
    pub faint_bg: egui::Color32,

    // Panel-specific
    pub panel_fill: egui::Color32,
    pub window_fill: egui::Color32,
    pub toolbar_fill: egui::Color32,
    pub toolbar_border: egui::Color32,
    pub statusbar_fill: egui::Color32,
    pub statusbar_border: egui::Color32,
    pub section_header_text: egui::Color32,
    pub section_border: egui::Color32,

    // Bottom panel tabs
    pub tab_bar: egui::Color32,
    pub tab_active_bg: egui::Color32,
    pub tab_hover_bg: egui::Color32,
    pub tab_active_text: egui::Color32,
    pub tab_inactive_text: egui::Color32,

    // Histogram plot
    pub range_min: egui::Color32,
    pub range_max: egui::Color32,
    pub preview_tint: egui::Color32,
    pub plot_line: egui::Color32,
    pub plot_bg: egui::Color32,

    // Status colors: good / attention / failure. Themed so Night stays red.
    pub status_ok: egui::Color32,
    pub status_warn: egui::Color32,
    pub status_err: egui::Color32,

    // Symbols remain distinct in Night mode even without color contrast.
    pub overlay_faint: egui::Color32,
    pub overlay_prediction: egui::Color32,
    pub overlay_dim: egui::Color32,
    pub overlay_bright: egui::Color32,
    pub overlay_matched: egui::Color32,
    pub overlay_catalog: egui::Color32,
    pub overlay_label: egui::Color32,
    pub roi_outline: egui::Color32,

    // Central panel background (behind image)
    pub image_bg: egui::Color32,

    // Checkbox check color
    pub check_mark: egui::Color32,

    // Combo box specific
    pub combo_text: egui::Color32,
    pub combo_bg: egui::Color32,
    pub combo_border: egui::Color32,
    pub combo_border_open: egui::Color32,
    pub combo_hover_bg: egui::Color32,
    pub combo_popup_bg: egui::Color32,
    pub combo_popup_border: egui::Color32,
    pub combo_item_selected_bg: egui::Color32,
    pub combo_item_hover_bg: egui::Color32,
    pub combo_item_hover_text: egui::Color32,
    pub combo_chevron: egui::Color32,

    // Slider specific
    pub slider_track: egui::Color32,
    pub slider_track_top: egui::Color32,
    pub slider_handle: egui::Color32,
    pub slider_handle_hover: egui::Color32,
    pub slider_handle_shadow: egui::Color32,
    pub slider_handle_highlight: egui::Color32,

    // Button specific
    pub button_bg: egui::Color32,
    pub button_bg_hover: egui::Color32,
    pub button_bg_pressed: egui::Color32,
    pub button_shadow: egui::Color32,
    pub button_highlight: egui::Color32,

    // Axes/colorbar text
    pub axes_text: egui::Color32,
    pub axes_stroke: egui::Color32,
}

// Palette constructors live in `themes/{light,night,dark}.rs`.

// Legacy constants — kept for non-palette code paths
#[allow(dead_code)]
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(79, 70, 229);
#[allow(dead_code)]
pub const TEXT_SECONDARY: egui::Color32 = egui::Color32::from_rgb(107, 114, 128);
#[allow(dead_code)]
pub const BG_SURFACE: egui::Color32 = egui::Color32::from_rgb(249, 250, 251);

/// Height shared by every interactive control (buttons, combo boxes, value
/// boxes, and the rows of checkboxes and sliders), so a row mixing them lines up.
pub const CONTROL_H: f32 = 24.0;

/// Keyboard-focus ring: an accent outline just outside `rect`, drawn only
/// while `response` holds focus.
pub(crate) fn focus_ring(
    painter: &egui::Painter,
    response: &egui::Response,
    rect: egui::Rect,
    radius: egui::CornerRadius,
    pal: &Palette,
) {
    if response.has_focus() {
        painter.rect_stroke(rect, radius, egui::Stroke::new(1.5, pal.accent), egui::StrokeKind::Outside);
    }
}

/// A numeric entry box: an `egui::DragValue` in the same frame as the combo
/// box, `CONTROL_H` tall and at least `width` wide. Drag to scrub, click to type.
pub fn value_box(ui: &mut egui::Ui, width: f32, dv: egui::DragValue<'_>, pal: &Palette) -> egui::Response {
    ui.scope(|ui| {
        let s = ui.style_mut();
        s.spacing.interact_size = egui::vec2(width, CONTROL_H);
        s.spacing.button_padding = egui::vec2(8.0, 2.0);
        // The box is a button at rest and a text field while typing: give both
        // the combo frame, and no hover growth so neighbours stay put.
        s.visuals.extreme_bg_color = pal.combo_bg;
        let w = &mut s.visuals.widgets;
        for (v, fill, stroke) in [
            (&mut w.inactive, pal.combo_bg, pal.combo_border),
            (&mut w.hovered, pal.combo_hover_bg, pal.border_hover),
            (&mut w.active, pal.combo_hover_bg, pal.combo_border_open),
        ] {
            v.weak_bg_fill = fill;
            v.bg_fill = fill;
            v.bg_stroke = egui::Stroke::new(1.0, stroke);
            v.corner_radius = egui::CornerRadius::same(4);
            v.expansion = 0.0;
        }
        ui.add(dv)
    })
    .inner
}

/// Default width of a [`value_box`].
pub const VALUE_W: f32 = 56.0;

/// Attach a hover tooltip to whatever `add_contents` draws.
///
/// For a group of widgets (a labelled row, say). A single styled widget
/// returns its `Response`, which takes `on_hover_text` directly. egui
/// hit-tests the scope's rect as containing the pointer whenever one of its
/// children does, and a child with its own tooltip still wins (first tooltip
/// per layer is kept).
pub fn tip<R>(ui: &mut eframe::egui::Ui, text: &str, add_contents: impl FnOnce(&mut eframe::egui::Ui) -> R) -> R {
    let inner = ui.scope(add_contents);
    inner.response.on_hover_text(text);
    inner.inner
}
