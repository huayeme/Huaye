use super::command_panel::{CommandAction, CommandPanel};
use super::terminal_filter::TerminalFilters;
use super::terminal_log::{parse_hex, validate_hex, LogCache, LogLine, Packet};
use crate::components::three_panel::ThreePanelLayout;
use crate::components::{controls, icons::Icon};
use crate::core::capture::CaptureDirection;
use crate::core::config::{CapturePreferences, DisplayMode, SerialPreferences};
use crate::core::data_pipeline::RingBuffer;
use crate::core::events::AppEvent;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui;
use flume::Sender;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

mod serial;
mod sidebar;
mod timer;
use sidebar::Tool;
pub use sidebar::TITLE_COMPACT_WIDTH;
use timer::TimerPanel;

use serial::{BackgroundCommand, BackgroundEvent, EventReceiver, PortSettings, SerialWorker};

const COMMON_BAUD_RATES: [&str; 13] = [
    "1200", "2400", "4800", "9600", "19200", "38400", "57600", "115200", "230400", "460800",
    "921600", "1000000", "2000000",
];

const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut unit = 0;
    let mut divisor = 1u64;
    while unit + 1 < UNITS.len() && bytes / divisor >= 1_000 {
        divisor *= 1_000;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes} B");
    }
    let mut hundredths = (u128::from(bytes) * 100 + u128::from(divisor / 2)) / u128::from(divisor);
    if hundredths >= 100_000 && unit + 1 < UNITS.len() {
        unit += 1;
        hundredths = 100;
    }
    format!(
        "{}.{:02} {}",
        hundredths / 100,
        hundredths % 100,
        UNITS[unit]
    )
}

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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum ConnectionState {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

struct SendDraft {
    text: String,
    format: DisplayMode,
    append_crlf: bool,
    revision: u64,
    accepted: Arc<AtomicUsize>,
    total: usize,
}

impl SendDraft {
    fn unconfirmed(&self) -> String {
        format!(
            "草稿未确认排空：驱动已接受 {} / {} B。重发前请确认设备已收到的数据。",
            self.accepted.load(Ordering::Relaxed),
            self.total
        )
    }
}

pub struct Terminal {
    rx_bytes: u64,
    tx_bytes: u64,
    omitted_rx_bytes: u64,
    omitted_tx_bytes: u64,

    // A区 - 配置状态
    available_ports: Vec<String>,
    port_scan: Option<flume::Receiver<Result<Vec<String>, String>>>,
    initial_port_scan: bool,
    notify_port_scan: bool,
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

    // B区 - 接收/发送数据缓冲
    rx_buffer: RingBuffer<Packet>,
    rx_dirty: bool,
    cached_rx_lines: Vec<LogLine>,
    log_cache: LogCache,
    filters: TerminalFilters,
    last_rx_refresh: Option<std::time::Instant>,
    is_auto_scroll: bool,
    rx_search_position: bool,
    rx_follow_pending: bool,

    // C区 - 发送区状态
    tx_text: String,
    draft_revision: u64,
    pending_draft: Option<SendDraft>,
    recoverable_drafts: VecDeque<SendDraft>,
    timer: TimerPanel,
    paused: bool,
    commands: CommandPanel,
    sidebar: Option<Tool>,

    connection: ConnectionState,
    capture_preferences: CapturePreferences,
    capture_active: Arc<AtomicBool>,
    capture_failed: Arc<AtomicBool>,
    close_requested: Arc<AtomicBool>,
    bg_tx: Sender<BackgroundCommand>,
    bg_rx: EventReceiver,
    workers: Vec<JoinHandle<()>>,
}

impl Default for Terminal {
    fn default() -> Self {
        let (bg_tx, _) = flume::bounded(serial::COMMAND_QUEUE_CAPACITY);

        Self {
            rx_bytes: 0,
            tx_bytes: 0,
            omitted_rx_bytes: 0,
            omitted_tx_bytes: 0,
            available_ports: Vec::new(),
            port_scan: None,
            initial_port_scan: false,
            notify_port_scan: false,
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
            log_cache: LogCache::default(),
            filters: TerminalFilters::default(),
            last_rx_refresh: None,
            is_auto_scroll: true,
            rx_search_position: false,
            rx_follow_pending: false,

            tx_text: String::new(),
            draft_revision: 0,
            pending_draft: None,
            recoverable_drafts: VecDeque::new(),
            timer: TimerPanel::default(),
            paused: false,
            commands: CommandPanel::default(),
            sidebar: None,

            connection: ConnectionState::Closed,
            capture_preferences: CapturePreferences::default(),
            capture_active: Arc::new(AtomicBool::new(false)),
            capture_failed: Arc::new(AtomicBool::new(false)),
            close_requested: Arc::new(AtomicBool::new(false)),
            bg_tx,
            bg_rx: EventReceiver::default(),
            workers: Vec::new(),
        }
    }
}

impl Terminal {
    pub fn new(preferences: SerialPreferences) -> Self {
        Self {
            initial_port_scan: true,
            rx_display_mode: preferences.receive_format,
            tx_display_mode: preferences.send_format,
            show_timestamp: preferences.show_timestamp,
            is_auto_scroll: preferences.auto_scroll,
            add_crlf: preferences.append_crlf,
            ..Self::default()
        }
    }

    fn is_open(&self) -> bool {
        self.connection == ConnectionState::Open
    }

    pub fn set_capture_preferences(&mut self, preferences: CapturePreferences) {
        self.capture_preferences = preferences;
    }

    fn is_connecting(&self) -> bool {
        self.connection == ConnectionState::Opening
    }

    fn is_closing(&self) -> bool {
        self.connection == ConnectionState::Closing
    }

    fn refresh_ports(&mut self, ctx: &egui::Context, notify: bool) -> std::io::Result<()> {
        if self.port_scan.is_some() {
            return Ok(());
        }
        let (tx, rx) = flume::bounded(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("comet-port-list".to_owned())
            .spawn(move || {
                let result = serialport::available_ports()
                    .map(|ports| ports.into_iter().map(|port| port.port_name).collect())
                    .map_err(|error| error.to_string());
                let _ = tx.try_send(result);
                ctx.request_repaint();
            })?;
        self.port_scan = Some(rx);
        self.notify_port_scan = notify;
        Ok(())
    }

    pub fn poll_ports(&mut self, ctx: &egui::Context, tx: &Sender<AppEvent>) {
        if std::mem::take(&mut self.initial_port_scan) {
            if let Err(error) = self.refresh_ports(ctx, false) {
                Self::error(tx, &format!("无法刷新串口：{error}"));
            }
        }
        let Some(scan) = &self.port_scan else { return };
        let result = match scan.try_recv() {
            Ok(result) => result,
            Err(flume::TryRecvError::Empty) => return,
            Err(flume::TryRecvError::Disconnected) => Err("串口枚举线程已退出".to_owned()),
        };
        self.port_scan = None;
        match result {
            Ok(ports) => {
                self.available_ports = ports;
                if self.connection == ConnectionState::Closed
                    && !self.available_ports.contains(&self.selected_port)
                {
                    self.selected_port = self.available_ports.first().cloned().unwrap_or_default();
                }
                if self.notify_port_scan {
                    let _ = tx.try_send(AppEvent::ToastRequest {
                        text: format!("检测到 {} 个串口", self.available_ports.len()),
                        is_error: false,
                    });
                }
            }
            Err(error) => Self::error(tx, &format!("无法刷新串口：{error}")),
        }
    }

    fn toggle_port(&mut self, app_tx: &Sender<AppEvent>, ctx: egui::Context) {
        match self.connection {
            ConnectionState::Open => {
                self.close_requested.store(true, Ordering::Relaxed);
                self.connection = ConnectionState::Closing;
                ctx.request_repaint();
            }
            ConnectionState::Closed => self.open_port(app_tx, ctx),
            ConnectionState::Opening | ConnectionState::Closing => {}
        }
    }

    fn open_port(&mut self, app_tx: &Sender<AppEvent>, ctx: egui::Context) {
        if self.selected_port.is_empty() {
            Self::error(app_tx, "请先连接设备并刷新串口列表");
            return;
        }
        let Ok(baud_rate) = self.baud_rate_str.trim().parse::<std::num::NonZeroU32>() else {
            Self::error(app_tx, "波特率必须为正整数");
            return;
        };

        let settings = PortSettings {
            name: self.selected_port.clone(),
            baud_rate: baud_rate.get(),
            data_bits: self.data_bits,
            parity: self.parity,
            stop_bits: self.stop_bits,
        };
        match SerialWorker::spawn(settings, &self.capture_preferences, app_tx, ctx) {
            Ok(worker) => {
                self.connection = ConnectionState::Opening;
                self.capture_active = worker.capture_active;
                self.capture_failed = worker.capture_failed;
                self.close_requested = worker.close_requested;
                self.bg_tx = worker.commands;
                self.bg_rx = worker.events;
                self.workers.retain(|worker| !worker.is_finished());
                self.workers.push(worker.thread);
            }
            Err(err) => Self::error(app_tx, &format!("无法启动串口线程: {err}")),
        }
    }

    pub fn handle_background_events(&mut self, app_tx: &Sender<AppEvent>) {
        self.commands.poll_io(app_tx);
        let (events, connected) = self.bg_rx.take();
        for event in events {
            match event {
                BackgroundEvent::Opened(port) => {
                    self.connection = ConnectionState::Open;
                    let _ = app_tx.try_send(AppEvent::ToastRequest {
                        text: format!("串口 {port} 已打开"),
                        is_error: false,
                    });
                }
                BackgroundEvent::Data {
                    direction,
                    time,
                    bytes,
                    transfer,
                } => {
                    let sent = matches!(direction, CaptureDirection::Tx);
                    if sent {
                        self.tx_bytes += bytes.len() as u64;
                    } else {
                        self.rx_bytes += bytes.len() as u64;
                    }
                    self.rx_buffer
                        .push(Packet::fragment(time, bytes, sent, transfer));
                    self.rx_dirty = true;
                }
                BackgroundEvent::DisplayGap { rx_bytes, tx_bytes } => {
                    self.rx_bytes += rx_bytes;
                    self.tx_bytes += tx_bytes;
                    self.omitted_rx_bytes += rx_bytes;
                    self.omitted_tx_bytes += tx_bytes;
                    if rx_bytes != 0 {
                        self.rx_buffer.push(Packet::RxGap);
                        self.rx_dirty = true;
                    }
                    if tx_bytes != 0 {
                        self.rx_buffer.push(Packet::TxGap);
                        self.rx_dirty = true;
                    }
                }
                BackgroundEvent::EditorDrained => self.pending_draft = None,
                BackgroundEvent::TimedFinished {
                    id,
                    run,
                    sent,
                    stopped,
                } => {
                    self.timer.finish(id, &run, sent, stopped);
                }
                BackgroundEvent::Closed(error) => self.finish_connection(app_tx, error),
            }
        }
        if self.connection != ConnectionState::Closed && !connected {
            self.finish_connection(app_tx, Some("串口后台意外退出".to_owned()));
        }
    }

    fn finish_connection(&mut self, app_tx: &Sender<AppEvent>, error: Option<String>) {
        let requested = self.is_closing();
        if self.is_open() || requested {
            self.rx_buffer.push(Packet::SessionBoundary);
            self.rx_dirty = true;
        }
        self.connection = ConnectionState::Closed;
        self.timer.disconnect();
        if let Some(draft) = self.pending_draft.take() {
            Self::error(app_tx, &draft.unconfirmed());
            if self.tx_text.is_empty() && self.draft_revision == draft.revision {
                self.tx_text = draft.text;
                self.tx_display_mode = draft.format;
                self.add_crlf = draft.append_crlf;
            } else {
                self.recoverable_drafts.push_back(draft);
            }
        }
        if let Some(error) = error {
            Self::error(app_tx, &error);
        } else if requested {
            let _ = app_tx.try_send(AppEvent::ToastRequest {
                text: "串口已关闭".to_owned(),
                is_error: false,
            });
        }
    }

    fn rebuild_rx_cache(&mut self) {
        let (first, second) = self.rx_buffer.as_slices();
        self.cached_rx_lines = self.log_cache.render(
            first.iter().chain(second),
            self.rx_display_mode,
            self.show_timestamp,
        );
    }

    fn send_data(&mut self, app_tx: &Sender<AppEvent>) {
        if self.send_pending() {
            return;
        }
        let accepted = Arc::new(AtomicUsize::new(0));
        if let Some(total) = self.queue_payload(
            &self.tx_text,
            self.tx_display_mode,
            Some(Arc::clone(&accepted)),
            app_tx,
        ) {
            self.pending_draft = Some(SendDraft {
                text: std::mem::take(&mut self.tx_text),
                format: self.tx_display_mode,
                append_crlf: self.add_crlf,
                revision: self.draft_revision,
                accepted,
                total,
            });
        }
    }

    fn send_payload(&self, content: &str, format: DisplayMode, app_tx: &Sender<AppEvent>) -> bool {
        self.queue_payload(content, format, None, app_tx).is_some()
    }

    fn queue_payload(
        &self,
        content: &str,
        format: DisplayMode,
        editor: Option<Arc<AtomicUsize>>,
        app_tx: &Sender<AppEvent>,
    ) -> Option<usize> {
        if !self.is_open() {
            return None;
        }
        let bytes = match Self::decode_payload(content, format, self.add_crlf) {
            Ok(bytes) => bytes,
            Err(error) => {
                Self::error(app_tx, error);
                return None;
            }
        };
        let total = bytes.len();
        self.queue_command(BackgroundCommand::Send { bytes, editor }, app_tx)
            .then_some(total)
    }

    fn queue_command(&self, command: BackgroundCommand, app_tx: &Sender<AppEvent>) -> bool {
        match self.bg_tx.try_send(command) {
            Ok(()) => true,
            Err(flume::TrySendError::Full(_)) => {
                Self::error(app_tx, "发送队列已满，请稍后重试");
                false
            }
            Err(flume::TrySendError::Disconnected(_)) => {
                Self::error(app_tx, "发送失败，请检查串口连接后重试");
                false
            }
        }
    }

    pub(super) fn validate_payload(content: &str, format: DisplayMode) -> Result<(), &'static str> {
        let oversized = match format {
            DisplayMode::Ascii => content.len() > MAX_PAYLOAD_BYTES,
            DisplayMode::Hex => {
                content.len() > MAX_PAYLOAD_BYTES * 4
                    || content.bytes().filter(u8::is_ascii_hexdigit).count() > MAX_PAYLOAD_BYTES * 2
            }
        };
        if oversized {
            return Err("发送内容最多 256 KiB（HEX 按解码后的字节计算，输入最多 1 MiB）");
        }
        match format {
            DisplayMode::Ascii if content.is_empty() => Err("请输入发送内容"),
            DisplayMode::Hex if content.trim().is_empty() => Err("请输入 HEX 数据"),
            DisplayMode::Hex => validate_hex(content),
            DisplayMode::Ascii => Ok(()),
        }
    }

    fn decode_payload(
        content: &str,
        format: DisplayMode,
        append_crlf: bool,
    ) -> Result<Vec<u8>, &'static str> {
        Self::validate_payload(content, format)?;
        let mut bytes = match format {
            DisplayMode::Ascii => content.as_bytes().to_vec(),
            DisplayMode::Hex => parse_hex(content)?,
        };
        if append_crlf {
            bytes.extend_from_slice(b"\r\n");
        }
        Ok(bytes)
    }

    fn send_pending(&self) -> bool {
        self.pending_draft.is_some()
    }

    fn note_draft_edit(&mut self) {
        self.draft_revision = self.draft_revision.wrapping_add(1);
    }

    fn has_recoverable_draft(&self) -> bool {
        !self.recoverable_drafts.is_empty()
    }

    fn restore_draft(&mut self) {
        if self.tx_text.is_empty() {
            if let Some(draft) = self.recoverable_drafts.pop_front() {
                self.tx_text = draft.text;
                self.tx_display_mode = draft.format;
                self.add_crlf = draft.append_crlf;
                self.note_draft_edit();
            }
        }
    }

    fn error(tx: &Sender<AppEvent>, msg: &str) {
        let _ = tx.try_send(AppEvent::ToastRequest {
            text: msg.into(),
            is_error: true,
        });
    }

    pub fn status_bar_hint(&self) -> &'static str {
        match self.connection {
            ConnectionState::Closed if self.capture_failed.load(Ordering::Relaxed) => {
                "串口未连接 · 上次自动保存失败"
            }
            ConnectionState::Closed => "串口未连接",
            ConnectionState::Opening => "正在连接...",
            ConnectionState::Open if self.capture_failed.load(Ordering::Relaxed) => {
                "正在通信 · 自动保存失败"
            }
            ConnectionState::Open if self.capture_active.load(Ordering::Relaxed) => {
                "正在通信 · 自动保存中"
            }
            ConnectionState::Open => "正在通信",
            ConnectionState::Closing => "正在关闭...",
        }
    }

    pub fn on_exit(&mut self) {
        self.close_requested.store(true, Ordering::Relaxed);
        self.commands.on_exit();
        serial::wait_for_workers(&mut self.workers);
    }

    fn config(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        use serialport::{DataBits::*, Parity, StopBits};
        let muted = controls::muted(t);
        let font = controls::body_font(t);
        let label = |ui: &mut egui::Ui, text: &str| {
            ui.label(controls::field_label(t, text));
        };
        let width = ui.available_width();
        let label_width = ui
            .painter()
            .layout_no_wrap("波特率".to_owned(), font.clone(), muted)
            .size()
            .x
            .ceil()
            .max(53.);
        let label_column = label_width + ui.spacing().item_spacing.x;
        let small = width < label_column + 103.;
        let edit_w = if small { width } else { width - label_column };
        let row_height = controls::field_height(ui, t);
        ui.spacing_mut().item_spacing.y = if ui.available_height() < 480. {
            6.
        } else {
            10.
        };
        ui.spacing_mut().combo_width = 40.;
        ui.spacing_mut().text_edit_width = edit_w;
        let can_configure = !self.is_open() && !self.is_connecting() && !self.is_closing();
        ui.add_enabled_ui(can_configure, |ui| {
            let row = |ui: &mut egui::Ui, title: &str, edit: &mut dyn FnMut(&mut egui::Ui)| {
                if small {
                    label(ui, title);
                    edit(ui);
                } else {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(label_width, row_height),
                            egui::Sense::hover(),
                        );
                        ui.painter().text(
                            rect.left_center(),
                            egui::Align2::LEFT_CENTER,
                            title,
                            font.clone(),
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
                            .truncate()
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                for (k, v) in options {
                                    ui.selectable_value(&mut self.$field, k, v);
                                }
                            });
                    });
                }};
            }
            let port_menu = |ui: &mut egui::Ui, terminal: &mut Self, width: f32| {
                let port = if terminal.selected_port.is_empty() {
                    if terminal.port_scan.is_some() {
                        "正在刷新…"
                    } else {
                        "无设备"
                    }
                } else {
                    terminal.selected_port.as_str()
                };
                egui::ComboBox::from_id_salt("port")
                    .icon(controls::chevron)
                    .width(width)
                    .truncate()
                    .selected_text(port)
                    .show_ui(ui, |ui| {
                        if terminal.available_ports.is_empty() {
                            ui.label("未检测到串口");
                        }
                        for port in &terminal.available_ports {
                            ui.selectable_value(&mut terminal.selected_port, port.clone(), port);
                        }
                    });
            };
            let refresh = |ui: &mut egui::Ui, terminal: &mut Self| {
                let scanning = terminal.port_scan.is_some();
                let response = ui
                    .add_enabled_ui(!scanning, |ui| {
                        controls::tool(ui, t, Icon::Refresh, "刷新串口", None)
                    })
                    .inner;
                if response.on_disabled_hover_text("正在刷新串口…").clicked() {
                    if let Err(error) = terminal.refresh_ports(ui.ctx(), true) {
                        Self::error(tx, &format!("无法刷新串口：{error}"));
                    }
                }
            };
            let refresh_space = controls::TOOL_SIZE + ui.spacing().item_spacing.x;
            if small && edit_w < controls::COMPACT_SELECT_WIDTH + refresh_space {
                ui.horizontal(|ui| {
                    label(ui, "串口");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        refresh(ui, self);
                    });
                });
                port_menu(ui, self, edit_w);
            } else {
                row(ui, "串口", &mut |ui| {
                    ui.horizontal(|ui| {
                        port_menu(ui, self, edit_w - refresh_space);
                        refresh(ui, self);
                    });
                });
            }
            row(ui, "波特率", &mut |ui| {
                self.baud_rate(ui, t, edit_w, row_height);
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
        let btn = if self.is_connecting() {
            "连接中…"
        } else if self.is_closing() {
            "关闭中…"
        } else if self.is_open() {
            "关闭串口"
        } else {
            "打开串口"
        };
        let connect = egui::Button::new(
            egui::RichText::new(btn)
                .color(egui::Color32::WHITE)
                .strong(),
        )
        .fill(if self.is_open() || self.is_closing() {
            t.btn_close_bg
        } else {
            t.logo_color
        })
        .corner_radius(t.control_radius(egui::vec2(width, 36.)));
        if ui
            .add_enabled_ui(!self.is_connecting() && !self.is_closing(), |ui| {
                ui.add_sized([width, 36.], connect)
            })
            .inner
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.toggle_port(tx, ui.ctx().clone());
        }
        ui.add_space(6.);
        ui.separator();
        ui.add_space(3.);
        ui.spacing_mut().interact_size.y = controls::SWITCH_ROW_HEIGHT;
        ui.spacing_mut().item_spacing.y = 7.;
        ui.horizontal(|ui| controls::heading(ui, t, Icon::Down, "接收设置"));
        ui.add_enabled_ui(!self.paused, |ui| {
            if controls::switch(ui, t, width, "显示时间戳", &mut self.show_timestamp)
                .on_disabled_hover_text("继续显示后可调整时间戳")
                .changed()
            {
                self.rx_dirty = true;
            }
        });
        if controls::switch(ui, t, width, "自动滚动", &mut self.is_auto_scroll).changed() {
            self.rx_follow_pending = self.is_auto_scroll;
        }
        ui.separator();
        ui.horizontal(|ui| controls::heading(ui, t, Icon::Up, "发送设置"));
        if controls::switch(ui, t, width, "追加 CRLF", &mut self.add_crlf).changed() {
            self.note_draft_edit();
        }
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
                    ui.label(format_bytes(bytes))
                        .on_hover_text(format!("{bytes} B"))
                });
            });
        }
    }

    fn baud_rate(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, width: f32, height: f32) {
        let arrow = egui::IdSalt::new("baud-rate-arrow");
        let field = controls::singleline(&mut self.baud_rate_str, t, None)
            .id_salt("baud-rate")
            .desired_width(width)
            .min_size(egui::vec2(0., height))
            .suffix(egui::Atom::custom(
                arrow,
                egui::vec2(ui.spacing().icon_width, 20.),
            ))
            .show(ui)
            .response;
        if let Some(rect) = field.rect(arrow) {
            let button = ui.interact(rect, field.id.with("rates"), egui::Sense::click());
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "常用波特率")
            });
            let menu_width = (field.response.rect.width() - 12.).max(88.);
            let popup = egui::Popup::menu(&button)
                .anchor(field.response.rect)
                .gap(4.)
                .width(menu_width);
            let open = popup.is_open();
            controls::chevron(ui, rect, ui.style().interact(&button), open);
            popup.show(|ui| {
                ui.set_min_width(menu_width);
                ui.visuals_mut().selection.bg_fill = t.logo_color.gamma_multiply(0.14);
                controls::scroll_area(egui::ScrollArea::vertical())
                    .max_height(260.)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for rate in COMMON_BAUD_RATES {
                            let selected = self.baud_rate_str.trim() == rate;
                            let item = ui.selectable_label(selected, rate);
                            if selected && button.clicked() {
                                item.scroll_to_me(None);
                            }
                            if item.clicked() {
                                self.baud_rate_str = rate.to_owned();
                                ui.close();
                            }
                        }
                    });
            });
            button
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("常用波特率");
        }
    }

    fn mode(ui: &mut egui::Ui, t: &ThemeConfig, mode: &mut DisplayMode) -> bool {
        let old = *mode;
        if ui.available_width() < 120. {
            let label = if old == DisplayMode::Hex {
                "HEX"
            } else {
                "UTF-8"
            };
            if ui.button(label).on_hover_text("切换 UTF-8 / HEX").clicked() {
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
            ["UTF-8", "HEX"],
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
            self.rx_follow_pending |= self.rx_search_position;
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

    fn filter_summary(&mut self, ui: &mut egui::Ui, t: &ThemeConfig) {
        if !self.filters.active() {
            return;
        }
        let rules = self.filters.active_rule_count();
        let summary = match (self.filters.has_search(), rules) {
            (true, 0) => "搜索中".to_owned(),
            (true, _) => format!("搜索中 · {rules} 条规则"),
            (false, _) => format!("{rules} 条筛选规则"),
        };
        if ui
            .link(controls::secondary(t, summary).color(t.logo_color))
            .on_hover_text("查看搜索与筛选")
            .clicked()
        {
            self.sidebar = Some(Tool::Filter);
            self.filters.focus_search();
        }
    }

    fn clear_records(&mut self) {
        self.rx_buffer.clear();
        self.cached_rx_lines.clear();
        self.log_cache = LogCache::default();
        self.rx_bytes = 0;
        self.tx_bytes = 0;
        self.omitted_rx_bytes = 0;
        self.omitted_tx_bytes = 0;
        self.rx_dirty = false;
        self.rx_search_position = false;
        self.rx_follow_pending = false;
        self.filters.invalidate();
        self.filters.refresh(&self.cached_rx_lines);
    }

    fn receive(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        let w = ui.available_width();
        self.filters.refresh(&self.cached_rx_lines);
        let filtering = self.sidebar == Some(Tool::Filter);
        let inline_summary = w >= 480.;
        ui.horizontal(|ui| {
            if w >= 290. {
                controls::heading(ui, t, Icon::Wave, "收发记录");
                if inline_summary {
                    self.filter_summary(ui, t);
                }
            } else if w >= 220. {
                ui.label(controls::title(t, "收发记录"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if w < 290. {
                    ui.spacing_mut().item_spacing.x = 3.;
                }
                if controls::tool(ui, t, Icon::Trash, "清空收发记录", None).clicked()
                    && (!self.rx_buffer.is_empty() || self.rx_bytes != 0 || self.tx_bytes != 0)
                {
                    self.clear_records();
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
                if w >= 290. {
                    ui.separator();
                }
                if w >= 176.
                    && ui
                        .add_enabled_ui(!self.paused, |ui| {
                            Self::mode(ui, t, &mut self.rx_display_mode)
                        })
                        .inner
                {
                    self.rx_dirty = true;
                    self.refresh_rx_display();
                }
            });
        });
        if w < 176.
            && ui
                .add_enabled_ui(!self.paused, |ui| {
                    Self::mode(ui, t, &mut self.rx_display_mode)
                })
                .inner
        {
            self.rx_dirty = true;
            self.refresh_rx_display();
        }
        if !inline_summary && !filtering {
            self.filter_summary(ui, t);
        }
        if self.omitted_rx_bytes != 0 || self.omitted_tx_bytes != 0 {
            ui.label(
                controls::secondary(
                    t,
                    format!(
                        "界面繁忙时已省略收发记录 · 接收 {} · 发送 {}",
                        format_bytes(self.omitted_rx_bytes),
                        format_bytes(self.omitted_tx_bytes)
                    ),
                )
                .color(t.logo_color),
            )
            .on_hover_text(format!(
                "接收 {} B · 发送 {} B",
                self.omitted_rx_bytes, self.omitted_tx_bytes
            ));
        }
        self.filters.refresh(&self.cached_rx_lines);
        self.rx_follow_pending |=
            self.rx_search_position && (!filtering || !self.filters.has_search_hits());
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
            } else if self.is_open() {
                ("等待数据", "串口已连接，收到的数据将在这里显示")
            } else if self.is_connecting() {
                ("正在打开串口", "连接成功后将在这里显示收发记录")
            } else if self.is_closing() {
                ("正在关闭串口", "关闭完成后可重新连接")
            } else {
                ("等待连接", "选择串口并打开连接，即可接收数据")
            };
            let title = egui::WidgetText::from(controls::title(t, title)).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                w,
                egui::TextStyle::Heading,
            );
            controls::paint_centered_text(
                p,
                c + egui::vec2(0., if large { 24. } else { 0. }),
                egui::Align::Center,
                title,
                t.text_color,
            );
            if large {
                let subtitle = egui::WidgetText::from(controls::secondary(t, sub)).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    w,
                    egui::TextStyle::Small,
                );
                controls::paint_centered_text(
                    p,
                    c + egui::vec2(0., 51.),
                    egui::Align::Center,
                    subtitle,
                    controls::muted(t),
                );
            }
        } else {
            let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
            let row_step = row_h + ui.spacing().item_spacing.y;
            let row_count = self.filters.visible.len();
            let jump = self.filters.take_jump(filtering);
            let follow = std::mem::take(&mut self.rx_follow_pending) && self.is_auto_scroll;
            let mut scroll = controls::scroll_area(egui::ScrollArea::both())
                .id_salt("rx")
                .content_margin(egui::Margin::same(controls::SCROLL_INSET))
                .auto_shrink([false, false])
                .min_scrolled_height(0.)
                .stick_to_bottom(self.is_auto_scroll && jump.is_none());
            if let Some(jump) = jump {
                let line = &self.cached_rx_lines[self.filters.visible[jump.row]];
                let x = self.filters.target_x(ui, line, t, jump.bytes);
                let y = jump.row as f32 * row_step;
                let offset = egui::vec2(
                    (x - area.width() * 0.2).max(0.),
                    (y - area.height() * 0.3).max(0.),
                );
                scroll = scroll.scroll_offset(offset);
                self.rx_search_position = true;
                ui.ctx().request_repaint();
            } else if follow {
                // An offset after the last row is clamped to the real bottom by egui.
                scroll = scroll.vertical_scroll_offset(row_count as f32 * row_step);
                if self.rx_search_position {
                    scroll = scroll.horizontal_scroll_offset(0.);
                }
                self.rx_search_position = false;
                ui.ctx().request_repaint();
            }
            scroll.show_rows(ui, row_h, row_count, |ui, rows| {
                // The two-axis viewport can pan past the leading content margins.
                // Keep the native overlay bars outside the painted data at every offset.
                let mut clip = ui.clip_rect();
                clip.max -= egui::Vec2::splat(f32::from(controls::SCROLL_INSET));
                ui.shrink_clip_rect(clip);
                self.filters
                    .prepare_regex_highlights(&self.cached_rx_lines, rows.clone());
                let viewport_start = rows.start;
                for i in rows {
                    let line = &self.cached_rx_lines[self.filters.visible[i]];
                    ui.add(self.filters.label(i, line, t, viewport_start));
                }
            });
        }
    }

    fn send(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        let w = ui.available_width();
        if ui.available_height() > 72. {
            ui.horizontal(|ui| {
                // 保留图标、间距和格式切换按钮的宽度，窄窗只缩短标题文字。
                let title =
                    if w < 4. * t.heading_font_size as f32 + controls::body_font(t).size * 6. {
                        "发送"
                    } else {
                        "数据发送"
                    };
                controls::heading(ui, t, Icon::Send, title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if Self::mode(ui, t, &mut self.tx_display_mode) {
                        self.note_draft_edit();
                    }
                });
            });
            ui.add_space(3.);
        }
        let area = ui.available_rect_before_wrap();
        if !area.is_positive() {
            return;
        }
        let mut validation = Self::validate_payload(&self.tx_text, self.tx_display_mode);
        let mut invalid = !self.tx_text.is_empty() && validation.is_err();
        let recoverable = self.has_recoverable_draft();
        let footer_height = if (invalid || recoverable) && area.height() >= 38. {
            21.
        } else {
            0.
        };
        let gap = (w * 0.025).clamp(4., 8.);
        let bottom = area.bottom() - footer_height;
        let mut send_rect = egui::Rect::from_min_max(area.min, egui::pos2(area.right(), bottom));
        let stop_rect = (self.timer.active_count() != 0).then(|| {
            let mut rect = send_rect;
            rect.set_left(area.right() - (w * 0.12).clamp(61., 74.));
            send_rect.set_right(rect.left() - gap);
            rect
        });
        send_rect.set_left(send_rect.right() - (w * 0.16).clamp(50., 96.));
        let input = egui::Rect::from_min_max(area.min, egui::pos2(send_rect.left() - gap, bottom));
        let input_radius = t.control_radius(input.size());
        let mut enter = false;
        let mut focused = false;
        let mut changed = false;
        let hex = self.tx_display_mode == DisplayMode::Hex;
        let help = if hex {
            "输入十六进制字节，例如 01 03 FF。按 Ctrl + Enter 发送"
        } else {
            "文本以 UTF-8 字节发送。按 Ctrl + Enter 发送"
        };
        if input.is_positive() {
            ui.painter().rect(
                input,
                input_radius,
                t.widget_bg_color,
                controls::line(t),
                egui::StrokeKind::Inside,
            );
            let hint = if input.width() < 250. {
                if hex {
                    "输入 HEX"
                } else {
                    "输入 UTF-8 文本"
                }
            } else if hex {
                "输入 HEX，例如 01 03 FF，按 Ctrl + Enter 发送"
            } else {
                "输入 UTF-8 文本，按 Ctrl + Enter 发送"
            };
            let line_height = ui.text_style_height(&egui::TextStyle::Body);
            let inner = send_text_bounds(input, input_radius, line_height);
            if inner.is_positive() {
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.shrink_clip_rect(inner);
                    controls::scroll_area(egui::ScrollArea::vertical())
                        .id_salt("tx")
                        .content_margin(egui::Margin::symmetric(controls::SCROLL_INSET, 0))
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
                            let response = ui
                                .add(
                                    controls::multiline(&mut self.tx_text, t, hint)
                                        .id(id)
                                        .min_size(egui::vec2(ui.available_width(), inner.height()))
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(1)
                                        .frame(egui::Frame::NONE),
                                )
                                .on_hover_text(
                                    validation.err().filter(|_| invalid).unwrap_or(help),
                                );
                            focused = response.has_focus();
                            changed = response.changed();
                        });
                });
            }
        }
        if changed {
            self.note_draft_edit();
            validation = Self::validate_payload(&self.tx_text, self.tx_display_mode);
            let now_invalid = !self.tx_text.is_empty() && validation.is_err();
            if now_invalid != invalid {
                ui.ctx().request_repaint();
            }
            invalid = now_invalid;
        }
        if input.is_positive() && (focused || invalid) {
            let color = if invalid {
                t.btn_close_bg
            } else {
                t.logo_color
            };
            ui.painter().rect_stroke(
                input,
                input_radius,
                egui::Stroke::new(1., color),
                egui::StrokeKind::Inside,
            );
        }
        let pending = self.send_pending();
        let disabled_reason = if pending {
            Some("正在等待串口发送确认")
        } else if self.is_closing() {
            Some("正在关闭串口")
        } else if self.is_connecting() {
            Some("正在打开串口")
        } else if !self.is_open() {
            Some("请先打开串口")
        } else {
            validation.err()
        };
        let can_send = disabled_reason.is_none();
        let button_text = if pending { "发送中…" } else { "发送" };
        let (foreground, background) = if can_send {
            (egui::Color32::WHITE, t.logo_color)
        } else {
            (controls::muted(t), t.widget_bg_color)
        };
        let button = egui::Button::new(egui::RichText::new(button_text).strong().color(foreground))
            .fill(background)
            .wrap_mode(egui::TextWrapMode::Extend)
            .corner_radius(t.control_radius(send_rect.size()));
        let response = ui
            .scope_builder(egui::UiBuilder::new().max_rect(send_rect), |ui| {
                if !can_send {
                    ui.disable();
                }
                ui.put(send_rect, button)
            })
            .inner;
        if let Some(reason) = disabled_reason {
            response
                .on_hover_text(reason)
                .on_disabled_hover_text(reason);
        } else if response.on_hover_text("Ctrl + Enter").clicked() || enter {
            self.send_data(tx);
        }
        if let Some(rect) = stop_rect {
            self.quick_stop_timers(ui, t, rect);
        }

        if footer_height > 0. {
            let footer = egui::Rect::from_min_max(
                egui::pos2(area.left(), send_rect.bottom() + 2.),
                area.max,
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
                ui.horizontal(|ui| {
                    if recoverable {
                        let can_restore = self.tx_text.is_empty();
                        let restore =
                            ui.add_enabled(can_restore, egui::Button::new("恢复草稿").small());
                        if restore
                            .on_hover_text(
                                self.recoverable_drafts
                                    .front()
                                    .map_or_else(String::new, SendDraft::unconfirmed),
                            )
                            .on_disabled_hover_text("请先复制并清空当前草稿")
                            .clicked()
                        {
                            self.restore_draft();
                        }
                    }
                    if let Some(error) = validation.err().filter(|_| invalid) {
                        let (icon, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(13.), egui::Sense::hover());
                        Icon::Warning.paint(ui.painter(), icon.center(), 13., t.btn_close_bg);
                        ui.add(
                            egui::Label::new(controls::secondary(t, error).color(t.btn_close_bg))
                                .truncate(),
                        )
                        .on_hover_text(error);
                    }
                });
            });
        }
    }

    fn dialog_open(&self) -> bool {
        self.commands.dialog_open() || self.timer.dialog_open()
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
        let dialog_open = self.dialog_open();
        if ui.is_enabled() && !dialog_open && !egui::Popup::is_any_open(ui.ctx()) {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)) {
                self.sidebar = Some(Tool::Filter);
                self.filters.focus_search();
            }
            if self.sidebar.is_some()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.sidebar = None;
            }
        }
        let action = ui
            .scope_builder(egui::UiBuilder::new().max_rect(available), |ui| {
                ui.shrink_clip_rect(available);
                if dialog_open {
                    ui.disable();
                }
                self.show_workbench(ui, t, tx, layout)
            })
            .inner;
        match action {
            Some(CommandAction::Fill(command)) => {
                self.tx_text = command.content;
                self.tx_display_mode = command.format;
                self.note_draft_edit();
                let _ = tx.try_send(AppEvent::ToastRequest {
                    text: "已填入发送框".to_owned(),
                    is_error: false,
                });
            }
            Some(CommandAction::Send(command)) => {
                self.send_payload(&command.content, command.format, tx);
            }
            Some(CommandAction::Timer(command)) => {
                self.timer.edit_new_from_command(command, self.add_crlf);
            }
            None => {}
        }
        if ui.is_enabled() && self.dialog_open() {
            ui.painter().rect_filled(
                available,
                t.panel_radius(),
                egui::Color32::from_black_alpha(48),
            );
            if self.timer.dialog_open() {
                self.show_timer_dialog(ui.ctx(), t);
            } else {
                self.commands.show_dialog(ui.ctx(), t, tx);
            }
        }
    }

    fn show_workbench(
        &mut self,
        ui: &mut egui::Ui,
        t: &ThemeConfig,
        tx: &Sender<AppEvent>,
        layout: &mut ThreePanelLayout,
    ) -> Option<CommandAction> {
        let rects = layout.compute(
            ui.available_rect_before_wrap(),
            t.ui_spacing,
            self.sidebar.is_some(),
        );
        let panel =
            |ui: &mut egui::Ui, rect: egui::Rect, id: &str, body: &mut dyn FnMut(&mut egui::Ui)| {
                if !rect.is_positive() {
                    return;
                }
                controls::card(ui, t, rect);
                let inner = rect.shrink2(egui::vec2(
                    (rect.width() * 0.07).min(17.),
                    (rect.height() * 0.1).min(14.),
                ));
                ui.scope_builder(egui::UiBuilder::new().id_salt(id).max_rect(inner), |ui| {
                    ui.shrink_clip_rect(inner.expand(2.));
                    body(ui);
                });
            };
        panel(ui, rects.connection, "connection", &mut |ui| {
            ui.horizontal(|ui| controls::heading(ui, t, Icon::Sliders, "串口设置"));
            ui.add_space(6.);
            ui.separator();
            ui.add_space(6.);
            controls::scroll_area(egui::ScrollArea::vertical())
                .id_salt("settings")
                .min_scrolled_height(0.)
                .auto_shrink([false, false])
                .show(ui, |ui| self.config(ui, t, tx));
        });
        panel(ui, rects.receive, "receive", &mut |ui| {
            self.receive(ui, t, tx)
        });
        panel(ui, rects.send, "send", &mut |ui| self.send(ui, t, tx));
        let action = self
            .sidebar
            .zip(rects.tools)
            .and_then(|(tool, rect)| self.show_sidebar(ui, t, tx, tool, rect));
        layout.handle_splitters(ui, &rects, tx);
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimum_window_keeps_the_main_controls_visible_with_and_without_the_sidebar() {
        use crate::core::theme::{MIN_VISUAL_HEIGHT, MIN_VISUAL_WIDTH};

        let theme = ThemeConfig::default();
        let height =
            MIN_VISUAL_HEIGHT - theme.title_bar_height as f32 - 42. - 3. * theme.ui_spacing;
        let width = MIN_VISUAL_WIDTH - 2. * theme.ui_spacing;
        for show_tools in [false, true] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            let (tx, _) = flume::unbounded();
            let mut terminal = Terminal {
                selected_port: "COM7".to_owned(),
                rx_display_mode: DisplayMode::Hex,
                sidebar: show_tools.then_some(Tool::Filter),
                ..Default::default()
            };
            terminal.rx_buffer.push(Packet::data(
                chrono::Local::now(),
                vec![0xAF, 0x02, 0xBE],
                false,
            ));
            terminal.rx_dirty = true;
            terminal.refresh_rx_display();
            let mut layout = ThreePanelLayout::default();
            let mut render = || {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        controls::apply_theme(ui, &theme);
                        let _ = terminal.show_workbench(ui, &theme, &tx, &mut layout);
                    },
                );
                output.textures_delta.clear();
                output
            };
            render();
            let output = render();
            let mut labels = vec![
                "COM7",
                "115200",
                "打开串口",
                "收发记录",
                "AF 02 BE",
                "数据发送",
                "发送",
            ];
            if show_tools {
                labels.push("搜索与筛选");
            }
            for label in labels {
                assert!(
                    output.shapes.iter().any(|shape| matches!(
                        &shape.shape,
                        egui::Shape::Text(text) if text.galley.job.text == label
                            && shape.clip_rect.contains_rect(text.visual_bounding_rect())
                    )),
                    "tools visible {show_tools}: {label}",
                );
            }
        }
    }

    #[test]
    fn serial_configuration_centers_labels_next_to_values_at_larger_sizes() {
        for (size, scale) in [(14, 1.), (20, 1.25)] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            let theme = ThemeConfig {
                body_font_size: size,
                ..Default::default()
            };
            let (tx, _rx) = flume::unbounded();
            let mut terminal = Terminal {
                selected_port: "COM7".to_owned(),
                ..Default::default()
            };
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(240., 450.),
                )),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut output = ctx.run_ui(input, |ui| {
                controls::apply_theme(ui, &theme);
                terminal.config(ui, &theme, &tx);
            });
            output.textures_delta.clear();
            let bounds = |value: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == value => {
                            Some(text.visual_bounding_rect())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("找不到绘制文本 {value}"))
            };
            for (label, value) in [
                ("串口", "COM7"),
                ("波特率", "115200"),
                ("数据位", "8"),
                ("校验位", "无"),
                ("停止位", "1"),
            ] {
                let label_bounds = bounds(label);
                let value_bounds = bounds(value);
                assert!(label_bounds.right() + 8. <= value_bounds.left(), "{label}");
                assert!(
                    (label_bounds.center().y - value_bounds.center().y).abs() <= 2.,
                    "{label}: {label_bounds:?} vs. {value_bounds:?}"
                );
            }
        }
    }

    fn events() -> (serial::EventSender, EventReceiver) {
        serial::event_channel(egui::Context::default())
    }

    fn queue_data(events: &serial::EventSender, direction: CaptureDirection, bytes: &[u8]) {
        assert!(events.data(direction, chrono::Local::now(), bytes, None));
    }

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
        terminal.connection = ConnectionState::Open;
        assert!(terminal.send_payload("01 FE", DisplayMode::Hex, &app_tx));
        assert!(
            matches!(rx.try_recv(), Ok(BackgroundCommand::Send { bytes, editor: None }) if bytes == [0x01, 0xFE, 13, 10])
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
        assert_eq!(terminal.connection, ConnectionState::Closed);
        assert!(terminal.tx_text.is_empty());
    }

    #[test]
    fn pause_freezes_the_display_while_rx_and_tx_are_recorded() {
        let (app_tx, _) = flume::unbounded();
        let (events, rx) = events();
        let mut terminal = Terminal {
            bg_rx: rx,
            ..Terminal::default()
        };

        queue_data(&events, CaptureDirection::Rx, b"before\n");
        terminal.handle_background_events(&app_tx);
        terminal.refresh_rx_display();
        let frozen: Vec<_> = terminal
            .cached_rx_lines
            .iter()
            .map(|line| line.text.as_ref().clone())
            .collect();

        terminal.paused = true;
        queue_data(&events, CaptureDirection::Rx, b"after\n");
        queue_data(&events, CaptureDirection::Tx, b"sent");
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
    fn search_reveals_a_long_row_then_returns_to_live_logs() {
        let ctx = egui::Context::default();
        let theme = ThemeConfig::default();
        let (tx, _events) = flume::unbounded();
        let time = chrono::Local::now();
        let mut term = Terminal::default();
        for row in 0..100 {
            let line = if row == 15 {
                format!("{}needle\n", "W".repeat(180))
            } else {
                format!("record {row}\n")
            };
            term.rx_buffer
                .push(Packet::data(time, line.into_bytes(), false));
        }
        term.rx_dirty = true;
        term.refresh_rx_display();

        let offset = |term: &mut Terminal| {
            let mut scroll_id = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(520., 260.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    scroll_id = Some(ui.make_persistent_id(egui::IdSalt::new("rx")));
                    term.receive(ui, &theme, &tx);
                },
            );
            output.textures_delta.clear();
            egui::scroll_area::State::load(&ctx, scroll_id.unwrap())
                .unwrap()
                .clamped_offset()
        };

        let initial_tail = offset(&mut term).y;
        term.sidebar = Some(Tool::Filter);
        term.filters.set_test_search("needle");
        let match_position = offset(&mut term);
        assert!(match_position.x > 300., "{match_position:?}");
        assert!(match_position.y > 0. && match_position.y < initial_tail);
        assert_eq!(offset(&mut term), match_position);

        term.rx_buffer
            .push(Packet::data(time, b"new record\n".to_vec(), false));
        term.rx_dirty = true;
        term.refresh_rx_display();
        let live_position = offset(&mut term);
        assert_eq!(live_position.x, 0.);
        assert!(live_position.y > initial_tail);

        term.filters.set_test_search("needle");
        assert!(offset(&mut term).x > 300.);
        term.filters.set_test_search("no matching records");
        let no_match_position = offset(&mut term);
        assert_eq!(no_match_position.x, 0.);
        assert!(no_match_position.y > match_position.y);

        term.filters.set_test_search("needle");
        assert!(offset(&mut term).x > 300.);
        term.sidebar = None;
        let collapsed_position = offset(&mut term);
        assert_eq!(collapsed_position.x, 0.);
        assert!(collapsed_position.y > match_position.y);
    }

    #[test]
    fn failed_queue_preserves_draft_and_history() {
        let (tx, rx) = flume::bounded(1);
        let mut term = Terminal {
            connection: ConnectionState::Open,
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
        let (events, queue) = events();
        let mut term = Terminal {
            connection: ConnectionState::Open,
            tx_text: "01 FE".into(),
            tx_display_mode: DisplayMode::Hex,
            add_crlf: true,
            bg_tx: commands,
            bg_rx: queue,
            ..Terminal::default()
        };
        term.send_data(&tx);
        let Ok(BackgroundCommand::Send {
            bytes,
            editor: Some(_),
        }) = receiver.try_recv()
        else {
            panic!("未发送数据")
        };
        assert_eq!(bytes, [1, 254, 13, 10]);
        assert_eq!(term.tx_bytes, 0);
        assert!(term.rx_buffer.is_empty());
        assert!(term.send_pending());
        queue_data(&events, CaptureDirection::Tx, &bytes);
        queue_data(&events, CaptureDirection::Rx, b"ok");
        term.handle_background_events(&tx);
        assert!(term.send_pending());
        assert_eq!((term.tx_bytes, term.rx_bytes), (4, 2));
        assert_eq!(term.rx_buffer.len(), 2);
        assert!(events.control(BackgroundEvent::EditorDrained));
        term.handle_background_events(&tx);
        assert!(!term.send_pending());
    }

    #[test]
    fn display_overflow_counts_bytes_and_breaks_the_rx_record() {
        let (app_tx, _) = flume::unbounded();
        let (events, event_rx) = events();
        let mut terminal = Terminal {
            bg_rx: event_rx,
            ..Terminal::default()
        };
        for _ in 1..serial::DISPLAY_QUEUE_CAPACITY {
            queue_data(&events, CaptureDirection::Rx, b"x\n");
        }
        queue_data(&events, CaptureDirection::Rx, b"left");
        queue_data(&events, CaptureDirection::Rx, b"lost");
        queue_data(&events, CaptureDirection::Tx, b"out");
        terminal.handle_background_events(&app_tx);

        queue_data(&events, CaptureDirection::Rx, b"right\n");
        terminal.handle_background_events(&app_tx);
        terminal.refresh_rx_display();

        assert_eq!(
            terminal.rx_bytes,
            2 * (serial::DISPLAY_QUEUE_CAPACITY - 1) as u64 + 14
        );
        assert_eq!(terminal.tx_bytes, 3);
        assert_eq!(terminal.omitted_rx_bytes, 4);
        assert_eq!(terminal.omitted_tx_bytes, 3);
        let lines = &terminal.cached_rx_lines;
        assert_eq!(lines[lines.len() - 2].text.as_str(), "left");
        assert_eq!(lines[lines.len() - 1].text.as_str(), "right");
    }

    #[test]
    fn closing_waits_for_acknowledgement_and_keeps_preceding_events() {
        let (app_tx, toasts) = flume::unbounded();
        let (commands, command_rx) = flume::bounded(serial::COMMAND_QUEUE_CAPACITY);
        let (events, event_rx) = events();
        let mut terminal = Terminal {
            connection: ConnectionState::Open,
            bg_tx: commands,
            bg_rx: event_rx,
            ..Terminal::default()
        };
        for _ in 0..serial::COMMAND_QUEUE_CAPACITY {
            assert!(terminal.send_payload("x", DisplayMode::Ascii, &app_tx));
        }
        assert!(!terminal.send_payload("x", DisplayMode::Ascii, &app_tx));
        assert!(matches!(
            toasts.try_recv(),
            Ok(AppEvent::ToastRequest { is_error: true, .. })
        ));

        let ctx = egui::Context::default();
        terminal.toggle_port(&app_tx, ctx.clone());
        terminal.toggle_port(&app_tx, ctx);
        assert!(terminal.is_closing());
        assert!(toasts.is_empty());

        assert_eq!(command_rx.len(), serial::COMMAND_QUEUE_CAPACITY);
        assert!(terminal.close_requested.load(Ordering::Relaxed));
        queue_data(&events, CaptureDirection::Tx, b"AB");
        assert!(events.control(BackgroundEvent::Closed(None)));
        terminal.handle_background_events(&app_tx);

        assert_eq!(terminal.connection, ConnectionState::Closed);
        assert_eq!(terminal.tx_bytes, 2);
        assert_eq!(terminal.rx_buffer.len(), 2);
        assert!(matches!(
            terminal.rx_buffer.as_slices().0.last(),
            Some(Packet::SessionBoundary)
        ));
        assert!(matches!(
            toasts.try_recv(),
            Ok(AppEvent::ToastRequest { text, is_error: false }) if text == "串口已关闭"
        ));
    }

    #[test]
    fn failed_editor_send_preserves_new_draft_and_keeps_failed_draft_recoverable() {
        let (app_tx, _) = flume::unbounded();
        let (commands, command_rx) = flume::unbounded();
        let (events, event_rx) = events();
        let mut terminal = Terminal {
            connection: ConnectionState::Open,
            tx_text: String::from("01 FE"),
            tx_display_mode: DisplayMode::Hex,
            add_crlf: true,
            bg_tx: commands,
            bg_rx: event_rx,
            ..Terminal::default()
        };

        terminal.send_data(&app_tx);
        assert!(terminal.send_pending());
        assert_eq!(command_rx.len(), 1);
        terminal.tx_text = String::from("new draft");
        terminal.tx_display_mode = DisplayMode::Ascii;
        terminal.add_crlf = false;
        terminal.note_draft_edit();
        assert!(events.control(BackgroundEvent::Closed(Some(String::from("写入错误")))));
        terminal.handle_background_events(&app_tx);

        assert!(!terminal.send_pending());
        assert!(terminal.has_recoverable_draft());
        terminal.restore_draft();
        assert_eq!(terminal.tx_text, "new draft");
        assert!(!terminal.add_crlf);
        terminal.tx_text.clear();
        terminal.restore_draft();
        assert_eq!(terminal.tx_text, "01 FE");
        assert_eq!(terminal.tx_display_mode, DisplayMode::Hex);
        assert!(terminal.add_crlf);
        assert!(!terminal.has_recoverable_draft());
    }

    #[test]
    fn failed_editor_send_restores_the_untouched_editor() {
        let (app_tx, _) = flume::unbounded();
        let (commands, command_rx) = flume::unbounded();
        let (events, event_rx) = events();
        let mut terminal = Terminal {
            connection: ConnectionState::Open,
            tx_text: String::from("01 FE"),
            tx_display_mode: DisplayMode::Hex,
            bg_tx: commands,
            bg_rx: event_rx,
            ..Terminal::default()
        };

        terminal.send_data(&app_tx);
        assert!(terminal.tx_text.is_empty());
        assert_eq!(command_rx.len(), 1);
        assert!(events.control(BackgroundEvent::Closed(Some(String::from("写入错误")))));
        terminal.handle_background_events(&app_tx);

        assert!(!terminal.send_pending());
        assert!(!terminal.has_recoverable_draft());
        assert_eq!(terminal.tx_text, "01 FE");
        assert_eq!(terminal.tx_display_mode, DisplayMode::Hex);
    }

    #[test]
    fn port_scan_preserves_selection_if_still_available() {
        let (sender, receiver) = flume::bounded(1);
        let mut term = Terminal {
            selected_port: "COM9".into(),
            port_scan: Some(receiver),
            ..Terminal::default()
        };
        let (tx, _notices) = flume::unbounded();
        sender
            .try_send(Ok(vec!["COM8".into(), "COM9".into()]))
            .unwrap();
        term.poll_ports(&egui::Context::default(), &tx);
        assert_eq!(term.selected_port, "COM9");
        assert_eq!(term.available_ports.len(), 2);
        assert!(term.port_scan.is_none());
    }

    #[test]
    fn byte_units_use_decimal_boundaries() {
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_500), "1.50 KB");
        assert_eq!(format_bytes(999_999), "1.00 MB");
        assert_eq!(format_bytes(1_000_000_000), "1.00 GB");
        assert_eq!(format_bytes(12_500_000_000_000), "12.50 TB");
        assert_eq!(format_bytes(u64::MAX), "18.45 EB");
    }

    #[test]
    fn clear_resets_counts_and_omissions_even_without_visible_rows() {
        let mut term = Terminal {
            rx_bytes: 20,
            tx_bytes: 10,
            omitted_rx_bytes: 20,
            ..Terminal::default()
        };
        term.clear_records();
        assert_eq!(
            (
                term.rx_bytes,
                term.tx_bytes,
                term.omitted_rx_bytes,
                term.omitted_tx_bytes
            ),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn payload_limit_is_checked_before_queueing() {
        assert!(Terminal::decode_payload(
            &"a".repeat(MAX_PAYLOAD_BYTES + 1),
            DisplayMode::Ascii,
            false
        )
        .is_err());
        assert!(Terminal::decode_payload(
            &"AB ".repeat(MAX_PAYLOAD_BYTES + 1),
            DisplayMode::Hex,
            false
        )
        .is_err());
        assert!(
            Terminal::decode_payload(&"a".repeat(MAX_PAYLOAD_BYTES), DisplayMode::Ascii, true)
                .is_ok()
        );
    }

    #[test]
    fn hex_requires_bytes_even_if_crlf_is_enabled() {
        for input in ["", " \u{3000}", "F", "GG"] {
            assert!(Terminal::validate_payload(input, DisplayMode::Hex).is_err());
            assert!(Terminal::decode_payload(input, DisplayMode::Hex, true).is_err());
        }
        assert_eq!(
            Terminal::decode_payload("01 FE", DisplayMode::Hex, true).unwrap(),
            [0x01, 0xFE, 13, 10]
        );
    }
}
