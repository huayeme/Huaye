use crate::components::{controls, icons::Icon};
use crate::core::config::{CapturePreferences, DisplayMode};
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui::{self, AtomExt as _};
use std::io::Read;
use std::path::{Path, PathBuf};

mod picker;
use picker::Picker;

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
    pending: Option<PendingSelection>,
    owner: Option<isize>,
    default_capture_path: Option<PathBuf>,
    category: Category,
    query: String,
    compact_search: bool,
}

enum Selection {
    Theme(ThemeConfig),
    Directory(String),
}

struct PendingSelection {
    kind: Picker,
    receiver: flume::Receiver<Result<Option<Selection>, String>>,
}

impl SettingsModule {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_window(&mut self, frame: &eframe::Frame) {
        self.owner = picker::owner(frame);
    }

    pub fn close(&mut self) {
        self.pending = None;
    }

    fn start_selection(
        &mut self,
        ctx: &egui::Context,
        kind: Picker,
        task: impl FnOnce() -> Result<Option<Selection>, String> + Send + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = flume::bounded(1);
        let repaint = ctx.clone();
        let result_tx = tx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("comet-picker".to_owned())
            .spawn(move || {
                let _ = result_tx.try_send(task());
                repaint.request_repaint();
            })
        {
            let _ = tx.try_send(Err(format!("无法启动文件选择线程：{error}")));
            ctx.request_repaint();
        }
        self.pending = Some(PendingSelection { kind, receiver: rx });
    }

    fn browse(&mut self, ctx: &egui::Context, kind: Picker, folder: Option<PathBuf>) {
        let owner = self.owner;
        self.start_selection(ctx, kind, move || {
            picker::choose(kind, owner, folder.as_deref())?
                .map(|path| match kind {
                    Picker::Theme => parse_theme_file(&path).map(Selection::Theme),
                    Picker::Directory => path
                        .into_os_string()
                        .into_string()
                        .map(Selection::Directory)
                        .map_err(|_| "目录名称含有无法保存的字符".to_owned()),
                })
                .transpose()
        });
    }

    pub fn poll_selection(&mut self, state: &GlobalState, tx: &flume::Sender<AppEvent>) {
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.receiver.try_recv() {
            Ok(result) => result,
            Err(flume::TryRecvError::Empty) => return,
            Err(flume::TryRecvError::Disconnected) => Err("文件选择已中断".to_owned()),
        };
        self.pending = None;
        let (text, is_error) = match result {
            Ok(Some(Selection::Theme(theme))) => {
                let _ = tx.try_send(AppEvent::UpdateTheme(theme));
                ("已应用主题".to_owned(), false)
            }
            Ok(Some(Selection::Directory(directory))) => {
                let mut preferences = state.capture_preferences.clone();
                if preferences.directory != directory {
                    preferences.directory = directory;
                    let _ = tx.try_send(AppEvent::UpdateCapturePreferences(preferences));
                }
                return;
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
        if self.pending.is_none() {
            if let Some(path) = ctx.input(|input| {
                input
                    .raw
                    .dropped_files
                    .first()
                    .map(|file| file.path().to_path_buf())
            }) {
                self.start_selection(ctx, Picker::Theme, move || {
                    parse_theme_file(&path).map(|theme| Some(Selection::Theme(theme)))
                });
            }
        }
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
            let visuals = ui.visuals_mut();
            visuals.override_text_color = Some(theme.text_color);
            visuals.weak_text_color = Some(theme.text_color);
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            self.show_panes(ui, rect, state, tx)
        });
        let close = result.inner || result.should_close();
        if close {
            self.close();
        }
        close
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
        let search_height = controls::field_height(ui, theme);
        let header_height = search_height.max(36.);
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
                    egui::vec2(navigation.width(), header_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| controls::heading(ui, theme, Icon::Settings, "设置"),
                );
                ui.add_space(12.);
                ui.spacing_mut().item_spacing.y = 4.;
                controls::barless_scroll_area(egui::ScrollArea::vertical())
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
                let title = if self.query.trim().is_empty() {
                    self.category.label()
                } else {
                    "搜索结果"
                };
                let (header, _) =
                    ui.allocate_exact_size(egui::vec2(width, header_height), egui::Sense::hover());
                let close_rect = egui::Rect::from_center_size(
                    header.right_center() - egui::vec2(15., 0.),
                    egui::Vec2::splat(30.),
                );
                let close_response =
                    controls::tool_at(ui, theme, close_rect, Icon::Close, "关闭设置", None);
                close = close_response.clicked();
                let divider_x = close_rect.left() - 9.;
                ui.painter().vline(
                    divider_x,
                    (header.center().y - 9.)..=(header.center().y + 9.),
                    controls::line(theme),
                );
                let search_right = divider_x - 10.;
                let title_right = if wide {
                    let search_width = (width * 0.40).min(216.);
                    let search_rect = egui::Rect::from_min_size(
                        egui::pos2(
                            search_right - search_width,
                            header.center().y - search_height / 2.,
                        ),
                        egui::vec2(search_width, search_height),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(search_rect), |ui| {
                        self.search(ui, theme);
                    });
                    search_rect.left() - 9.
                } else {
                    let searching = self.compact_search || !self.query.is_empty();
                    let search_button = egui::Rect::from_center_size(
                        egui::pos2(search_right - 15., header.center().y),
                        egui::Vec2::splat(30.),
                    );
                    if controls::tool_at(
                        ui,
                        theme,
                        search_button,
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
                    search_button.left() - 5.
                };
                let title_rect =
                    egui::Rect::from_min_max(header.min, egui::pos2(title_right, header.bottom()));
                let galley = egui::WidgetText::from(controls::title(theme, title)).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    title_rect.width(),
                    egui::TextStyle::Heading,
                );
                controls::paint_centered_text(
                    ui.painter(),
                    title_rect.left_center(),
                    egui::Align::Min,
                    galley,
                    theme.text_color,
                );
                if !wide && (self.compact_search || !self.query.is_empty()) {
                    let search = self.search(ui, theme);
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

    fn search(&mut self, ui: &mut egui::Ui, theme: &ThemeConfig) -> egui::Response {
        let icon_color = controls::muted(theme);
        let prefix = egui::Atom::paint(egui::Vec2::splat(15.), move |ui, args| {
            Icon::Search.paint(ui.painter(), args.rect.center(), 15., icon_color);
        })
        .atom_align(egui::Align2::LEFT_CENTER);
        ui.spacing_mut().icon_spacing = 5.;
        controls::field(
            ui,
            theme,
            controls::singleline(&mut self.query, theme, Some("搜索设置"))
                .id_salt("settings-search")
                .prefix(prefix),
        )
    }

    fn body(&mut self, ui: &mut egui::Ui, state: &GlobalState, tx: &flume::Sender<AppEvent>) {
        let theme = &state.theme;
        let query = self.query.trim().to_lowercase();
        let searching = !query.is_empty();
        let theme_visible = visible(
            &query,
            self.category,
            Category::General,
            &[
                "外观",
                "主题",
                "选择主题文件",
                "载入主题",
                "JSON",
                &theme.name,
            ],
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
                "原始数据",
                "收发日志",
                "原始收发字节",
                "可读收发日志",
                "保存目录",
                "BIN",
                "磁盘空间",
                "分段",
                "分片",
                "分片大小",
                "分片时长",
                "单个文件上限",
                "分段时长",
                "MiB",
                "分钟",
                "captures",
            ],
        );
        controls::scroll_area(egui::ScrollArea::vertical())
            .id_salt(("settings-content", self.category, query.is_empty()))
            .min_scrolled_height(0.)
            .max_height(ui.available_height().max(0.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let waiting = self.pending.is_some();
                let theme_pending = self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.kind == Picker::Theme);
                if theme_visible || drag_visible || reset_visible {
                    settings_group(ui, theme, searching, Category::General, None, |ui| {
                        settings_box(ui, theme, |ui| {
                            if theme_visible {
                                setting_row(
                                    ui,
                                    theme,
                                    "主题",
                                    Some(&theme.name),
                                    action_width(ui, theme, "选择主题文件…"),
                                    |ui| {
                                        let label = if theme_pending {
                                            "正在导入…"
                                        } else {
                                            "选择主题文件…"
                                        };
                                        if action_button(ui, theme, label, waiting)
                                            .on_hover_text(
                                                "选择 JSON 主题文件，也可以把文件拖入设置窗口",
                                            )
                                            .clicked()
                                        {
                                            self.browse(ui.ctx(), Picker::Theme, None);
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
                                    action_width(ui, theme, "恢复默认"),
                                    |ui| {
                                        if action_button(ui, theme, "恢复默认", waiting).clicked()
                                        {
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
                        Some("以下偏好在下次启动时生效。本次会话请用工作台左侧串口设置中的「显示时间戳」开关。"),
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
                                    "启动时显示时间戳",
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
                        Some("下次打开串口时生效"),
                        |ui| {
                            let mut preferences = state.capture_preferences.clone();
                            let default_path = self
                                .default_capture_path
                                .get_or_insert_with(|| {
                                    CapturePreferences::default_directory().unwrap_or_default()
                                })
                                .clone();
                            if capture_settings(ui, theme, &mut preferences, &default_path, waiting)
                            {
                                let folder = if preferences.uses_default_directory() {
                                    Some(default_path).filter(|path| !path.as_os_str().is_empty())
                                } else {
                                    crate::core::explicit_path(&preferences.directory).ok()
                                };
                                self.browse(ui.ctx(), Picker::Directory, folder);
                            }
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
                    detail_label(ui, "未找到匹配的设置");
                }
            });
    }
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
            detail_label(ui, text);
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

fn divider(ui: &mut egui::Ui, theme: &ThemeConfig) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, controls::line(theme));
}

fn detail_label(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).small()).wrap());
}

fn capture_settings(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    preferences: &mut CapturePreferences,
    default_path: &Path,
    waiting: bool,
) -> bool {
    ui.label(controls::title(theme, "保存内容"));
    settings_box(ui, theme, |ui| {
        switch_row(ui, theme, "原始数据（BIN）", None, &mut preferences.raw);
        divider(ui, theme);
        switch_row(
            ui,
            theme,
            "收发日志（UTF-8）",
            None,
            &mut preferences.readable,
        );
    });
    ui.add_space(9.);
    let label = ui.label(controls::title(theme, "保存目录"));
    let default_path = if default_path.as_os_str().is_empty() {
        "程序目录下的 captures".to_owned()
    } else {
        display_path(default_path)
    };
    let path_field = controls::field(
        ui,
        theme,
        controls::singleline(&mut preferences.directory, theme, Some(&default_path))
            .id_salt("capture-directory"),
    )
    .labelled_by(label.id);
    path_field.on_hover_ui(|ui| {
        if preferences.uses_default_directory() {
            ui.label(&default_path);
        } else {
            ui.label(&preferences.directory);
        }
        detail_label(ui, "相对路径以程序目录为起点。");
    });
    let mut browse = false;
    ui.horizontal_wrapped(|ui| {
        browse = ui
            .add_enabled(!waiting, egui::Button::new("浏览…"))
            .on_hover_text("选择保存目录")
            .clicked();
        if !preferences.uses_default_directory()
            && ui
                .add_enabled(!waiting, egui::Button::new("恢复默认目录"))
                .clicked()
        {
            preferences.directory.clear();
        }
    });
    ui.add_space(9.);
    ui.label(controls::title(theme, "分段"));
    settings_box(ui, theme, |ui| {
        limit_row(
            ui,
            theme,
            "单个文件上限",
            " MiB",
            &mut preferences.segment_size_mib,
            "填写正整数。任一文件的下一条记录将超过上限时，同段文件一起切换。",
        );
        divider(ui, theme);
        limit_row(
            ui,
            theme,
            "分段时长",
            " 分钟",
            &mut preferences.segment_duration_minutes,
            "填写正整数。从每段首次写入起计时，到时后同段文件一起切换。",
        );
    });
    ui.add_space(4.);
    ui.collapsing("保存说明", |ui| {
        detail_label(
            ui,
            "每次连接创建新目录，段号从 000001 开始。同段的接收 BIN、发送 BIN 和 UTF-8 日志共用段号。",
        );
        detail_label(
            ui,
            "下一条记录会使任一文件超过上限，或从本段首次写入起达到分段时长时，同段文件一起切换。",
        );
        detail_label(
            ui,
            "日志的时间、方向和转义也占字节。切换时，同段的其他文件可能仍小于上限。",
        );
        detail_label(ui, "可用空间低于 256 MiB 时停止保存并提示，已有文件保留。");
    });
    browse
}

fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    }
}

fn limit_row(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    label: &str,
    unit: &'static str,
    value: &mut u32,
    help: &str,
) {
    let width = (ui.available_width() * 0.56).clamp(84., 126.);
    setting_row(ui, theme, label, None, width, |ui| {
        let draft_id = ui.make_persistent_id("capture-limit-draft");
        let mut draft = ui
            .data(|data| data.get_temp::<String>(draft_id))
            .unwrap_or_else(|| value.to_string());
        let response = controls::field(
            ui,
            theme,
            controls::singleline(&mut draft, theme, None)
                .id_salt("capture-limit")
                .char_limit(10)
                .suffix(unit),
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
        response.on_hover_text(help);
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

fn action_button(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    label: &str,
    disabled: bool,
) -> egui::Response {
    let height = controls::field_height(ui, theme);
    ui.add_enabled(
        !disabled,
        egui::Button::new(label).min_size(egui::vec2(ui.available_width(), height)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn action_width(ui: &egui::Ui, theme: &ThemeConfig, label: &str) -> f32 {
    let text = ui.painter().layout_no_wrap(
        label.to_owned(),
        controls::body_font(theme),
        theme.text_color,
    );
    (text.size().x + 22.).max(100.)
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
        ui.add(egui::Label::new(label).wrap());
        if let Some(text) = detail {
            detail_label(ui, text);
        }
    };
    let width = ui.available_width();
    let min_label_width = if detail.is_some() {
        96.
    } else {
        ui.painter()
            .layout_no_wrap(
                label.to_owned(),
                controls::body_font(theme),
                theme.text_color,
            )
            .size()
            .x
    };
    let height = controls::field_height(ui, theme);
    ui.push_id(label, |ui| {
        if control_width > 32.
            && width - control_width - ui.spacing().item_spacing.x < min_label_width
        {
            ui.scope(label_ui);
            action(ui);
        } else {
            ui.allocate_ui_with_layout(
                egui::vec2(width, height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let label_width = width - control_width - ui.spacing().item_spacing.x;
                    let label_layout = if detail.is_some() {
                        egui::Layout::top_down(egui::Align::Min)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.allocate_ui_with_layout(
                        egui::vec2(label_width, height),
                        label_layout,
                        |ui| {
                            ui.set_width(label_width);
                            label_ui(ui);
                        },
                    );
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
        ui.allocate_space(egui::vec2(30., controls::field_height(ui, theme)));
    });
    controls::switch_in_rect(ui, theme, rect, label, value).changed()
}

fn read_theme_file(path: &Path) -> Result<String, String> {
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

fn parse_theme_file(path: &Path) -> Result<ThemeConfig, String> {
    let json = read_theme_file(path).map_err(|error| format!("读取主题失败：{error}"))?;
    parse_theme(&json)
}

fn parse_theme(json: &str) -> Result<ThemeConfig, String> {
    let theme: ThemeConfig =
        serde_json::from_str(json).map_err(|error| format!("主题格式无效：{error}"))?;
    theme.validate().map_err(str::to_owned)?;
    Ok(theme)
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
    let font = controls::body_font(theme);
    let wide = ui.available_width() >= (44. + 5. * font.size).max(128.);
    let height = controls::field_height(ui, theme) + if wide { 10. } else { 15. };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    controls::reveal_on_focus(&response);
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
            egui::Align::Min,
        )
    } else {
        (
            rect.center_top() + egui::vec2(0., 13.),
            rect.center_bottom() - egui::vec2(0., 12.),
            egui::Align::Center,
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
    let color = if active {
        theme.logo_color
    } else {
        theme.text_color
    };
    let galley = egui::WidgetText::from(
        egui::RichText::new(category.label())
            .font(font)
            .color(color),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.right() - if wide { text_pos.x } else { rect.left() } - 4.).max(0.),
        egui::TextStyle::Body,
    );
    controls::paint_centered_text(ui.painter(), text_pos, align, galley, color);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(category.label())
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_labels_details_and_hints_use_the_theme_text_color() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let mut state = GlobalState::default();
        state.theme.text_color = egui::Color32::from_rgb(31, 47, 68);
        let (tx, _) = flume::unbounded();
        let mut settings = SettingsModule {
            default_capture_path: Some(PathBuf::from("Comet/captures")),
            ..SettingsModule::new()
        };
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1040., 660.));
        for (category, labels) in [
            (
                Category::General,
                ["主题", "极简纯白", "按住 Alt 暂时隐藏内容。", "搜索设置"],
            ),
            (
                Category::Serial,
                [
                    "接收格式",
                    "追加 CRLF",
                    "以下偏好在下次启动时生效。本次会话请用工作台左侧串口设置中的「显示时间戳」开关。",
                    "HEX",
                ],
            ),
            (
                Category::Capture,
                [
                    "原始数据（BIN）",
                    "下次打开串口时生效",
                    "Comet/captures",
                    " MiB",
                ],
            ),
        ] {
            settings.category = category;
            render(&ctx, &mut settings, &state, &tx, window, Vec::new());
            let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
            for label in labels {
                let text = painted_text(&output, label);
                for section in &text.galley.job.sections {
                    let color = text.override_text_color.unwrap_or_else(|| {
                        if section.format.color == egui::Color32::PLACEHOLDER {
                            text.fallback_color
                        } else {
                            section.format.color
                        }
                    });
                    assert_eq!(color, state.theme.text_color, "{category:?}: {label}");
                }
            }
        }
    }

    #[test]
    fn search_keeps_hint_text_input_and_cursor_on_the_header_centerline() {
        for (size, font, scale, inline_search) in [
            (egui::vec2(1040., 660.), 14, 1., true),
            (egui::vec2(390., 340.), 14, 1.25, false),
            (egui::vec2(1040., 660.), 20, 1.5, true),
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
                let mut output = ctx.run_ui(input, |ui| {
                    assert!(!settings.show(ui.ctx(), &state, &tx));
                });
                output.textures_delta.clear();
                output
            };
            frame(Vec::new());
            let empty = frame(Vec::new());
            let hint = painted_text(&empty, "搜索设置").visual_bounding_rect();
            let search_box = empty
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(shape)
                        if shape.fill == state.theme.widget_bg_color
                            && shape.rect.contains(hint.center()) =>
                    {
                        Some(shape.rect)
                    }
                    _ => None,
                })
                .expect("settings search frame");
            let title = painted_text(&empty, "设置").visual_bounding_rect();
            let center = search_box.center().y;
            assert!(
                (hint.center().y - center).abs() <= 1.5,
                "{hint:?} {search_box:?}"
            );
            if inline_search {
                assert!(
                    (title.center().y - center).abs() <= 1.5,
                    "{title:?} {search_box:?}"
                );
            } else {
                assert!(
                    title.bottom() < search_box.top(),
                    "{title:?} {search_box:?}"
                );
            }
            let close_icon_x = inline_search.then_some(search_box.right() + 34.);
            for x in std::iter::once(search_box.left() + 16.).chain(close_icon_x) {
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
            // 编辑器和提示文字独立对齐物理像素，窄窗的搜索行还会单独对齐。
            let one_pixel = 1.01 / scale;
            let vertical_tolerance = if inline_search { one_pixel } else { 2. / scale };
            assert!(
                (value.center().y - hint.center().y).abs() <= vertical_tolerance,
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
        let (tx, changes) = flume::unbounded();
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
            "启动时显示时间戳",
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
        let timestamp = painted_text(&output, "启动时显示时间戳")
            .visual_bounding_rect()
            .center();
        for pressed in [true, false] {
            render(
                &ctx,
                &mut settings,
                &state,
                &tx,
                window,
                vec![
                    egui::Event::PointerMoved(timestamp),
                    egui::Event::PointerButton {
                        pos: timestamp,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(matches!(
            changes.try_recv(),
            Ok(AppEvent::UpdateSerialPreferences(preferences))
                if preferences == (crate::core::config::SerialPreferences {
                    show_timestamp: true,
                    ..state.serial_preferences
                })
        ));
        assert!(changes.is_empty());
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
                    Category::Capture => "原始数据（BIN）",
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
        let toggle = text_positions(&output, "原始数据（BIN）")[0];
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
    fn settings_navigation_scrolls_without_painting_a_scrollbar() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let (tx, _rx) = flume::unbounded();
        let state = GlobalState {
            theme: ThemeConfig {
                body_font_size: 18,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut settings = SettingsModule::default();
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(352., 220.));
        let sidebar_width = ((window.width() - 50.) * 0.24).clamp(76., 190.);
        let edge = 25. + sidebar_width - (sidebar_width * 0.075).clamp(4., 14.);
        let pointer = egui::Event::PointerMoved(egui::pos2(edge - 2., 120.));
        let mut draw = |events| {
            let frame = render(&ctx, &mut settings, &state, &tx, window, events);
            assert!(!frame.shapes.iter().any(|item| matches!(
                &item.shape,
                egui::Shape::Rect(rect) if rect.fill.a() > 0
                    && rect.rect.height() >= 12.
                    && rect.rect.left() >= edge - 6.
                    && (rect.rect.right() - edge).abs() < 1.
            )));
            frame
        };
        draw(vec![]);
        for _ in 0..16 {
            draw(vec![pointer.clone()]);
        }
        assert!(text_positions(&draw(vec![]), "自动保存").is_empty());
        draw(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -1000.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(text_positions(&draw(vec![]), "自动保存").len(), 1);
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
        let pointer = text_positions(&output, "原始数据（BIN）")[0];
        let end_note = "可用空间低于 256 MiB 时停止保存并提示，已有文件保留。";
        assert!(text_positions(&output, end_note).is_empty());
        let wheel = |delta| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., delta),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        let mut directory_seen = false;
        for _ in 0..14 {
            let output = render(
                &ctx,
                &mut settings,
                &state,
                &tx,
                window,
                vec![egui::Event::PointerMoved(pointer), wheel(-35.)],
            );
            directory_seen |= !text_positions(&output, "保存目录").is_empty();
        }
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        assert!(directory_seen);
        assert!(text_positions(&output, end_note).is_empty());
        let help = text_positions(&output, "保存说明")[0];
        for pressed in [true, false] {
            render(
                &ctx,
                &mut settings,
                &state,
                &tx,
                window,
                vec![
                    egui::Event::PointerMoved(help),
                    egui::Event::PointerButton {
                        pos: help,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let mut help_seen = false;
        for _ in 0..12 {
            let output = render(&ctx, &mut settings, &state, &tx, window, vec![wheel(-100.)]);
            help_seen |= !text_positions(&output, end_note).is_empty();
        }
        assert!(help_seen);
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
        let mut output = ctx.run_ui(input, |ui| {
            controls::apply_theme(ui, &state.theme);
            assert!(!settings.show(ui.ctx(), state, tx));
        });
        output.textures_delta.clear();
        output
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
        settings.pending = Some(PendingSelection {
            kind: Picker::Theme,
            receiver: file_rx,
        });
        file_tx
            .send(
                parse_theme(include_str!("../../strawberry_theme.json"))
                    .map(|theme| Some(Selection::Theme(theme))),
            )
            .unwrap();

        settings.poll_selection(&GlobalState::default(), &app_tx);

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
        assert!(settings.pending.is_none());
    }

    #[test]
    fn cancelled_invalid_and_late_selections_preserve_settings() {
        let (app_tx, app_rx) = flume::unbounded();
        let mut settings = SettingsModule::new();
        let mut state = GlobalState::default();
        for kind in [Picker::Theme, Picker::Directory] {
            let (tx, receiver) = flume::bounded(1);
            settings.pending = Some(PendingSelection { kind, receiver });
            tx.send(Ok(None)).unwrap();
            settings.poll_selection(&state, &app_tx);
            assert!(settings.pending.is_none());
            assert!(app_rx.is_empty());
        }
        let (tx, receiver) = flume::bounded(1);
        settings.pending = Some(PendingSelection {
            kind: Picker::Theme,
            receiver,
        });
        tx.send(parse_theme("{").map(|theme| Some(Selection::Theme(theme))))
            .unwrap();
        settings.poll_selection(&state, &app_tx);
        assert!(matches!(
            app_rx.try_recv(),
            Ok(AppEvent::ToastRequest { is_error: true, .. })
        ));
        assert!(app_rx.is_empty());

        let (tx, receiver) = flume::bounded(1);
        settings.pending = Some(PendingSelection {
            kind: Picker::Directory,
            receiver,
        });
        settings.close();
        assert!(tx
            .send(Ok(Some(Selection::Directory("late".into()))))
            .is_err());
        settings.poll_selection(&state, &app_tx);
        assert!(app_rx.is_empty());

        let (tx, receiver) = flume::bounded(1);
        settings.pending = Some(PendingSelection {
            kind: Picker::Directory,
            receiver,
        });
        state.capture_preferences.readable = true;
        tx.send(Ok(Some(Selection::Directory("chosen folder".into()))))
            .unwrap();
        settings.poll_selection(&state, &app_tx);
        assert!(
            matches!(app_rx.try_recv(), Ok(AppEvent::UpdateCapturePreferences(prefs))
            if prefs.directory == "chosen folder" && prefs.readable)
        );
    }

    #[test]
    fn default_folder_hint_keeps_the_portable_capture_setting_empty() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let state = GlobalState::default();
        let (tx, rx) = flume::unbounded();
        let mut settings = SettingsModule {
            category: Category::Capture,
            ..Default::default()
        };
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 650.));
        render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let resolved = CapturePreferences::default_directory().unwrap();
        assert!(resolved.is_absolute() && resolved.ends_with("captures"));
        assert!(!text_positions(&output, &display_path(&resolved)).is_empty());
        assert!(state.capture_preferences.directory.is_empty());
        assert!(rx.is_empty());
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
