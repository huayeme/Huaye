use crate::components::{controls, icons::Icon};
use crate::core::config::{CapturePreferences, DisplayMode};
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui::{self, AtomExt as _};
use std::io::Read;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Category {
    #[default]
    General,
    Serial,
    Capture,
}

impl Category {
    const ALL: [Self; 3] = [Self::General, Self::Serial, Self::Capture];

    fn label(self) -> &'static str {
        match self {
            Self::General => "常规与外观",
            Self::Serial => "收发偏好",
            Self::Capture => "自动保存",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::General => Icon::Settings,
            Self::Serial => Icon::Sliders,
            Self::Capture => Icon::Copy,
        }
    }
}

#[derive(Default)]
pub struct SettingsModule {
    theme_receiver: Option<flume::Receiver<Result<Option<String>, String>>>,
    category: Category,
    query: String,
}

impl SettingsModule {
    pub fn new() -> Self {
        Self::default()
    }

    fn choose_theme(&mut self, ctx: &egui::Context) {
        let (tx, rx) = flume::bounded(1);
        self.theme_receiver = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let path = rfd::FileDialog::new()
                .add_filter("JSON Theme", &["json"])
                .set_title("选择 Comet 主题文件")
                .pick_file();
            let result = path.map(|file| read_theme_file(&file)).transpose();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    pub fn poll_theme(&mut self, tx: &flume::Sender<AppEvent>) {
        let Some(receiver) = &self.theme_receiver else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(flume::TryRecvError::Empty) => return,
            Err(flume::TryRecvError::Disconnected) => Err("主题加载已中断".to_owned()),
        };
        self.theme_receiver = None;
        let result = result
            .map_err(|err| format!("文件读取失败: {err}"))
            .and_then(|json| {
                json.map(|json| {
                    serde_json::from_str::<ThemeConfig>(&json)
                        .map_err(|err| format!("主题解析失败: {err}"))
                })
                .transpose()
            });
        let (text, is_error) = match result {
            Ok(Some(theme)) => {
                let _ = tx.try_send(AppEvent::UpdateTheme(theme));
                ("主题加载成功".to_owned(), false)
            }
            Ok(None) => return,
            Err(reason) => (reason, true),
        };
        let _ = tx.try_send(AppEvent::ToastRequest { text, is_error });
    }

    fn restore_defaults(tx: &flume::Sender<AppEvent>) {
        tracing::info!(target: "settings", action = "reset_to_defaults");
        let _ = tx.try_send(AppEvent::UpdateTheme(ThemeConfig::default()));
        let _ = tx.try_send(AppEvent::UpdateDragTransparent(true));
        let _ = tx.try_send(AppEvent::ToastRequest {
            text: "已恢复默认主题与窗口设置".to_owned(),
            is_error: false,
        });
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
    ) -> bool {
        let theme = &state.theme;
        let available = ctx.content_rect().size();
        let width = (available.x - 64.).clamp(216., 700.);
        let max_body_height = 310. + 8. * (setting_font(theme) - 14.).max(0.);
        let body_height = (available.y - 112.).clamp(84., max_body_height);
        let sidebar_width = (width * 0.28).clamp(82., 170.);
        let modal = controls::modal(egui::Id::unique("settings-modal"), theme).show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::vec2(8., 8.);
            let font = egui::FontId::proportional(setting_font(theme));
            let search_height = (ui.fonts_mut(|f| f.row_height(&font)) + 8.).max(34.);
            let heading_font = egui::FontId::proportional(theme.heading_font_size as f32);
            let header_height = search_height.max(ui.fonts_mut(|f| f.row_height(&heading_font)));
            ui.allocate_ui_with_layout(
                egui::vec2(width, header_height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    controls::heading(ui, theme, Icon::Settings, "设置");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::tool(ui, theme, Icon::Close, "关闭设置", None).clicked() {
                            ui.close();
                        }
                        let size = egui::vec2((width * 0.43).clamp(104., 202.), search_height);
                        self.search(ui, theme, size, font);
                    });
                },
            );
            ui.add_space(2.);

            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(width, body_height), egui::Sense::hover());
            let layout = egui::Layout::top_down(egui::Align::Min);
            let sidebar =
                egui::Rect::from_min_size(rect.min, egui::vec2(sidebar_width, body_height));
            ui.painter()
                .rect_filled(sidebar, theme.panel_radius(), theme.bg_color);
            let navigation = sidebar.shrink(6.);
            let mut nav = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("settings-navigation")
                    .max_rect(navigation)
                    .layout(layout),
            );
            nav.shrink_clip_rect(navigation);
            nav.spacing_mut().item_spacing.y = 4.;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(&mut nav, |ui| {
                    for category in Category::ALL {
                        let selected = self.category == category && self.query.trim().is_empty();
                        if sidebar_item(ui, theme, category, selected) {
                            self.category = category;
                            self.query.clear();
                        }
                    }
                });

            let content =
                egui::Rect::from_min_max(egui::pos2(sidebar.right() + 10., rect.top()), rect.max);
            let mut body = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("settings-body")
                    .max_rect(content)
                    .layout(layout),
            );
            body.shrink_clip_rect(content);
            self.body(&mut body, state, tx, body_height);
        });
        modal.should_close()
    }

    fn search(
        &mut self,
        ui: &mut egui::Ui,
        theme: &ThemeConfig,
        size: egui::Vec2,
        font: egui::FontId,
    ) {
        let radius = theme.control_radius(size);
        let frame = egui::Frame::new()
            .fill(theme.widget_bg_color)
            .stroke(controls::line(theme))
            .corner_radius(radius)
            .inner_margin(egui::Margin::symmetric(8, 3));
        let icon_color = controls::muted(theme);
        let prefix = egui::Atom::paint(egui::Vec2::splat(15.), move |ui, args| {
            Icon::Search.paint(ui.painter(), args.rect.center(), 15., icon_color);
        })
        .atom_align(egui::Align2::LEFT_CENTER);
        ui.spacing_mut().icon_spacing = 5.;
        let search = ui.add(
            controls::singleline(&mut self.query, font, Some("搜索设置"))
                .id_salt("settings-search")
                .desired_width(size.x)
                .min_size(size)
                .prefix(prefix)
                .frame(frame),
        );
        if search.has_focus() {
            ui.painter().rect_stroke(
                search.rect,
                radius,
                egui::Stroke::new(1., theme.logo_color),
                egui::StrokeKind::Inside,
            );
        }
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
        height: f32,
    ) {
        let theme = &state.theme;
        let query = self.query.trim().to_lowercase();
        let theme_visible = visible(
            &query,
            self.category,
            Category::General,
            &["外观", "主题", "载入主题", &theme.name],
        );
        let drag_visible = visible(
            &query,
            self.category,
            Category::General,
            &["窗口行为", "拖动时全透明", "Alt"],
        );
        let reset_visible = visible(
            &query,
            self.category,
            Category::General,
            &["默认设置", "恢复默认设置", "重置"],
        );
        let serial_visible = visible(
            &query,
            self.category,
            Category::Serial,
            &[
                "串口",
                "收发偏好",
                "接收格式",
                "发送格式",
                "时间戳",
                "自动滚动",
                "CRLF",
                "ASCII",
                "UTF-8",
                "HEX",
            ],
        );
        let capture_visible = visible(
            &query,
            self.category,
            Category::Capture,
            &[
                "自动保存",
                "原始收发字节",
                "可读收发日志",
                "保存目录",
                "磁盘空间",
                "分段",
                "captures",
            ],
        );
        egui::ScrollArea::vertical()
            .id_salt(("settings-content", self.category, query.is_empty()))
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let loading = self.theme_receiver.is_some();
                if theme_visible || drag_visible || reset_visible {
                    panel(ui, theme, Category::General, None, |ui| {
                        if theme_visible {
                            setting_row(
                                ui,
                                theme,
                                "主题",
                                Some(&theme.name),
                                action_width(theme),
                                |ui| {
                                    let label = if loading {
                                        "载入中…"
                                    } else {
                                        "载入主题…"
                                    };
                                    if action_button(ui, theme, label, loading) {
                                        self.choose_theme(ui.ctx());
                                    }
                                },
                            );
                        }
                        if drag_visible {
                            if theme_visible {
                                divider(ui, theme);
                            }
                            let mut drag = state.drag_transparent_enabled;
                            if switch_row(
                                ui,
                                theme,
                                "拖动时全透明",
                                Some("按住 Alt 暂时隐藏内容。"),
                                &mut drag,
                            ) {
                                let _ = tx.try_send(AppEvent::UpdateDragTransparent(drag));
                            }
                        }
                        if reset_visible {
                            if theme_visible || drag_visible {
                                divider(ui, theme);
                            }
                            setting_row(
                                ui,
                                theme,
                                "恢复默认设置",
                                Some("恢复默认主题与窗口设置。"),
                                action_width(theme),
                                |ui| {
                                    if action_button(ui, theme, "恢复默认", loading) {
                                        Self::restore_defaults(tx);
                                    }
                                },
                            );
                        }
                    });
                }
                if serial_visible {
                    panel(
                        ui,
                        theme,
                        Category::Serial,
                        Some("在下次启动时生效。当前会话可在工作台调整。"),
                        |ui| {
                            let mut preferences = state.serial_preferences;
                            setting_row(ui, theme, "接收格式", None, 116., |ui| {
                                format_choice(ui, theme, &mut preferences.receive_format);
                            });
                            divider(ui, theme);
                            setting_row(ui, theme, "发送格式", None, 116., |ui| {
                                format_choice(ui, theme, &mut preferences.send_format);
                            });
                            divider(ui, theme);
                            switch_row(
                                ui,
                                theme,
                                "显示时间戳",
                                None,
                                &mut preferences.show_timestamp,
                            );
                            divider(ui, theme);
                            switch_row(ui, theme, "自动滚动", None, &mut preferences.auto_scroll);
                            divider(ui, theme);
                            switch_row(ui, theme, "追加 CRLF", None, &mut preferences.append_crlf);
                            if preferences != state.serial_preferences {
                                let _ = tx.try_send(AppEvent::UpdateSerialPreferences(preferences));
                            }
                        },
                    );
                }
                if capture_visible {
                    panel(
                        ui,
                        theme,
                        Category::Capture,
                        Some("在下次打开串口时生效。"),
                        |ui| {
                            let mut preferences = state.capture_preferences.clone();
                            capture_settings(ui, theme, &mut preferences);
                            if preferences != state.capture_preferences {
                                let _ =
                                    tx.try_send(AppEvent::UpdateCapturePreferences(preferences));
                            }
                        },
                    );
                }
                if !theme_visible
                    && !drag_visible
                    && !reset_visible
                    && !serial_visible
                    && !capture_visible
                {
                    ui.label(egui::RichText::new("未找到匹配的设置").color(controls::muted(theme)));
                }
            });
    }
}

fn setting_font(theme: &ThemeConfig) -> f32 {
    (theme.body_font_size as f32).clamp(11., 20.)
}

fn panel(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    category: Category,
    description: Option<&str>,
    content: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .stroke(controls::line(theme))
        .corner_radius(theme.panel_radius())
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(8., 5.);
            ui.horizontal(|ui| controls::heading(ui, theme, category.icon(), category.label()));
            if let Some(text) = description {
                muted_label(ui, theme, text);
            }
            divider(ui, theme);
            content(ui);
        });
}

fn divider(ui: &mut egui::Ui, theme: &ThemeConfig) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, controls::line(theme));
}

fn muted_label(ui: &mut egui::Ui, theme: &ThemeConfig, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .size((setting_font(theme) - 1.).max(11.))
                .color(controls::muted(theme)),
        )
        .wrap(),
    );
}

fn capture_settings(ui: &mut egui::Ui, theme: &ThemeConfig, preferences: &mut CapturePreferences) {
    switch_row(
        ui,
        theme,
        "保存原始收发字节",
        Some("分别保存发送与接收的 BIN 文件。"),
        &mut preferences.raw,
    );
    divider(ui, theme);
    switch_row(
        ui,
        theme,
        "保存可读收发日志",
        Some("保存带时间和方向的 UTF-8 日志。"),
        &mut preferences.readable,
    );
    divider(ui, theme);
    let label = ui.label(egui::RichText::new("保存目录").size(setting_font(theme)));
    ui.add(
        controls::singleline(
            &mut preferences.directory,
            egui::FontId::proportional(setting_font(theme)),
            Some("程序目录下的 captures"),
        )
        .id_salt("capture-directory")
        .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id)
    .on_hover_text("可输入或粘贴目录。相对路径从程序目录开始。");
    muted_label(ui, theme, "相对路径从程序目录开始。");
    ui.add_space(4.);
    muted_label(ui, theme, "每次连接单独建档，达到 64 MiB 或 30 分钟时分段。可用空间低于 256 MiB 时停止保存并提示，已有文件保留。");
}

fn format_choice(ui: &mut egui::Ui, theme: &ThemeConfig, format: &mut DisplayMode) {
    let selected = match format {
        DisplayMode::Ascii => 0,
        DisplayMode::Hex => 1,
    };
    if let Some(index) = controls::segments(ui, theme, ["UTF-8", "HEX"], Some(selected), 116.) {
        *format = [DisplayMode::Ascii, DisplayMode::Hex][index];
    }
}

fn action_button(ui: &mut egui::Ui, theme: &ThemeConfig, label: &str, disabled: bool) -> bool {
    ui.add_enabled(
        !disabled,
        egui::Button::new(egui::RichText::new(label).size(setting_font(theme)))
            .min_size(egui::vec2(action_width(theme), 28.)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

fn action_width(theme: &ThemeConfig) -> f32 {
    (setting_font(theme) * 5.3 + 18.).max(100.)
}

fn setting_row(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    label: &str,
    detail: Option<&str>,
    control_width: f32,
    action: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    let label_ui = |ui: &mut egui::Ui| {
        ui.spacing_mut().item_spacing.y = 2.;
        ui.add(egui::Label::new(egui::RichText::new(label).size(setting_font(theme))).wrap());
        if let Some(text) = detail {
            muted_label(ui, theme, text);
        }
    };
    let width = ui.available_width();
    ui.push_id(label, |ui| {
        if control_width > 32. && width - control_width < 96. {
            ui.scope(label_ui);
            action(ui);
        } else {
            ui.allocate_ui_with_layout(
                egui::vec2(width, 28.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let label_width = width - control_width - ui.spacing().item_spacing.x;
                    let label_layout = if detail.is_some() {
                        egui::Layout::top_down(egui::Align::Min)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.allocate_ui_with_layout(egui::vec2(label_width, 28.), label_layout, |ui| {
                        ui.set_width(label_width);
                        label_ui(ui);
                    });
                    action(ui);
                },
            );
        }
    })
    .response
    .rect
}

fn switch_row(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    label: &str,
    detail: Option<&str>,
    value: &mut bool,
) -> bool {
    let rect = setting_row(ui, theme, label, detail, 30., |ui| {
        ui.allocate_space(egui::vec2(30., 24.));
    });
    controls::switch_in_rect(ui, theme, rect, label, value).changed()
}

fn read_theme_file(path: &std::path::Path) -> Result<String, String> {
    const MAX_BYTES: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|err| err.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("主题文件不应超过 1 MB".to_owned());
    }
    String::from_utf8(bytes).map_err(|err| err.to_string())
}

fn visible(query: &str, current: Category, category: Category, labels: &[&str]) -> bool {
    if query.is_empty() {
        current == category
    } else {
        labels
            .iter()
            .any(|label| label.to_lowercase().contains(query))
    }
}

fn sidebar_item(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    category: Category,
    selected: bool,
) -> bool {
    let wide = ui.available_width() >= (44. + 5. * setting_font(theme)).max(128.);
    let font = egui::FontId::proportional(if wide {
        setting_font(theme)
    } else {
        setting_font(theme).min(13.)
    });
    let height = if wide { 36. } else { 45. };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            category.label(),
        )
    });
    let radius = theme.control_radius(rect.size());
    if selected {
        ui.painter().rect(
            rect,
            radius,
            theme.title_bg_color,
            controls::line(theme),
            egui::StrokeKind::Inside,
        );
    }
    if response.is_pointer_button_down_on() || (response.hovered() && !selected) {
        ui.painter().rect_filled(
            rect,
            radius,
            theme
                .logo_color
                .gamma_multiply(if response.is_pointer_button_down_on() {
                    0.14
                } else {
                    0.07
                }),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1., theme.logo_color),
            egui::StrokeKind::Inside,
        );
    }
    let active = selected || response.hovered() || response.has_focus();
    let (icon_pos, text_pos, align) = if wide {
        (
            rect.left_center() + egui::vec2(17., 0.),
            rect.left_center() + egui::vec2(34., 0.),
            egui::Align2::LEFT_CENTER,
        )
    } else {
        (
            rect.center_top() + egui::vec2(0., 13.),
            rect.center_bottom() - egui::vec2(0., 12.),
            egui::Align2::CENTER_CENTER,
        )
    };
    category.icon().paint(
        ui.painter(),
        icon_pos,
        17.,
        if active {
            theme.logo_color
        } else {
            controls::muted(theme)
        },
    );
    ui.painter().text(
        text_pos,
        align,
        category.label(),
        font,
        if active {
            theme.logo_color
        } else {
            theme.text_color
        },
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keeps_hint_text_input_and_cursor_on_the_header_centerline() {
        for (size, font, scale) in [
            (egui::vec2(1040., 660.), 14, 1.),
            (egui::vec2(390., 340.), 14, 1.25),
            (egui::vec2(1040., 660.), 20, 1.5),
        ] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            ctx.global_style_mut(|style| style.visuals.text_cursor.blink = false);
            let mut state = GlobalState::default();
            state.theme.body_font_size = font;
            let (tx, _rx) = flume::unbounded();
            let mut settings = SettingsModule::new();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut frame = |events| {
                let mut input = egui::RawInput {
                    screen_rect: Some(window),
                    events,
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                ctx.run_ui(input, |ui| assert!(!settings.show(ui.ctx(), &state, &tx)))
            };
            frame(Vec::new());
            let empty = frame(Vec::new());
            let search_box = empty
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(shape) if shape.fill == state.theme.widget_bg_color => {
                        Some(shape.rect)
                    }
                    _ => None,
                })
                .expect("settings search frame");
            let hint = painted_text(&empty, "搜索设置").visual_bounding_rect();
            let title = painted_text(&empty, "设置").visual_bounding_rect();
            let center = search_box.center().y;
            assert!(
                (hint.center().y - center).abs() <= 1.5,
                "{hint:?} {search_box:?}"
            );
            assert!(
                (title.center().y - center).abs() <= 1.5,
                "{title:?} {search_box:?}"
            );
            for x in [search_box.left() + 16., search_box.right() + 21.] {
                let anchor = egui::pos2(x, center);
                let icon = empty
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Mesh(mesh) if mesh.calc_bounds().contains(anchor) => {
                            Some(mesh.calc_bounds())
                        }
                        _ => None,
                    })
                    .expect("header icon");
                assert!(
                    (icon.center().y - center).abs() <= 1. / scale,
                    "{icon:?} {search_box:?}"
                );
            }

            let pointer = hint.center();
            for pressed in [true, false] {
                frame(vec![
                    egui::Event::PointerMoved(pointer),
                    egui::Event::PointerButton {
                        pos: pointer,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            let focused = frame(Vec::new());
            let cursor_stroke = ctx.global_style().visuals.text_cursor.stroke;
            let cursor = focused
                .shapes
                .iter()
                .find_map(|shape| match shape.shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke == cursor_stroke && search_box.contains(points[0]) =>
                    {
                        Some(egui::Rect::from_two_pos(points[0], points[1]))
                    }
                    _ => None,
                })
                .expect("painted search caret");
            assert!(
                (cursor.center().y - center).abs() <= 1.,
                "{cursor:?} {search_box:?}"
            );
            frame(vec![egui::Event::Text("搜索设置".to_owned())]);
            let filled = frame(Vec::new());
            let value = painted_text(&filled, "搜索设置").visual_bounding_rect();
            // Native text editing snaps its origin to device pixels separately from the hint atom.
            let one_pixel = 1.01 / scale;
            assert!(
                (value.center().y - hint.center().y).abs() <= one_pixel,
                "{value:?} {hint:?}"
            );
            assert!(
                (value.left() - hint.left()).abs() <= one_pixel,
                "{value:?} {hint:?}"
            );

            let selected = frame(vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }]);
            let row = &painted_text(&selected, "搜索设置").galley.rows[0];
            assert!(row
                .visuals
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color == ctx.global_style().visuals.selection.bg_fill));
            assert_eq!(settings.query, "搜索设置");
        }
    }

    #[test]
    fn serial_preferences_center_labels_with_their_controls() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let state = GlobalState::default();
        let (tx, _rx) = flume::unbounded();
        let mut settings = SettingsModule {
            category: Category::Serial,
            ..Default::default()
        };
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1040., 660.));
        render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let centers = |text| {
            painted_text(&output, text)
                .visual_bounding_rect()
                .center()
                .y
        };
        let formats: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "UTF-8" => {
                    Some(text.visual_bounding_rect().center().y)
                }
                _ => None,
            })
            .collect();
        let switches: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Circle(circle)
                    if circle.radius == 7. && circle.fill == egui::Color32::WHITE =>
                {
                    Some(circle.center.y)
                }
                _ => None,
            })
            .collect();
        assert_eq!(formats.len(), 2);
        assert_eq!(switches.len(), 3);
        for (text, center) in [
            "接收格式",
            "发送格式",
            "显示时间戳",
            "自动滚动",
            "追加 CRLF",
        ]
        .into_iter()
        .zip(formats.into_iter().chain(switches))
        {
            let text_center = centers(text);
            assert!(
                (text_center - center).abs() <= 1.5,
                "{text}: {text_center} vs. {center}"
            );
        }
    }

    #[test]
    fn settings_keep_navigation_beside_the_content_at_both_window_sizes() {
        for (size, custom) in [
            (egui::vec2(352., 272.), true),
            (egui::vec2(1024., 650.), false),
        ] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            let mut state = GlobalState::default();
            if custom {
                state.theme.body_font_size = 19;
                state.theme.heading_font_size = 24;
                state.theme.ui_rounding = 4;
            }
            let (tx, _rx) = flume::unbounded();
            let mut settings = SettingsModule::new();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            for category in Category::ALL {
                settings.category = category;
                render(&ctx, &mut settings, &state, &tx, window, Vec::new());
                let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
                let dialog = output
                    .shapes
                    .iter()
                    .find_map(|shape| modal_rect(&shape.shape, &state.theme))
                    .unwrap();
                assert!(window.shrink(8.).contains_rect(dialog));
                let body_label = match category {
                    Category::General => "主题",
                    Category::Serial => "接收格式",
                    Category::Capture => "保存原始收发字节",
                };
                let control = text_positions(&output, body_label)[0];
                for tab in Category::ALL {
                    let navigation = text_positions(&output, tab.label())[0];
                    assert!(navigation.x < control.x);
                    assert!(dialog.contains(navigation));
                }
            }
        }
    }

    #[test]
    fn clicking_a_setting_label_toggles_it_and_search_can_be_cleared_by_selecting_a_category() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let state = GlobalState::default();
        let (tx, rx) = flume::unbounded();
        let mut settings = SettingsModule::new();
        settings.query = "原始收发字节".to_owned();
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 650.));
        render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let toggle = text_positions(&output, "保存原始收发字节")[0];
        let serial = text_positions(&output, Category::Serial.label())[0];
        for position in [toggle, serial] {
            let events = |pressed| {
                vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            render(&ctx, &mut settings, &state, &tx, window, events(true));
            render(&ctx, &mut settings, &state, &tx, window, events(false));
        }
        assert!(matches!(
            rx.try_recv().unwrap(),
            AppEvent::UpdateCapturePreferences(preferences) if preferences.raw
        ));
        assert_eq!(settings.category, Category::Serial);
        assert!(settings.query.is_empty());
    }

    #[test]
    fn narrow_capture_page_scrolls_to_the_directory_and_retention_notes() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let mut state = GlobalState::default();
        state.theme.body_font_size = 18;
        let (tx, _rx) = flume::unbounded();
        let mut settings = SettingsModule {
            category: Category::Capture,
            ..Default::default()
        };
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(352., 272.));
        render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let pointer = text_positions(&output, "保存原始收发字节")[0];
        let end_note = "每次连接单独建档，达到 64 MiB 或 30 分钟时分段。可用空间低于 256 MiB 时停止保存并提示，已有文件保留。";
        assert!(text_positions(&output, end_note).is_empty());
        render(
            &ctx,
            &mut settings,
            &state,
            &tx,
            window,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -800.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut directory_seen = false;
        for _ in 0..12 {
            let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
            directory_seen |= !text_positions(&output, "保存目录").is_empty();
        }
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        assert!(directory_seen);
        assert!(!text_positions(&output, end_note).is_empty());
    }

    fn render(
        ctx: &egui::Context,
        settings: &mut SettingsModule,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
        window: egui::Rect,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(window),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            assert!(!settings.show(ui.ctx(), state, tx));
        })
    }

    fn text_positions(output: &egui::FullOutput, text: &str) -> Vec<egui::Pos2> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(label) if label.galley.job.text == text => {
                    let center = (label.galley.rect.translate(label.pos.to_vec2())).center();
                    shape.clip_rect.contains(center).then_some(center)
                }
                _ => None,
            })
            .collect()
    }

    fn painted_text<'a>(output: &'a egui::FullOutput, value: &str) -> &'a egui::epaint::TextShape {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text)
                    if text.galley.job.text == value
                        && shape
                            .clip_rect
                            .contains(text.visual_bounding_rect().center()) =>
                {
                    Some(text)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("找不到绘制文本 {value}"))
    }

    fn modal_rect(shape: &egui::Shape, theme: &ThemeConfig) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| modal_rect(shape, theme)),
            egui::Shape::Rect(rect)
                if rect.fill == theme.title_bg_color
                    && rect.corner_radius.nw == theme.panel_radius() =>
            {
                Some(rect.rect)
            }
            _ => None,
        }
    }

    #[test]
    fn importing_an_existing_theme_still_applies_its_settings() {
        let mut settings = SettingsModule::new();
        let (app_tx, app_rx) = flume::unbounded();
        let (file_tx, file_rx) = flume::bounded(1);
        settings.theme_receiver = Some(file_rx);
        file_tx
            .send(Ok(Some(
                include_str!("../../strawberry_theme.json").to_owned(),
            )))
            .unwrap();

        settings.poll_theme(&app_tx);

        let AppEvent::UpdateTheme(theme) = app_rx.try_recv().unwrap() else {
            panic!("导入主题后未更新主题");
        };
        assert_eq!(theme.name, "草莓奶白");
        assert_eq!(theme.ui_rounding, 8);
        assert!(matches!(
            app_rx.try_recv().unwrap(),
            AppEvent::ToastRequest {
                is_error: false,
                ..
            }
        ));
        assert!(settings.theme_receiver.is_none());
    }

    #[test]
    fn restoring_defaults_applies_theme_and_behavior() {
        let (app_tx, app_rx) = flume::unbounded();
        SettingsModule::restore_defaults(&app_tx);

        let AppEvent::UpdateTheme(theme) = app_rx.try_recv().unwrap() else {
            panic!("恢复默认设置后未更新主题");
        };
        assert!(theme == ThemeConfig::default());
        assert!(matches!(
            app_rx.try_recv().unwrap(),
            AppEvent::UpdateDragTransparent(true)
        ));
    }

    #[test]
    fn search_finds_preferences_across_categories() {
        assert!(!visible(
            "",
            Category::General,
            Category::Serial,
            &["自动滚动"]
        ));
        assert!(visible(
            "滚动",
            Category::General,
            Category::Serial,
            &["自动滚动"]
        ));
        assert!(visible(
            "alt",
            Category::Serial,
            Category::General,
            &["按住 Alt"]
        ));
        assert!(!visible(
            "串口",
            Category::General,
            Category::General,
            &["拖动时全透明"]
        ));
        assert!(visible(
            "保存目录",
            Category::General,
            Category::Capture,
            &["自动保存", "保存目录"]
        ));
    }
}
