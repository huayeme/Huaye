use super::command_panel::{CommandAction, CommandPanel};
use super::terminal_filter::TerminalFilters;
use super::terminal_log::{log_lines, parse_hex, LogLine, Packet};
use crate::components::three_panel::ThreePanelLayout;
use crate::components::{controls, icons::Icon};
use crate::core::config::{DisplayMode, SerialPreferences};
use crate::core::data_pipeline::RingBuffer;
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui;
use flume::{Receiver, Sender};
use serialport::SerialPort;
use std::io::Read;
use std::time::Duration;

fn send_text_bounds(frame: egui::Rect, radius: u8, line_height: f32) -> egui::Rect {
    // 紧凑时先让出一行文字和光标的高度，再保留上下留白。
    let line_height = line_height.max(1.0);
    let vertical = ((frame.height() - line_height.ceil() - 2.0) * 0.5).clamp(0.0, 10.0);
    // 横纵留白覆盖圆角，并给描边留出余量。
    let horizontal = (f32::from(radius) - vertical + 2.0)
        .max(12.0)
        .min(frame.width() / 3.0);
    let mut text = frame.shrink2(egui::vec2(horizontal, vertical));
    // 少量放宽底部留白，避免仅差一两个像素就少显示一行。
    let rows = ((text.height() + vertical.min(3.0)) / line_height).floor();
    if rows >= 1.0 {
        // 在列表顶部和末尾停下时，避免露出被截断的下一行文字。
        text.max.y = text.top() + rows * line_height;
    }
    text
}

enum BackgroundCommand {
    Open {
        port: String,
        baud_rate: u32,
        data_bits: serialport::DataBits,
        parity: serialport::Parity,
        stop_bits: serialport::StopBits,
    },
    Close,
    Send(Vec<u8>),
}

enum BackgroundEvent {
    Opened(String),
    Closed,
    DataReceived(Vec<u8>),
    Sent(Vec<u8>),
    Error(String),
}

pub struct Terminal {
    rx_bytes: u64,
    tx_bytes: u64,

    // A区 - 配置状态
    available_ports: Vec<String>,
    selected_port: String,
    baud_rate_str: String,
    data_bits: serialport::DataBits,
    parity: serialport::Parity,
    stop_bits: serialport::StopBits,

    // A区 - 发送接收控制状态
    rx_display_mode: DisplayMode,
    show_timestamp: bool,
    tx_display_mode: DisplayMode,
    add_crlf: bool,

    // B区 - 接收/发送数据缓冲 (third field: true = TX, false = RX)
    rx_buffer: RingBuffer<Packet>,
    rx_dirty: bool,
    cached_rx_lines: Vec<LogLine>,
    filters: TerminalFilters,
    last_rx_refresh: Option<std::time::Instant>,
    is_auto_scroll: bool,

    // C区 - 发送区状态
    tx_text: String,
    paused: bool,
    commands: CommandPanel,

    // 后台控制 (每次 toggle_port 重建通道，避免 MPMC 竞态)
    is_open: bool,
    is_connecting: bool,
    bg_tx: Sender<BackgroundCommand>,
    bg_rx: Receiver<BackgroundEvent>,

    // 全局错误提示锁
    last_error_time: f64,
}

impl Default for Terminal {
    fn default() -> Self {
        let (bg_tx, _) = flume::bounded(100);
        let (_, bg_rx) = flume::bounded(100);

        Self {
            rx_bytes: 0,
            tx_bytes: 0,
            available_ports: Vec::new(),
            selected_port: String::new(),
            baud_rate_str: "115200".to_string(),
            data_bits: serialport::DataBits::Eight,
            parity: serialport::Parity::None,
            stop_bits: serialport::StopBits::One,

            rx_display_mode: DisplayMode::Ascii,
            show_timestamp: false,
            tx_display_mode: DisplayMode::Ascii,
            add_crlf: false,

            rx_buffer: RingBuffer::new(5000),
            rx_dirty: false,
            cached_rx_lines: Vec::new(),
            filters: TerminalFilters::default(),
            last_rx_refresh: None,
            is_auto_scroll: true,

            tx_text: String::new(),
            paused: false,
            commands: CommandPanel::default(),

            is_open: false,
            is_connecting: false,
            bg_tx,
            bg_rx,

            last_error_time: 0.0,
        }
    }
}

impl Terminal {
    pub fn new(preferences: SerialPreferences) -> Self {
        let mut terminal = Self {
            rx_display_mode: preferences.receive_format,
            tx_display_mode: preferences.send_format,
            show_timestamp: preferences.show_timestamp,
            is_auto_scroll: preferences.auto_scroll,
            add_crlf: preferences.append_crlf,
            ..Self::default()
        };
        terminal.refresh_ports();
        terminal
    }

    fn refresh_ports(&mut self) {
        self.available_ports.clear();
        if let Ok(ports) = serialport::available_ports() {
            for port in ports {
                self.available_ports.push(port.port_name);
            }
        }
        if !self.available_ports.contains(&self.selected_port) {
            self.selected_port = self.available_ports.first().cloned().unwrap_or_default();
        }
    }

    fn toggle_port(&mut self, app_tx: &Sender<AppEvent>, ctx: egui::Context) {
        if self.is_open {
            if self.bg_tx.try_send(BackgroundCommand::Close).is_err()
                && !self.bg_tx.is_disconnected()
            {
                Self::error(app_tx, "串口忙，请稍后重试");
                return;
            }
            self.is_open = false;
            let _ = app_tx.try_send(AppEvent::ToastRequest {
                text: "串口已关闭".to_string(),
                is_error: false,
            });
        } else if !self.is_connecting {
            if self.selected_port.is_empty() {
                Self::error(app_tx, "请先连接设备并刷新串口列表");
                return;
            }
            let Ok(baud_rate) = self.baud_rate_str.trim().parse::<std::num::NonZeroU32>() else {
                Self::error(app_tx, "波特率必须为正整数");
                return;
            };
            let baud_rate = baud_rate.get();
            self.is_connecting = true;

            // 重建通道，确保新旧线程完全隔离，避免 MPMC 竞态
            let (new_bg_tx, bg_cmd_rx) = flume::bounded(100);
            let (bg_event_tx, new_bg_rx) = flume::bounded(100);
            self.bg_tx = new_bg_tx;
            self.bg_rx = new_bg_rx;

            let port_name = self.selected_port.clone();
            let data_bits = self.data_bits;
            let parity = self.parity;
            let stop_bits = self.stop_bits;

            let ctx_clone = ctx.clone();

            std::thread::spawn(move || {
                let mut active_port: Option<Box<dyn SerialPort>> = None;

                loop {
                    if let Some(p) = &mut active_port {
                        // 已打开，非阻塞地消费指令
                        while let Ok(cmd) = bg_cmd_rx.try_recv() {
                            match cmd {
                                BackgroundCommand::Close => {
                                    let _ = bg_event_tx.try_send(BackgroundEvent::Closed);
                                    ctx_clone.request_repaint();
                                    return; // 线程正常退出
                                }
                                BackgroundCommand::Send(data) => {
                                    if let Err(e) = p.write_all(&data) {
                                        let _ = bg_event_tx.send(BackgroundEvent::Error(format!(
                                            "写入错误: {}",
                                            e
                                        )));
                                        let _ = bg_event_tx.try_send(BackgroundEvent::Closed);
                                        ctx_clone.request_repaint();
                                        return;
                                    } else {
                                        if let Err(err) = p.flush() {
                                            let _ = bg_event_tx.send(BackgroundEvent::Error(
                                                format!("写入错误: {err}"),
                                            ));
                                            ctx_clone.request_repaint();
                                            return;
                                        }
                                        if bg_event_tx.send(BackgroundEvent::Sent(data)).is_err() {
                                            return;
                                        }
                                        ctx_clone.request_repaint();
                                    }
                                }
                                BackgroundCommand::Open { .. } => {
                                    tracing::warn!(target: "terminal", "收到重复的 Open 指令，串口已处于打开状态，忽略");
                                }
                            }
                        }

                        if bg_cmd_rx.is_disconnected() {
                            return;
                        }

                        // 阻塞式读取串口数据 (依赖 timeout 设置)
                        let mut buf = [0u8; 1024];
                        match p.read(&mut buf) {
                            Ok(t) if t > 0 => {
                                if bg_event_tx
                                    .send(BackgroundEvent::DataReceived(buf[..t].to_vec()))
                                    .is_err()
                                {
                                    return;
                                }
                                ctx_clone.request_repaint(); // 收到数据后立即唤醒UI重绘
                            }
                            Ok(_) => {} // EOF
                            Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                            Err(e) => {
                                let _ = bg_event_tx
                                    .send(BackgroundEvent::Error(format!("读取错误: {}", e)));
                                let _ = bg_event_tx.try_send(BackgroundEvent::Closed);
                                ctx_clone.request_repaint();
                                return; // 致命错误，退出线程
                            }
                        }
                    } else {
                        // 未打开，阻塞等待 Open 指令，避免忙等待消耗 CPU
                        match bg_cmd_rx.recv() {
                            Ok(BackgroundCommand::Open {
                                port,
                                baud_rate,
                                data_bits,
                                parity,
                                stop_bits,
                            }) => {
                                let builder = serialport::new(&port, baud_rate)
                                    .data_bits(data_bits)
                                    .parity(parity)
                                    .stop_bits(stop_bits)
                                    .timeout(Duration::from_millis(10));

                                match builder.open() {
                                    Ok(p) => {
                                        active_port = Some(p);
                                        let _ = bg_event_tx.try_send(BackgroundEvent::Opened(port));
                                        ctx_clone.request_repaint();
                                    }
                                    Err(e) => {
                                        let _ = bg_event_tx.send(BackgroundEvent::Error(format!(
                                            "无法打开串口 {}: {}",
                                            port, e
                                        )));
                                        ctx_clone.request_repaint();
                                        return; // 打开失败，直接退出线程等待下一次重试
                                    }
                                }
                            }
                            Ok(BackgroundCommand::Close) => return,
                            Err(_) => return, // 通道断开
                            _ => {}
                        }
                    }
                }
            });

            let _ = self.bg_tx.try_send(BackgroundCommand::Open {
                port: port_name,
                baud_rate,
                data_bits,
                parity,
                stop_bits,
            });
        }
    }

    pub fn handle_background_events(&mut self, app_tx: &Sender<AppEvent>) {
        for event in self.bg_rx.try_iter().take(100) {
            match event {
                BackgroundEvent::Opened(port) => {
                    self.is_open = true;
                    self.is_connecting = false;
                    let _ = app_tx.try_send(AppEvent::ToastRequest {
                        text: format!("串口 {} 已打开", port),
                        is_error: false,
                    });
                }
                BackgroundEvent::Closed => {
                    self.is_open = false;
                    self.is_connecting = false;
                }
                BackgroundEvent::Sent(data) => {
                    self.tx_bytes += data.len() as u64;
                    self.rx_buffer.push((chrono::Local::now(), data, true));
                    self.rx_dirty = true;
                }
                BackgroundEvent::DataReceived(data) => {
                    self.rx_bytes += data.len() as u64;
                    self.rx_buffer.push((chrono::Local::now(), data, false));
                    self.rx_dirty = true;
                }
                BackgroundEvent::Error(msg) => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs_f64();
                    if now - self.last_error_time > 2.0 {
                        let _ = app_tx.try_send(AppEvent::ToastRequest {
                            text: msg.clone(),
                            is_error: true,
                        });
                        self.last_error_time = now;
                    }
                    self.is_open = false;
                    self.is_connecting = false;
                }
            }
        }
        if self.bg_rx.is_disconnected() && self.bg_rx.is_empty() {
            self.is_open = false;
            self.is_connecting = false;
        }
    }

    fn rebuild_rx_cache(&mut self) {
        let (first, second) = self.rx_buffer.as_slices();
        self.cached_rx_lines = log_lines(
            first.iter().chain(second),
            self.rx_display_mode,
            self.show_timestamp,
        );
    }

    fn send_data(&mut self, app_tx: &Sender<AppEvent>) {
        if self.send_payload(&self.tx_text, self.tx_display_mode, app_tx) {
            self.tx_text.clear();
        }
    }

    fn send_payload(&self, content: &str, format: DisplayMode, app_tx: &Sender<AppEvent>) -> bool {
        if !self.is_open || content.is_empty() {
            return false;
        }
        let mut bytes = match format {
            DisplayMode::Ascii => content.as_bytes().to_vec(),
            DisplayMode::Hex => match parse_hex(content) {
                Ok(bytes) => bytes,
                Err(error) => {
                    Self::error(app_tx, error);
                    return false;
                }
            },
        };
        if self.add_crlf {
            bytes.extend_from_slice(b"\r\n");
        }
        if bytes.is_empty() {
            return false;
        }
        if self.bg_tx.try_send(BackgroundCommand::Send(bytes)).is_err() {
            Self::error(app_tx, "发送失败，请检查串口连接后重试");
            return false;
        }
        true
    }

    fn error(tx: &Sender<AppEvent>, msg: &str) {
        let _ = tx.try_send(AppEvent::ToastRequest {
            text: msg.into(),
            is_error: true,
        });
    }

    pub fn status_bar_hint(&self) -> &'static str {
        if self.is_connecting {
            "正在连接..."
        } else if self.is_open {
            "正在通信"
        } else {
            "串口未连接"
        }
    }

    pub fn on_exit(&self) {
        let _ = self.bg_tx.try_send(BackgroundCommand::Close);
    }

    pub fn commands_open(&self) -> bool {
        self.commands.open
    }

    pub fn toggle_commands(&mut self, tx: &Sender<AppEvent>) {
        self.commands.toggle(tx);
    }

    fn config(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        use serialport::{DataBits::*, Parity, StopBits};
        let small = ui.available_width() < 164.;
        let muted = controls::muted(t);
        let label = |ui: &mut egui::Ui, text: &str| {
            ui.label(
                egui::RichText::new(text)
                    .size(t.body_font_size as f32)
                    .color(muted),
            );
        };
        let width = ui.available_width();
        let edit_w = if small { width } else { width - 61. };
        ui.spacing_mut().interact_size.y = 30.;
        ui.spacing_mut().item_spacing.y = if ui.available_height() < 480. {
            6.
        } else {
            10.
        };
        ui.spacing_mut().combo_width = 40.;
        ui.spacing_mut().text_edit_width = edit_w;
        ui.add_enabled_ui(!self.is_open && !self.is_connecting, |ui| {
            let row = |ui: &mut egui::Ui, title: &str, edit: &mut dyn FnMut(&mut egui::Ui)| {
                if small {
                    label(ui, title);
                    edit(ui);
                } else {
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(53., 30.), egui::Sense::hover());
                        ui.painter().text(
                            rect.left_center(),
                            egui::Align2::LEFT_CENTER,
                            title,
                            egui::FontId::proportional(t.body_font_size as f32),
                            muted,
                        );
                        edit(ui);
                    });
                }
            };
            macro_rules! select {
                ($label:expr,$field:ident,$options:expr) => {{
                    let options = $options;
                    let selected = options
                        .iter()
                        .find(|(k, _)| *k == self.$field)
                        .map_or("", |(_, v)| *v);
                    row(ui, $label, &mut |ui| {
                        egui::ComboBox::from_id_salt(stringify!($field))
                            .icon(controls::chevron)
                            .width(edit_w)
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                for (k, v) in options {
                                    ui.selectable_value(&mut self.$field, k, v);
                                }
                            });
                    });
                }};
            }
            row(ui, "串口", &mut |ui| {
                ui.horizontal(|ui| {
                    let port = if self.selected_port.is_empty() {
                        "无设备"
                    } else {
                        self.selected_port.as_str()
                    };
                    egui::ComboBox::from_id_salt("port")
                        .icon(controls::chevron)
                        .width((edit_w - 35.).max(52.))
                        .selected_text(port)
                        .show_ui(ui, |ui| {
                            if self.available_ports.is_empty() {
                                ui.label("未检测到串口");
                            }
                            for port in &self.available_ports {
                                ui.selectable_value(&mut self.selected_port, port.clone(), port);
                            }
                        });
                    if controls::tool(ui, t, Icon::Refresh, "刷新串口", None).clicked() {
                        self.refresh_ports();
                        let _ = tx.try_send(AppEvent::ToastRequest {
                            text: format!("检测到 {} 个串口", self.available_ports.len()),
                            is_error: false,
                        });
                    }
                });
            });
            row(ui, "波特率", &mut |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.baud_rate_str)
                        .desired_width(edit_w)
                        .margin(egui::Margin::symmetric(8, 6)),
                );
            });
            select!(
                "数据位",
                data_bits,
                [(Eight, "8"), (Seven, "7"), (Six, "6"), (Five, "5")]
            );
            select!(
                "校验位",
                parity,
                [
                    (Parity::None, "无"),
                    (Parity::Even, "偶校验"),
                    (Parity::Odd, "奇校验")
                ]
            );
            select!(
                "停止位",
                stop_bits,
                [(StopBits::One, "1"), (StopBits::Two, "2")]
            );
        });
        ui.add_space(5.);
        let btn = if self.is_connecting {
            "连接中…"
        } else if self.is_open {
            "关闭串口"
        } else {
            "打开串口"
        };
        let connect = egui::Button::new(
            egui::RichText::new(btn)
                .size(15.)
                .color(egui::Color32::WHITE)
                .strong(),
        )
        .fill(if self.is_open {
            t.btn_close_bg
        } else {
            t.logo_color
        })
        .corner_radius(t.control_radius(egui::vec2(width, 36.)));
        if ui
            .add_sized([width, 36.], connect)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            && !self.is_connecting
        {
            self.toggle_port(tx, ui.ctx().clone());
        }
        ui.add_space(6.);
        ui.separator();
        ui.add_space(3.);
        ui.spacing_mut().interact_size.y = 24.;
        ui.spacing_mut().item_spacing.y = 7.;
        ui.horizontal(|ui| controls::heading(ui, t, Icon::Down, "接收设置"));
        if controls::switch(ui, t, "显示时间戳", &mut self.show_timestamp).changed() {
            self.rx_dirty = true;
        }
        controls::switch(ui, t, "自动滚动", &mut self.is_auto_scroll);
        ui.separator();
        ui.horizontal(|ui| controls::heading(ui, t, Icon::Up, "发送设置"));
        controls::switch(ui, t, "追加 CRLF", &mut self.add_crlf);
        ui.separator();
        ui.horizontal(|ui| controls::heading(ui, t, Icon::Chart, "传输统计"));
        for (kind, color, key, bytes) in [
            (Icon::Down, t.logo_color, "接收", self.rx_bytes),
            (
                Icon::Up,
                egui::Color32::from_rgb(31, 168, 112),
                "发送",
                self.tx_bytes,
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(16.), egui::Sense::hover());
                kind.paint(ui.painter(), r.center(), 15., color);
                label(ui, key);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{bytes} B"))
                });
            });
        }
    }

    fn mode(ui: &mut egui::Ui, t: &ThemeConfig, mode: &mut DisplayMode) -> bool {
        let old = *mode;
        if ui.available_width() < 120. {
            let label = if old == DisplayMode::Hex {
                "HEX"
            } else {
                "ASCII"
            };
            if ui
                .small_button(label)
                .on_hover_text("切换 ASCII / HEX")
                .clicked()
            {
                *mode = if old == DisplayMode::Hex {
                    DisplayMode::Ascii
                } else {
                    DisplayMode::Hex
                };
            }
            return old != *mode;
        }
        if let Some(i) = controls::segments(
            ui,
            t,
            ["ASCII", "HEX"],
            Some(usize::from(old == DisplayMode::Hex)),
            116.,
        ) {
            *mode = if i == 0 {
                DisplayMode::Ascii
            } else {
                DisplayMode::Hex
            };
        }
        old != *mode
    }

    fn refresh_rx_display(&mut self) {
        if self.rx_dirty && !self.paused {
            self.rebuild_rx_cache();
            self.rx_dirty = false;
            self.filters.invalidate();
            self.last_rx_refresh = Some(std::time::Instant::now());
        }
    }

    fn refresh_rx_frame(&mut self, ctx: &egui::Context) {
        if !self.rx_dirty || self.paused {
            return;
        }
        // 串口高吞吐时合并大缓冲区的重排，手动切换的操作仍立即刷新。
        if self.cached_rx_lines.len() > 256 {
            if let Some(last) = self.last_rx_refresh {
                if let Some(remaining) = Duration::from_millis(40).checked_sub(last.elapsed()) {
                    ctx.request_repaint_after(remaining);
                    return;
                }
            }
        }
        self.refresh_rx_display();
    }

    fn receive(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        let w = ui.available_width();
        self.filters.refresh(&self.cached_rx_lines);
        ui.horizontal(|ui| {
            if w >= 290. {
                controls::heading(ui, t, Icon::Wave, "收发记录");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if w < 210. {
                    ui.spacing_mut().item_spacing.x = 3.;
                }
                if controls::tool(ui, t, Icon::Trash, "清空收发记录", None).clicked()
                    && !self.rx_buffer.is_empty()
                {
                    self.rx_buffer.clear();
                    self.cached_rx_lines.clear();
                    self.rx_dirty = false;
                    self.filters.invalidate();
                    self.filters.refresh(&self.cached_rx_lines);
                    let _ = tx.try_send(AppEvent::ToastRequest {
                        text: "已清空收发记录".to_owned(),
                        is_error: false,
                    });
                }
                let copy_hint = if self.filters.visible.is_empty() {
                    "暂无记录可复制"
                } else {
                    "复制已显示的记录"
                };
                if controls::tool(ui, t, Icon::Copy, copy_hint, None).clicked()
                    && !self.filters.visible.is_empty()
                {
                    let text = self
                        .filters
                        .visible
                        .iter()
                        .map(|i| self.cached_rx_lines[*i].text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.ctx().copy_text(text);
                    let _ = tx.try_send(AppEvent::ToastRequest {
                        text: "已复制收发记录".to_owned(),
                        is_error: false,
                    });
                }
                let (icon, hint) = if self.paused {
                    (Icon::Play, "继续显示")
                } else {
                    (Icon::Pause, "暂停显示（串口继续接收）")
                };
                if controls::tool(ui, t, icon, hint, Some(self.paused)).clicked() {
                    self.paused = !self.paused;
                    self.refresh_rx_display();
                    let _ = tx.try_send(AppEvent::ToastRequest {
                        text: if self.paused {
                            "已暂停显示，串口继续接收"
                        } else {
                            "已继续显示"
                        }
                        .to_owned(),
                        is_error: false,
                    });
                }
                let filter_hint = if self.filters.open {
                    "收起筛选"
                } else {
                    "搜索与筛选记录"
                };
                if controls::tool(
                    ui,
                    t,
                    Icon::Filter,
                    filter_hint,
                    Some(self.filters.open || self.filters.active()),
                )
                .clicked()
                {
                    self.filters.open = !self.filters.open;
                }
                if w >= 290. {
                    ui.separator();
                }
                if w >= 176. && Self::mode(ui, t, &mut self.rx_display_mode) {
                    self.rx_dirty = true;
                    self.refresh_rx_display();
                }
            });
        });
        if w < 176. && Self::mode(ui, t, &mut self.rx_display_mode) {
            self.rx_dirty = true;
            self.refresh_rx_display();
        }
        if self.filters.open {
            self.filters.show(ui, t);
        }
        self.filters.refresh(&self.cached_rx_lines);
        ui.add_space(3.);
        ui.separator();
        ui.add_space(3.);
        let area = ui.available_rect_before_wrap();
        if !area.is_positive() {
            return;
        }
        if self.filters.visible.is_empty() {
            let p = ui.painter();
            let c = area.center();
            let large = area.height() > 145. && w > 260.;
            if large {
                let center = c - egui::vec2(0., 31.);
                p.circle_filled(center, 32., t.logo_color.gamma_multiply(0.08));
                Icon::Wave.paint(p, center, 32., t.logo_color);
            }
            let (title, sub) = if !self.cached_rx_lines.is_empty() {
                ("没有匹配的记录", "调整筛选规则以查看其他记录")
            } else if self.paused {
                ("已暂停显示", "点击继续显示，查看最新数据")
            } else if self.is_open {
                ("等待数据", "串口已连接，收到的数据将在这里显示")
            } else {
                ("等待连接", "选择串口并打开连接，即可接收数据")
            };
            p.text(
                c + egui::vec2(0., if large { 24. } else { 0. }),
                egui::Align2::CENTER_CENTER,
                title,
                egui::FontId::proportional(17.),
                t.text_color,
            );
            if large {
                p.text(
                    c + egui::vec2(0., 51.),
                    egui::Align2::CENTER_CENTER,
                    sub,
                    egui::FontId::proportional(14.),
                    controls::muted(t),
                );
            }
        } else {
            let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
            let mut scroll = egui::ScrollArea::both()
                .id_salt("rx")
                .auto_shrink([false, false])
                .min_scrolled_height(0.)
                .stick_to_bottom(self.is_auto_scroll && !self.filters.has_search());
            if let Some(row) = self.filters.take_jump() {
                scroll = scroll.vertical_scroll_offset(
                    row.saturating_sub(1) as f32 * (row_h + ui.spacing().item_spacing.y),
                );
            }
            scroll.show_rows(ui, row_h, self.filters.visible.len(), |ui, rows| {
                for i in rows {
                    let line = &self.cached_rx_lines[self.filters.visible[i]];
                    ui.add(self.filters.label(i, line, t));
                }
            });
        }
    }

    fn send(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        let w = ui.available_width();
        if ui.available_height() > 72. {
            ui.horizontal(|ui| {
                controls::heading(ui, t, Icon::Send, "数据发送");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    Self::mode(ui, t, &mut self.tx_display_mode);
                });
            });
            ui.add_space(3.);
        }
        let area = ui.available_rect_before_wrap();
        if !area.is_positive() {
            return;
        }
        let mut send_rect = area;
        send_rect.set_left(area.right() - (w * 0.18).clamp(54., 96.));
        let mut input = area;
        input.set_right(send_rect.left());
        let input = egui::Rect::from_min_max(input.min, input.max - egui::vec2(10., 0.));
        let input_radius = t.control_radius(input.size());
        let mut enter = false;
        let mut focused = false;
        if input.is_positive() {
            ui.painter().rect(
                input,
                input_radius,
                t.widget_bg_color,
                controls::line(t),
                egui::StrokeKind::Inside,
            );
            let hint = if input.width() < 250. {
                if self.tx_display_mode == DisplayMode::Hex {
                    "输入 HEX"
                } else {
                    "输入数据"
                }
            } else if self.tx_display_mode == DisplayMode::Hex {
                "输入十六进制数据，例如 01 03 FF"
            } else {
                "输入数据，按 Ctrl + Enter 发送"
            };
            let line_height = ui.text_style_height(&egui::TextStyle::Body);
            let inner = send_text_bounds(input, input_radius, line_height);
            if inner.is_positive() {
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.shrink_clip_rect(inner);
                    egui::ScrollArea::vertical()
                        .id_salt("tx")
                        .max_height(inner.height())
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let id = ui.make_persistent_id("tx_text");
                            if ui.is_enabled() && ui.memory(|m| m.has_focus(id)) {
                                enter = ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::CTRL, egui::Key::Enter)
                                });
                            }
                            let response = ui.add(
                                egui::TextEdit::multiline(&mut self.tx_text)
                                    .id(id)
                                    .hint_text(hint)
                                    .min_size(inner.size())
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(1)
                                    .frame(egui::Frame::NONE),
                            );
                            focused = response.has_focus();
                        });
                });
            }
        }
        if focused {
            ui.painter().rect_stroke(
                input,
                input_radius,
                egui::Stroke::new(1., t.logo_color),
                egui::StrokeKind::Inside,
            );
        }
        let can_send = self.is_open && !self.tx_text.is_empty();
        let response =
            ui.put(
                send_rect,
                egui::Button::new(egui::RichText::new("发送").size(15.).strong().color(
                    if can_send {
                        egui::Color32::WHITE
                    } else {
                        controls::muted(t)
                    },
                ))
                .fill(if can_send {
                    t.logo_color
                } else {
                    t.widget_bg_color
                })
                .corner_radius(t.control_radius(send_rect.size())),
            );
        if (response.clicked() || enter) && can_send {
            self.send_data(tx);
        }
        if !can_send {
            response.on_hover_text(if self.is_open {
                "请输入发送内容"
            } else {
                "请先打开串口"
            });
        }
    }

    pub fn show_content(
        &mut self,
        ui: &mut egui::Ui,
        state: &GlobalState,
        tx: &Sender<AppEvent>,
        layout: &mut ThreePanelLayout,
    ) {
        self.refresh_rx_frame(ui.ctx());
        let t = &state.theme;
        let available = ui.available_rect_before_wrap();
        let panel = self.commands.rect(available, t.ui_spacing);
        let compact = panel.is_some_and(|(_, compact)| compact);
        let mut workbench = available;
        let mut action = None;
        if let Some((rect, false)) = panel {
            workbench.max.x = rect.left() - t.ui_spacing;
            action = self.commands.show_panel(ui, t, rect, self.is_open);
        }
        let dialog_open = self.commands.dialog_open();
        ui.scope_builder(egui::UiBuilder::new().max_rect(workbench), |ui| {
            ui.shrink_clip_rect(workbench);
            if compact || dialog_open {
                ui.disable();
            }
            self.show_workbench(ui, t, tx, layout);
        });
        if let Some((rect, true)) = panel {
            action = self.commands.show_panel(ui, t, rect, self.is_open);
        }
        match action {
            Some(CommandAction::Fill(command)) => {
                self.tx_text = command.content;
                self.tx_display_mode = command.format;
                if compact {
                    self.commands.open = false;
                }
                let _ = tx.try_send(AppEvent::ToastRequest {
                    text: "已填入发送框".to_owned(),
                    is_error: false,
                });
            }
            Some(CommandAction::Send(command)) => {
                self.send_payload(&command.content, command.format, tx);
            }
            None => {}
        }
        if ui.is_enabled() && self.commands.dialog_open() {
            ui.painter().rect_filled(
                available,
                t.panel_radius(),
                egui::Color32::from_black_alpha(48),
            );
            self.commands.show_dialog(ui.ctx(), t, tx);
        }
    }

    fn show_workbench(
        &mut self,
        ui: &mut egui::Ui,
        t: &ThemeConfig,
        tx: &Sender<AppEvent>,
        layout: &mut ThreePanelLayout,
    ) {
        let rects = layout.compute(ui.available_rect_before_wrap(), t.ui_spacing);
        let panel =
            |ui: &mut egui::Ui, rect: egui::Rect, id: &str, body: &mut dyn FnMut(&mut egui::Ui)| {
                if !rect.is_positive() {
                    return;
                }
                ui.painter().rect(
                    rect,
                    t.panel_radius(),
                    t.title_bg_color.gamma_multiply(t.bg_opacity),
                    controls::line(t),
                    egui::StrokeKind::Inside,
                );
                let inner = rect.shrink2(egui::vec2(
                    (rect.width() * 0.07).min(17.),
                    (rect.height() * 0.1).min(14.),
                ));
                ui.scope_builder(egui::UiBuilder::new().id_salt(id).max_rect(inner), |ui| {
                    ui.shrink_clip_rect(inner.expand(2.));
                    body(ui);
                });
            };
        panel(ui, rects.a, "connection", &mut |ui| {
            ui.horizontal(|ui| controls::heading(ui, t, Icon::Sliders, "串口设置"));
            ui.add_space(6.);
            ui.separator();
            ui.add_space(6.);
            egui::ScrollArea::vertical()
                .id_salt("settings")
                .min_scrolled_height(0.)
                .auto_shrink([false, false])
                .show(ui, |ui| self.config(ui, t, tx));
        });
        layout.handle_a_splitter(ui, &rects, tx);
        panel(ui, rects.b, "receive", &mut |ui| self.receive(ui, t, tx));
        layout.handle_c_splitter(ui, &rects, tx);
        panel(ui, rects.c, "send", &mut |ui| self.send(ui, t, tx));
        layout.allocate(ui, &rects);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_command_uses_serial_queue_and_leaves_draft_alone() {
        let (app_tx, _) = flume::unbounded();
        let (commands, rx) = flume::bounded(1);
        let mut terminal = Terminal {
            tx_text: "未发送草稿".into(),
            add_crlf: true,
            bg_tx: commands,
            ..Terminal::default()
        };
        assert!(!terminal.send_payload("01 FE", DisplayMode::Hex, &app_tx));
        assert!(rx.is_empty());
        terminal.is_open = true;
        assert!(terminal.send_payload("01 FE", DisplayMode::Hex, &app_tx));
        assert!(
            matches!(rx.try_recv(), Ok(BackgroundCommand::Send(bytes)) if bytes == [0x01, 0xFE, 13, 10])
        );
        assert_eq!(terminal.tx_text, "未发送草稿");
        assert_eq!(terminal.tx_bytes, 0);
    }

    #[test]
    fn startup_preferences_do_not_open_a_serial_session() {
        let terminal = Terminal::new(SerialPreferences {
            receive_format: DisplayMode::Hex,
            show_timestamp: true,
            auto_scroll: false,
            append_crlf: true,
            ..SerialPreferences::default()
        });
        assert_eq!(terminal.rx_display_mode, DisplayMode::Hex);
        assert!(terminal.show_timestamp && terminal.add_crlf && !terminal.is_auto_scroll);
        assert!(!terminal.is_open && !terminal.is_connecting && terminal.tx_text.is_empty());
    }

    #[test]
    fn pause_freezes_the_display_while_rx_and_tx_are_recorded() {
        let (app_tx, _) = flume::unbounded();
        let (events, rx) = flume::bounded(4);
        let mut terminal = Terminal {
            bg_rx: rx,
            ..Terminal::default()
        };

        events
            .send(BackgroundEvent::DataReceived(b"before\n".to_vec()))
            .unwrap();
        terminal.handle_background_events(&app_tx);
        terminal.refresh_rx_display();
        let frozen: Vec<_> = terminal
            .cached_rx_lines
            .iter()
            .map(|line| line.text.clone())
            .collect();

        terminal.paused = true;
        events
            .send(BackgroundEvent::DataReceived(b"after\n".to_vec()))
            .unwrap();
        events
            .send(BackgroundEvent::Sent(b"sent".to_vec()))
            .unwrap();
        terminal.handle_background_events(&app_tx);
        terminal.refresh_rx_display();
        assert_eq!(
            terminal
                .cached_rx_lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            frozen
        );
        assert_eq!(terminal.rx_bytes, 13);
        assert_eq!(terminal.tx_bytes, 4);
        assert_eq!(terminal.rx_buffer.len(), 3);

        terminal.paused = false;
        terminal.refresh_rx_display();
        assert!(terminal
            .cached_rx_lines
            .iter()
            .any(|line| line.text.contains("after")));
        assert!(terminal
            .cached_rx_lines
            .iter()
            .any(|line| line.text.contains("sent")));
    }

    #[test]
    fn send_editor_insets_respect_line_height_and_rounded_corners() {
        let regular = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(240.0, 68.0));
        let text = send_text_bounds(regular, 8, 16.0);
        assert_eq!(text.left_top(), egui::pos2(12.0, 10.0));
        assert_eq!(text.height(), 48.0);

        let compact = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(110.0, 28.0));
        let large_line_height = 24.0;
        let radius = 14;
        let text = send_text_bounds(compact, radius, large_line_height);
        assert_eq!(text.height(), large_line_height);
        assert!(text.left() + text.top() >= f32::from(radius) + 2.0);
    }

    #[test]
    fn failed_queue_preserves_draft_and_history() {
        let (tx, rx) = flume::bounded(1);
        let mut term = Terminal {
            is_open: true,
            tx_text: "hello".into(),
            ..Terminal::default()
        };
        term.send_data(&tx);
        assert_eq!(term.tx_text, "hello");
        assert!(term.rx_buffer.is_empty());
        assert!(matches!(
            rx.try_recv(),
            Ok(AppEvent::ToastRequest { is_error: true, .. })
        ));
    }

    #[test]
    fn sent_bytes_are_counted_only_after_confirmation() {
        let (tx, _rx) = flume::bounded(1);
        let (commands, receiver) = flume::bounded(1);
        let (events, queue) = flume::bounded(2);
        let mut term = Terminal {
            is_open: true,
            tx_text: "01 FE".into(),
            tx_display_mode: DisplayMode::Hex,
            add_crlf: true,
            bg_tx: commands,
            bg_rx: queue,
            ..Terminal::default()
        };
        term.send_data(&tx);
        let Ok(BackgroundCommand::Send(bytes)) = receiver.try_recv() else {
            panic!("未发送数据")
        };
        assert_eq!(bytes, [1, 254, 13, 10]);
        assert_eq!(term.tx_bytes, 0);
        assert!(term.rx_buffer.is_empty());
        events.send(BackgroundEvent::Sent(bytes)).unwrap();
        events
            .send(BackgroundEvent::DataReceived(b"ok".to_vec()))
            .unwrap();
        term.handle_background_events(&tx);
        assert_eq!((term.tx_bytes, term.rx_bytes), (4, 2));
        assert_eq!(term.rx_buffer.len(), 2);
    }
}
