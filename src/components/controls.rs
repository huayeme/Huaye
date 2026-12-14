use super::icons::Icon;
use crate::core::theme::ThemeConfig;
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, Response, Sense, Stroke, StrokeKind, Ui};

pub fn muted(t: &ThemeConfig) -> Color32 {
    t.text_color.gamma_multiply(0.64)
}

pub fn line(t: &ThemeConfig) -> Stroke {
    Stroke::new(1.0, t.text_color.gamma_multiply(0.10))
}

pub fn card(ui: &Ui, t: &ThemeConfig, rect: Rect) {
    ui.painter().rect(
        rect,
        t.panel_radius(),
        t.title_bg_color.gamma_multiply(t.bg_opacity),
        line(t),
        StrokeKind::Inside,
    );
}

pub fn singleline<'a>(
    text: &'a mut String,
    font: FontId,
    hint: Option<&str>,
) -> egui::TextEdit<'a> {
    // The default egui theme overrides TextEdit's single-line alignment with top alignment.
    let edit = egui::TextEdit::singleline(text)
        .align(Align2::LEFT_CENTER)
        .font(font.clone());
    if let Some(hint) = hint {
        edit.hint_text(egui::RichText::new(hint).font(font))
    } else {
        edit
    }
}

pub fn modal(id: egui::Id, t: &ThemeConfig) -> egui::Modal {
    let [r, g, b, _] = t.title_bg_color.to_srgba_unmultiplied();
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .backdrop_color(Color32::TRANSPARENT)
        .frame(
            egui::Frame::NONE
                .fill(Color32::from_rgb(r, g, b))
                .stroke(line(t))
                .inner_margin(egui::Margin::symmetric(14, 12))
                .corner_radius(t.panel_radius())
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 22,
                    spread: 0,
                    color: t.shadow_color,
                }),
        )
}

pub fn tool(
    ui: &mut Ui,
    t: &ThemeConfig,
    glyph: Icon,
    hint: &str,
    selected: Option<bool>,
) -> Response {
    let (r, response) = ui.allocate_exact_size(vec2(27., 27.), Sense::click());
    response.widget_info(|| match selected {
        Some(active) => {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, hint)
        }
        None => egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), hint),
    });
    let radius = t.control_radius(r.size());
    let active = selected == Some(true);
    if active || response.hovered() {
        ui.painter().rect_filled(r, radius, t.widget_bg_color);
    }
    if response.has_focus() {
        ui.painter()
            .rect_stroke(r, radius, Stroke::new(1., t.logo_color), StrokeKind::Inside);
    }
    glyph.paint(
        ui.painter(),
        r.center(),
        17.,
        if active || response.hovered() || response.has_focus() {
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
        ui.painter().text(
            item.center(),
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
    glyph.paint(ui.painter(), r.center(), 19., t.logo_color);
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

pub fn status(ui: &Ui, t: &ThemeConfig, r: Rect, hint: &str, cpu: f32, mem: u64) {
    let cy = r.center().y;
    let painter = ui.painter();
    painter.rect(
        r,
        t.panel_radius(),
        t.title_bg_color.gamma_multiply(t.bg_opacity),
        line(t),
        StrokeKind::Inside,
    );
    let color = match hint {
        "正在通信" | "正在通信 · 自动保存中" => t.btn_max_bg,
        "正在连接..." | "正在关闭..." => t.btn_min_bg,
        _ => t.scrollbar_color,
    };
    painter.circle_filled(pos2(r.left() + 16., cy), 3.7, color);

    let color = muted(t);
    let font = FontId::proportional(13.);
    let status = painter.layout_no_wrap(hint.into(), font.clone(), color);
    let status_pos = pos2(r.left() + 28., cy - status.size().y / 2.);
    let status_right = status_pos.x + status.size().x;
    painter.galley(status_pos, status, color);

    let mut right = r.right() - 14.;
    for (glyph, label) in [
        (Icon::Memory, format!("{:.1} MB", mem as f32 / 1048576.)),
        (Icon::Cpu, format!("CPU  {:.1}%", cpu)),
    ] {
        let text = painter.layout_no_wrap(label, font.clone(), color);
        let left = right - text.size().x - 23.;
        if left < status_right + 12. {
            break;
        }
        glyph.paint(painter, pos2(left + 9., cy), 16., color);
        let pos = pos2(left + 23., cy - text.size().y / 2.);
        painter.galley(pos, text, color);
        right = left - 18.;
    }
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
    let (r, response) = ui.allocate_exact_size(vec2(w, 24.), Sense::click());
    let response = switch_response(ui, t, r, response, label, value);
    ui.painter().galley(
        pos2(r.left(), r.center().y - galley.size().y / 2.),
        galley,
        muted(t),
    );
    response
}

pub fn switch_in_rect(
    ui: &mut Ui,
    t: &ThemeConfig,
    rect: Rect,
    label: &str,
    value: &mut bool,
) -> Response {
    let id = ui.scope_id().with(("switch", label));
    let response = ui.interact(rect, id, Sense::click());
    switch_response(ui, t, rect, response, label, value)
}

fn switch_response(
    ui: &Ui,
    t: &ThemeConfig,
    r: Rect,
    mut response: Response,
    label: &str,
    value: &mut bool,
) -> Response {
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
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn chevron(ui: &Ui, r: Rect, v: &egui::style::WidgetVisuals, open: bool) {
    let icon = if open {
        Icon::ChevronUp
    } else {
        Icon::ChevronDown
    };
    icon.paint(
        ui.painter(),
        r.center(),
        22.,
        v.fg_stroke.color.gamma_multiply(0.74),
    );
}
