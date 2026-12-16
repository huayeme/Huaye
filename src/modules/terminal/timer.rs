use super::serial::{BackgroundCommand, TimedId, TimedProgress, TimedSend};
use super::Terminal;
use crate::components::{controls, icons::Icon};
use crate::core::{
    commands::StoredCommand, config::DisplayMode, events::AppEvent, theme::ThemeConfig,
};
use eframe::egui::{self, Align, RichText, Ui};
use flume::Sender;
use std::sync::Arc;
use std::time::Duration;

const MAX_TASKS: usize = 64;
const MIN_INTERVAL_MS: u32 = 1;

#[derive(Clone)]
struct TaskConfig {
    name: String,
    content: String,
    format: DisplayMode,
    crlf: bool,
    interval_ms: u32,
    count: u32,
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            content: String::new(),
            format: DisplayMode::Ascii,
            crlf: false,
            interval_ms: 1000,
            count: 10,
        }
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Completed,
    Stopped,
    Disconnected,
    DisconnectedBeforeStart,
}

#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Active(Arc<TimedProgress>),
    Finished {
        outcome: Outcome,
        sent: u64,
    },
}

impl Status {
    fn progress(&self) -> Option<&TimedProgress> {
        match self {
            Self::Active(progress) => Some(progress),
            _ => None,
        }
    }

    fn can_stop(&self) -> bool {
        self.progress()
            .is_some_and(|progress| !progress.is_stopping())
    }

    fn summary(&self) -> (&'static str, u64) {
        match self {
            Self::Idle => ("未启动", 0),
            Self::Active(progress) if progress.is_stopping() => ("停止中", progress.sent()),
            Self::Active(progress) if progress.is_running() => ("运行中", progress.sent()),
            Self::Active(_) => ("等待启动", 0),
            Self::Finished { outcome, sent } => (
                match outcome {
                    Outcome::Completed => "已完成",
                    Outcome::Stopped => "已停止",
                    Outcome::Disconnected => "串口已断开",
                    Outcome::DisconnectedBeforeStart => "断开前未启动",
                },
                *sent,
            ),
        }
    }
}

struct Task {
    id: TimedId,
    config: TaskConfig,
    status: Status,
}

impl Task {
    fn name(&self) -> String {
        if self.config.name.is_empty() {
            format!("任务 {}", self.id)
        } else {
            self.config.name.clone()
        }
    }

    fn can_start(&self) -> bool {
        self.status.progress().is_none()
            && Terminal::validate_payload(&self.config.content, self.config.format).is_ok()
    }
}

struct Editor {
    id: Option<TimedId>,
    config: TaskConfig,
}

#[derive(Default)]
pub(super) struct TimerPanel {
    tasks: Vec<Task>,
    last_id: TimedId,
    editor: Option<Editor>,
}

impl TimerPanel {
    fn add(&mut self, config: TaskConfig) -> Option<TimedId> {
        if self.tasks.len() >= MAX_TASKS {
            return None;
        }
        self.last_id += 1;
        self.tasks.push(Task {
            id: self.last_id,
            config,
            status: Status::Idle,
        });
        Some(self.last_id)
    }

    fn get_mut(&mut self, id: TimedId) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.editor.is_some()
    }

    pub(super) fn has_capacity(&self) -> bool {
        self.tasks.len() < MAX_TASKS
    }

    pub(super) fn edit_new_from_command(&mut self, command: StoredCommand, crlf: bool) {
        if self.has_capacity() {
            self.editor = Some(Editor {
                id: None,
                config: TaskConfig {
                    name: command.name,
                    content: command.content,
                    format: command.format,
                    crlf,
                    ..TaskConfig::default()
                },
            });
        }
    }

    pub(super) fn active_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| task.status.progress().is_some())
            .count()
    }

    fn can_stop(&self) -> bool {
        self.tasks.iter().any(|task| task.status.can_stop())
    }

    fn stop_all(&self) {
        for progress in self.tasks.iter().filter_map(|task| task.status.progress()) {
            progress.stop();
        }
    }

    pub(super) fn finish(
        &mut self,
        id: TimedId,
        run: &Arc<TimedProgress>,
        sent: u64,
        stopped: bool,
    ) {
        if let Some(task) = self.get_mut(id).filter(
            |task| matches!(&task.status, Status::Active(current) if Arc::ptr_eq(current, run)),
        ) {
            task.status = Status::Finished {
                outcome: if stopped {
                    Outcome::Stopped
                } else {
                    Outcome::Completed
                },
                sent,
            };
        }
    }

    pub(super) fn disconnect(&mut self) {
        for task in &mut self.tasks {
            if let Some(progress) = task.status.progress() {
                task.status = Status::Finished {
                    outcome: if progress.is_running() {
                        Outcome::Disconnected
                    } else {
                        Outcome::DisconnectedBeforeStart
                    },
                    sent: progress.sent(),
                };
            }
        }
    }

    fn edit(&mut self, id: TimedId) {
        if let Some(task) = self
            .get_mut(id)
            .filter(|task| task.status.progress().is_none())
        {
            self.editor = Some(Editor {
                id: Some(id),
                config: task.config.clone(),
            });
        }
    }

    fn remove(&mut self, id: TimedId) {
        self.tasks
            .retain(|task| task.id != id || task.status.progress().is_some());
    }
}

impl Terminal {
    fn start_timed_task(&mut self, id: TimedId, tx: &Sender<AppEvent>) -> bool {
        if let Some(reason) = self.send_unavailable() {
            Self::error(tx, reason);
            return false;
        }
        let Some(task) = self.timer.get_mut(id).filter(|task| task.can_start()) else {
            return false;
        };
        let config = &task.config;
        let bytes = match Self::decode_payload(&config.content, config.format, config.crlf) {
            Ok(bytes) => bytes,
            Err(error) => {
                Self::error(tx, error);
                return false;
            }
        };
        let progress = Arc::new(TimedProgress::default());
        let command = BackgroundCommand::StartTimed(TimedSend::new(
            id,
            bytes,
            Duration::from_millis(u64::from(config.interval_ms)),
            config.count,
            Arc::clone(&progress),
        ));
        if !self.queue_command(command, tx) {
            return false;
        }
        if let Some(task) = self.timer.get_mut(id) {
            task.status = Status::Active(progress);
        }
        true
    }

    fn start_available_tasks(&mut self, tx: &Sender<AppEvent>) {
        let ready: Vec<_> = self
            .timer
            .tasks
            .iter()
            .filter(|task| task.can_start())
            .map(|task| task.id)
            .collect();
        for id in ready {
            if !self.start_timed_task(id, tx) {
                break;
            }
        }
    }

    pub(super) fn quick_stop_timers(&self, ui: &mut Ui, t: &ThemeConfig, rect: egui::Rect) {
        let count = self.timer.active_count();
        let button = egui::Button::new(format!("全停 {count}"))
            .small()
            .fill(t.btn_close_bg.gamma_multiply(0.13))
            .wrap_mode(egui::TextWrapMode::Extend)
            .corner_radius(t.control_radius(rect.size()));
        let stop = ui
            .add_enabled_ui(self.timer.can_stop(), |ui| ui.put(rect, button))
            .inner
            .on_hover_text(format!("{count} 个定时任务。停止后，已开始的一条会发完。"))
            .on_disabled_hover_text(format!("正在停止 {count} 个定时任务"));
        if controls::button_activated(&stop) {
            self.timer.stop_all();
        }
    }

    pub(super) fn timer_actions(&mut self, ui: &mut Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        let can_add = self.timer.has_capacity();
        if controls::sidebar_add(ui, t, "新增任务", can_add)
            .on_disabled_hover_text(format!("最多创建 {MAX_TASKS} 个任务"))
            .clicked()
        {
            self.timer.editor = Some(Editor {
                id: None,
                config: TaskConfig::default(),
            });
        }
        if self.timer.tasks.is_empty() {
            return;
        }
        let can_start = self.is_open() && self.timer.tasks.iter().any(Task::can_start);
        let start = ui
            .add_enabled(can_start, egui::Button::new("启动可用"))
            .on_hover_text("启动所有已填写有效内容且当前未运行的任务")
            .on_disabled_hover_text(if self.is_open() {
                "没有可启动的任务"
            } else {
                "请先打开串口"
            });
        if controls::button_activated(&start) {
            self.start_available_tasks(tx);
        }
        ui.add_space(2.);
    }

    pub(super) fn stop_all_in_sidebar(&self, ui: &mut Ui) {
        let stop = ui
            .add_enabled(self.timer.can_stop(), egui::Button::new("全停").small())
            .on_hover_text("停止全部定时任务，已开始的一条会发完")
            .on_disabled_hover_text("正在停止全部定时任务");
        if controls::button_activated(&stop) {
            self.timer.stop_all();
        }
    }

    pub(super) fn timer_list(&mut self, ui: &mut Ui, t: &ThemeConfig, tx: &Sender<AppEvent>) {
        if self.timer.tasks.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(22.);
                ui.label(controls::title(t, "暂无定时任务"));
            });
            return;
        }
        let connected = self.is_open();
        let mut action = None;
        for task in &self.timer.tasks {
            let next = ui
                .push_id(task.id, |ui| task_card(ui, t, task, connected))
                .inner;
            action = action.or(next.map(|next| (task.id, next)));
        }
        match action {
            Some((id, TaskAction::Start)) => {
                self.start_timed_task(id, tx);
            }
            Some((id, TaskAction::Edit)) => self.timer.edit(id),
            Some((id, TaskAction::Remove)) => self.timer.remove(id),
            None => {}
        }
    }

    pub(super) fn show_timer_dialog(&mut self, ctx: &egui::Context, t: &ThemeConfig) {
        let Some(mut editor) = self.timer.editor.take() else {
            return;
        };
        let title = if editor.id.is_some() {
            "编辑定时任务"
        } else {
            "新增定时任务"
        };
        let dialog = controls::modal(egui::Id::unique("timer-editor"), t).show(ctx, |ui| {
            let size = ctx.content_rect().size();
            ui.set_width((size.x - 64.).clamp(236., 450.));
            ui.horizontal(|ui| {
                controls::dialog_heading(ui, t, Icon::Clock, title);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if controls::tool(ui, t, Icon::Close, "关闭", None).clicked() {
                        ui.close();
                    }
                });
            });
            ui.separator();
            controls::scroll_area(egui::ScrollArea::vertical())
                .id_salt("timer-fields")
                .max_height((size.y - 150.).clamp(58., 420.))
                .min_scrolled_height(0.)
                .show(ui, |ui| {
                    edit_fields(
                        ui,
                        t,
                        &mut editor.config,
                        &self.tx_text,
                        self.tx_display_mode,
                        self.add_crlf,
                    );
                });
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let save = ui
                    .add(controls::filled_button("保存任务", t.logo_color))
                    .clicked();
                if ui.button("取消").clicked() {
                    ui.close();
                }
                save
            })
            .inner
        });
        if dialog.inner {
            editor.config.name = editor.config.name.trim().to_owned();
            if let Some(id) = editor.id {
                if let Some(task) = self
                    .timer
                    .get_mut(id)
                    .filter(|task| task.status.progress().is_none())
                {
                    task.config = editor.config;
                    task.status = Status::Idle;
                }
            } else if self.timer.add(editor.config).is_some() {
                self.sidebar = Some(super::sidebar::Tool::Timer);
            }
        } else if !dialog.should_close() {
            self.timer.editor = Some(editor);
        }
    }
}

enum TaskAction {
    Start,
    Edit,
    Remove,
}

fn task_card(ui: &mut Ui, t: &ThemeConfig, task: &Task, connected: bool) -> Option<TaskAction> {
    let mut action = None;
    let muted = controls::muted(t);
    let active = task.status.progress();
    let (status, sent) = task.status.summary();
    let config = &task.config;
    let name = task.name();
    let preview = config
        .content
        .chars()
        .take(96)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect::<String>();
    let progress = if config.count == 0 {
        format!("已排空 {sent} 次 · 持续")
    } else {
        format!("已排空 {sent}/{} 次", config.count)
    };
    egui::Frame::NONE
        .fill(t.widget_bg_color)
        .corner_radius(t.ui_rounding)
        .inner_margin(egui::Margin::symmetric(9, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.;
            ui.horizontal(|ui| {
                // Reserve the status width first so arbitrary names stay on one line.
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let label = controls::secondary(t, status);
                    ui.label(if task.status.can_stop() {
                        label.color(t.logo_color)
                    } else {
                        label
                    });
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(&name).truncate())
                            .on_hover_text(&name);
                    });
                });
            });
            let preview = match (config.content.is_empty(), preview.trim().is_empty()) {
                (true, _) => controls::secondary(t, "未填写发送内容"),
                (false, true) => controls::secondary(t, "空白文本"),
                _ => RichText::new(preview).monospace().color(muted),
            };
            ui.add(egui::Label::new(preview).truncate());
            ui.horizontal_wrapped(|ui| {
                let suffix = if config.crlf { " + CRLF" } else { "" };
                ui.label(controls::secondary(
                    t,
                    format!(
                        "{}{suffix} · {} ms",
                        format_label(config.format),
                        config.interval_ms
                    ),
                ));
                ui.label(controls::secondary(t, progress))
                    .on_hover_text("计数依据是驱动输出队列排空，设备接收情况以设备应答为准");
            });
            if config.count != 0 && !matches!(task.status, Status::Idle) {
                ui.add(
                    egui::ProgressBar::new(sent as f32 / config.count as f32)
                        .fill(t.logo_color)
                        .desired_height(4.),
                );
            }
            ui.horizontal(|ui| {
                if let Some(progress) = active {
                    let stop = ui
                        .add_enabled(task.status.can_stop(), egui::Button::new("停止").small())
                        .on_hover_text("已开始的一条会发完");
                    if controls::button_activated(&stop) {
                        progress.stop();
                    }
                } else {
                    let reason = if connected {
                        Terminal::validate_payload(&config.content, config.format).err()
                    } else {
                        Some("请先打开串口")
                    };
                    let start = ui
                        .add_enabled(reason.is_none(), egui::Button::new("启动").small())
                        .on_disabled_hover_text(reason.unwrap_or(""));
                    if controls::button_activated(&start) {
                        action = Some(TaskAction::Start);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(active.is_none(), |ui| {
                        if controls::tool(ui, t, Icon::Trash, "删除任务", None)
                            .on_disabled_hover_text("任务停止后可删除")
                            .clicked()
                        {
                            action = Some(TaskAction::Remove);
                        }
                        if controls::tool(ui, t, Icon::Edit, "编辑任务", None)
                            .on_disabled_hover_text("任务停止后可编辑")
                            .clicked()
                        {
                            action = Some(TaskAction::Edit);
                        }
                    });
                });
            });
        });
    action
}

fn edit_fields(
    ui: &mut Ui,
    t: &ThemeConfig,
    config: &mut TaskConfig,
    draft: &str,
    draft_format: DisplayMode,
    draft_crlf: bool,
) {
    ui.label(controls::field_label(t, "任务名称"));
    controls::field(
        ui,
        t,
        controls::singleline(&mut config.name, t, Some("选填")).char_limit(48),
    );
    ui.horizontal_wrapped(|ui| {
        controls::combo_box(
            ui,
            t,
            "timer-format",
            controls::COMPACT_SELECT_WIDTH,
            format_label(config.format),
            |ui| {
                controls::dropdown_value(ui, &mut config.format, DisplayMode::Ascii, "UTF-8");
                controls::dropdown_value(ui, &mut config.format, DisplayMode::Hex, "HEX");
            },
        );
        ui.checkbox(&mut config.crlf, controls::field_label(t, "追加 CRLF"));
    });
    let content_header = ui.horizontal(|ui| {
        ui.label(controls::field_label(t, "发送内容"));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(
                    !draft.is_empty(),
                    egui::Button::new("复制发送区草稿").small(),
                )
                .on_hover_text("用发送区草稿替换任务的内容、格式和 CRLF")
                .on_disabled_hover_text("发送区暂无草稿")
                .clicked()
            {
                config.content = draft.to_owned();
                config.format = draft_format;
                config.crlf = draft_crlf;
            }
            ui.available_rect_before_wrap().x_range()
        })
        .inner
    });
    let hint = if config.format == DisplayMode::Hex {
        "例如 01 03 FF"
    } else {
        "输入要发送的 UTF-8 文本"
    };
    let content = controls::field(
        ui,
        t,
        controls::multiline(&mut config.content, t, hint).desired_rows(4),
    );
    if !config.content.is_empty() {
        if let Err(error) = Terminal::validate_payload(&config.content, config.format) {
            let rect = egui::Rect::from_x_y_ranges(
                content_header.inner,
                content_header.response.rect.y_range(),
            );
            controls::validation_hint(ui, t, rect, error);
            content.on_hover_text(error);
        }
    }
    let width = (ui.available_width() * 0.57).min(152.);
    let size = egui::vec2(width, controls::field_height(ui, t));
    ui.horizontal(|ui| {
        let label = ui.label(controls::field_label(t, "间隔"));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::DragValue::new(&mut config.interval_ms)
                    .min_size(size)
                    .range(MIN_INTERVAL_MS..=u32::MAX)
                    .speed(10.)
                    .suffix(" ms"),
            )
            .labelled_by(label.id);
        });
    });
    ui.horizontal(|ui| {
        let label = ui.label(controls::field_label(t, "次数"));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::DragValue::new(&mut config.count)
                    .min_size(size)
                    .range(0..=u32::MAX)
                    .suffix(" 次"),
            )
            .labelled_by(label.id);
        });
    });
    ui.label(controls::secondary(
        t,
        "首次发送等待一个间隔。次数为 0 时持续发送。",
    ));
}

fn format_label(format: DisplayMode) -> &'static str {
    match format {
        DisplayMode::Ascii => "UTF-8",
        DisplayMode::Hex => "HEX",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::three_panel::ThreePanelLayout;
    use crate::core::state::GlobalState;
    use crate::modules::terminal::{
        serial::{event_channel, BackgroundEvent},
        sidebar::Tool,
        ConnectionState,
    };

    #[test]
    fn switching_tools_keeps_search_and_independent_running_task() {
        let (tx, _) = flume::unbounded();
        let (commands, queued) = flume::bounded(1);
        let mut term = Terminal {
            connection: ConnectionState::Open,
            tx_text: "manual draft".into(),
            bg_tx: commands,
            ..Terminal::default()
        };
        term.toggle_tool(Tool::Filter);
        term.filters.set_test_search("OK");
        term.toggle_tool(Tool::Timer);
        let id = term
            .timer
            .add(TaskConfig {
                content: "D2 FF".into(),
                format: DisplayMode::Hex,
                interval_ms: 250,
                count: 0,
                ..TaskConfig::default()
            })
            .unwrap();
        assert!(term.start_timed_task(id, &tx));
        assert!(matches!(
            queued.try_recv(),
            Ok(BackgroundCommand::StartTimed(_))
        ));
        term.toggle_tool(Tool::Filter);
        assert_eq!(term.sidebar, Some(Tool::Filter));
        assert!(term.filters.has_search());
        term.toggle_tool(Tool::Filter);
        assert_eq!(term.sidebar, None);
        assert_eq!(term.timer.active_count(), 1);
        assert!(term.timer.can_stop());
        let task = term.timer.get_mut(id).unwrap();
        assert_eq!(task.config.interval_ms, 250);
        assert_eq!(task.config.count, 0);
        assert_eq!(term.tx_text, "manual draft");
        assert!(queued.is_empty());
    }

    #[test]
    fn batch_reports_partial_queueing_and_disconnect_leaves_configurations_available() {
        let ctx = egui::Context::default();
        let (events, background) = event_channel(ctx);
        let (tx, notices) = flume::unbounded();
        let (commands, queued) = flume::bounded(1);
        let mut term = Terminal {
            connection: ConnectionState::Open,
            bg_tx: commands,
            bg_rx: background,
            ..Terminal::default()
        };
        let empty = term.timer.add(TaskConfig::default()).unwrap();
        let first = term
            .timer
            .add(TaskConfig {
                content: "α".into(),
                ..TaskConfig::default()
            })
            .unwrap();
        let second = term
            .timer
            .add(TaskConfig {
                content: "d2 FF".into(),
                format: DisplayMode::Hex,
                crlf: true,
                count: 0,
                interval_ms: 200,
                ..TaskConfig::default()
            })
            .unwrap();
        term.start_available_tasks(&tx);
        assert_eq!(term.timer.active_count(), 1);
        assert_eq!(
            term.timer.get_mut(first).unwrap().status.summary(),
            ("等待启动", 0)
        );
        assert!(matches!(
            notices.try_recv(),
            Ok(AppEvent::ToastRequest { is_error: true, .. })
        ));
        for id in [empty, second] {
            assert_eq!(
                term.timer.get_mut(id).unwrap().status.summary(),
                ("未启动", 0)
            );
        }
        term.timer.edit(first);
        term.timer.remove(first);
        assert!(!term.timer.dialog_open());
        assert!(term.timer.get_mut(first).is_some());
        term.timer.stop_all();
        assert_eq!(
            term.timer.get_mut(first).unwrap().status.summary(),
            ("停止中", 0)
        );
        assert!(!term.start_timed_task(first, &tx));
        assert!(matches!(
            queued.try_recv(),
            Ok(BackgroundCommand::StartTimed(_))
        ));
        assert!(term.start_timed_task(second, &tx));
        let Status::Active(original_run) = &term.timer.get_mut(first).unwrap().status else {
            panic!("任务应处于等待结束确认的状态");
        };
        let original_run = Arc::clone(original_run);
        events.control(BackgroundEvent::TimedFinished {
            id: first,
            run: original_run.clone(),
            sent: 0,
            stopped: true,
        });
        term.handle_background_events(&tx);
        assert_eq!(
            term.timer.get_mut(first).unwrap().status.summary(),
            ("已停止", 0)
        );
        assert_eq!(term.timer.active_count(), 1);
        assert!(matches!(
            queued.try_recv(),
            Ok(BackgroundCommand::StartTimed(_))
        ));
        assert!(term.start_timed_task(first, &tx));
        assert!(matches!(
            queued.try_recv(),
            Ok(BackgroundCommand::StartTimed(_))
        ));
        events.control(BackgroundEvent::TimedFinished {
            id: first,
            run: original_run,
            sent: 0,
            stopped: true,
        });
        term.handle_background_events(&tx);
        assert_eq!(
            term.timer.get_mut(first).unwrap().status.summary(),
            ("等待启动", 0)
        );
        events.control(BackgroundEvent::Closed(None));
        term.handle_background_events(&tx);
        assert_eq!(term.connection, ConnectionState::Closed);
        let task = term.timer.get_mut(second).unwrap();
        assert_eq!(task.status.summary(), ("断开前未启动", 0));
        assert_eq!(task.config.content, "d2 FF");
        assert_eq!(task.config.format, DisplayMode::Hex);
        assert!(task.config.crlf);
        assert_eq!(term.timer.active_count(), 0);
        events.control(BackgroundEvent::Opened("test".into()));
        term.handle_background_events(&tx);
        assert!(term.is_open());
        assert!(queued.is_empty());
        assert!(term.timer.get_mut(second).unwrap().can_start());
    }

    #[test]
    fn docked_sidebar_can_add_an_empty_task_without_sending() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let (tx, _) = flume::unbounded();
        let (commands, queued) = flume::bounded(1);
        let state = GlobalState::default();
        let mut layout = ThreePanelLayout::default();
        let mut term = Terminal {
            sidebar: Some(Tool::Timer),
            bg_tx: commands,
            ..Terminal::default()
        };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(776., 432.));
        let mut render = |events| {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    controls::apply_theme(ui, &state.theme);
                    term.show_content(ui, &state, &tx, &mut layout);
                },
            );
            frame.textures_delta.clear();
            frame
        };
        let text_position = |frame: egui::FullOutput, label: &str| {
            frame
                .shapes
                .into_iter()
                .find_map(|item| match item.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("找不到 {label}"))
        };
        let click = |render: &mut dyn FnMut(Vec<egui::Event>) -> egui::FullOutput, pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![egui::Event::PointerMoved(pos), button(true)]);
            render(vec![button(false)]);
        };
        let add = text_position(render(vec![]), "＋ 新增任务");
        click(&mut render, add);
        render(vec![]);
        let save = text_position(render(vec![]), "保存任务");
        click(&mut render, save);
        assert!(!term.dialog_open());
        assert_eq!(term.timer.tasks.len(), 1);
        assert!(term.timer.tasks[0].config.content.is_empty());
        assert_eq!(term.timer.tasks[0].status.summary(), ("未启动", 0));
        assert!(queued.is_empty());
    }
}
