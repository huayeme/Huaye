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
    theme_receiver: Option<flume::Receiver<Result<String, String>>>,
    theme_path: Option<String>,
    category: Category,
    query: String,
    compact_search: bool,
}

impl SettingsModule {
    pub fn new() -> Self {
        Self::default()
    }

    fn load_theme(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        let (tx, rx) = flume::bounded(1);
        self.theme_receiver = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_theme_file(&path));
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
                serde_json::from_str::<ThemeConfig>(&json)
                    .map_err(|err| format!("主题解析失败: {err}"))
            });
        let (text, is_error) = match result {
            Ok(theme) => {
                self.theme_path = None;
                let _ = tx.try_send(AppEvent::UpdateTheme(theme));
                ("主题加载成功".to_owned(), false)
            }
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
        let window = ctx.content_rect().size();
        let margin_x = (window.x * 0.045).clamp(25., 38.);
        let margin_y = (window.y * 0.065).clamp(16., 44.);
        let size = egui::vec2(
            (window.x - 2. * margin_x).min(768.),
            (window.y - 2. * margin_y).min(496.),
        );
        let mut modal = controls::modal(egui::Id::unique("settings-modal"), theme);
        modal.frame = modal.frame.map(|frame| {
            frame.inner_margin(0).fill(
                theme
                    .title_bg_color
                    .lerp_to_gamma(theme.bg_color, 0.36)
                    .to_opaque(),
            )
        });
        let result = modal.show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            self.show_panes(ui, rect, state, tx)
        });
        result.inner || result.should_close()
    }

    fn show_panes(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
    ) -> bool {
        let theme = &state.theme;
        let sidebar_width = (rect.width() * 0.24).clamp(76., 190.);
        let sidebar = egui::Rect::from_min_size(rect.min, egui::vec2(sidebar_width, rect.height()));
        let content = egui::Rect::from_min_max(egui::pos2(sidebar.right(), rect.top()), rect.max);
        let layout = egui::Layout::top_down(egui::Align::Min);
        let radius = theme.panel_radius();
        ui.painter().rect_filled(
            sidebar,
            egui::CornerRadius {
                nw: radius,
                sw: radius,
                ne: 0,
                se: 0,
            },
            theme
                .bg_color
                .lerp_to_gamma(theme.widget_bg_color, 0.55)
                .to_opaque(),
        );
        ui.painter()
            .vline(sidebar.right(), sidebar.y_range(), controls::line(theme));
        let navigation = sidebar.shrink2(egui::vec2((sidebar_width * 0.075).clamp(4., 14.), 14.));
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("settings-navigation")
                .max_rect(navigation)
                .layout(layout),
            |ui| {
                ui.shrink_clip_rect(navigation.expand(2.));
                ui.allocate_ui_with_layout(
                    egui::vec2(navigation.width(), 34.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| controls::heading(ui, theme, Icon::Settings, "设置"),
                );
                ui.add_space(12.);
                ui.spacing_mut().item_spacing.y = 4.;
                egui::ScrollArea::vertical()
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for category in Category::ALL {
                            let selected =
                                self.category == category && self.query.trim().is_empty();
                            if sidebar_item(ui, theme, category, selected) {
                                self.category = category;
                                self.query.clear();
                                self.compact_search = false;
                            }
                        }
                    });
            },
        );

        let body = content.shrink2(egui::vec2((content.width() * 0.048).clamp(10., 26.), 14.));
        let mut close = false;
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("settings-body")
                .max_rect(body)
                .layout(layout),
            |ui| {
                ui.shrink_clip_rect(body.expand(2.));
                let width = body.width();
                let wide = width >= 420.;
                let mut focus_search = false;
                let font = egui::FontId::proportional(setting_font(theme));
                let search_height = (ui.fonts_mut(|f| f.row_height(&font)) + 8.).max(30.);
                let title = if self.query.trim().is_empty() {
                    self.category.label()
                } else {
                    "搜索结果"
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(width, search_height.max(34.)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new(title)
                                .strong()
                                .size(if wide {
                                    (theme.heading_font_size as f32 + 3.).max(20.)
                                } else {
                                    16.
                                })
                                .color(theme.text_color),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close =
                                controls::tool(ui, theme, Icon::Close, "关闭设置", None).clicked();
                            if wide {
                                self.search(
                                    ui,
                                    theme,
                                    egui::vec2((width * 0.38).min(220.), search_height),
                                    font.clone(),
                                );
                            } else {
                                let searching = self.compact_search || !self.query.is_empty();
                                if controls::tool(
                                    ui,
                                    theme,
                                    Icon::Search,
                                    "搜索设置",
                                    Some(searching),
                                )
                                .clicked()
                                {
                                    self.compact_search = !searching;
                                    focus_search = !searching;
                                    if searching {
                                        self.query.clear();
                                    }
                                }
                            }
                        });
                    },
                );
                if !wide && (self.compact_search || !self.query.is_empty()) {
                    let search = self.search(ui, theme, egui::vec2(width, search_height), font);
                    if focus_search {
                        search.request_focus();
                    }
                }
                ui.add_space(12.);
                self.body(ui, state, tx);
            },
        );
        close
    }

    fn search(
        &mut self,
        ui: &mut egui::Ui,
        theme: &ThemeConfig,
        size: egui::Vec2,
        font: egui::FontId,
    ) -> egui::Response {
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
        search
    }

    fn body(&mut self, ui: &mut egui::Ui, state: &GlobalState, tx: &flume::Sender<AppEvent>) {
        let theme = &state.theme;
        let query = self.query.trim().to_lowercase();
        let searching = !query.is_empty();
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
                "分片",
                "分片大小",
                "分片时长",
                "MiB",
                "分钟",
                "captures",
            ],
        );
        egui::ScrollArea::vertical()
            .id_salt(("settings-content", self.category, query.is_empty()))
            .min_scrolled_height(0.)
            .max_height(ui.available_height().max(0.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let loading = self.theme_receiver.is_some();
                if theme_visible || drag_visible || reset_visible {
                    settings_group(ui, theme, searching, Category::General, None, |ui| {
                        settings_box(ui, theme, |ui| {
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
                                        } else if self.theme_path.is_some() {
                                            "收起导入"
                                        } else {
                                            "载入主题…"
                                        };
                                        if action_button(ui, theme, label, loading) {
                                            if self.theme_path.is_some() {
                                                self.theme_path = None;
                                            } else {
                                                self.theme_path = Some(String::new());
                                            }
                                        }
                                    },
                                );
                                self.theme_import(ui, theme, tx);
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
                    });
                }
                if serial_visible {
                    settings_group(
                        ui,
                        theme,
                        searching,
                        Category::Serial,
                        Some("在下次启动时生效。当前会话可在工作台调整。"),
                        |ui| {
                            let mut preferences = state.serial_preferences;
                            settings_box(ui, theme, |ui| {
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
                                switch_row(
                                    ui,
                                    theme,
                                    "自动滚动",
                                    None,
                                    &mut preferences.auto_scroll,
                                );
                                divider(ui, theme);
                                switch_row(
                                    ui,
                                    theme,
                                    "追加 CRLF",
                                    None,
                                    &mut preferences.append_crlf,
                                );
                            });
                            if preferences != state.serial_preferences {
                                let _ = tx.try_send(AppEvent::UpdateSerialPreferences(preferences));
                            }
                        },
                    );
                }
                if capture_visible {
                    settings_group(
                        ui,
                        theme,
                        searching,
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

    fn theme_import(
        &mut self,
        ui: &mut egui::Ui,
        theme: &ThemeConfig,
        tx: &flume::Sender<AppEvent>,
    ) {
        let Some(path) = &mut self.theme_path else {
            return;
        };
        let dropped = ui.input(|input| {
            input
                .raw
                .dropped_files
                .first()
                .map(|file| file.path().to_path_buf())
        });
        if let Some(file) = &dropped {
            *path = file.to_string_lossy().into_owned();
        }
        let label = ui.label("主题文件");
        let input = ui
            .add(
                controls::singleline(
                    path,
                    egui::FontId::proportional(setting_font(theme)),
                    Some("输入或拖入 JSON 文件"),
                )
                .desired_width(f32::INFINITY),
            )
            .labelled_by(label.id);
        let submit = ui
            .add_enabled(
                !path.trim().is_empty() && self.theme_receiver.is_none(),
                egui::Button::new("应用主题"),
            )
            .clicked();
        let enter = input.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if self.theme_receiver.is_none() && (submit || enter || dropped.is_some()) {
            match dropped.map_or_else(|| crate::core::explicit_path(path), Ok) {
                Ok(path) => self.load_theme(ui.ctx(), path),
                Err(error) => {
                    let _ = tx.try_send(AppEvent::ToastRequest {
                        text: error.to_string(),
                        is_error: true,
                    });
                }
            }
        }
    }
}

fn setting_font(theme: &ThemeConfig) -> f32 {
    (theme.body_font_size as f32).clamp(11., 20.)
}

fn settings_group(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    searching: bool,
    category: Category,
    description: Option<&str>,
    content: impl FnOnce(&mut egui::Ui),
) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8., 6.);
        if searching {
            ui.horizontal(|ui| controls::heading(ui, theme, category.icon(), category.label()));
        }
        if let Some(text) = description {
            muted_label(ui, theme, text);
            ui.add_space(4.);
        }
        content(ui);
        if searching {
            ui.add_space(14.);
        }
    });
}

fn settings_box(ui: &mut egui::Ui, theme: &ThemeConfig, contents: impl FnOnce(&mut egui::Ui)) {
    let inset = if ui.available_width() < 260. { 8 } else { 15 };
    egui::Frame::NONE
        .fill(theme.title_bg_color.to_opaque())
        .stroke(controls::line(theme))
        .corner_radius(theme.panel_radius().min(13))
        .inner_margin(egui::Margin::symmetric(inset, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
}

fn section_title(ui: &mut egui::Ui, theme: &ThemeConfig, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .strong()
            .size(setting_font(theme))
            .color(theme.text_color),
    );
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
    section_title(ui, theme, "保存内容");
    settings_box(ui, theme, |ui| {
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
    });
    ui.add_space(8.);
    section_title(ui, theme, "分片规则");
    settings_box(ui, theme, |ui| {
        limit_row(
            ui,
            theme,
            "分片大小",
            " MiB",
            &mut preferences.segment_size_mib,
        );
        divider(ui, theme);
        limit_row(
            ui,
            theme,
            "分片时长",
            " 分钟",
            &mut preferences.segment_duration_minutes,
        );
    });
    muted_label(
        ui,
        theme,
        "任一文件将超过大小上限，或分片达到时长上限时，开始新分片。",
    );
    ui.add_space(8.);
    let label = ui.label(
        egui::RichText::new("保存目录")
            .strong()
            .size(setting_font(theme))
            .color(theme.text_color),
    );
    ui.add(
        controls::singleline(
            &mut preferences.directory,
            egui::FontId::proportional(setting_font(theme)),
            Some("程序目录下的 captures"),
        )
        .id_salt("capture-directory")
        .desired_width(f32::INFINITY)
        .min_size(egui::vec2(0., 34.)),
    )
    .labelled_by(label.id)
    .on_hover_text("可输入或粘贴目录。相对路径从程序目录开始。");
    muted_label(ui, theme, "相对路径从程序目录开始，也可以填写绝对路径。");
    muted_label(
        ui,
        theme,
        "每次连接单独建档。可用空间低于 256 MiB 时停止保存并提示，已有文件保留。",
    );
}

fn limit_row(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    label: &str,
    unit: &'static str,
    value: &mut u32,
) {
    let width = (ui.available_width() * 0.56).clamp(84., 126.);
    setting_row(ui, theme, label, None, width, |ui| {
        let draft_id = ui.make_persistent_id("capture-limit-draft");
        let mut draft = ui
            .data(|data| data.get_temp::<String>(draft_id))
            .unwrap_or_else(|| value.to_string());
        let response = ui.add(
            controls::singleline(
                &mut draft,
                egui::FontId::proportional(setting_font(theme)),
                None,
            )
            .id_salt("capture-limit")
            .desired_width(width)
            .min_size(egui::vec2(width, 29.))
            .char_limit(10)
            .suffix(egui::RichText::new(unit).color(controls::muted(theme))),
        );
        let focused = response.has_focus();
        let parsed = draft.trim().parse::<std::num::NonZeroU32>();
        if let Ok(number) = parsed {
            if response.changed() {
                *value = number.get();
            }
        } else if focused {
            ui.painter().rect_stroke(
                response.rect,
                theme.control_radius(response.rect.size()),
                egui::Stroke::new(1., theme.btn_close_bg),
                egui::StrokeKind::Inside,
            );
        }
        ui.data_mut(|data| {
            if focused {
                data.insert_temp(draft_id, draft);
            } else {
                data.remove::<String>(draft_id);
            }
        });
        response.on_hover_text("输入大于或等于 1 的整数");
    });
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
    let min_label_width = if detail.is_some() {
        96.
    } else {
        ui.painter()
            .layout_no_wrap(
                label.to_owned(),
                egui::FontId::proportional(setting_font(theme)),
                theme.text_color,
            )
            .size()
            .x
    };
    ui.push_id(label, |ui| {
        if control_width > 32.
            && width - control_width - ui.spacing().item_spacing.x < min_label_width
        {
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
    let height = if wide { 40. } else { 45. };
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
            theme.logo_color.gamma_multiply(0.09),
            egui::Stroke::NONE,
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
            let mut settings = SettingsModule {
                compact_search: true,
                ..SettingsModule::new()
            };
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
                let body_label = match category {
                    Category::General => "主题",
                    Category::Serial => "接收格式",
                    Category::Capture => "保存原始收发字节",
                };
                let control = text_positions(&output, body_label)[0];
                assert!(window.contains(control));
                for tab in Category::ALL {
                    let navigation = text_positions(&output, tab.label())[0];
                    assert!(navigation.x < control.x);
                    assert!(window.contains(navigation));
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
        let end_note = "每次连接单独建档。可用空间低于 256 MiB 时停止保存并提示，已有文件保留。";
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

    #[test]
    fn importing_an_existing_theme_still_applies_its_settings() {
        let mut settings = SettingsModule::new();
        let (app_tx, app_rx) = flume::unbounded();
        let (file_tx, file_rx) = flume::bounded(1);
        settings.theme_receiver = Some(file_rx);
        file_tx
            .send(Ok(include_str!("../../strawberry_theme.json").to_owned()))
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
