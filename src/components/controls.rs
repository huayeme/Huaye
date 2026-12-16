use super::icons::Icon;
use crate::core::theme::{Appearance, ThemeConfig};
use egui::emath::GuiRounding as _;
use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Painter, Rect, Response, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, TextStyle, Ui,
};
use egui::{AtomExt as _, NumExt as _};

pub const SCROLL_INSET: i8 = 8;
pub const COMPACT_SELECT_WIDTH: f32 = 80.;
pub const SWITCH_ROW_HEIGHT: f32 = 24.;
pub const SWITCH_WIDTH: f32 = 30.;
pub const FORMAT_WIDTH: f32 = 116.;
const FIELD_PADDING: egui::Margin = egui::Margin::symmetric(9, 6);
const MENU_GAP: f32 = 5.;

pub fn window_title_family() -> egui::FontFamily {
    egui::FontFamily::Name("window-title".into())
}

// 窗口标题使用粗体，面板标题、控件和说明沿用工作台的常规字重。
pub fn window_title_font(t: &ThemeConfig) -> FontId {
    FontId::new(heading_font(t).size + 1., window_title_family())
}

pub fn body_font(t: &ThemeConfig) -> FontId {
    FontId::proportional(t.body_font_size as f32)
}

fn secondary_font(t: &ThemeConfig) -> FontId {
    FontId::proportional(t.body_font_size.saturating_sub(1).max(1) as f32)
}

pub fn heading_font(t: &ThemeConfig) -> FontId {
    FontId::proportional(t.heading_font_size.max(t.body_font_size + 2) as f32)
}

pub fn window_title(t: &ThemeConfig, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(window_title_font(t))
        .color(t.text_color)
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

pub fn field_line(t: &ThemeConfig) -> Stroke {
    Stroke::new(1.0, t.text_color.gamma_multiply(0.14))
}

pub fn dropdown_menu(response: &Response, t: &ThemeConfig) -> egui::Popup<'static> {
    let surface = t.title_bg_color.to_opaque();
    let selected_fill = t.widget_bg_color.to_opaque();
    let hover_fill = surface.lerp_to_gamma(selected_fill, 0.65);
    let border = Stroke::new(1., t.text_color.gamma_multiply(0.24));
    let shadow = egui::epaint::Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: t.shadow_color.gamma_multiply(0.8),
    };
    egui::Popup::menu(response)
        .gap(MENU_GAP)
        .style(move |style: &mut egui::Style| {
            let visuals = &mut style.visuals;
            visuals.window_fill = surface;
            visuals.window_stroke = border;
            visuals.popup_shadow = shadow;
            visuals.selection.bg_fill = selected_fill;
            visuals.widgets.inactive.bg_fill = surface;
            visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            for widget in [
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
                &mut visuals.widgets.open,
            ] {
                widget.bg_fill = hover_fill;
                widget.weak_bg_fill = hover_fill;
            }
            visuals.widgets.inactive.bg_stroke = Stroke::NONE;
            visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        })
}

pub fn combo_box<'a, R>(
    ui: &mut Ui,
    t: &ThemeConfig,
    id: impl egui::AsIdSalt,
    width: f32,
    selected: impl egui::IntoAtoms<'a>,
    options: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let trigger_id = ui.make_persistent_id(egui::IdSalt::new(id));
    let popup_id = trigger_id.with("popup");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let classes = egui::class::Classes::default();
    let mut style = ui
        .widget_style::<egui::widget_style::ButtonStyle>(trigger_id, &classes)
        .atom_layout;
    style.frame.fill = t.widget_bg_color.to_opaque();
    if open {
        style.frame.stroke = field_line(t);
    }
    let mut visuals = ui.visuals().widgets.inactive;
    visuals.fg_stroke.color = t.text_color;
    let arrow = egui::Atom::paint(
        egui::Vec2::splat(ui.spacing().icon_width),
        move |ui, args| {
            chevron(ui, args.rect, &visuals, open);
        },
    )
    .atom_grow(true)
    .atom_align(Align2::RIGHT_CENTER);
    let text = selected.into_atoms();
    let value = text.text().map(String::from).unwrap_or_default();
    let size = vec2(width, 0.).at_least(style.min_size);
    let response = style
        .apply(
            egui::WidgetAtom::new((text, arrow))
                .id(trigger_id)
                .sense(Sense::click())
                .fallback_font(TextStyle::Button)
                .wrap_mode(egui::TextWrapMode::Truncate),
        )
        .min_size(size)
        .show(ui)
        .response;
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::Role::ComboBox);
        info.enabled = ui.is_enabled();
        info.current_text_value = Some(value.clone());
        info
    });
    let inner = dropdown_menu(&response, t)
        .id(popup_id)
        .width(response.rect.width())
        .show(|ui| {
            ui.set_min_width(ui.available_width());
            ScrollArea::vertical()
                .max_height(ui.spacing().combo_height)
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    options(ui)
                })
                .inner
        })
        .map(|popup| popup.inner);
    if inner.is_some() {
        ui.ctx().accesskit_node_builder(popup_id, |node| {
            node.set_role(egui::accesskit::Role::ListBox)
        });
    }
    egui::InnerResponse::new(inner, response)
}

pub fn dropdown_option<'a>(
    ui: &mut Ui,
    selected: bool,
    text: impl egui::IntoAtoms<'a>,
) -> Response {
    let mark = egui::Atom::paint(egui::Vec2::splat(14.), move |ui, args| {
        if selected {
            let center = args.rect.center();
            let stroke = Stroke::new(1.5, ui.visuals().text_color());
            ui.painter().add(egui::Shape::line(
                vec![
                    center + vec2(-4., 0.),
                    center + vec2(-1., 3.),
                    center + vec2(4., -3.),
                ],
                stroke,
            ));
        }
    })
    .atom_grow(true)
    .atom_align(Align2::RIGHT_CENTER);
    ui.add(egui::Button::new((text.into_atoms(), mark)).selected(selected))
}

pub fn dropdown_value<'a, T: PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    value: T,
    text: impl egui::IntoAtoms<'a>,
) -> Response {
    let mut response = dropdown_option(ui, *current == value, text);
    if response.clicked() && *current != value {
        *current = value;
        response.mark_changed();
    }
    response
}

pub fn apply_theme(ui: &mut Ui, t: &ThemeConfig) {
    let ctx = ui.ctx().clone();
    let height = field_height(ui, t);
    let text_options = ctx.global_style().visuals.text_options;
    let theme = match t.appearance {
        Appearance::Light => egui::Theme::Light,
        Appearance::Dark => egui::Theme::Dark,
    };
    ctx.set_theme(theme);
    let mut visuals = theme.default_visuals();
    // egui rebuilds the glyph atlas when text rendering options change between frames.
    visuals.text_options = text_options;
    visuals.panel_fill = Color32::TRANSPARENT;
    let rounding = egui::CornerRadius::same(t.ui_rounding);
    let surface = t.title_bg_color.to_opaque();
    let text = t.text_color.to_opaque();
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
    for (widget, fill, stroke) in [
        (
            &mut visuals.widgets.hovered,
            surface.lerp_to_gamma(text, 0.07),
            field_line(t),
        ),
        (
            &mut visuals.widgets.active,
            surface.lerp_to_gamma(text, 0.12),
            Stroke::new(1., t.logo_color.gamma_multiply(0.55)),
        ),
        (&mut visuals.widgets.open, t.widget_bg_color, field_line(t)),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = stroke;
        widget.fg_stroke.color = t.text_color;
    }
    visuals.window_corner_radius = egui::CornerRadius::same(t.panel_radius());
    visuals.menu_corner_radius = rounding;
    visuals.window_fill = t.title_bg_color;
    visuals.window_stroke = line(t);
    visuals.extreme_bg_color = t.widget_bg_color;
    visuals.widgets.inactive.bg_fill = t.widget_bg_color;
    visuals.widgets.inactive.weak_bg_fill = t.widget_bg_color;
    visuals.widgets.inactive.bg_stroke = field_line(t);
    visuals.widgets.noninteractive.bg_stroke = line(t);
    visuals.selection.bg_fill = t
        .widget_bg_color
        .to_opaque()
        .lerp_to_gamma(t.logo_color.to_opaque(), 0.32);
    visuals.selection.stroke.color = t.text_color;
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
        t.title_bg_color,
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
    let edit = egui::TextEdit::singleline(text)
        .align(Align2::LEFT_CENTER)
        .text_color(t.text_color)
        .font(body_font(t));
    if let Some(hint) = hint {
        edit.hint_text(field_label(t, hint))
    } else {
        edit
    }
}

pub fn multiline<'a>(text: &'a mut String, t: &ThemeConfig, hint: &str) -> egui::TextEdit<'a> {
    egui::TextEdit::multiline(text)
        .text_color(t.text_color)
        .font(body_font(t))
        .hint_text(field_label(t, hint))
}

pub fn field(ui: &mut Ui, t: &ThemeConfig, edit: egui::TextEdit<'_>) -> Response {
    let response = ui.add(
        edit.desired_width(ui.available_width())
            .min_size(vec2(0., field_height(ui, t)))
            .frame(
                egui::Frame::NONE
                    .fill(t.widget_bg_color)
                    .stroke(field_line(t))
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
    egui::Button::new(RichText::new(label).color(on_fill_color(fill))).fill(fill)
}

fn on_fill_color(fill: Color32) -> Color32 {
    let rgb = egui::Rgba::from(fill);
    let luminance = 0.2126 * rgb.r() + 0.7152 * rgb.g() + 0.0722 * rgb.b();
    // 选取与底色对比度更高的黑色或白色。
    if luminance > 0.179 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

pub const TOOL_SIZE: f32 = 27.;
pub const TOOL_ICON_SIZE: f32 = 17.;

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
        TOOL_ICON_SIZE,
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
    let button = egui::Button::new(RichText::new(format!("＋ {label}")).color(t.logo_color))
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
) -> f32 {
    let x = align
        .align_size_within_range(galley.size().x, anchor.x..=anchor.x)
        .min;
    let center_y = if galley.mesh_bounds.is_positive() {
        galley.mesh_bounds.center().y
    } else {
        galley.rect.center().y
    };
    let pos = pos2(x, anchor.y - center_y).round_to_pixels(painter.pixels_per_point());
    painter.galley(pos, galley, color);
    pos.y + center_y
}

pub fn centered_label(
    painter: &Painter,
    anchor: egui::Pos2,
    align: Align,
    label: impl Into<String>,
    font: FontId,
    color: Color32,
) -> f32 {
    let galley = painter.layout_no_wrap(label.into(), font, color);
    paint_centered_text(painter, anchor, align, galley, color)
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
    let inner_radius = radius.min(4);
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let half = width / 2.;
        let item = Rect::from_min_size(r.min + vec2(half * i as f32, 0.), vec2(half, r.height()));
        let (left, right) = if i == 0 {
            (radius, inner_radius)
        } else {
            (inner_radius, radius)
        };
        let item_radius = egui::CornerRadius {
            nw: left,
            sw: left,
            ne: right,
            se: right,
        };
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
        if !active && resp.hovered() {
            ui.painter()
                .rect_filled(item, item_radius, t.title_bg_color);
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                item,
                item_radius,
                Stroke::new(1., t.logo_color),
                StrokeKind::Inside,
            );
        }
        let color = if active || resp.has_focus() {
            t.logo_color
        } else if resp.hovered() {
            t.text_color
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

pub fn heading(ui: &mut Ui, t: &ThemeConfig, glyph: Icon, label: &str) -> Response {
    icon_label(
        ui,
        glyph,
        19.,
        t.logo_color,
        title(t, label),
        egui::TextWrapMode::Extend,
    )
}

pub fn dialog_heading(ui: &mut Ui, t: &ThemeConfig, glyph: Icon, label: &str) {
    icon_label(
        ui,
        glyph,
        19.,
        t.logo_color,
        window_title(t, label),
        egui::TextWrapMode::Extend,
    );
}

pub fn icon_label(
    ui: &mut Ui,
    glyph: Icon,
    icon_size: f32,
    icon_color: Color32,
    text: RichText,
    wrap: egui::TextWrapMode,
) -> Response {
    let text_start = icon_size + ui.spacing().item_spacing.x;
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(wrap),
        (ui.available_width() - text_start).max(0.),
        TextStyle::Body,
    );
    let (r, response) = ui.allocate_exact_size(
        vec2(text_start + galley.size().x, galley.size().y.max(icon_size)),
        Sense::hover(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &galley.job.text)
    });
    let response = if galley.elided {
        response.on_hover_text(&galley.job.text)
    } else {
        response
    };
    let center_y = paint_centered_text(
        ui.painter(),
        r.left_center() + vec2(text_start, 0.),
        Align::Min,
        galley,
        ui.visuals().text_color(),
    );
    glyph.paint_for_label(
        ui.painter(),
        pos2(r.left() + icon_size * 0.5, center_y),
        icon_size,
        icon_color,
    );
    response
}

pub fn validation_hint(ui: &mut Ui, t: &ThemeConfig, rect: Rect, error: &str) {
    const ICON_SIZE: f32 = 13.;
    if rect.width() < ICON_SIZE || !rect.is_positive() {
        return;
    }
    let mut hint = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("validation-hint")
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    hint.shrink_clip_rect(rect);
    hint.spacing_mut().item_spacing.x = 5.;
    icon_label(
        &mut hint,
        Icon::Warning,
        ICON_SIZE,
        t.btn_close_bg,
        secondary(t, error).color(t.btn_close_bg),
        egui::TextWrapMode::Truncate,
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
        t.title_bg_color,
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
    let status = egui::WidgetText::from(secondary(t, hint)).into_galley(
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
        let center_y = paint_centered_text(painter, pos2(left + 23., cy), Align::Min, text, color);
        glyph.paint_for_label(painter, pos2(left + 9., center_y), 16., color);
        right = left - 18.;
    }
}

/// 固定宽度的原生样式开关，支持鼠标及键盘切换。
pub fn switch(ui: &mut Ui, t: &ThemeConfig, width: f32, label: &str, value: &mut bool) -> Response {
    let galley = egui::WidgetText::from(field_label(t, label)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (width - SWITCH_WIDTH - 9.).max(0.),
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
    let center = pos2(r.right() - SWITCH_WIDTH / 2., r.center().y);
    let track = Rect::from_center_size(center, vec2(SWITCH_WIDTH, 18.));
    ui.painter()
        .rect_filled(track, 9, t.text_color.gamma_multiply(0.18));
    ui.painter()
        .rect_filled(track, 9, t.logo_color.gamma_multiply(a));
    if response.has_focus() {
        ui.painter()
            .rect_stroke(track, 9, Stroke::new(1., t.logo_color), StrokeKind::Inside);
    }
    let thumb = Color32::WHITE.lerp_to_gamma(on_fill_color(t.logo_color), a);
    ui.painter()
        .circle_filled(center + vec2(12. * a - 6., 0.), 7., thumb);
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
                let serial =
                    combo_box(ui, &theme, "serial", COMPACT_SELECT_WIDTH, "COM7", |_| ()).response;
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
    fn switching_appearance_keeps_the_font_atlas() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let render = |appearance| {
            let theme = ThemeConfig::for_appearance(appearance);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                apply_theme(ui, &theme);
                assert_eq!(ui.visuals().text_color(), theme.text_color);
                ui.label("配色模式 Comet");
            });
            let rebuilt = output.textures_delta.set.iter().any(|(id, updates)| {
                *id == egui::TextureId::default() && updates.iter().any(|delta| delta.pos.is_none())
            });
            output.textures_delta.clear();
            rebuilt
        };
        render(Appearance::Light);
        render(Appearance::Light);
        for appearance in [Appearance::Dark, Appearance::Light] {
            assert!(!render(appearance), "{appearance:?} switch");
            assert!(!render(appearance), "{appearance:?} next frame");
        }
    }

    #[test]
    fn dropdown_separates_the_menu_background_from_the_trigger_and_selected_row() {
        for appearance in [Appearance::Light, Appearance::Dark] {
            check_dropdown_surfaces(appearance);
        }
    }

    fn check_dropdown_surfaces(appearance: Appearance) {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let theme = ThemeConfig::for_appearance(appearance);
        let mut popup = None;
        let mut render = |open, pointer| {
            let mut trigger = Rect::NOTHING;
            let mut rows = [Rect::NOTHING; 2];
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(pointer)],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                apply_theme(ui, &theme);
                if let Some(id) = popup.filter(|_| open) {
                    egui::Popup::open_id(ui.ctx(), id);
                }
                let combo = combo_box(ui, &theme, "data-bits", 120., "8", |ui| {
                    rows[0] = dropdown_option(ui, true, "8").rect;
                    rows[1] = dropdown_option(ui, false, "7").rect;
                });
                trigger = combo.response.rect;
                popup = Some(combo.response.id.with("popup"));
            });
            output.textures_delta.clear();
            (output, trigger, rows)
        };
        let fill_at = |output: &egui::FullOutput, pos| {
            output
                .shapes
                .iter()
                .flat_map(|shape| match &shape.shape {
                    egui::Shape::Vec(children) => children.as_slice(),
                    shape => std::slice::from_ref(shape),
                })
                .rev()
                .find_map(|shape| match shape {
                    egui::Shape::Rect(rect) if rect.rect.contains(pos) && rect.fill.a() == 255 => {
                        Some(rect.fill)
                    }
                    _ => None,
                })
                .expect("opaque dropdown background")
        };
        let trigger_fill = theme.widget_bg_color;
        let menu_fill = theme.title_bg_color;
        assert_ne!(menu_fill, trigger_fill);
        let (idle, trigger, _) = render(false, pos2(300., 100.));
        let cursor = trigger.center();
        assert_eq!(fill_at(&idle, cursor), trigger_fill);
        let (hover, _, _) = render(false, cursor);
        assert_eq!(fill_at(&hover, cursor), trigger_fill);
        render(true, cursor);
        let (opened, _, [selected, other]) = render(true, cursor);
        assert_eq!(fill_at(&opened, cursor), trigger_fill);
        assert_eq!(fill_at(&opened, selected.center()), trigger_fill);
        assert_eq!(fill_at(&opened, other.center()), menu_fill);
        let menu = opened
            .shapes
            .iter()
            .flat_map(|shape| match &shape.shape {
                egui::Shape::Vec(children) => children.as_slice(),
                shape => std::slice::from_ref(shape),
            })
            .find_map(|shape| match shape {
                egui::Shape::Rect(rect)
                    if rect.fill == menu_fill
                        && rect.rect.contains_rect(selected)
                        && rect.rect.contains_rect(other) =>
                {
                    Some(rect)
                }
                _ => None,
            })
            .expect("menu surface");
        assert!((menu.rect.top() - trigger.bottom() - MENU_GAP).abs() <= 1.);
        assert_eq!(menu.stroke.width, 1.);
        assert!(menu.stroke.color.a() > line(&theme).color.a());
        let (hovered, _, _) = render(true, other.center());
        assert_eq!(fill_at(&hovered, selected.center()), trigger_fill);
        let hovered_fill = fill_at(&hovered, other.center());
        assert_ne!(hovered_fill, menu_fill);
        assert_ne!(hovered_fill, trigger_fill);
        let marks = hovered
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() == 3 => Some(&path.points),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(marks.len(), 1);
        assert!(marks[0].iter().all(|&point| selected.contains(point)));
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
