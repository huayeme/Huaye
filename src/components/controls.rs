use super::icons::Icon;
use crate::core::theme::ThemeConfig;
use egui::emath::GuiRounding as _;
use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Painter, Rect, Response, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, TextStyle, Ui,
};

pub const SCROLL_INSET: i8 = 8;
pub const COMPACT_SELECT_WIDTH: f32 = 80.;
pub const SWITCH_ROW_HEIGHT: f32 = 24.;
const FIELD_PADDING: egui::Margin = egui::Margin::symmetric(9, 6);

pub fn body_font(t: &ThemeConfig) -> FontId {
    FontId::proportional(t.body_font_size as f32)
}

fn secondary_font(t: &ThemeConfig) -> FontId {
    FontId::proportional(t.body_font_size.saturating_sub(1).max(1) as f32)
}

fn heading_font(t: &ThemeConfig) -> FontId {
    FontId::proportional(t.heading_font_size as f32)
}

pub fn title(t: &ThemeConfig, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(heading_font(t))
        .color(t.text_color)
}

pub fn secondary(t: &ThemeConfig, text: impl Into<String>) -> RichText {
    RichText::new(text).font(secondary_font(t)).color(muted(t))
}

pub fn field_label(t: &ThemeConfig, text: impl Into<String>) -> RichText {
    RichText::new(text).font(body_font(t)).color(muted(t))
}

pub fn muted(t: &ThemeConfig) -> Color32 {
    t.text_color.gamma_multiply(0.64)
}

pub fn line(t: &ThemeConfig) -> Stroke {
    Stroke::new(1.0, t.text_color.gamma_multiply(0.10))
}

pub fn apply_theme(ui: &mut Ui, t: &ThemeConfig) {
    let ctx = ui.ctx().clone();
    let height = field_height(ui, t);
    let mut visuals = if t.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = Color32::TRANSPARENT;
    let rounding = egui::CornerRadius::same(t.ui_rounding);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = rounding;
        widget.expansion = 0.;
    }
    visuals.window_corner_radius = egui::CornerRadius::same(t.panel_radius());
    visuals.menu_corner_radius = rounding;
    visuals.window_fill = t.title_bg_color;
    visuals.window_stroke = line(t);
    visuals.extreme_bg_color = t.widget_bg_color;
    visuals.widgets.inactive.bg_fill = t.widget_bg_color;
    visuals.widgets.inactive.weak_bg_fill = t.widget_bg_color;
    visuals.widgets.inactive.bg_stroke = line(t);
    visuals.widgets.noninteractive.bg_stroke = line(t);
    visuals.selection.bg_fill = t.logo_color;
    visuals.selection.stroke.color = Color32::WHITE;
    visuals.hyperlink_color = t.logo_color;
    visuals.override_text_color = Some(t.text_color);
    visuals.weak_text_color = Some(muted(t));
    ctx.global_style_mut(|style| {
        style.visuals = visuals;
        style.spacing.scroll = scroll_style();
        style.spacing.interact_size.y = height;
        style.spacing.item_spacing = vec2(8., 6.);
        style.spacing.button_padding = FIELD_PADDING.left_top();
        style.text_styles.extend([
            (TextStyle::Heading, heading_font(t)),
            (TextStyle::Body, body_font(t)),
            (TextStyle::Button, body_font(t)),
            (TextStyle::Small, secondary_font(t)),
            (
                TextStyle::Monospace,
                FontId::monospace(t.body_font_size as f32),
            ),
        ]);
    });
    ui.set_style(ctx.global_style());
}

pub fn scroll_area(area: ScrollArea) -> ScrollArea {
    area.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .content_margin(egui::Margin::symmetric(SCROLL_INSET, 3))
}

pub fn barless_scroll_area(area: ScrollArea) -> ScrollArea {
    scroll_area(area)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .animated(false)
}

pub fn reveal_on_focus(response: &Response) {
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
}

pub fn scroll_style() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        bar_width: 5.,
        floating_width: 4.,
        content_margin: egui::Margin::symmetric(SCROLL_INSET, 3),
        active_background_opacity: 0.,
        interact_background_opacity: 0.,
        active_handle_opacity: 0.38,
        interact_handle_opacity: 0.55,
        fade: egui::style::ScrollFadeStyle {
            strength: 0.,
            ..Default::default()
        },
        ..egui::style::ScrollStyle::floating()
    }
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
    t: &ThemeConfig,
    hint: Option<&str>,
) -> egui::TextEdit<'a> {
    // The default egui theme overrides TextEdit's single-line alignment with top alignment.
    let font = body_font(t);
    let edit = egui::TextEdit::singleline(text)
        .align(Align2::LEFT_CENTER)
        .text_color(t.text_color)
        .font(font.clone());
    if let Some(hint) = hint {
        edit.hint_text(egui::RichText::new(hint).font(font))
    } else {
        edit
    }
}

pub fn multiline<'a>(text: &'a mut String, t: &ThemeConfig, hint: &str) -> egui::TextEdit<'a> {
    let font = body_font(t);
    egui::TextEdit::multiline(text)
        .text_color(t.text_color)
        .font(font.clone())
        .hint_text(RichText::new(hint).font(font))
}

pub fn field(ui: &mut Ui, t: &ThemeConfig, edit: egui::TextEdit<'_>) -> Response {
    let response = ui.add(
        edit.desired_width(ui.available_width())
            .min_size(vec2(0., field_height(ui, t)))
            .frame(
                egui::Frame::NONE
                    .fill(t.widget_bg_color)
                    .stroke(line(t))
                    .inner_margin(FIELD_PADDING - egui::Margin::same(1))
                    .corner_radius(t.ui_rounding),
            ),
    );
    if response.has_focus() {
        let dpi = ui.pixels_per_point();
        // Keep the focus stroke in the field even when logical coordinates land
        // between physical pixels or the field touches a column boundary.
        let outline = response.rect.round_to_pixels(dpi).shrink(0.5 / dpi);
        ui.painter().rect_stroke(
            outline,
            t.control_radius(outline.size()),
            Stroke::new(1., t.logo_color),
            StrokeKind::Inside,
        );
    }
    response
}

pub fn field_height(ui: &Ui, t: &ThemeConfig) -> f32 {
    let row = ui.fonts_mut(|fonts| fonts.row_height(&body_font(t)));
    (row + ui.spacing().extra_text_line_spacing + FIELD_PADDING.sum().y)
        .ceil()
        .max(30.)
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

pub fn filled_button(label: impl Into<String>, fill: Color32) -> egui::Button<'static> {
    let fill = fill.to_opaque();
    let rgb = egui::Rgba::from(fill);
    let luminance = 0.2126 * rgb.r() + 0.7152 * rgb.g() + 0.0722 * rgb.b();
    // 选取与底色对比度更高的黑色或白色。
    let foreground = if luminance > 0.179 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    egui::Button::new(RichText::new(label).color(foreground)).fill(fill)
}

pub const TOOL_SIZE: f32 = 27.;

/// Restrict sensitive buttons to an intentional activation without consuming input.
pub fn button_activated(response: &Response) -> bool {
    if !response.clicked() {
        return false;
    }
    response.clicked_by(egui::PointerButton::Primary)
        || response.ctx.input(|input| {
            input.has_accesskit_action_request(response.id, egui::accesskit::Action::Click)
                || input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::Enter | egui::Key::Space,
                            pressed: true,
                            repeat: false,
                            modifiers,
                            ..
                        } if modifiers.is_none()
                    )
                })
        })
}

pub fn tool(
    ui: &mut Ui,
    t: &ThemeConfig,
    glyph: Icon,
    hint: &str,
    selected: Option<bool>,
) -> Response {
    let (r, response) = ui.allocate_exact_size(egui::Vec2::splat(TOOL_SIZE), Sense::click());
    paint_tool(ui, t, r, glyph, hint, selected, response)
}

pub fn tool_at(
    ui: &Ui,
    t: &ThemeConfig,
    r: Rect,
    glyph: Icon,
    hint: &str,
    selected: Option<bool>,
) -> Response {
    let response = ui.interact(r, ui.scope_id().with((glyph, hint)), Sense::click());
    paint_tool(ui, t, r, glyph, hint, selected, response)
}

fn paint_tool(
    ui: &Ui,
    t: &ThemeConfig,
    r: Rect,
    glyph: Icon,
    hint: &str,
    selected: Option<bool>,
    response: Response,
) -> Response {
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

pub fn sidebar_add(ui: &mut Ui, t: &ThemeConfig, label: &str, enabled: bool) -> Response {
    let button = egui::Button::new(
        egui::RichText::new(format!("＋ {label}"))
            .strong()
            .color(t.logo_color),
    )
    .fill(t.logo_color.gamma_multiply(0.09));
    ui.add_enabled_ui(enabled, |ui| {
        ui.add_sized([ui.available_width(), 34.], button)
    })
    .inner
}

pub fn paint_centered_text(
    painter: &Painter,
    anchor: egui::Pos2,
    align: Align,
    galley: std::sync::Arc<egui::Galley>,
    color: Color32,
) {
    let x = align
        .align_size_within_range(galley.size().x, anchor.x..=anchor.x)
        .min;
    let pos = pos2(x, anchor.y - galley.mesh_bounds.center().y);
    painter.galley(
        pos.round_to_pixels(painter.pixels_per_point()),
        galley,
        color,
    );
}

pub fn centered_label(
    painter: &Painter,
    anchor: egui::Pos2,
    align: Align,
    label: impl Into<String>,
    font: FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(label.into(), font, color);
    paint_centered_text(painter, anchor, align, galley, color);
}

pub fn segments(
    ui: &mut Ui,
    t: &ThemeConfig,
    labels: [&str; 2],
    selected: Option<usize>,
    width: f32,
) -> Option<usize> {
    let (r, _) = ui.allocate_exact_size(vec2(width, field_height(ui, t)), Sense::hover());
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
            ui.visuals().weak_text_color()
        };
        centered_label(
            ui.painter(),
            item.center(),
            Align::Center,
            *label,
            body_font(t),
            color,
        );
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

pub fn heading(ui: &mut Ui, t: &ThemeConfig, glyph: Icon, label: &str) {
    let galley = egui::WidgetText::from(title(t, label)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Heading,
    );
    let (r, response) = ui.allocate_exact_size(
        vec2(26. + galley.size().x, galley.size().y.max(20.)),
        Sense::hover(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &galley.job.text)
    });
    glyph.paint(
        ui.painter(),
        r.left_center() + vec2(10., 0.),
        19.,
        t.logo_color,
    );
    paint_centered_text(
        ui.painter(),
        r.left_center() + vec2(26., 0.),
        Align::Min,
        galley,
        t.text_color,
    );
}

pub fn status(
    ui: &Ui,
    t: &ThemeConfig,
    r: Rect,
    hint: &str,
    cpu: f32,
    mem: u64,
    config_error: Option<&str>,
) {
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
        _ if config_error.is_some() || hint.contains("失败") => t.btn_close_bg,
        "正在通信" | "正在通信 · 自动保存中" => t.btn_max_bg,
        "正在连接..." | "正在关闭..." => t.btn_min_bg,
        _ => t.scrollbar_color,
    };
    painter.circle_filled(pos2(r.left() + 16., cy), 3.7, color);

    let color = muted(t);
    let font = secondary_font(t);
    let hint = if config_error.is_some() {
        format!("{hint} · 配置未保存")
    } else {
        hint.to_owned()
    };
    let status = egui::WidgetText::from(egui::RichText::new(hint).font(font.clone())).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (r.width() - 42.).max(0.),
        egui::TextStyle::Body,
    );
    if let Some(error) = config_error {
        ui.interact(r, ui.scope_id().with("config-save-error"), Sense::hover())
            .on_hover_text(error);
    }
    let status_x = r.left() + 28.;
    let status_right = status_x + status.size().x;
    paint_centered_text(painter, pos2(status_x, cy), Align::Min, status, color);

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
        paint_centered_text(painter, pos2(left + 23., cy), Align::Min, text, color);
        right = left - 18.;
    }
}

/// 固定宽度的原生样式开关，支持鼠标及键盘切换。
pub fn switch(ui: &mut Ui, t: &ThemeConfig, width: f32, label: &str, value: &mut bool) -> Response {
    let galley = egui::WidgetText::from(field_label(t, label)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (width - 39.).max(0.),
        TextStyle::Body,
    );
    let (r, response) = ui.allocate_exact_size(
        vec2(width, galley.size().y.max(SWITCH_ROW_HEIGHT)),
        Sense::click(),
    );
    let response = switch_response(ui, t, r, response, label, value);
    reveal_on_focus(&response);
    let elided = galley.elided;
    paint_centered_text(ui.painter(), r.left_center(), Align::Min, galley, muted(t));
    if elided {
        response.on_hover_text(label)
    } else {
        response
    }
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
    if response.has_focus() {
        ui.painter()
            .rect_stroke(track, 9, Stroke::new(1., t.logo_color), StrokeKind::Inside);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_selection_controls_share_the_serial_field_height() {
        for (body_font_size, pixels_per_point) in [(14, 1.), (20, 1.25)] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            let theme = ThemeConfig {
                body_font_size,
                ..Default::default()
            };
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 360.))),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(pixels_per_point);
            let mut output = ctx.run_ui(input, |ui| {
                apply_theme(ui, &theme);
                let serial = egui::ComboBox::from_id_salt("serial")
                    .width(COMPACT_SELECT_WIDTH)
                    .selected_text("COM7")
                    .icon(chevron)
                    .show_ui(ui, |_| ())
                    .response;
                let mut baud_rate = "115200".to_owned();
                let mut name = String::new();
                let mut interval = 1000;
                let speed = ui.add(singleline(&mut baud_rate, &theme, None));
                let name = field(ui, &theme, singleline(&mut name, &theme, Some("名称")));
                let interval = ui.add(egui::DragValue::new(&mut interval).suffix(" ms"));
                for response in [serial, speed, name, interval] {
                    assert!(
                        (response.rect.height() - field_height(ui, &theme)).abs() < 1.,
                        "{:?}, body font {body_font_size}, DPI scale {pixels_per_point}",
                        response.rect,
                    );
                }
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn floating_scroll_thumb_needs_overflow_and_leaves_content_bounds_unchanged() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.spacing.scroll = scroll_style());
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(240., 180.));
        let mut time = 0.;
        let mut render = |height, hover| {
            time += 0.08;
            let mut bounds = Rect::NOTHING;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![egui::Event::PointerMoved(if hover {
                        pos2(210., 110.)
                    } else {
                        pos2(250., 190.)
                    })],
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let output = scroll_area(ScrollArea::vertical())
                        .max_height(140.)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), height),
                                Sense::hover(),
                            );
                            bounds = rect;
                        });
                    assert!(output.inner_rect.right() - bounds.right() >= f32::from(SCROLL_INSET));
                },
            );
            frame.textures_delta.clear();
            let thumb = frame.shapes.iter().any(|item| match &item.shape {
                egui::Shape::Rect(r) => {
                    r.fill.a() > 0
                        && (3. ..=5.).contains(&r.rect.width())
                        && r.rect.height() >= 12.
                        && r.rect.left() > bounds.right()
                }
                _ => false,
            });
            (bounds.x_range(), thumb)
        };
        let (available, no_thumb) = render(30., false);
        assert!(!no_thumb);
        for _ in 0..8 {
            assert_eq!(render(30., true), (available, false));
        }
        for _ in 0..8 {
            assert_eq!(render(500., false).0, available);
        }
        assert_eq!(render(500., false), (available, false));
        let mut thumb_seen = false;
        for _ in 0..8 {
            let (viewport, visible) = render(500., true);
            assert_eq!(viewport, available);
            thumb_seen |= visible;
        }
        assert!(thumb_seen);
    }
}
