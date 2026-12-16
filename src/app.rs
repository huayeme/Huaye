use crate::components::{
    controls,
    decorations::{caption_button_rect, WindowButton},
    icons::Icon,
    three_panel::ThreePanelLayout,
};
use crate::core::config::{AppConfig, ConfigFile};
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::*;
use crate::modules::{
    settings::SettingsModule,
    terminal::{Terminal, TITLE_COMPACT_WIDTH},
};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use sysinfo::{Pid, System};

mod config_save;
use config_save::{ConfigSaver, ExitSaveError};

pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
    pub expire_time: Option<f64>,
}

pub struct MyApp {
    terminal: Terminal,
    terminal_layout: ThreePanelLayout,
    settings: SettingsModule,
    settings_open: bool,

    event_tx: flume::Sender<AppEvent>,
    event_rx: flume::Receiver<AppEvent>,
    state: GlobalState,

    cpu_usage: f32,
    mem_usage: u64,

    init_frames: u8,
    startup_frame_count: u8,
    last_theme: ThemeConfig,
    is_dragging_window: bool,
    config_saver: ConfigSaver,
    config_file: Option<Arc<ConfigFile>>,
    config_load_error: Option<String>,
    sysinfo_handle: Option<std::thread::JoinHandle<()>>,
    sysinfo_attempted: bool,
    toasts: Vec<ToastMessage>,
    window_min_size: Option<egui::Vec2>,
    window_min_x_toast_shown: bool,
    window_min_y_toast_shown: bool,
    ignore_min_size_toast_frames: u8,
    sysinfo_stop: Arc<AtomicBool>,
}

impl MyApp {
    pub fn new(event_rx: flume::Receiver<AppEvent>) -> Self {
        let (config, config_file, config_error) = match ConfigFile::open() {
            Ok((config, file)) => (config, Some(Arc::new(file)), None),
            Err(error) => (AppConfig::default(), None, Some(error)),
        };

        let state = GlobalState {
            theme: config.theme.clone(),
            drag_transparent_enabled: config.drag_transparent_enabled,
            serial_preferences: config.serial_preferences,
            capture_preferences: config.capture_preferences,
            ..Default::default()
        };

        // 获取已初始化的全局事件发送器 (在 logger::init() 中设置)
        let event_tx = crate::core::events::GLOBAL_EVENT_TX
            .get()
            .expect("GLOBAL_EVENT_TX not initialized")
            .clone();

        if let Some(error) = &config_error {
            tracing::warn!("{error}");
            let _ = event_tx.try_send(AppEvent::ToastRequest {
                text: format!("{error}。本次运行不会覆盖原配置。"),
                is_error: true,
            });
        }
        let sysinfo_stop = Arc::new(AtomicBool::new(false));
        let mut terminal = Terminal::new(state.serial_preferences);
        terminal.set_capture_preferences(state.capture_preferences.clone());

        Self {
            terminal,
            terminal_layout: ThreePanelLayout::default(),
            settings: SettingsModule::new(),
            settings_open: false,

            event_tx,
            event_rx,

            last_theme: ThemeConfig {
                name: String::new(),
                ..ThemeConfig::default()
            },
            state,

            cpu_usage: 0.0,
            mem_usage: 0,

            init_frames: 0,
            startup_frame_count: 0,
            is_dragging_window: false,
            config_saver: ConfigSaver::default(),
            config_file,
            config_load_error: config_error,
            sysinfo_handle: None,
            sysinfo_attempted: false,
            toasts: Vec::new(),
            window_min_size: None,
            window_min_x_toast_shown: false,
            window_min_y_toast_shown: false,
            ignore_min_size_toast_frames: 10,
            sysinfo_stop,
        }
    }

    pub fn add_toast(
        toasts: &mut Vec<ToastMessage>,
        text: String,
        is_error: bool,
        current_time: f64,
    ) {
        // 去重：相同文本的 toast 刷新过期时间而不是重复添加
        if let Some(existing) = toasts.iter_mut().find(|t| t.text == text) {
            existing.expire_time = Some(current_time + 3.0);
            return;
        }
        // 上限 5 条，满了移除最早的
        if toasts.len() >= 5 {
            toasts.remove(0);
        }
        toasts.push(ToastMessage {
            text,
            is_error,
            expire_time: Some(current_time + 3.0),
        });
    }

    pub fn show_toast(&mut self, text: String, is_error: bool, current_time: f64) {
        Self::add_toast(&mut self.toasts, text, is_error, current_time);
    }

    fn handle_event(&mut self, event: AppEvent, current_time: f64) {
        match event {
            AppEvent::LogMessage(msg) => {
                tracing::debug!("收到异步消息: {}", msg);
            }
            AppEvent::UpdateTheme(new_theme) => {
                let old_name = self.state.theme.name.clone();
                self.state.theme = new_theme;
                self.mark_config_dirty();
                tracing::info!(
                    target: "config",
                    action = "theme_changed",
                    old_theme = %old_name,
                    new_theme = %self.state.theme.name,
                    bg_opacity = self.state.theme.bg_opacity,
                    corner_radius = self.state.theme.ui_rounding,
                );
            }
            AppEvent::UpdateDragTransparent(enabled) => {
                self.state.drag_transparent_enabled = enabled;
                self.mark_config_dirty();
                tracing::debug!(action = "drag_transparent_changed", enabled = enabled,);
            }
            AppEvent::UpdateSerialPreferences(preferences) => {
                self.state.serial_preferences = preferences;
                self.mark_config_dirty();
            }
            AppEvent::UpdateCapturePreferences(preferences) => {
                self.terminal.set_capture_preferences(preferences.clone());
                self.state.capture_preferences = preferences;
                self.mark_config_dirty();
            }
            AppEvent::ToastRequest { text, is_error } => {
                tracing::debug!(
                    action = "toast_request",
                    is_error = is_error,
                    message = %text,
                );
                self.show_toast(text, is_error, current_time);
            }
            AppEvent::FatalError(msg) => {
                tracing::error!(
                    action = "fatal_error",
                    message = %msg,
                );
                self.show_toast(format!("致命错误: {}", msg), true, current_time);
            }
            AppEvent::SysInfoUpdate {
                cpu_usage,
                mem_usage,
            } => {
                self.cpu_usage = cpu_usage;
                self.mem_usage = mem_usage;
            }
            AppEvent::DataReady => {}
        }
    }

    fn mark_config_dirty(&mut self) {
        if self.config_file.is_some() {
            self.config_saver.mark_dirty(Instant::now());
        }
    }
}

fn config_snapshot(state: &GlobalState) -> AppConfig {
    AppConfig {
        theme: state.theme.clone(),
        drag_transparent_enabled: state.drag_transparent_enabled,
        serial_preferences: state.serial_preferences,
        capture_preferences: state.capture_preferences.clone(),
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn fade_floating_layers(ctx: &egui::Context, opacity: f32) {
    if opacity >= 1. {
        return;
    }
    // Floating Areas have their own painters. The main layer already fades its content
    // and draws the window outline separately.
    let layers = ctx.memory(|memory| memory.areas().visible_layer_ids());
    ctx.graphics_mut(|graphics| {
        for layer in layers
            .into_iter()
            .filter(|id| id.order > egui::Order::Background)
        {
            if let Some(paint) = graphics.get_mut(layer) {
                for index in 0..paint.next_idx().0 {
                    let index = egui::layers::ShapeIdx(index);
                    if opacity == 0. {
                        paint.reset_shape(index);
                    } else {
                        paint.mutate_shape(index, |clipped| {
                            eframe::epaint::shape_transform::adjust_colors(
                                &mut clipped.shape,
                                move |color| {
                                    if *color != egui::Color32::PLACEHOLDER {
                                        *color = color.gamma_multiply(opacity);
                                    }
                                },
                            );
                        });
                    }
                }
            }
        }
    });
}

fn minimum_window_size(work_area: egui::Vec2) -> egui::Vec2 {
    (egui::vec2(MIN_VISUAL_WIDTH, MIN_VISUAL_HEIGHT) + egui::Vec2::splat(2. * SHADOW_MARGIN))
        .min(work_area)
}

fn startup_window_size(work_area: egui::Vec2) -> egui::Vec2 {
    let shadow = egui::Vec2::splat(SHADOW_MARGIN * 2.);
    let preferred = egui::vec2(DEFAULT_VISUAL_WIDTH, DEFAULT_VISUAL_HEIGHT) + shadow;
    (work_area * 0.5 + shadow)
        .max(preferred)
        .min(work_area)
        .max(minimum_window_size(work_area))
}

fn window_work_area(frame: &eframe::Frame, ctx: &egui::Context) -> Option<egui::Rect> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = frame.window_handle() {
            if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                // The HWND belongs to the live eframe window and info is a writable MONITORINFO.
                let ok = unsafe {
                    let monitor = MonitorFromWindow(
                        HWND(handle.hwnd.get() as *mut _),
                        MONITOR_DEFAULTTONEAREST,
                    );
                    GetMonitorInfoW(monitor, &mut info).as_bool()
                };
                if ok {
                    let r = info.rcWork;
                    let scale = ctx.pixels_per_point();
                    return Some(egui::Rect::from_min_max(
                        egui::pos2(r.left as f32 / scale, r.top as f32 / scale),
                        egui::pos2(r.right as f32 / scale, r.bottom as f32 / scale),
                    ));
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = frame;
    ctx.input(|i| i.viewport().monitor_size)
        .map(|size| egui::Rect::from_min_size(egui::Pos2::ZERO, size))
}

impl eframe::App for MyApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::TRANSPARENT.to_array()
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // 延迟启动 sysinfo 后台线程（首次 logic 时拿到 ctx 用于触发 repaint）
        if !self.sysinfo_attempted {
            self.sysinfo_attempted = true;
            let stop_flag = self.sysinfo_stop.clone();
            let tx_clone = self.event_tx.clone();
            let ctx_clone = ctx.clone();
            match std::thread::Builder::new()
                .name("comet-system-monitor".to_owned())
                .spawn(move || {
                    let pid = Pid::from_u32(std::process::id());
                    let mut sys = match System::new() {
                        Ok(sys) => sys,
                        Err(err) => {
                            tracing::warn!("无法初始化进程监控: {err}");
                            return;
                        }
                    };
                    sys.refresh_cpu_all();
                    let num_cpus = sys.cpus().len().max(1) as f32;
                    loop {
                        std::thread::park_timeout(std::time::Duration::from_secs(1));
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
                        let (cpu_usage, mem_usage) = sys
                            .process(pid)
                            .map(|p| (p.cpu_usage() / num_cpus, p.memory()))
                            .unwrap_or((0.0, 0));
                        // try_send: 通道满时丢弃本次数据而非阻塞，系统监控数据丢一帧无害
                        if tx_clone
                            .try_send(AppEvent::SysInfoUpdate {
                                cpu_usage,
                                mem_usage,
                            })
                            .is_err()
                            && tx_clone.is_disconnected()
                        {
                            break;
                        }
                        ctx_clone.request_repaint();
                    }
                }) {
                Ok(handle) => self.sysinfo_handle = Some(handle),
                Err(error) => tracing::warn!("无法启动进程监控线程：{error}"),
            }
        }

        let current_time = ctx.input(|i| i.time);

        self.terminal.poll_ports(ctx, &self.event_tx);
        self.terminal.handle_background_events(&self.event_tx);
        if self.settings_open {
            self.settings.poll_selection(&self.state, &self.event_tx);
        } else {
            self.settings.close();
        }

        // 1. 处理通知消息过期
        self.toasts.retain(|t| {
            if let Some(expire) = t.expire_time {
                current_time < expire
            } else {
                true // 还没开始计时的保留
            }
        });

        // 2. 消费所有后台事件 (基于时间的时间片节流)
        let loop_start = std::time::Instant::now();
        let time_limit = std::time::Duration::from_millis(6); // 保证 120Hz 下有余量给 UI 渲染

        while let Ok(event) = self.event_rx.try_recv() {
            self.handle_event(event, current_time);
            if loop_start.elapsed() > time_limit {
                // 时间片耗尽，保证下一帧继续处理未处理完的事件
                ctx.request_repaint();
                break;
            }
        }

        // 如果消费完毕且由于没有时间耗尽被打断，不需要强制 request_repaint。
        // 因为 eframe 会自动等待新的事件或输入，避免 CPU 满载。

        if let Some(message) = self.config_file.as_ref().and_then(|file| {
            self.config_saver
                .update(ctx, Arc::clone(file), || config_snapshot(&self.state))
        }) {
            tracing::warn!(action = "config_save_failed", message = %message);
            self.show_toast(message, true, current_time);
        }

        let work_area = window_work_area(frame, ctx).filter(egui::Rect::is_positive);
        if let Some(area) = work_area {
            let minimum = minimum_window_size(area.size());
            if self.window_min_size != Some(minimum) {
                self.window_min_size = Some(minimum);
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(minimum));
            }
        }

        // 隐藏窗口时 eframe 只调用 logic，启动时在这里完成定位和显示。
        if self.init_frames < 2 {
            self.startup_frame_count = self.startup_frame_count.saturating_add(1);
            // 获取显示器尺寸，若 5 帧后仍无法获取（例如某些 Linux 桌面环境异常），则降级使用默认大小强制显示
            if let Some(area) = work_area {
                if self.init_frames == 0 {
                    let os_target = startup_window_size(area.size());
                    let center_pos = area.center() - os_target / 2.;

                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(os_target));
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(center_pos));

                    self.init_frames = 1;
                    ctx.request_repaint();
                } else if self.init_frames == 1 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    self.init_frames = 2;
                    ctx.request_repaint();
                }
            } else if self.startup_frame_count > 5 {
                // 防御性降级：放弃等待，直接显示
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                self.init_frames = 2;
                ctx.request_repaint();
            } else {
                ctx.request_repaint(); // 继续重试
            }
        }
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.init_frames < 2 {
            return;
        }

        let ctx = &root.ctx().clone();
        let current_time = ctx.input(|i| i.time);
        let theme = &self.state.theme;
        let is_peeking = (self.state.drag_transparent_enabled && self.is_dragging_window)
            || ctx.input(|i| i.modifiers.alt);
        let peek_factor =
            ctx.animate_bool_with_time(egui::Id::unique("peek_anim"), is_peeking, ANIM_DURATION);

        let current_render_opacity = lerp(theme.bg_opacity, 0.0, peek_factor);
        let ui_alpha_factor = 1.0 - peek_factor;

        if &self.last_theme != theme
            || root.spacing().interact_size.y != controls::field_height(root, theme)
        {
            controls::apply_theme(root, theme);
            self.last_theme = theme.clone();
        }

        let bg_c = theme.bg_color;
        let bg_color = egui::Color32::from_rgba_unmultiplied(
            bg_c.r(),
            bg_c.g(),
            bg_c.b(),
            (current_render_opacity * 255.0) as u8,
        );

        let title_bg_c = theme.title_bg_color;
        let title_bg_color = egui::Color32::from_rgba_unmultiplied(
            title_bg_c.r(),
            title_bg_c.g(),
            title_bg_c.b(),
            (current_render_opacity * 255.0) as u8,
        );

        let fade_color = |c: egui::Color32| -> egui::Color32 {
            egui::Color32::from_rgba_unmultiplied(
                c.r(),
                c.g(),
                c.b(),
                (c.a() as f32 * ui_alpha_factor) as u8,
            )
        };
        let text_color = fade_color(theme.text_color);

        let current_shadow_color = theme.shadow_color;
        let base_shadow_a = current_shadow_color.a() as f32;
        let normal_shadow_alpha = base_shadow_a * theme.shadow_intensity * theme.bg_opacity;
        let target_peek_shadow_alpha = if theme.shadow_intensity > 0.0 {
            (base_shadow_a * theme.shadow_intensity * PEEK_SHADOW_MULTIPLIER)
                .max(PEEK_SHADOW_MIN_ALPHA)
        } else {
            0.0
        };
        let final_shadow_alpha = lerp(normal_shadow_alpha, target_peek_shadow_alpha, peek_factor)
            .clamp(0.0, 255.0) as u8;

        let final_shadow_color = egui::Color32::from_rgba_unmultiplied(
            current_shadow_color.r(),
            current_shadow_color.g(),
            current_shadow_color.b(),
            final_shadow_alpha,
        );

        let current_border_color = theme.border_color;
        let base_border_a = current_border_color.a() as f32;
        let normal_border_alpha =
            base_border_a + (255.0 - base_border_a) * (1.0 - theme.bg_opacity);
        let target_peek_border_alpha = 255.0;
        let current_border_alpha = lerp(normal_border_alpha, target_peek_border_alpha, peek_factor)
            .clamp(0.0, 255.0) as u8;

        let final_border_color = egui::Color32::from_rgba_unmultiplied(
            current_border_color.r(),
            current_border_color.g(),
            current_border_color.b(),
            current_border_alpha,
        );

        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        // 我们完全摒弃了原生窗口配置，所有的渲染都在自定义无边框模式下进行
        let is_fullscreen_mode = is_maximized;
        let current_margin = if is_fullscreen_mode {
            0.0
        } else {
            SHADOW_MARGIN
        };

        let screen_rect = ctx.content_rect();
        let absolute_window_rect = screen_rect.shrink(current_margin);
        let visual_size = absolute_window_rect.size();

        // 窗口尺寸达到最小极限时的 Toast 提示
        if self.ignore_min_size_toast_frames > 0 {
            self.ignore_min_size_toast_frames -= 1;
        } else {
            let minimum = self
                .window_min_size
                .map_or(egui::vec2(MIN_VISUAL_WIDTH, MIN_VISUAL_HEIGHT), |size| {
                    size - egui::Vec2::splat(2. * SHADOW_MARGIN)
                });
            let hit_x = visual_size.x <= minimum.x + 1.0;
            let hit_y = visual_size.y <= minimum.y + 1.0;

            let mut just_hit_x = false;
            let mut just_hit_y = false;

            if hit_x && !self.window_min_x_toast_shown {
                self.window_min_x_toast_shown = true;
                just_hit_x = true;
            } else if visual_size.x > minimum.x + 5.0 {
                self.window_min_x_toast_shown = false;
            }

            if hit_y && !self.window_min_y_toast_shown {
                self.window_min_y_toast_shown = true;
                just_hit_y = true;
            } else if visual_size.y > minimum.y + 5.0 {
                self.window_min_y_toast_shown = false;
            }

            let min_size_text = if just_hit_x && just_hit_y {
                Some("主窗口已缩放至最小极限！")
            } else if just_hit_x {
                Some("主窗口横向已缩放至最小极限！")
            } else if just_hit_y {
                Some("主窗口竖向已缩放至最小极限！")
            } else {
                None
            };
            if let Some(text) = min_size_text {
                Self::add_toast(&mut self.toasts, text.to_string(), false, current_time);
            }
        }

        let title_h_f32 = theme.title_bar_height as f32;
        let max_allowed_radius = title_h_f32 / 2.0;
        let actual_corner_radius_u8 = if is_fullscreen_mode {
            0
        } else {
            (max_allowed_radius * theme.corner_proportion.clamp(0.0, 1.0)).round() as u8
        };
        let actual_corner_radius = f32::from(actual_corner_radius_u8);

        let safe_spread = theme.shadow_spread.min(SHADOW_MARGIN as u32);
        let safe_blur = theme
            .shadow_blur
            .min((SHADOW_MARGIN as u32).saturating_sub(safe_spread));

        let normal_border_w = theme.border_thickness as f32;
        let peek_border_w = normal_border_w.max(PEEK_BORDER_MIN_WIDTH);
        let active_border_w = if is_fullscreen_mode {
            0.0
        } else {
            lerp(normal_border_w, peek_border_w, peek_factor)
        };

        egui::CentralPanel::no_frame()
            .show(root, |ui| {
                let painter = ui.painter();

                if !is_fullscreen_mode
                    && (safe_blur > 0 || safe_spread > 0)
                    && theme.shadow_intensity > 0.0
                {
                    let shadow = eframe::epaint::Shadow {
                        offset: [0, 0],
                        blur: safe_blur.min(255) as u8,
                        spread: safe_spread.min(255) as u8,
                        color: final_shadow_color,
                    };
                    painter.add(shadow.as_shape(
                        absolute_window_rect,
                        egui::CornerRadius::same(actual_corner_radius_u8),
                    ));
                }

                painter.rect(
                    absolute_window_rect,
                    actual_corner_radius_u8,
                    bg_color,
                    egui::Stroke::new(active_border_w, final_border_color),
                    egui::StrokeKind::Inside,
                );

                let title_bar_rect = egui::Rect::from_min_size(
                    absolute_window_rect.min,
                    egui::vec2(absolute_window_rect.width(), title_h_f32),
                );
                let mut is_hovering_buttons = false;
                #[allow(unused_assignments)]
                let mut title_interact = ui.interact(
                    egui::Rect::NOTHING,
                    ui.scope_id().with("dummy_title_drag"),
                    egui::Sense::click_and_drag(),
                );

                // 自定义标题栏渲染
                {
                    let inner_radius =
                        (actual_corner_radius - active_border_w).max(0.0).round() as u8;
                    let title_rounding = egui::CornerRadius {
                        nw: inner_radius,
                        ne: inner_radius,
                        sw: 0,
                        se: 0,
                    };
                    let inner_title_rect = title_bar_rect.shrink(active_border_w);
                    painter.rect_filled(inner_title_rect, title_rounding, title_bg_color);

                    if active_border_w > 0.0 {
                        let line_y = title_bar_rect.max.y - (active_border_w / 2.0);
                        let separator_color = fade_color(final_border_color);
                        if separator_color.a() > 0 {
                            painter.line_segment(
                                [
                                    egui::pos2(
                                        absolute_window_rect.min.x + active_border_w,
                                        line_y,
                                    ),
                                    egui::pos2(
                                        absolute_window_rect.max.x - active_border_w,
                                        line_y,
                                    ),
                                ],
                                egui::Stroke::new(active_border_w, separator_color),
                            );
                        }
                    }

                    title_interact = ui.interact(
                        title_bar_rect,
                        ui.scope_id().with("title_drag"),
                        egui::Sense::click_and_drag(),
                    );

                    if title_interact.drag_stopped() {
                        self.is_dragging_window = false;
                        ctx.request_repaint();
                    }

                    let center_y = title_bar_rect.center().y;
                    let base_btn_radius = title_h_f32 * BTN_RADIUS_RATIO;

                    if ui_alpha_factor > UI_FADE_THRESHOLD {
                        let spacing_px = title_h_f32 * TITLE_SPACING_RATIO;
                        let logo_outer_r = title_h_f32 * LOGO_OUTER_RATIO;
                        let logo_center =
                            egui::pos2(title_bar_rect.min.x + spacing_px + logo_outer_r, center_y);

                        let text_start_x = logo_center.x + logo_outer_r + spacing_px;

                        let btn_spacing = title_h_f32 * BTN_SPACING_RATIO;
                        let close_x = title_bar_rect.max.x - (title_h_f32 / 2.0);
                        let max_x = close_x - (base_btn_radius * 2.0 + btn_spacing);
                        let min_x = max_x - (base_btn_radius * 2.0 + btn_spacing);
                        let divider_x = min_x - (base_btn_radius + btn_spacing * 0.5 + 4.);
                        let tools_right = divider_x - 8.;
                        let name = painter.layout_no_wrap(
                            "Comet".to_owned(),
                            controls::window_title_font(theme),
                            text_color,
                        );
                        let name_width = name.size().x + 24.;
                        let show_name = tools_right - text_start_x >= TITLE_COMPACT_WIDTH + name_width;
                        let logo_color = fade_color(egui::Color32::WHITE);
                        if show_name {
                            let name_center_y = controls::paint_centered_text(
                                painter,
                                egui::pos2(text_start_x, center_y),
                                egui::Align::Min,
                                name,
                                text_color,
                            );
                            Icon::Brand.paint_for_label(
                                painter,
                                egui::pos2(logo_center.x, name_center_y),
                                title_h_f32 * 0.60,
                                logo_color,
                            );
                        } else {
                            Icon::Brand.paint(painter, logo_center, title_h_f32 * 0.60, logo_color);
                        }
                        let tools = egui::Rect::from_min_max(
                            egui::pos2(text_start_x + if show_name { name_width } else { 0. }, title_bar_rect.top()),
                            egui::pos2(tools_right, title_bar_rect.bottom()),
                        );
                        is_hovering_buttons |= self.terminal.show_tools(
                            ui, theme, tools, ui_alpha_factor, &mut self.settings_open,
                        );
                        painter.vline(divider_x, center_y-9.0..=center_y+9.,egui::Stroke::new(1.,text_color.gamma_multiply(0.14)));
                        let buttons = [
                            (
                                min_x,
                                theme.btn_min_bg,
                                theme.btn_min_icon,
                                WindowButton::Minimize,
                            ),
                            (
                                max_x,
                                theme.btn_max_bg,
                                theme.btn_max_icon,
                                WindowButton::Maximize,
                            ),
                            (
                                close_x,
                                theme.btn_close_bg,
                                theme.btn_close_icon,
                                WindowButton::Close,
                            ),
                        ];

                        let hit_size = (base_btn_radius * 2.0 + btn_spacing - 2.0).min(30.0);
                        for (btn_x, bg_col, icon_col, btn_type) in buttons.iter() {
                            let btn_center = egui::pos2(*btn_x, center_y);
                            let btn_rect = caption_button_rect(btn_center, hit_size, painter.pixels_per_point());
                            let btn_center = btn_rect.center();
                            let label = match btn_type {
                                WindowButton::Close => "关闭",
                                WindowButton::Minimize => "最小化",
                                WindowButton::Maximize if is_maximized => "还原",
                                WindowButton::Maximize => "最大化",
                            };
                            let response = ui
                                .interact(btn_rect, ui.scope_id().with(btn_type), egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(label);
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
                            });
                            let is_truly_hovered = response.hovered();
                            is_hovering_buttons |= is_truly_hovered;
                            let hover_scale = ctx.animate_bool_with_time(
                                ui.scope_id().with(("btn_anim", btn_type)),
                                is_truly_hovered,
                                0.2,
                            );
                            let current_btn_radius =
                                base_btn_radius * (1.0 + BTN_HOVER_SCALE * hover_scale);

                            let focus_radius = theme.control_radius(btn_rect.size());
                            let icon = btn_type.icon(is_maximized);
                            painter.circle_filled(btn_center, current_btn_radius, fade_color(*bg_col));
                            painter.circle_stroke(btn_center,current_btn_radius,egui::Stroke::new(BTN_STROKE_WIDTH,fade_color(egui::Color32::from_black_alpha(BTN_STROKE_ALPHA))));
                            icon.paint_on_pixel_center(
                                painter,
                                btn_center,
                                current_btn_radius * 1.45,
                                fade_color(*icon_col).gamma_multiply(0.78 + 0.22 * hover_scale),
                            );
                            if response.has_focus() {
                                painter.rect_stroke(
                                    btn_rect,
                                    focus_radius,
                                    egui::Stroke::new(1.0, fade_color(theme.logo_color)),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            if response.clicked() {
                                match btn_type {
                                    WindowButton::Close => {
                                        tracing::info!(target: "window", action = "close_requested");
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close)
                                    }
                                    WindowButton::Minimize => {
                                        tracing::debug!(target: "window", action = "minimize_requested");
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                                    }
                                    WindowButton::Maximize => {
                                        tracing::debug!(
                                            target: "window",
                                            action = "maximize_toggled",
                                            currently_maximized = is_maximized,
                                        );
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                                    }
                                }
                            }
                        }
                    }
                } // 结束自定义标题栏渲染

                let is_in_ghost_corner = |pos: egui::Pos2| -> bool {
                    if is_fullscreen_mode {
                        return false;
                    }
                    if !absolute_window_rect.contains(pos) {
                        return true;
                    }
                    let r = actual_corner_radius;
                    let corners = [
                        egui::pos2(
                            absolute_window_rect.min.x + r,
                            absolute_window_rect.min.y + r,
                        ),
                        egui::pos2(
                            absolute_window_rect.max.x - r,
                            absolute_window_rect.min.y + r,
                        ),
                        egui::pos2(
                            absolute_window_rect.min.x + r,
                            absolute_window_rect.max.y - r,
                        ),
                        egui::pos2(
                            absolute_window_rect.max.x - r,
                            absolute_window_rect.max.y - r,
                        ),
                    ];
                    if pos.x < corners[0].x && pos.y < corners[0].y {
                        return pos.distance(corners[0]) > r;
                    }
                    if pos.x > corners[1].x && pos.y < corners[1].y {
                        return pos.distance(corners[1]) > r;
                    }
                    if pos.x < corners[2].x && pos.y > corners[2].y {
                        return pos.distance(corners[2]) > r;
                    }
                    if pos.x > corners[3].x && pos.y > corners[3].y {
                        return pos.distance(corners[3]) > r;
                    }
                    false
                };

                let edge_w = RESIZE_EDGE_WIDTH;
                let is_hovering_resize_edge = if let Some(pointer_pos) = ctx.pointer_latest_pos() {
                    !is_fullscreen_mode
                        && (pointer_pos.x < absolute_window_rect.min.x + edge_w
                            || pointer_pos.x > absolute_window_rect.max.x - edge_w
                            || pointer_pos.y < absolute_window_rect.min.y + edge_w
                            || pointer_pos.y > absolute_window_rect.max.y - edge_w)
                } else {
                    false
                };

                let pointer_on_window = ctx
                    .pointer_interact_pos()
                    .is_some_and(|pos| !is_in_ghost_corner(pos));
                if title_interact.double_clicked() && !is_hovering_buttons && pointer_on_window {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                }

                if pointer_on_window && !is_hovering_buttons && !is_hovering_resize_edge {
                    if title_interact.drag_started() {
                        self.is_dragging_window = true;
                        ctx.request_repaint();
                    }
                    if title_interact.dragged() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                }

                let base_btn_radius_for_corner = title_h_f32 * BTN_RADIUS_RATIO;
                if !is_fullscreen_mode {
                    let mut corner_w = RESIZE_CORNER_SIZE;
                    let safe_corner_w = (title_h_f32 / 2.0) - base_btn_radius_for_corner - 2.0;
                    if corner_w > safe_corner_w {
                        corner_w = safe_corner_w.max(edge_w);
                    }

                    let rect = absolute_window_rect;
                    let resize_zones = [
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.min.x + corner_w, rect.min.y),
                                egui::pos2(rect.max.x - corner_w, rect.min.y + edge_w),
                            ),
                            egui::ResizeDirection::North,
                            egui::CursorIcon::ResizeVertical,
                        ),
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.min.x + corner_w, rect.max.y - edge_w),
                                egui::pos2(rect.max.x - corner_w, rect.max.y),
                            ),
                            egui::ResizeDirection::South,
                            egui::CursorIcon::ResizeVertical,
                        ),
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.min.x, rect.min.y + corner_w),
                                egui::pos2(rect.min.x + edge_w, rect.max.y - corner_w),
                            ),
                            egui::ResizeDirection::West,
                            egui::CursorIcon::ResizeHorizontal,
                        ),
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.max.x - edge_w, rect.min.y + corner_w),
                                egui::pos2(rect.max.x, rect.max.y - corner_w),
                            ),
                            egui::ResizeDirection::East,
                            egui::CursorIcon::ResizeHorizontal,
                        ),
                        (
                            egui::Rect::from_min_max(
                                rect.min,
                                egui::pos2(rect.min.x + corner_w, rect.min.y + corner_w),
                            ),
                            egui::ResizeDirection::NorthWest,
                            egui::CursorIcon::ResizeNwSe,
                        ),
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.max.x - corner_w, rect.min.y),
                                egui::pos2(rect.max.x, rect.min.y + corner_w),
                            ),
                            egui::ResizeDirection::NorthEast,
                            egui::CursorIcon::ResizeNeSw,
                        ),
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.min.x, rect.max.y - corner_w),
                                egui::pos2(rect.min.x + corner_w, rect.max.y),
                            ),
                            egui::ResizeDirection::SouthWest,
                            egui::CursorIcon::ResizeNeSw,
                        ),
                        (
                            egui::Rect::from_min_max(
                                egui::pos2(rect.max.x - corner_w, rect.max.y - corner_w),
                                rect.max,
                            ),
                            egui::ResizeDirection::SouthEast,
                            egui::CursorIcon::ResizeNwSe,
                        ),
                    ];

                    for (i, (zone, dir, cursor)) in resize_zones.into_iter().enumerate() {
                        let response = ui.interact(
                            zone,
                            ui.scope_id().with(("resize_edge", i)),
                            egui::Sense::drag(),
                        );
                        if response.hovered() || response.dragged() {
                            if let Some(pointer_pos) = ctx.pointer_latest_pos() {
                                if !is_in_ghost_corner(pointer_pos) {
                                    if response.hovered() {
                                        ctx.set_cursor_icon(cursor);
                                    }
                                    if response.dragged() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(
                                            dir,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }

                let content_rect = egui::Rect::from_min_max(
                    egui::pos2(absolute_window_rect.min.x, title_bar_rect.max.y),
                    absolute_window_rect.max,
                );

                let status_margin = theme.ui_spacing;
                let status_bar_height = 42.;
                let safe_status_area_height = status_bar_height + status_margin;
                let actual_status_bar_height = status_bar_height;

                let module_area_rect = egui::Rect::from_min_max(
                    content_rect.min,
                    egui::pos2(
                        content_rect.max.x,
                        (content_rect.max.y - safe_status_area_height).max(content_rect.min.y),
                    ),
                );

                let mut safe_content_rect = module_area_rect.shrink(theme.ui_spacing);
                if !safe_content_rect.is_positive() {
                    safe_content_rect = egui::Rect::from_center_size(
                        module_area_rect.center(),
                        egui::vec2(0.0, 0.0),
                    );
                }

                if safe_content_rect.is_positive() {
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(safe_content_rect),
                        |sandbox_ui| {
                            sandbox_ui.set_clip_rect(safe_content_rect);
                            if self.settings_open {
                                sandbox_ui.disable();
                            }
                            sandbox_ui.set_opacity(ui_alpha_factor);
                            self.terminal.show_content(
                                sandbox_ui,
                                &self.state,
                                &self.event_tx,
                                &mut self.terminal_layout,
                            );
                        },
                    );
                }

                // 底部状态监控栏绘制
                let status_bar_rect = egui::Rect::from_min_max(
                    egui::pos2(
                        content_rect.min.x + status_margin,
                        content_rect.max.y - safe_status_area_height,
                    ),
                    egui::pos2(
                        content_rect.max.x - status_margin,
                        content_rect.max.y - safe_status_area_height + actual_status_bar_height,
                    ),
                );

                if status_bar_rect.is_positive() {
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(status_bar_rect),
                        |status_ui| {
                            status_ui.set_opacity(ui_alpha_factor);
                            crate::components::controls::status(
                                status_ui, theme, status_bar_rect, self.terminal.status_bar_hint(),
                                self.cpu_usage, self.mem_usage,
                                self.config_load_error.as_deref().or_else(|| self.config_saver.failure()),
                            );
                        },
                    );
                }

                if self.settings_open {
                    ui.painter().rect_filled(
                        absolute_window_rect,
                        actual_corner_radius_u8,
                        fade_color(egui::Color32::from_rgba_unmultiplied(24, 33, 51, 68)),
                    );
                    self.settings.set_window(frame);
                    if self.settings.show(ctx, &self.state, &self.event_tx) {
                        self.settings_open = false;
                        ctx.request_repaint();
                    }
                }

                // 全局提示
                if !self.toasts.is_empty() {
                    let fade_duration = 0.5;

                    // 容器背景用所有 toast 中最小的 alpha（最快过期的那条）
                    let min_remaining = self
                        .toasts
                        .iter()
                        .filter_map(|t| t.expire_time.map(|e| e - current_time))
                        .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                        .unwrap_or(f64::MAX);

                    let container_alpha = if min_remaining < fade_duration {
                        (min_remaining / fade_duration).max(0.0) as f32
                    } else {
                        1.0
                    };

                    let base_alpha = (240.0 * container_alpha) as u8;
                    let toast_bg = egui::Color32::from_rgba_unmultiplied(
                        theme.title_bg_color.r(),
                        theme.title_bg_color.g(),
                        theme.title_bg_color.b(),
                        base_alpha,
                    );
                    let stroke_alpha = (theme.border_color.a() as f32 * container_alpha) as u8;
                    let toast_stroke = egui::Stroke::new(
                        theme.border_thickness as f32,
                        egui::Color32::from_rgba_unmultiplied(
                            theme.border_color.r(),
                            theme.border_color.g(),
                            theme.border_color.b(),
                            stroke_alpha,
                        ),
                    );

                    let toast_max_width = screen_rect.width() * 0.8;

                    egui::Area::new(egui::Id::unique("global_toasts"))
                        .order(egui::Order::Tooltip)
                        .anchor(egui::Align2::CENTER_TOP, [0.0, title_h_f32 + 20.0])
                        .show(ctx, |ui| {
                            ui.set_max_width(toast_max_width);
                            egui::Frame::NONE
                                .inner_margin(egui::Margin::symmetric(20, 12))
                                .corner_radius(theme.panel_radius())
                                .fill(toast_bg)
                                .shadow(eframe::epaint::Shadow {
                                    offset: [0, 4],
                                    blur: theme.shadow_blur as u8,
                                    spread: 0,
                                    color: egui::Color32::from_rgba_unmultiplied(
                                        final_shadow_color.r(),
                                        final_shadow_color.g(),
                                        final_shadow_color.b(),
                                        (final_shadow_color.a() as f32 * container_alpha) as u8,
                                    ),
                                })
                                .stroke(toast_stroke)
                                .show(ui, |ui| {
                                    for toast in &self.toasts {
                                        // 每条 toast 独立计算淡出 alpha
                                        let remaining = toast.expire_time
                                            .map(|e| e - current_time)
                                            .unwrap_or(f64::MAX);
                                        let item_alpha = if remaining < fade_duration {
                                            (remaining / fade_duration).max(0.0) as f32
                                        } else {
                                            1.0
                                        };

                                        let base_color = if toast.is_error {
                                            theme.btn_close_bg
                                        } else {
                                            theme.text_color
                                        };
                                        let color = egui::Color32::from_rgba_unmultiplied(
                                            base_color.r(),
                                            base_color.g(),
                                            base_color.b(),
                                            (base_color.a() as f32 * item_alpha) as u8,
                                        );
                                        let (icon, icon_color) = if toast.is_error {
                                            (Icon::Warning, theme.btn_close_bg)
                                        } else {
                                            (Icon::Success, theme.btn_max_bg)
                                        };
                                        controls::icon_label(
                                            ui,
                                            icon,
                                            20.,
                                            icon_color.gamma_multiply(item_alpha),
                                            egui::RichText::new(&toast.text).color(color),
                                            egui::TextWrapMode::Wrap,
                                        );
                                    }
                                });
                        });

                    // 淡出期间需要持续 repaint
                    if min_remaining > 0.0 && min_remaining <= fade_duration {
                        ctx.request_repaint();
                    } else if min_remaining > fade_duration {
                        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                            min_remaining - fade_duration,
                        ));
                    } else {
                        ctx.request_repaint();
                    }
                }
            });
        fade_floating_layers(ctx, ui_alpha_factor);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.sysinfo_stop.store(true, Ordering::Relaxed);
        if let Some(handle) = &self.sysinfo_handle {
            handle.thread().unpark();
        }

        // 最后一帧的设置消息可能还未由 logic 消费。
        while let Ok(event) = self.event_rx.try_recv() {
            self.handle_event(event, 0.0);
        }

        self.terminal.on_exit(&self.event_tx);
        let saver = std::mem::take(&mut self.config_saver);
        let config = config_snapshot(&self.state);
        let file = self.config_file.take();
        match saver.finish(move || {
            file.ok_or_else(|| "本次运行未启用配置保存".to_owned())?
                .save(&config)
        }) {
            Ok(()) => {}
            Err(ExitSaveError::TimedOut) => tracing::warn!(
                action = "config_save_on_exit_timed_out",
                "等待配置保存超时，最新设置可能尚未写入磁盘"
            ),
            Err(ExitSaveError::WriteFailed(message)) => {
                tracing::error!(action = "config_save_on_exit_failed", message = %message);
            }
        }

        if let Some(handle) = self.sysinfo_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_fades_combo_menus_dialogs_and_tooltips_with_the_main_content() {
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.animation_time = 0.);
        let theme = ThemeConfig::default();
        let outline = egui::Color32::from_gray(103);
        let dialog_fill = egui::Color32::from_gray(173);
        let tooltip_fill = egui::Color32::from_gray(183);
        let mut combo_id: Option<egui::Id> = None;
        let mut render = |opacity| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                controls::apply_theme(ui, &theme);
                ui.painter().rect_filled(ui.max_rect(), 0., outline);
                ui.set_opacity(opacity);
                let selection_fill = ui.visuals().selection.bg_fill;
                assert_ne!(selection_fill, controls::menu_selection_fill(&theme));
                assert_eq!(ui.visuals().selection.stroke.color, theme.text_color);
                if let Some(id) = combo_id {
                    egui::Popup::open_id(ui.ctx(), id.with("popup"));
                }
                let combo = controls::combo_box(ui, &theme, "peek-combo", 100., "数据位", |ui| {
                    let _ = ui.selectable_label(true, "8");
                });
                combo_id = Some(combo.response.id);
                controls::modal(egui::Id::unique("peek-dialog"), &theme)
                    .frame(egui::Frame::NONE.fill(dialog_fill))
                    .show(ui.ctx(), |ui| ui.label("对话框"));
                let tooltip_id = egui::Id::unique("peek-tooltip");
                egui::Popup::new(
                    tooltip_id,
                    ctx.clone(),
                    egui::pos2(220., 50.),
                    ui.layer_id(),
                )
                .kind(egui::PopupKind::Tooltip)
                .frame(egui::Frame::NONE.fill(tooltip_fill))
                .show(|ui| ui.label("悬停提示"));
                fade_floating_layers(ui.ctx(), opacity);
            });
            output.textures_delta.clear();
            output
        };
        let fills = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .flat_map(|shape| match &shape.shape {
                    egui::Shape::Vec(children) => children.as_slice(),
                    shape => std::slice::from_ref(shape),
                })
                .filter_map(|shape| match shape {
                    egui::Shape::Rect(rect) if rect.fill.a() > 0 => Some(rect.fill),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        render(1.);
        render(1.);
        let opaque = fills(&render(1.));
        let faded = fills(&render(0.5));
        let hidden = fills(&render(0.));
        for color in [
            theme.widget_bg_color,
            controls::menu_selection_fill(&theme),
            dialog_fill,
            tooltip_fill,
        ] {
            assert!(opaque.contains(&color), "opaque {color:?}: {opaque:?}");
            assert!(
                faded.contains(&color.gamma_multiply(0.5)),
                "faded {color:?}: {faded:?}"
            );
            assert!(!faded.contains(&color));
        }
        assert!(faded.contains(&outline));
        assert_eq!(hidden, [outline]);
    }

    #[test]
    fn startup_window_uses_the_workbench_minimum_and_scales_on_larger_monitors() {
        for (monitor, window) in [
            (egui::vec2(800., 560.), egui::vec2(800., 560.)),
            (egui::vec2(911., 485.), egui::vec2(911., 485.)),
            (egui::vec2(1024., 600.), egui::vec2(1024., 600.)),
            (egui::vec2(1920., 1080.), egui::vec2(1032., 652.)),
            (egui::vec2(2560., 1600.), egui::vec2(1312., 832.)),
        ] {
            assert_eq!(startup_window_size(monitor), window);
        }
    }

    #[test]
    fn test_lerp_basic() {
        assert_eq!(lerp(0.0, 100.0, 0.0), 0.0);
        assert_eq!(lerp(0.0, 100.0, 1.0), 100.0);
        assert_eq!(lerp(0.0, 100.0, 0.5), 50.0);
    }

    #[test]
    fn test_lerp_with_negative() {
        assert_eq!(lerp(-50.0, 50.0, 0.5), 0.0);
        assert_eq!(lerp(-100.0, 100.0, 0.25), -50.0);
    }

    #[test]
    fn test_lerp_extrapolation() {
        assert_eq!(lerp(0.0, 100.0, -0.5), -50.0);
        assert_eq!(lerp(0.0, 100.0, 1.5), 150.0);
    }

    #[test]
    fn test_lerp_identity() {
        assert_eq!(lerp(42.0, 42.0, 0.5), 42.0);
        assert_eq!(lerp(42.0, 42.0, 0.0), 42.0);
        assert_eq!(lerp(42.0, 42.0, 1.0), 42.0);
    }

    #[test]
    fn test_toast_message_creation() {
        let toast = ToastMessage {
            text: "Test message".to_string(),
            is_error: false,
            expire_time: Some(100.0),
        };
        assert_eq!(toast.text, "Test message");
        assert!(!toast.is_error);
        assert_eq!(toast.expire_time, Some(100.0));
    }

    #[test]
    fn test_toast_message_error_variant() {
        let toast = ToastMessage {
            text: "Error occurred".to_string(),
            is_error: true,
            expire_time: Some(200.0),
        };
        assert!(toast.is_error);
    }

    #[test]
    fn test_toast_message_no_expiry() {
        let toast = ToastMessage {
            text: "Permanent toast".to_string(),
            is_error: false,
            expire_time: None,
        };
        assert!(toast.expire_time.is_none());
    }

    #[test]
    fn test_toast_message_equality() {
        let toast1 = ToastMessage {
            text: "Test".to_string(),
            is_error: false,
            expire_time: Some(100.0),
        };
        let toast2 = ToastMessage {
            text: "Test".to_string(),
            is_error: false,
            expire_time: Some(100.0),
        };
        assert!(toast1.text == toast2.text);
        assert!(toast1.is_error == toast2.is_error);
        assert!(toast1.expire_time == toast2.expire_time);
    }
}
