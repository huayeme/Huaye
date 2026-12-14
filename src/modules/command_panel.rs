use super::terminal_log::parse_hex;
use crate::components::{controls, icons::Icon};
use crate::core::commands::{CommandStore, StoredCommand, MAX_COMMANDS};
use crate::core::config::DisplayMode;
use crate::core::events::AppEvent;
use crate::core::theme::ThemeConfig;
use eframe::egui;
use flume::Sender;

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

#[derive(Default)]
pub(super) struct CommandPanel {
    store: Option<CommandStore>,
    dialog: Option<Dialog>,
}

impl CommandPanel {
    pub(super) fn load(&mut self, tx: &Sender<AppEvent>) {
        match CommandStore::open() {
            Ok(store) => self.store = Some(store),
            Err(error) => {
                self.store = None;
                notify(tx, format!("无法加载常用命令: {error}"), true);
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
    ) -> Option<CommandAction> {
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
                ui.label(controls::secondary(t, "保存后可一键填入或发送"));
            });
        }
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
                            if ui
                                .add_enabled(connected, egui::Button::new("发送"))
                                .on_disabled_hover_text("请先打开串口")
                                .clicked()
                            {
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
                controls::heading(ui, t, Icon::Command, title);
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
                                egui::ComboBox::from_id_salt("command-format")
                                    .width(controls::COMPACT_SELECT_WIDTH)
                                    .selected_text(format_label(draft.format))
                                    .icon(controls::chevron)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut draft.format,
                                            DisplayMode::Ascii,
                                            "UTF-8",
                                        );
                                        ui.selectable_value(
                                            &mut draft.format,
                                            DisplayMode::Hex,
                                            "HEX",
                                        );
                                    });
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
            match self.save_dialog(&dialog) {
                Ok(()) => {
                    let text = match dialog {
                        Dialog::Edit { .. } => "常用命令已保存",
                        Dialog::Remove { .. } => "常用命令已删除",
                    };
                    notify(tx, text, false);
                }
                Err(error) => {
                    notify(tx, error, true);
                    self.dialog = Some(dialog);
                }
            }
        } else {
            let escape = modal.is_top_modal
                && !modal.any_popup_open
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            if !modal.response.should_close() && !escape {
                self.dialog = Some(dialog);
            }
        }
    }

    fn save_dialog(&mut self, dialog: &Dialog) -> Result<(), String> {
        let store = self.store.as_mut().ok_or("常用命令文件尚未加载")?;
        let mut entries = store.entries.clone();
        match dialog {
            Dialog::Edit { index, draft } => {
                let mut command = draft.clone();
                command.name = command.name.trim().to_owned();
                validate(&command)?;
                if let Some(index) = *index {
                    entries[index] = command;
                } else {
                    entries.push(command);
                }
            }
            Dialog::Remove { index, .. } => {
                entries.remove(*index);
            }
        }
        store.save(entries)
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
