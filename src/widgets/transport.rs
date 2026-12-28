use super::{focus_ring, Palette, CONTROL_H};
use eframe::egui::{self, pos2, vec2, Align2, FontId, Rect, Sense, Shape, Stroke, Ui};

pub enum Icon {
    Sidebar(bool),
    Play,
    Stop,
    Record,
    Recording,
}

pub fn transport_button(ui: &mut Ui, icon: Icon, label: &str, pal: &Palette) -> egui::Response {
    let font = FontId::proportional(13.0);
    let sidebar = matches!(icon, Icon::Sidebar(_));
    let width = if sidebar {
        28.0
    } else {
        ui.painter()
            .layout_no_wrap(label.into(), font.clone(), pal.text_primary)
            .size()
            .x
            + 40.0
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, CONTROL_H), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let hot = response.hovered();
    let (bg, ink) = match icon {
        Icon::Play => (
            if hot { pal.accent_light } else { pal.accent },
            pal.check_mark,
        ),
        Icon::Recording => (pal.status_err, pal.check_mark),
        _ if hot => (pal.bg_hover, pal.accent),
        _ => (pal.bg_raised, pal.text_primary),
    };
    let p = ui.painter();
    p.rect_filled(rect, 4, bg);
    focus_ring(p, &response, rect, 4.into(), pal);
    let c = pos2(
        rect.left() + if sidebar { 14.0 } else { 16.0 },
        rect.center().y,
    );
    match icon {
        Icon::Sidebar(open) => {
            let r = Rect::from_center_size(c, vec2(16.0, 13.0));
            p.rect_stroke(r, 2, Stroke::new(1.4, ink), egui::StrokeKind::Inside);
            p.vline(r.left() + 5.0, r.y_range(), Stroke::new(1.2, ink));
            if open {
                p.rect_filled(Rect::from_min_size(r.min, vec2(5.0, 13.0)), 1, pal.accent);
            }
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![c + vec2(-4., -5.), c + vec2(5., 0.), c + vec2(-4., 5.)],
                ink,
                Stroke::NONE,
            ));
        }
        Icon::Stop | Icon::Recording => {
            p.rect_filled(Rect::from_center_size(c, vec2(10., 10.)), 1, ink);
        }
        Icon::Record => {
            p.circle_filled(c, 5., pal.status_err);
        }
    }
    if !sidebar {
        p.text(c + vec2(12., 0.), Align2::LEFT_CENTER, label, font, ink);
    }
    response
}

/// Returns the signed zoom step. Called in a right-to-left toolbar.
pub fn zoom_control(
    ui: &mut Ui,
    percent: &str,
    zoomed: bool,
    tips: [&str; 2],
    pal: &Palette,
) -> i32 {
    let (rect, _) = ui.allocate_exact_size(vec2(112., CONTROL_H), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4, pal.bg_raised);
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        percent,
        FontId::monospace(12.),
        if zoomed {
            pal.text_primary
        } else {
            pal.text_secondary
        },
    );
    for (step, tip) in [(-1, tips[0]), (1, tips[1])] {
        let c = rect.center() + vec2(step as f32 * 42., 0.);
        let r = Rect::from_center_size(c, vec2(28., CONTROL_H));
        let response = ui
            .interact(r, ui.scope_id().with(("zoom", step)), Sense::click())
            .on_hover_text(tip);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        p.vline(
            c.x - step as f32 * 14.,
            r.y_range(),
            Stroke::new(1., pal.border_hover),
        );
        let stroke = Stroke::new(
            1.5,
            if response.hovered() {
                pal.accent
            } else {
                pal.text_primary
            },
        );
        p.hline(c.x - 5.0..=c.x + 5.0, c.y, stroke);
        if step > 0 {
            p.vline(c.x, c.y - 5.0..=c.y + 5.0, stroke);
        }
        focus_ring(p, &response, r, 4.into(), pal);
        if response.clicked() {
            return step;
        }
    }
    0
}

pub fn aperture(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(56., 56.), Sense::hover());
    let c = rect.center();
    let ray = |i: usize| egui::Vec2::angled(i as f32 * std::f32::consts::TAU / 6.0);
    for i in 0..6 {
        let a = ray(i);
        let b = ray(i + 1);
        let color = pal.accent.gamma_multiply(0.52 + 0.09 * i as f32);
        ui.painter().add(Shape::convex_polygon(
            vec![
                c + a * 26.,
                c + b * 24. + a,
                c + b * 5.5 + ray(i + 2) * 5.,
                c + a * 5. + b * 5.5,
            ],
            color,
            Stroke::NONE,
        ));
    }
}
