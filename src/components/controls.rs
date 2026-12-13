use crate::core::theme::ThemeConfig;
use egui::{
    pos2, vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    Ui,
};

pub fn muted(t: &ThemeConfig) -> Color32 {
    t.text_color.gamma_multiply(0.64)
}

pub fn line(t: &ThemeConfig) -> Stroke {
    Stroke::new(1.0, t.text_color.gamma_multiply(0.10))
}

#[derive(Clone, Copy)]
pub enum Icon {
    Sliders,
    Wave,
    Send,
    Refresh,
    Down,
    Up,
    Trash,
    Home,
    Port,
    Chart,
    Copy,
    Cpu,
    Memory,
}

pub fn icon(p: &Painter, center: Pos2, size: f32, kind: Icon, color: Color32) {
    let s = size / 20.0;
    let pt = |x: f32, y: f32| center + vec2(x * s, y * s);
    let stroke = Stroke::new((1.6 * s).max(1.1), color);
    let path = |points: &[(f32, f32)]| {
        p.add(egui::Shape::line(
            points.iter().map(|&(x, y)| pt(x, y)).collect(),
            stroke,
        ));
    };
    let rect = |x: f32, y: f32, w: f32, h: f32| {
        p.rect_stroke(
            Rect::from_center_size(pt(x, y), vec2(w * s, h * s)),
            (2. * s) as u8,
            stroke,
            StrokeKind::Middle,
        );
    };
    match kind {
        Icon::Sliders => {
            for (x, y) in [(-3., -6.), (3., 0.), (-2., 6.)] {
                path(&[(-8., y), (x - 2., y)]);
                path(&[(x + 2., y), (8., y)]);
                p.circle_stroke(pt(x, y), 2. * s, stroke);
            }
        }
        Icon::Wave => {
            for (i, h) in [1.5, 4., 7., 3., 8., 5., 2.].iter().enumerate() {
                let x = (i as f32 - 3.) * 2.7;
                p.line_segment([pt(x, -h), pt(x, *h)], stroke);
                for y in [-h, *h] {
                    p.circle_filled(pt(x, y), stroke.width / 2., color);
                }
            }
        }
        Icon::Send => {
            path(&[(-8., -1.), (8., -8.), (2., 8.), (-1., 2.), (-8., -1.)]);
            path(&[(-1., 2.), (8., -8.)]);
        }
        Icon::Refresh => {
            p.add(egui::Shape::line(
                (0..=30)
                    .map(|i| {
                        let a = (i as f32 * 10. + 5.).to_radians();
                        pt(a.cos() * 6.7, a.sin() * 6.7)
                    })
                    .collect(),
                stroke,
            ));
            path(&[(5., -9.), (5., -4.), (0., -4.)]);
        }
        Icon::Down | Icon::Up => {
            let d = if matches!(kind, Icon::Up) { -1. } else { 1. };
            path(&[(0., -7. * d), (0., 7. * d)]);
            path(&[(-6., d), (0., 7. * d), (6., d)]);
        }
        Icon::Trash => {
            path(&[(-8., -5.), (8., -5.)]);
            path(&[(-3., -5.), (-2., -8.), (2., -8.), (3., -5.)]);
            path(&[(-6., -4.), (-5., 8.), (5., 8.), (6., -4.)]);
            for x in [-2., 2.] {
                path(&[(x, -2.), (x, 5.)]);
            }
        }
        Icon::Home => {
            path(&[(-9., 0.), (0., -8.), (9., 0.)]);
            path(&[
                (-7., -1.),
                (-7., 7.),
                (-2., 7.),
                (-2., 2.),
                (2., 2.),
                (2., 7.),
                (7., 7.),
                (7., -1.),
            ]);
        }
        Icon::Port => {
            rect(0., -1., 12., 9.);
            for x in [-3., 3.] {
                path(&[(x, -9.), (x, -6.)]);
            }
            path(&[(0., 4.), (0., 9.)]);
        }
        Icon::Chart => {
            for (x, h) in [(-6., -1.), (0., -7.), (6., -4.)] {
                path(&[(x, 7.), (x, h)]);
            }
            path(&[(-9., 7.), (9., 7.)]);
        }
        Icon::Copy => {
            rect(2., 2., 11., 12.);
            path(&[(-6., 4.), (-8., 4.), (-8., -8.), (3., -8.), (3., -6.)]);
        }
        Icon::Cpu => {
            rect(0., 0., 12., 12.);
            rect(0., 0., 5., 5.);
            for x in [-3., 0., 3.] {
                for y in [-1., 1.] {
                    path(&[(x, y * 6.), (x, y * 9.)]);
                    path(&[(y * 6., x), (y * 9., x)]);
                }
            }
        }
        Icon::Memory => {
            rect(0., -1., 17., 10.);
            for x in [-5., 0., 5.] {
                path(&[(x, -3.), (x, 1.)]);
                path(&[(x, 4.), (x, 7.)]);
            }
        }
    }
}

pub fn tool(ui: &mut Ui, t: &ThemeConfig, glyph: Icon, hint: &str) -> Response {
    let (r, response) = ui.allocate_exact_size(vec2(27., 27.), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(r, 6, t.widget_bg_color);
    }
    icon(
        ui.painter(),
        r.center(),
        17.,
        glyph,
        if response.hovered() {
            t.logo_color
        } else {
            muted(t)
        },
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hint)
}

pub fn segments(
    ui: &mut Ui,
    t: &ThemeConfig,
    labels: [&str; 2],
    glyphs: Option<[Icon; 2]>,
    selected: Option<usize>,
    width: f32,
) -> Option<usize> {
    let (r, _) = ui.allocate_exact_size(vec2(width, 28.), Sense::hover());
    let radius = t.control_radius(r.size());
    ui.painter().rect_filled(r, radius, t.widget_bg_color);
    let inset = 2;
    let item_radius = radius.saturating_sub(inset);
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let half = width / 2.;
        let item = Rect::from_min_size(r.min + vec2(half * i as f32, 0.), vec2(half, r.height()))
            .shrink(f32::from(inset));
        let resp = ui
            .interact(item, ui.scope_id().with(("segment", label)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let active = selected == Some(i);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, *label)
        });
        if active {
            ui.painter().rect(
                item,
                item_radius,
                t.title_bg_color,
                line(t),
                StrokeKind::Inside,
            );
        }
        let pressed = resp.is_pointer_button_down_on();
        if pressed || (resp.hovered() && !active) {
            let alpha = if pressed { 0.14 } else { 0.07 };
            ui.painter()
                .rect_filled(item, item_radius, t.logo_color.gamma_multiply(alpha));
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                item,
                item_radius,
                Stroke::new(1., t.logo_color),
                StrokeKind::Inside,
            );
        }
        let color = if active || resp.hovered() || resp.has_focus() {
            t.logo_color
        } else {
            muted(t)
        };
        let mut center = item.center();
        if let Some(icons) = glyphs {
            let dx = label.chars().count() as f32 * 6.5 + 3.;
            icon(ui.painter(), center - vec2(dx, 0.), 16., icons[i], color);
            center.x += 10.;
        }
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(13.),
            color,
        );
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

pub fn heading(ui: &mut Ui, t: &ThemeConfig, glyph: Icon, label: &str) {
    let compact = ui.available_width() < 140.;
    let (r, _) = ui.allocate_exact_size(vec2(20., 20.), Sense::hover());
    icon(ui.painter(), r.center(), 19., glyph, t.logo_color);
    ui.label(
        egui::RichText::new(label)
            .strong()
            .size(if compact {
                14.
            } else {
                t.heading_font_size as f32
            })
            .color(t.text_color),
    );
}

pub fn status(
    ui: &mut Ui,
    t: &ThemeConfig,
    r: Rect,
    hint: &str,
    selected: Option<usize>,
    cpu: f32,
    mem: u64,
) -> Option<usize> {
    let cy = r.center().y;
    ui.painter().rect(
        r,
        t.panel_radius(),
        t.title_bg_color.gamma_multiply(t.bg_opacity),
        line(t),
        StrokeKind::Inside,
    );
    let color = if hint == "正在通信" {
        t.btn_max_bg
    } else if hint == "正在连接..." {
        t.btn_min_bg
    } else {
        t.scrollbar_color
    };
    ui.painter()
        .circle_filled(pos2(r.left() + 16., cy), 3.7, color);
    let font = FontId::proportional(13.);
    ui.painter().text(
        pos2(r.left() + 28., cy),
        Align2::LEFT_CENTER,
        hint,
        font.clone(),
        muted(t),
    );
    let mut x = r.right() - 14.;
    if r.width() > 575. {
        for (glyph, label, w) in [
            (
                Icon::Memory,
                format!("{:.1} MB", mem as f32 / 1048576.),
                92.,
            ),
            (Icon::Cpu, format!("CPU  {:.1}%", cpu), 102.),
        ] {
            x -= w;
            icon(ui.painter(), pos2(x + 9., cy), 16., glyph, muted(t));
            ui.painter().text(
                pos2(x + 23., cy),
                Align2::LEFT_CENTER,
                label,
                font.clone(),
                muted(t),
            );
        }
        x -= 14.;
        ui.painter().vline(x, cy - 8.0..=cy + 8., line(t));
        x -= 16.;
    }
    let w = if r.width() > 360. { 194. } else { 150. };
    let nav = Rect::from_center_size(pos2(x - w / 2., cy), vec2(w, 28.));
    ui.scope_builder(egui::UiBuilder::new().max_rect(nav), |ui| {
        segments(
            ui,
            t,
            ["主页", "串口助手"],
            (w > 160.).then_some([Icon::Home, Icon::Port]),
            selected,
            w,
        )
    })
    .inner
}

/// 固定宽度的原生样式开关，支持鼠标及键盘切换。
pub fn switch(ui: &mut Ui, t: &ThemeConfig, label: &str, value: &mut bool) -> Response {
    let font = FontId::proportional(13.);
    let galley = ui.painter().layout_no_wrap(label.into(), font, muted(t));
    let w = if ui.layout().is_vertical() {
        ui.available_width().max(galley.size().x + 39.)
    } else {
        galley.size().x + 39.
    };
    let (r, mut response) = ui.allocate_exact_size(vec2(w, 24.), Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), *value, label)
    });
    let a = ui.ctx().animate_bool_with_time(response.id, *value, 0.14);
    let center = pos2(r.right() - 15., r.center().y);
    let track = Rect::from_center_size(center, vec2(30., 18.));
    ui.painter()
        .rect_filled(track, 9, t.text_color.gamma_multiply(0.18));
    ui.painter()
        .rect_filled(track, 9, t.logo_color.gamma_multiply(a));
    if response.has_focus() && !response.hovered() {
        ui.painter().rect_stroke(
            track.expand(2.),
            11,
            Stroke::new(1., t.logo_color),
            StrokeKind::Outside,
        );
    }
    ui.painter()
        .circle_filled(center + vec2(12. * a - 6., 0.), 7., Color32::WHITE);
    ui.painter().galley(
        pos2(r.left(), r.center().y - galley.size().y / 2.),
        galley,
        muted(t),
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn chevron(ui: &Ui, r: Rect, v: &egui::style::WidgetVisuals, open: bool) {
    let d = if open { -1. } else { 1. };
    let c = r.center();
    ui.painter().add(egui::Shape::line(
        vec![
            c + vec2(-4., -2. * d),
            c + vec2(0., 2. * d),
            c + vec2(4., -2. * d),
        ],
        Stroke::new(1.45, v.fg_stroke.color.gamma_multiply(0.74)),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footer_navigation_works_at_both_widths() {
        for width in [300., 1000.] {
            let ctx = egui::Context::default();
            let t = ThemeConfig::default();
            let area = Rect::from_min_size(Pos2::ZERO, vec2(width, 42.));
            let x = if width > 575. {
                width - 14. - 194. - 30. - 48.5
            } else {
                width - 14. - 37.5
            };
            let pos = pos2(x, 21.);
            let mut result = None;
            for pressed in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput::default();
                input.events.push(egui::Event::PointerMoved(pos));
                if let Some(pressed) = pressed {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let mut output = ctx.run_ui(input, |ui| {
                    if let Some(index) = status(ui, &t, area, "就绪", Some(0), 0., 0) {
                        result = Some(index);
                    }
                });
                output.textures_delta.clear();
            }
            assert_eq!(result, Some(1), "width {width}");
        }
    }
}
