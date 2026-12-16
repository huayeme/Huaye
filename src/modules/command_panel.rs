use super::terminal_log::parse_hex;
use crate::components::{controls, icons::Icon};
use crate::core::commands::{CommandStore, StoredCommand, MAX_COMMANDS};
use crate::core::config::DisplayMode;
use crate::core::events::AppEvent;
use crate::core::theme::ThemeConfig;
use eframe::egui;
use flume::{Receiver, Sender, TryRecvError};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

type StoreResult = Result<CommandStore, String>;

pub(super) enum CommandAction {
    Fill(StoredCommand),
    Send(StoredCommand),
    Timer(StoredCommand),
}

enum Dialog {
    Edit {
        index: Option<usize>,
        draft: StoredCommand,
    },
    Remove {
        index: usize,
        name: String,
    },
}

struct PendingSend {
    accepted: Arc<AtomicUsize>,
    total: usize,
}

#[derive(Default)]
pub(super) struct CommandPanel {
    store: Option<Arc<CommandStore>>,
    dialog: Option<Dialog>,
    pending: Option<Receiver<StoreResult>>,
    needs_load: bool,
    pending_sends: VecDeque<PendingSend>,
}

impl CommandPanel {
    #[cfg(test)]
    pub(super) fn from_test_store(store: CommandStore) -> Self {
        Self {
            store: Some(Arc::new(store)),
            ..Self::default()
        }
    }

    pub(super) fn track_send(&mut self, accepted: Arc<AtomicUsize>, total: usize) {
        self.pending_sends
            .push_back(PendingSend { accepted, total });
    }

    pub(super) fn send_drained(&mut self) {
        self.pending_sends.pop_front();
    }

    pub(super) fn pending_send_count(&self) -> usize {
        self.pending_sends.len()
    }

    pub(super) fn unfinished_sends(&mut self) -> Option<String> {
        // The worker waits for each command to drain before starting the next.
        let first = self.pending_sends.front()?;
        let accepted = first.accepted.load(Ordering::Relaxed);
        let total = first.total;
        let pending = self.pending_send_count();
        self.pending_sends.clear();
        if accepted == 0 {
            return Some(format!("有 {pending} 条常用命令尚未写入驱动"));
        }
        let mut message = format!(
            "一条常用命令未确认排空，驱动已接受 {accepted}/{total} 字节，重发前请确认设备已收到的数据"
        );
        if pending > 1 {
            message.push_str(&format!("。另有 {} 条常用命令尚未写入驱动", pending - 1));
        }
        Some(message)
    }

    pub(super) fn request_load(&mut self) {
        if self.pending.is_none() {
            self.needs_load = true;
        }
    }

    fn start_io(
        &mut self,
        ctx: &egui::Context,
        task: impl FnOnce() -> StoreResult + Send + 'static,
    ) -> Result<(), String> {
        let (tx, rx) = flume::bounded(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("comet-command-book".to_owned())
            .spawn(move || {
                let _ = tx.try_send(task());
                ctx.request_repaint();
            })
            .map_err(|err| format!("无法启动常用命令线程: {err}"))?;
        self.pending = Some(rx);
        Ok(())
    }

    pub(super) fn poll_io(&mut self, tx: &Sender<AppEvent>) {
        let Some(reply) = &self.pending else { return };
        let result = match reply.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("常用命令线程意外退出".to_owned()),
        };
        self.pending = None;
        match result {
            Ok(store) => {
                self.store = Some(Arc::new(store));
                if let Some(dialog) = self.dialog.take() {
                    notify(
                        tx,
                        match dialog {
                            Dialog::Edit { .. } => "常用命令已保存",
                            Dialog::Remove { .. } => "常用命令已删除",
                        },
                        false,
                    );
                }
            }
            Err(error) => notify(tx, error, true),
        }
    }

    pub(super) fn on_exit(&mut self) {
        if self.dialog.is_some() {
            if let Some(reply) = self.pending.take() {
                match reply.recv_timeout(std::time::Duration::from_secs(2)) {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => tracing::warn!("常用命令未保存: {error}"),
                    Err(error) => tracing::warn!("退出前未能确认常用命令保存结果: {error}"),
                }
            }
        }
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn show_panel(
        &mut self,
        ui: &mut egui::Ui,
        t: &ThemeConfig,
        connected: bool,
        can_add_timer: bool,
        append_crlf: bool,
        tx: &Sender<AppEvent>,
    ) -> Option<CommandAction> {
        if std::mem::take(&mut self.needs_load) {
            self.store = None;
            if let Err(error) = self.start_io(ui.ctx(), || {
                CommandStore::open().map_err(|error| format!("无法加载常用命令: {error}"))
            }) {
                notify(tx, error, true);
            }
        }
        if self.pending.is_some() && self.dialog.is_none() {
            ui.label("正在加载常用命令…");
            return None;
        }
        let Some(store) = &self.store else {
            ui.label("命令库加载失败，请检查文件后重新打开。");
            return None;
        };
        let can_add = store.entries.len() < MAX_COMMANDS;
        if controls::sidebar_add(ui, t, "新增命令", can_add)
            .on_disabled_hover_text(format!("最多保存 {MAX_COMMANDS} 条命令"))
            .clicked()
        {
            self.dialog = Some(Dialog::Edit {
                index: None,
                draft: StoredCommand::default(),
            });
        }
        ui.add_space(4.);
        if store.entries.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(24.);
                ui.label(controls::title(t, "暂无常用命令"));
            });
        }
        let pending = self.pending_send_count();
        let crlf_hint = if append_crlf {
            "按左侧发送设置追加 CRLF"
        } else {
            "左侧发送设置中的追加 CRLF 已关闭"
        };
        let send_status = if pending == 0 {
            "发送后等待驱动输出队列排空。设备接收情况以设备应答为准".to_owned()
        } else {
            format!("{pending} 条常用命令等待驱动排空。设备接收情况以设备应答为准")
        };
        let mut action = None;
        for (index, command) in store.entries.iter().enumerate() {
            ui.push_id(index, |ui| {
                egui::Frame::NONE
                    .fill(t.widget_bg_color)
                    .corner_radius(t.ui_rounding)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.;
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if controls::tool(ui, t, Icon::Trash, "删除命令", None)
                                        .clicked()
                                    {
                                        self.dialog = Some(Dialog::Remove {
                                            index,
                                            name: command.name.clone(),
                                        });
                                    }
                                    if controls::tool(ui, t, Icon::Edit, "编辑命令", None).clicked()
                                    {
                                        self.dialog = Some(Dialog::Edit {
                                            index: Some(index),
                                            draft: command.clone(),
                                        });
                                    }
                                    ui.vertical(|ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(controls::secondary(
                                                t,
                                                format_label(command.format),
                                            ));
                                            ui.add(egui::Label::new(&command.name).truncate())
                                                .on_hover_text(&command.name);
                                        });
                                    });
                                },
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.;
                            if ui
                                .button("填入")
                                .on_hover_text("用这条命令替换发送框内容")
                                .clicked()
                            {
                                action = Some(CommandAction::Fill(command.clone()));
                            }
                            let send = ui
                                .add_enabled(connected, egui::Button::new("发送"))
                                .on_hover_text(format!(
                                    "按保存的 {} 格式发送，{crlf_hint}\n{send_status}",
                                    format_label(command.format),
                                ))
                                .on_disabled_hover_text("请先打开串口");
                            if controls::button_activated(&send) {
                                action = Some(CommandAction::Send(command.clone()));
                            }
                            if ui
                                .add_enabled(can_add_timer, egui::Button::new("定时"))
                                .on_hover_text("用这条命令创建定时任务")
                                .on_disabled_hover_text("定时任务列表已满")
                                .clicked()
                            {
                                action = Some(CommandAction::Timer(command.clone()));
                            }
                        });
                    });
            });
        }
        action
    }

    pub(super) fn show_dialog(
        &mut self,
        ctx: &egui::Context,
        t: &ThemeConfig,
        tx: &Sender<AppEvent>,
    ) {
        if self.pending.is_some() {
            controls::modal(egui::Id::unique("command-dialog"), t).show(ctx, |ui| {
                ui.label("正在保存常用命令…");
            });
            return;
        }
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let title = match &dialog {
            Dialog::Edit { index: None, .. } => "新增命令",
            Dialog::Edit { index: Some(_), .. } => "编辑命令",
            Dialog::Remove { .. } => "删除命令",
        };
        let modal = controls::modal(egui::Id::unique("command-dialog"), t).show(ctx, |ui| {
            let size = ctx.content_rect().size();
            ui.set_width((size.x - 64.).clamp(236., 470.));
            ui.horizontal(|ui| {
                controls::dialog_heading(ui, t, Icon::Command, title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if controls::tool(ui, t, Icon::Close, "关闭", None).clicked() {
                        ui.close();
                    }
                });
            });
            ui.separator();
            let (button, fill) = match &mut dialog {
                Dialog::Edit { draft, .. } => {
                    controls::scroll_area(egui::ScrollArea::vertical())
                        .id_salt("command-editor")
                        .max_height((size.y - 143.).clamp(80., 280.))
                        .min_scrolled_height(0.)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(controls::field_label(t, "名称"));
                                controls::field(
                                    ui,
                                    t,
                                    controls::singleline(&mut draft.name, t, Some("命令名称"))
                                        .char_limit(96),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label(controls::field_label(t, "格式"));
                                controls::combo_box(
                                    ui,
                                    t,
                                    "command-format",
                                    controls::COMPACT_SELECT_WIDTH,
                                    format_label(draft.format),
                                    |ui| {
                                        controls::dropdown_value(
                                            ui,
                                            &mut draft.format,
                                            DisplayMode::Ascii,
                                            "UTF-8",
                                        );
                                        controls::dropdown_value(
                                            ui,
                                            &mut draft.format,
                                            DisplayMode::Hex,
                                            "HEX",
                                        );
                                    },
                                );
                            });
                            ui.label(controls::field_label(t, "命令内容"));
                            let hint = if draft.format == DisplayMode::Hex {
                                "例如 01 03 FF"
                            } else {
                                "输入要发送的 UTF-8 文本"
                            };
                            controls::field(
                                ui,
                                t,
                                controls::multiline(&mut draft.content, t, hint).desired_rows(4),
                            );
                        });
                    ("保存", t.logo_color)
                }
                Dialog::Remove { name, .. } => {
                    ui.label(format!("删除命令「{name}」？"));
                    ("确认删除", t.btn_close_bg)
                }
            };
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let apply = ui.add(controls::filled_button(button, fill)).clicked();
                if ui.button("取消").clicked() {
                    ui.close();
                }
                apply
            })
            .inner
        });
        if modal.inner {
            if let Err(error) = self.save_dialog(ctx, &dialog) {
                notify(tx, error, true);
            }
            self.dialog = Some(dialog);
        } else {
            let escape = modal.is_top_modal
                && !modal.any_popup_open
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            if !modal.response.should_close() && !escape {
                self.dialog = Some(dialog);
            }
        }
    }

    fn save_dialog(&mut self, ctx: &egui::Context, dialog: &Dialog) -> Result<(), String> {
        let store = Arc::clone(self.store.as_ref().ok_or("常用命令文件尚未加载")?);
        let change = match dialog {
            Dialog::Edit { index, draft } => {
                let mut command = draft.clone();
                command.name = command.name.trim().to_owned();
                validate(&command)?;
                Ok((*index, command))
            }
            Dialog::Remove { index, .. } => Err(*index),
        };
        self.start_io(ctx, move || {
            let mut store = (*store).clone();
            let mut entries = std::mem::take(&mut store.entries);
            match change {
                Ok((Some(index), command)) => entries[index] = command,
                Ok((None, command)) => entries.push(command),
                Err(index) => {
                    entries.remove(index);
                }
            }
            store.save(entries)?;
            Ok(store)
        })
    }
}

fn validate(command: &StoredCommand) -> Result<(), String> {
    if command.name.is_empty() || command.content.is_empty() {
        return Err("请输入命令名称和内容".to_owned());
    }
    if command.name.chars().count() > 96 || command.content.len() > 65_536 {
        return Err("命令名称最多 96 字，内容最多 64 KB".to_owned());
    }
    if command.format == DisplayMode::Hex && parse_hex(&command.content)?.is_empty() {
        return Err("请输入有效的 HEX 字节".to_owned());
    }
    Ok(())
}

fn format_label(format: DisplayMode) -> &'static str {
    match format {
        DisplayMode::Ascii => "UTF-8",
        DisplayMode::Hex => "HEX",
    }
}

fn notify(tx: &Sender<AppEvent>, text: impl Into<String>, is_error: bool) {
    let _ = tx.try_send(AppEvent::ToastRequest {
        text: text.into(),
        is_error,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_save_failure_keeps_the_dialog_and_draft() {
        let mut panel = CommandPanel {
            dialog: Some(Dialog::Edit {
                index: None,
                draft: StoredCommand {
                    name: "status".into(),
                    content: "hello".into(),
                    format: DisplayMode::Ascii,
                },
            }),
            ..CommandPanel::default()
        };
        let (release, resume) = flume::bounded(1);
        let (tx, notices) = flume::bounded(1);
        panel
            .start_io(&egui::Context::default(), move || {
                resume.recv().unwrap();
                Err("保存失败".into())
            })
            .unwrap();
        panel.poll_io(&tx);
        assert!(panel.dialog_open() && panel.pending.is_some());
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while panel.pending.is_some() {
            assert!(std::time::Instant::now() < deadline);
            panel.poll_io(&tx);
            std::thread::yield_now();
        }
        assert!(
            matches!(&panel.dialog, Some(Dialog::Edit { draft, .. }) if draft.content == "hello")
        );
        assert!(matches!(
            notices.try_recv(),
            Ok(AppEvent::ToastRequest { is_error: true, .. })
        ));
    }

    #[test]
    fn bad_hex_cannot_be_saved() {
        let mut command = StoredCommand {
            name: "发送".into(),
            content: "01 0X".into(),
            format: DisplayMode::Hex,
        };
        assert!(validate(&command).is_err());
        command.content = "01 FE".into();
        assert!(validate(&command).is_ok());
    }
}
