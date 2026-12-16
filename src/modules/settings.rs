use crate::components::{controls, icons::Icon};
use crate::core::config::{CapturePreferences, DisplayMode, DEFAULT_CAPTURE_DIRECTORY};
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui::{self, AtomExt as _};
use std::io::Read;
use std::path::{Path, PathBuf};

mod picker;
use picker::Picker;

const CONTENT_WIDTH: f32 = 560.;
const SIDEBAR_INSET: f32 = 16.;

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

    fn matches(self, query: &str, theme_name: &str) -> bool {
        let labels: &[&str] = match self {
            Self::General => &[
                "外观",
                "主题",
                "选择主题文件",
                "载入主题",
                "JSON",
                theme_name,
                "窗口行为",
                "拖动时全透明",
                "Alt",
                "默认设置",
                "恢复默认设置",
                "重置",
            ],
            Self::Serial => &[
                "串口",
                "接收格式",
                "发送格式",
                "时间戳",
                "自动滚动",
                "CRLF",
                "ASCII",
                "UTF-8",
                "HEX",
            ],
            Self::Capture => &[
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
                DEFAULT_CAPTURE_DIRECTORY,
            ],
        };
        self.label().contains(query)
            || labels
                .iter()
                .any(|label| label.to_lowercase().contains(query))
    }
}

#[derive(Default)]
pub struct SettingsModule {
    pending: Option<PendingSelection>,
    owner: Option<isize>,
    default_capture_path: Option<PathBuf>,
    category: Category,
    query: String,
    search_open: bool,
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
            (window.x - 2. * margin_x).clamp(0., 832.),
            (window.y - 2. * margin_y).clamp(0., 600.),
        );
        let mut modal = controls::modal(egui::Id::unique("settings-modal"), theme);
        modal.frame = modal
            .frame
            .map(|frame| frame.inner_margin(0).fill(theme.bg_color.to_opaque()));
        let result = modal.show(ctx, |ui| {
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
        let sidebar_width = sidebar_width(rect.width());
        let sidebar = egui::Rect::from_min_size(rect.min, egui::vec2(sidebar_width, rect.height()));
        let content = egui::Rect::from_min_max(egui::pos2(sidebar.right(), rect.top()), rect.max);
        let header_height =
            (controls::field_height(ui, theme) + 16.).max(theme.title_bar_height as f32);
        let header =
            egui::Rect::from_min_size(content.min, egui::vec2(content.width(), header_height));
        ui.painter().rect_filled(
            header,
            egui::CornerRadius {
                ne: theme.panel_radius(),
                ..Default::default()
            },
            theme.title_bg_color.to_opaque(),
        );
        self.show_sidebar(ui, theme, sidebar, header_height);
        ui.painter()
            .hline(rect.x_range(), header.bottom(), controls::line(theme));
        header_title(
            ui,
            theme,
            header.shrink2(egui::vec2(40., 0.)),
            self.category.label(),
        );
        let close = header_button(
            ui,
            theme,
            header.right_center() - egui::vec2(25., 0.),
            Icon::Close,
            "关闭设置",
            None,
        );
        let inset = (content.width() * 0.04).clamp(4., 24.);
        let body_width = (content.width() - 2. * inset)
            .clamp(0., CONTENT_WIDTH + 2. * f32::from(controls::SCROLL_INSET));
        let top = header.bottom() + (content.height() * 0.035).clamp(6., 20.);
        let body = egui::Rect::from_min_size(
            egui::pos2(content.center().x - body_width / 2., top),
            egui::vec2(body_width, (content.bottom() - top - 10.).max(0.)),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("settings-body")
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.shrink_clip_rect(body);
                self.body(ui, theme, state, tx);
            },
        );
        close
    }

    fn show_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        theme: &ThemeConfig,
        sidebar: egui::Rect,
        header_height: f32,
    ) {
        ui.painter().rect_filled(
            sidebar,
            egui::CornerRadius {
                nw: theme.panel_radius(),
                sw: theme.panel_radius(),
                ne: 0,
                se: 0,
            },
            theme.title_bg_color.to_opaque(),
        );
        ui.painter()
            .vline(sidebar.right(), sidebar.y_range(), controls::line(theme));

        let header =
            egui::Rect::from_min_size(sidebar.min, egui::vec2(sidebar.width(), header_height));
        let toggle_search = header_button(
            ui,
            theme,
            header.left_center() + egui::vec2(25., 0.),
            Icon::Search,
            "搜索设置 (Ctrl+F)",
            Some(self.search_open),
        );
        let shortcut = ui.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::F));
        let dismiss_search = self.search_open
            && (toggle_search
                || ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                }));
        let focus_search = !dismiss_search && (toggle_search || shortcut);
        if dismiss_search {
            self.search_open = false;
            self.query.clear();
        } else if focus_search {
            self.search_open = true;
        }
        let mut title = header.shrink2(egui::vec2(8., 0.));
        title.min.x += 31.;
        if header.width() >= 2. * (39. + settings_title_font(theme).size) {
            title.max.x -= 31.;
        }
        header_title(ui, theme, title, "设置");

        let mut navigation = sidebar.shrink2(egui::vec2(sidebar_inset(sidebar.width()), 6.));
        navigation.min.y = header.bottom() + (sidebar.height() * 0.04).clamp(8., 24.);
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("settings-navigation")
                .max_rect(navigation)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.shrink_clip_rect(navigation);
                ui.spacing_mut().item_spacing.y = if sidebar.height() < 300. { 6. } else { 12. };
                if self.search_open {
                    let response = self.search(ui, theme);
                    if focus_search {
                        response.request_focus();
                    }
                }

                let query = self.query.trim().to_lowercase();
                let mut categories = Category::ALL
                    .into_iter()
                    .filter(|category| category.matches(&query, &theme.name))
                    .peekable();
                controls::barless_scroll_area(egui::ScrollArea::vertical())
                    .id_salt(("settings-categories", !query.is_empty()))
                    .content_margin(egui::Margin::ZERO)
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if categories.peek().is_none() {
                            ui.add_space(6.);
                            ui.label(controls::secondary(theme, "未找到匹配的设置"));
                        }
                        for category in categories {
                            if sidebar_item(ui, theme, category, self.category == category) {
                                self.category = category;
                                self.query.clear();
                                self.search_open = false;
                            }
                        }
                    });
            },
        );
    }

    fn search(&mut self, ui: &mut egui::Ui, theme: &ThemeConfig) -> egui::Response {
        let edit = controls::singleline(&mut self.query, theme, Some("搜索设置"))
            .id_salt("settings-search");
        let edit = if ui.available_width() >= 44. + 4. * theme.body_font_size as f32 {
            let icon_color = controls::muted(theme);
            let prefix = egui::Atom::paint(egui::Vec2::splat(15.), move |ui, args| {
                Icon::Search.paint(ui.painter(), args.rect.center(), 15., icon_color);
            })
            .atom_align(egui::Align2::LEFT_CENTER);
            ui.spacing_mut().icon_spacing = 5.;
            edit.prefix(prefix)
        } else {
            edit
        };
        controls::field(ui, theme, edit)
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        theme: &ThemeConfig,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
    ) {
        controls::scroll_area(egui::ScrollArea::vertical())
            .id_salt(("settings-content", self.category))
            .min_scrolled_height(0.)
            .max_height(ui.available_height().max(0.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(
                    10.,
                    if ui.available_width() < 260. {
                        12.
                    } else {
                        20.
                    },
                );
                match self.category {
                    Category::General => self.general_settings(ui, theme, state, tx),
                    Category::Serial => serial_settings(ui, theme, state, tx),
                    Category::Capture => {
                        let mut preferences = state.capture_preferences.clone();
                        let default_path = self.default_capture_path.get_or_insert_with(|| {
                            CapturePreferences::default_directory().unwrap_or_default()
                        });
                        if capture_settings(
                            ui,
                            theme,
                            &mut preferences,
                            default_path,
                            self.pending.is_some(),
                        ) {
                            let folder = if preferences.uses_default_directory() {
                                Some(default_path.clone())
                                    .filter(|path| !path.as_os_str().is_empty())
                            } else {
                                crate::core::explicit_path(&preferences.directory).ok()
                            };
                            self.browse(ui.ctx(), Picker::Directory, folder);
                        }
                        if preferences != state.capture_preferences {
                            let _ = tx.try_send(AppEvent::UpdateCapturePreferences(preferences));
                        }
                    }
                }
            });
    }

    fn general_settings(
        &mut self,
        ui: &mut egui::Ui,
        theme: &ThemeConfig,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
    ) {
        let waiting = self.pending.is_some();
        let theme_pending = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.kind == Picker::Theme);
        let theme_action = "选择主题文件…";
        let button_width = action_width(ui, theme, theme_action);
        settings_box(ui, theme, Icon::Edit, "外观", |ui, _| {
            setting_row(ui, theme, "主题", Some(&theme.name), button_width, |ui| {
                let label = if theme_pending {
                    "正在导入…"
                } else {
                    theme_action
                };
                if action_button(ui, theme, label, waiting)
                    .on_hover_text("选择 JSON 主题文件，也可以把文件拖入设置窗口")
                    .clicked()
                {
                    self.browse(ui.ctx(), Picker::Theme, None);
                }
            });
        });
        settings_box(ui, theme, Icon::Sliders, "窗口行为", |ui, _| {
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
            divider(ui, theme);
            setting_row(
                ui,
                theme,
                "恢复默认设置",
                Some("恢复默认主题与窗口设置。"),
                button_width,
                |ui| {
                    if action_button(ui, theme, "恢复默认", waiting).clicked() {
                        Self::restore_defaults(tx);
                    }
                },
            );
        });
        ui.label(controls::secondary(
            theme,
            "界面使用 HarmonyOS Sans SC 字体。",
        ));
    }
}

fn serial_settings(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    state: &GlobalState,
    tx: &flume::Sender<AppEvent>,
) {
    let mut preferences = state.serial_preferences;
    settings_box(ui, theme, Icon::Wave, "数据格式", |ui, _| {
        setting_row(
            ui,
            theme,
            "接收格式",
            None,
            controls::FORMAT_WIDTH,
            |ui| {
                format_choice(ui, theme, &mut preferences.receive_format);
            },
        );
        divider(ui, theme);
        setting_row(
            ui,
            theme,
            "发送格式",
            None,
            controls::FORMAT_WIDTH,
            |ui| {
                format_choice(ui, theme, &mut preferences.send_format);
            },
        );
    });
    settings_box(ui, theme, Icon::Sliders, "收发选项", |ui, _| {
        switch_row(
            ui,
            theme,
            "启动时显示时间戳",
            None,
            &mut preferences.show_timestamp,
        );
        divider(ui, theme);
        switch_row(ui, theme, "自动滚动", None, &mut preferences.auto_scroll);
        divider(ui, theme);
        switch_row(ui, theme, "追加 CRLF", None, &mut preferences.append_crlf);
    });
    if preferences != state.serial_preferences {
        let _ = tx.try_send(AppEvent::UpdateSerialPreferences(preferences));
    }
}

fn sidebar_width(width: f32) -> f32 {
    (width * 0.25).clamp(106., 208.).min(width * 0.42)
}

fn sidebar_inset(width: f32) -> f32 {
    (width * 0.08).min(SIDEBAR_INSET)
}

fn settings_title_font(theme: &ThemeConfig) -> egui::FontId {
    egui::FontId::proportional(theme.body_font_size as f32 + 2.)
}

fn header_title(ui: &egui::Ui, theme: &ThemeConfig, rect: egui::Rect, title: &str) {
    let text = egui::RichText::new(title)
        .font(settings_title_font(theme))
        .color(theme.text_color);
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        rect.width().max(0.),
        egui::TextStyle::Body,
    );
    controls::paint_centered_text(
        ui.painter(),
        rect.center(),
        egui::Align::Center,
        galley,
        theme.text_color,
    );
}

fn header_button(
    ui: &egui::Ui,
    theme: &ThemeConfig,
    center: egui::Pos2,
    glyph: Icon,
    hint: &str,
    selected: Option<bool>,
) -> bool {
    let rect =
        egui::Rect::from_center_size(center, egui::Vec2::splat(controls::field_height(ui, theme)));
    controls::tool_at(ui, theme, rect, glyph, hint, selected).clicked()
}

fn settings_box(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    icon: Icon,
    title: &str,
    contents: impl FnOnce(&mut egui::Ui, egui::Id),
) {
    let inset = if ui.available_width() < 260. { 9 } else { 17 };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 6.;
        let heading = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            let text = egui::RichText::new(title)
                .font(egui::FontId::proportional(theme.body_font_size as f32 + 1.))
                .color(theme.text_color);
            controls::icon_label(
                ui,
                icon,
                16.,
                theme.logo_color,
                text,
                egui::TextWrapMode::Truncate,
            )
        });
        egui::Frame::NONE
            .fill(theme.title_bg_color.to_opaque())
            .stroke(controls::line(theme))
            .corner_radius(theme.panel_radius())
            .inner_margin(egui::Margin::symmetric(inset, 0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.;
                contents(ui, heading.inner.id);
            });
    });
}

fn divider(ui: &mut egui::Ui, theme: &ThemeConfig) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.), egui::Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, controls::line(theme));
}

fn capture_settings(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    preferences: &mut CapturePreferences,
    default_path: &Path,
    waiting: bool,
) -> bool {
    settings_box(ui, theme, Icon::Copy, "保存内容", |ui, _| {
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
    let default_path = if default_path.as_os_str().is_empty() {
        format!("程序目录下的 {DEFAULT_CAPTURE_DIRECTORY}")
    } else {
        display_path(default_path)
    };
    let mut browse = false;
    settings_box(ui, theme, Icon::Edit, "保存目录", |ui, label_id| {
        ui.add_space(14.);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.y = 10.;
            let width = ui.available_width();
            let button_width = action_width(ui, theme, "浏览…");
            let field_width = if width >= button_width + 180. {
                width - button_width - ui.spacing().item_spacing.x
            } else {
                width
            };
            ui.allocate_ui_with_layout(
                egui::vec2(field_width, controls::field_height(ui, theme)),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    controls::field(
                        ui,
                        theme,
                        controls::singleline(
                            &mut preferences.directory,
                            theme,
                            Some(&default_path),
                        )
                        .id_salt("capture-directory"),
                    )
                    .labelled_by(label_id)
                    .on_hover_ui(|ui| {
                        if preferences.uses_default_directory() {
                            ui.label(&default_path);
                        } else {
                            ui.label(&preferences.directory);
                        }
                        ui.label(controls::secondary(theme, "相对路径以程序目录为起点。"));
                    });
                },
            );
            browse = ui
                .add_enabled(
                    !waiting,
                    egui::Button::new("浏览…")
                        .min_size(egui::vec2(button_width, controls::field_height(ui, theme))),
                )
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
        ui.add_space(14.);
    });
    settings_box(ui, theme, Icon::Clock, "分段", |ui, _| {
        limit_row(
            ui,
            theme,
            "单个文件上限",
            " MiB",
            &mut preferences.segment_size_mib,
        );
        divider(ui, theme);
        limit_row(
            ui,
            theme,
            "分段时长",
            " 分钟",
            &mut preferences.segment_duration_minutes,
        );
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
        response.on_hover_text("填写正整数。");
    });
}

fn format_choice(ui: &mut egui::Ui, theme: &ThemeConfig, format: &mut DisplayMode) {
    let selected = match format {
        DisplayMode::Ascii => 0,
        DisplayMode::Hex => 1,
    };
    if let Some(index) = controls::segments(
        ui,
        theme,
        ["UTF-8", "HEX"],
        Some(selected),
        controls::FORMAT_WIDTH,
    ) {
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
    (text.size().x + 24.).max(controls::FORMAT_WIDTH)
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
        ui.spacing_mut().item_spacing.y = 7.;
        ui.add(egui::Label::new(label).wrap());
        if let Some(text) = detail {
            ui.add(egui::Label::new(controls::secondary(theme, text)).wrap());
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
        let padding = if width < 240. {
            8.
        } else if detail.is_some() {
            17.
        } else {
            14.
        };
        ui.add_space(padding);
        if control_width > controls::SWITCH_WIDTH
            && width - control_width - ui.spacing().item_spacing.x < min_label_width
        {
            ui.scope(label_ui);
            ui.add_space(6.);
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
        ui.add_space(padding);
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
    let rect = setting_row(ui, theme, label, detail, controls::SWITCH_WIDTH, |ui| {
        ui.allocate_space(egui::vec2(
            controls::SWITCH_WIDTH,
            controls::field_height(ui, theme),
        ));
    });
    let response = controls::switch_in_rect(ui, theme, rect, label, value);
    controls::reveal_on_focus(&response);
    response.changed()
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

fn sidebar_item(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    category: Category,
    selected: bool,
) -> bool {
    let font = settings_title_font(theme);
    let wide = ui.available_width() >= 44. + 5. * font.size;
    let height = controls::field_height(ui, theme);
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
    let fill = if selected {
        theme.logo_color.gamma_multiply(0.11)
    } else if response.hovered() {
        theme.widget_bg_color
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, radius, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1., theme.logo_color),
            egui::StrokeKind::Inside,
        );
    }
    let color = if selected {
        theme.logo_color
    } else {
        theme.text_color
    };
    let (text_pos, align) = if wide {
        (rect.left_center() + egui::vec2(34., 0.), egui::Align::Min)
    } else {
        (rect.center(), egui::Align::Center)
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
    let center_y = controls::paint_centered_text(ui.painter(), text_pos, align, galley, color);
    if wide {
        category.icon().paint_for_label(
            ui.painter(),
            egui::pos2(rect.left() + 17., center_y),
            17.,
            color,
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(category.label())
        .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_distinguish_headings_labels_and_secondary_text() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let mut state = GlobalState::default();
        state.theme.text_color = egui::Color32::from_rgb(31, 47, 68);
        let (tx, _) = flume::unbounded();
        let mut settings = SettingsModule::new();
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1040., 660.));
        for (category, heading, label) in [
            (Category::General, "窗口行为", "拖动时全透明"),
            (Category::Serial, "数据格式", "接收格式"),
            (Category::Capture, "保存内容", "原始数据（BIN）"),
        ] {
            settings.category = category;
            render(&ctx, &mut settings, &state, &tx, window, Vec::new());
            let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
            let font = |label| {
                painted_text(&output, label).galley.job.sections[0]
                    .format
                    .font_id
                    .clone()
            };
            let size = |label| font(label).size;
            let body = controls::body_font(&state.theme);
            assert_eq!(font("设置"), settings_title_font(&state.theme));
            assert_eq!(font(label), body);
            assert_eq!(font(heading).family, body.family);
            for tab in Category::ALL {
                assert_eq!(font(tab.label()), font("设置"));
            }
            assert!(size("设置") > size(heading));
            assert!(size(heading) > size(label));
            let row = painted_text(&output, label).visual_bounding_rect();
            let card = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(shape)
                        if shape.fill == state.theme.title_bg_color.to_opaque()
                            && shape.rect.contains_rect(row) =>
                    {
                        Some(shape.rect)
                    }
                    _ => None,
                })
                .expect("settings card");
            assert!(
                painted_text(&output, heading)
                    .visual_bounding_rect()
                    .bottom()
                    < card.top()
            );
            let color = |label| {
                let text = painted_text(&output, label);
                let color = text.galley.job.sections[0].format.color;
                text.override_text_color
                    .unwrap_or(if color == egui::Color32::PLACEHOLDER {
                        text.fallback_color
                    } else {
                        color
                    })
            };
            assert_eq!(color(heading), state.theme.text_color);
            assert_eq!(color(label), state.theme.text_color);
            if category == Category::General {
                for detail in [
                    "极简纯白",
                    "按住 Alt 暂时隐藏内容。",
                    "恢复默认主题与窗口设置。",
                ] {
                    assert!(size(detail) < size(label));
                    assert_eq!(color(detail), controls::muted(&state.theme));
                }
            }
        }
    }

    #[test]
    fn top_left_search_opens_in_the_sidebar_and_keeps_text_centered() {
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
                let mut output = ctx.run_ui(input, |ui| {
                    assert!(!settings.show(ui.ctx(), &state, &tx));
                });
                output.textures_delta.clear();
                output
            };
            let key = |key, modifiers| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            frame(Vec::new());
            let closed = frame(Vec::new());
            assert!(text_positions(&closed, "搜索设置").is_empty());
            let sidebar = closed
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(shape)
                        if shape.fill == state.theme.title_bg_color
                            && shape.rect.height() > shape.rect.width() =>
                    {
                        Some(shape.rect)
                    }
                    _ => None,
                })
                .expect("settings sidebar");
            let title = painted_text(&closed, "设置").visual_bounding_rect();
            let search_button = egui::pos2(sidebar.left() + 23., title.center().y);
            for pressed in [true, false] {
                frame(vec![
                    egui::Event::PointerMoved(search_button),
                    egui::Event::PointerButton {
                        pos: search_button,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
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
            let center = search_box.center().y;
            assert!(
                (hint.center().y - center).abs() <= 1.5,
                "{hint:?} {search_box:?}"
            );
            assert!(
                title.bottom() < search_box.top(),
                "{title:?} {search_box:?}"
            );
            assert!(sidebar.contains_rect(search_box));
            let selected = empty
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(shape)
                        if shape.fill == state.theme.logo_color.gamma_multiply(0.11) =>
                    {
                        Some(shape.rect)
                    }
                    _ => None,
                })
                .expect("selected category");
            assert!((selected.height() - search_box.height()).abs() < 1.);
            assert!((selected.width() - search_box.width()).abs() < 1.);
            let category = painted_text(&empty, "窗口行为").visual_bounding_rect();
            assert!(category.left() > sidebar.right());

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
            // 编辑器和提示文字各自对齐到物理像素。
            let one_pixel = 1.01 / scale;
            assert!(
                (value.center().y - hint.center().y).abs() <= 2. / scale,
                "{value:?} {hint:?}"
            );
            assert!(
                (value.left() - hint.left()).abs() <= one_pixel,
                "{value:?} {hint:?}"
            );

            let selected = frame(vec![key(egui::Key::A, egui::Modifiers::COMMAND)]);
            let row = &painted_text(&selected, "搜索设置").galley.rows[0];
            assert!(row
                .visuals
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color == ctx.global_style().visuals.selection.bg_fill));
            frame(vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
            assert!(text_positions(&frame(Vec::new()), "搜索设置").is_empty());
            frame(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
            assert!(!text_positions(&frame(Vec::new()), "搜索设置").is_empty());
            assert!(settings.query.is_empty());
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
    fn choosing_a_sidebar_result_opens_its_page_and_preserves_clickable_settings() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let state = GlobalState::default();
        let (tx, rx) = flume::unbounded();
        let mut settings = SettingsModule {
            search_open: true,
            query: "原始收发字节".to_owned(),
            ..Default::default()
        };
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 650.));
        render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        let output = render(&ctx, &mut settings, &state, &tx, window, Vec::new());
        assert!(text_positions(&output, "原始数据（BIN）").is_empty());
        assert!(text_positions(&output, Category::Serial.label()).is_empty());
        assert!(!text_positions(&output, "主题").is_empty());
        let click = |settings: &mut SettingsModule, position| {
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
            render(&ctx, settings, &state, &tx, window, events(true));
            render(&ctx, settings, &state, &tx, window, events(false))
        };
        let result = text_positions(&output, Category::Capture.label())[0];
        let selected = click(&mut settings, result);
        let toggle = text_positions(&selected, "原始数据（BIN）")[0];
        click(&mut settings, toggle);
        assert!(matches!(
            rx.try_recv().unwrap(),
            AppEvent::UpdateCapturePreferences(preferences) if preferences.raw
        ));
        assert_eq!(settings.category, Category::Capture);
        assert!(!settings.search_open);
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
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(352., 184.));
        let width = sidebar_width(window.width() - 50.);
        let edge = 25. + width - sidebar_inset(width);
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
    fn narrow_capture_page_scrolls_to_the_directory_and_segment_limits() {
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
        assert!(text_positions(&output, "分段时长").is_empty());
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
        assert!(!text_positions(&output, "分段时长").is_empty());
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
        assert!(resolved.is_absolute() && resolved.ends_with("data"));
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
        assert!(Category::Serial.matches("滚动", ""));
        assert!(Category::General.matches("alt", ""));
        assert!(Category::General.matches("草莓", "草莓奶白"));
        assert!(!Category::General.matches("串口", ""));
        assert!(Category::Capture.matches("保存目录", ""));
        assert!(Category::Capture.matches("data", ""));
    }
}
