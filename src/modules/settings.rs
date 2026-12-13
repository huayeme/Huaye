use crate::components::{controls, icons::Icon};
use crate::core::config::{CapturePreferences, DisplayMode};
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui;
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
        let width = (available.x - 64.).clamp(248., 820.);
        let height = (available.y - 64.).clamp(178., 390.);
        let wide = width >= 530.;
        let modal = controls::modal(egui::Id::unique("settings-modal"), theme).show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.heading(
                    egui::RichText::new("设置")
                        .size(theme.heading_font_size as f32)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if controls::tool(ui, theme, Icon::Close, "关闭设置", None).clicked() {
                        ui.close();
                    }
                });
            });
            ui.separator();

            if wide {
                ui.horizontal_top(|ui| {
                    let body_height = height - 38.;
                    ui.allocate_ui_with_layout(
                        egui::vec2(174., body_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(174.);
                            self.search(ui, theme);
                            ui.add_space(4.);
                            for category in Category::ALL {
                                if sidebar_item(ui, theme, category, self.category == category) {
                                    self.category = category;
                                    self.query.clear();
                                }
                            }
                        },
                    );
                    ui.separator();
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), body_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.body(ui, state, tx, body_height),
                    );
                });
            } else {
                self.search(ui, theme);
                ui.horizontal(|ui| {
                    ui.visuals_mut().selection.bg_fill = theme.widget_bg_color;
                    ui.visuals_mut().selection.stroke = egui::Stroke::new(1., theme.logo_color);
                    for category in Category::ALL {
                        if ui
                            .selectable_label(self.category == category, category.label())
                            .clicked()
                        {
                            self.category = category;
                            self.query.clear();
                        }
                    }
                });
                ui.separator();
                self.body(ui, state, tx, (height - 137.).max(58.));
            }
        });
        modal.should_close()
    }

    fn search(&mut self, ui: &mut egui::Ui, theme: &ThemeConfig) {
        egui::Frame::NONE
            .fill(theme.widget_bg_color)
            .corner_radius(theme.ui_rounding)
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (icon, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(16.), egui::Sense::hover());
                    Icon::Search.paint(ui.painter(), icon.center(), 16., controls::muted(theme));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text("搜索设置")
                            .desired_width(f32::INFINITY)
                            .frame(egui::Frame::NONE),
                    );
                });
            });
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
            .id_salt(("settings-content", self.category))
            .max_height(height)
            .min_scrolled_height(0.)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let loading = self.theme_receiver.is_some();
                if theme_visible {
                    section(ui, "外观");
                    row(ui, "主题", Some(&theme.name), |ui| {
                        let label = if loading {
                            "载入中…"
                        } else {
                            "载入主题…"
                        };
                        if ui.add_enabled(!loading, egui::Button::new(label)).clicked() {
                            self.choose_theme(ui.ctx());
                        }
                    });
                }
                if drag_visible {
                    section(ui, "窗口行为");
                    let mut drag = state.drag_transparent_enabled;
                    if controls::switch(ui, theme, "拖动时全透明", &mut drag)
                        .on_hover_text("按住 Alt 也可暂时隐藏窗口内容")
                        .changed()
                    {
                        let _ = tx.try_send(AppEvent::UpdateDragTransparent(drag));
                    }
                }
                if reset_visible {
                    section(ui, "默认设置");
                    row(ui, "主题与窗口设置", None, |ui| {
                        if ui
                            .add_enabled(!loading, egui::Button::new("恢复默认"))
                            .clicked()
                        {
                            Self::restore_defaults(tx);
                        }
                    });
                }
                if serial_visible {
                    section(ui, "串口默认偏好");
                    ui.label(
                        egui::RichText::new("只用于下次启动。当前会话请在工作台调整。").weak(),
                    );
                    let mut preferences = state.serial_preferences;
                    row(ui, "接收格式", None, |ui| {
                        format_choice(ui, "default-rx-format", &mut preferences.receive_format);
                    });
                    row(ui, "发送格式", None, |ui| {
                        format_choice(ui, "default-tx-format", &mut preferences.send_format);
                    });
                    controls::switch(ui, theme, "显示时间戳", &mut preferences.show_timestamp);
                    controls::switch(ui, theme, "自动滚动", &mut preferences.auto_scroll);
                    controls::switch(ui, theme, "追加 CRLF", &mut preferences.append_crlf);
                    if preferences != state.serial_preferences {
                        let _ = tx.try_send(AppEvent::UpdateSerialPreferences(preferences));
                    }
                }
                if capture_visible {
                    let mut preferences = state.capture_preferences.clone();
                    capture_settings(ui, theme, &mut preferences);
                    if preferences != state.capture_preferences {
                        let _ = tx.try_send(AppEvent::UpdateCapturePreferences(preferences));
                    }
                }
                if !theme_visible
                    && !drag_visible
                    && !reset_visible
                    && !serial_visible
                    && !capture_visible
                {
                    ui.label("未找到匹配的设置");
                }
            });
    }
}

fn capture_settings(ui: &mut egui::Ui, theme: &ThemeConfig, preferences: &mut CapturePreferences) {
    section(ui, "串口自动保存");
    ui.label(egui::RichText::new("设置在下次打开串口时生效。").weak());
    controls::switch(ui, theme, "保存原始收发字节", &mut preferences.raw)
        .on_hover_text("将发送和接收的原始字节分别保存为 BIN 文件");
    controls::switch(ui, theme, "保存可读收发日志", &mut preferences.readable)
        .on_hover_text("将带时间和方向的数据保存为 UTF-8 日志");

    ui.add_space(6.);
    ui.label("保存目录");
    ui.add(
        egui::TextEdit::singleline(&mut preferences.directory)
            .id_salt("capture-directory")
            .hint_text("程序目录下的 captures")
            .desired_width(f32::INFINITY),
    )
    .on_hover_text("可输入或粘贴目录。相对路径从程序目录开始。");
    ui.add_space(6.);
    ui.label(egui::RichText::new("每次连接单独建档，达到 64 MiB 或 30 分钟时分段。").weak());
    ui.label(egui::RichText::new("可用空间低于 256 MiB 时停止保存并提示。已有文件保留。").weak());
}

fn format_choice(ui: &mut egui::Ui, id: &str, format: &mut DisplayMode) {
    let label = match format {
        DisplayMode::Ascii => "UTF-8",
        DisplayMode::Hex => "HEX",
    };
    egui::ComboBox::from_id_salt(id)
        .width(115.)
        .selected_text(label)
        .icon(controls::chevron)
        .show_ui(ui, |ui| {
            ui.selectable_value(format, DisplayMode::Ascii, "UTF-8");
            ui.selectable_value(format, DisplayMode::Hex, "HEX");
        });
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
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            category.label(),
        )
    });
    if selected || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            theme.control_radius(rect.size()),
            theme.widget_bg_color,
        );
    }
    let color = if selected {
        theme.logo_color
    } else {
        theme.text_color
    };
    category.icon().paint(
        ui.painter(),
        rect.left_center() + egui::vec2(15., 0.),
        16.,
        color,
    );
    ui.painter().text(
        rect.left_center() + egui::vec2(30., 0.),
        egui::Align2::LEFT_CENTER,
        category.label(),
        egui::FontId::proportional(theme.body_font_size as f32),
        color,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.);
    ui.label(egui::RichText::new(title).strong());
    ui.separator();
}

fn row(ui: &mut egui::Ui, label: &str, detail: Option<&str>, action: impl FnOnce(&mut egui::Ui)) {
    let row_height = if detail.is_some() { 43. } else { 31. };
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_height),
        egui::Sense::hover(),
    );
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(label)
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    row.shrink_clip_rect(rect);
    action(&mut row);
    if let Some(detail) = detail {
        row.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.add(egui::Label::new(label).truncate());
            ui.add(egui::Label::new(egui::RichText::new(detail).weak()).truncate())
                .on_hover_text(detail);
        });
    } else {
        row.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(label).truncate());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_stays_open_at_compact_and_desktop_sizes() {
        for size in [egui::vec2(352., 272.), egui::vec2(1024., 650.)] {
            let ctx = egui::Context::default();
            let state = GlobalState::default();
            let (tx, _) = flume::unbounded();
            let mut settings = SettingsModule::new();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            for category in Category::ALL {
                settings.category = category;
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(window),
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| {
                        assert!(!settings.show(ui.ctx(), &state, &tx));
                    });
                    let dialog = output.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(rect)
                            if rect.fill == state.theme.title_bg_color
                                && rect.corner_radius.nw == state.theme.panel_radius() =>
                        {
                            Some(rect.rect)
                        }
                        _ => None,
                    });
                    if let Some(rect) = dialog {
                        assert!(window.shrink(8.).contains_rect(rect));
                    }
                    output.textures_delta.clear();
                }
            }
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
