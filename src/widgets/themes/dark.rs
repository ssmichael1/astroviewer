use crate::widgets::Palette;
use eframe::egui;

impl Palette {
    pub fn dark() -> Self {
        let window = egui::Color32::from_rgb(13, 15, 18);   // near-black, faintly cool
        let panel = egui::Color32::from_rgb(21, 25, 31);
        let raised = egui::Color32::from_rgb(36, 43, 53);
        let hover = egui::Color32::from_rgb(44, 53, 65);

        let accent = egui::Color32::from_rgb(88, 185, 220);
        let accent_dark = egui::Color32::from_rgb(68, 157, 191);
        let accent_light = egui::Color32::from_rgb(123, 206, 234);
        let on_accent = egui::Color32::from_rgb(6, 23, 31);

        let text_primary = egui::Color32::from_rgb(226, 232, 240);
        let text_secondary = egui::Color32::from_rgb(148, 163, 184);

        let border = egui::Color32::from_rgb(48, 56, 68);
        let border_hover = egui::Color32::from_rgb(58, 66, 80);

        Self {
            accent,
            accent_dark,
            accent_light,
            border,
            border_hover,
            text_primary,
            text_secondary,
            bg_raised: raised,
            bg_hover: hover,
            bg_surface: panel,

            extreme_bg: egui::Color32::from_rgb(10, 12, 15),
            faint_bg: egui::Color32::from_rgb(24, 28, 34),

            panel_fill: panel,
            window_fill: window,
            toolbar_fill: egui::Color32::from_rgb(27, 32, 40),
            toolbar_border: border,
            statusbar_fill: window,
            statusbar_border: border,
            section_header_text: egui::Color32::from_rgb(154, 164, 178),
            section_border: border,

            tab_bar: window,
            tab_active_bg: panel,
            tab_hover_bg: raised,
            tab_active_text: text_primary,
            tab_inactive_text: text_secondary,

            range_min: egui::Color32::from_rgb(240, 100, 100),
            range_max: egui::Color32::from_rgb(96, 165, 250),
            preview_tint: egui::Color32::WHITE,
            plot_line: accent,
            plot_bg: window,

            status_ok: egui::Color32::from_rgb(34, 197, 94),
            status_warn: egui::Color32::from_rgb(217, 119, 6),
            status_err: egui::Color32::from_rgb(240, 100, 100),
            overlay_prediction: egui::Color32::from_rgb(180, 154, 248),
            overlay_faint: egui::Color32::from_rgb(130, 149, 170),
            overlay_dim: egui::Color32::from_rgb(86, 200, 232),
            overlay_bright: egui::Color32::from_rgb(255, 180, 84),
            overlay_matched: egui::Color32::from_rgb(97, 217, 163),
            overlay_catalog: egui::Color32::from_rgb(84, 166, 166),
            overlay_label: egui::Color32::from_rgb(240, 245, 250),
            roi_outline: egui::Color32::from_rgba_unmultiplied(255, 255, 0, 128),

            image_bg: egui::Color32::BLACK,

            check_mark: on_accent,

            combo_text: text_primary,
            combo_bg: raised,
            combo_border: border,
            combo_border_open: accent,
            combo_hover_bg: hover,
            combo_popup_bg: panel,
            combo_popup_border: border,
            combo_item_selected_bg: egui::Color32::from_rgb(29, 63, 78),
            combo_item_hover_bg: accent,
            combo_item_hover_text: on_accent,
            combo_chevron: text_secondary,

            slider_track: egui::Color32::from_rgb(48, 56, 68),
            slider_track_top: egui::Color32::from_rgb(44, 53, 65),
            slider_handle: egui::Color32::from_rgb(196, 203, 212),
            slider_handle_hover: egui::Color32::WHITE,
            slider_handle_shadow: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 80),
            slider_handle_highlight: egui::Color32::from_rgba_unmultiplied(255, 255, 255, 30),

            button_bg: raised,
            button_bg_hover: hover,
            button_bg_pressed: egui::Color32::from_rgb(48, 56, 68),
            button_shadow: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 60),
            button_highlight: egui::Color32::from_rgba_unmultiplied(255, 255, 255, 12),

            axes_text: text_secondary,
            axes_stroke: egui::Color32::from_rgb(58, 66, 80),
        }
    }
}
