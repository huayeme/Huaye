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
    pub(super) open: bool,
    store: Option<CommandStore>,
    dialog: Option<Dialog>,
}

impl CommandPanel {
    pub(super) fn toggle(&mut self, tx: &Sender<AppEvent>) {
        self.open = !self.open;
        if self.open {
            match CommandStore::open() {
                Ok(store) => self.store = Some(store),
                Err(error) => {
                    self.store = None;
                    notify(tx, format!("无法加载常用命令: {error}"), true);
                }
            }
        }
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn rect(&self, area: egui::Rect, spacing: f32) -> Option<(egui::Rect, bool)> {
        if !self.open || !area.is_positive() {
            return None;
        }
        let compact = area.width() < 715.;
        let width = if compact {
            area.width().min(290.)
        } else {
            (area.width() * 0.27).clamp(234., 310.)
        };
        let rect = egui::Rect::from_min_max(egui::pos2(area.right() - width, area.top()), area.max);
        Some((rect, compact || area.width() - width - spacing < 440.))
    }

    pub(super) fn show_panel(
        &mut self,
        ui: &mut egui::Ui,
        t: &ThemeConfig,
        rect: egui::Rect,
        connected: bool,
    ) -> Option<CommandAction> {
        ui.painter().rect(
            rect,
            t.panel_radius(),
            t.title_bg_color.gamma_multiply(t.bg_opacity),
            controls::line(t),
            egui::StrokeKind::Inside,
        );
        let inner = rect.shrink2(egui::vec2(12., 10.));
        if !inner.is_positive() {
            return None;
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("command-pane")
                .max_rect(inner),
            |ui| {
                ui.shrink_clip_rect(inner);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("常用命令")
                            .size(t.heading_font_size as f32)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::tool(ui, t, Icon::PanelClose, "收起常用命令", None).clicked()
                        {
                            self.open = false;
                        }
                        let can_add = self
                            .store
                            .as_ref()
                            .is_some_and(|store| store.entries.len() < MAX_COMMANDS);
                        ui.add_enabled_ui(can_add, |ui| {
                            if controls::tool(ui, t, Icon::Maximize, "新增命令", None).clicked()
                            {
                                self.dialog = Some(Dialog::Edit {
                                    index: None,
                                    draft: StoredCommand::default(),
                                });
                            }
                        });
                    });
                });
                ui.separator();

                let store = self.store.as_ref()?;
                if store.entries.is_empty() {
                    ui.label(egui::RichText::new("暂无常用命令").weak());
                }
                let mut action = None;
                egui::ScrollArea::vertical()
                    .id_salt("command-lists")
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (index, command) in store.entries.iter().enumerate() {
                            ui.push_id(index, |ui| {
                                egui::Frame::NONE
                                    .fill(t.widget_bg_color)
                                    .corner_radius(t.ui_rounding)
                                    .inner_margin(egui::Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(format_label(command.format))
                                                    .weak(),
                                            );
                                            ui.add(egui::Label::new(&command.name).truncate())
                                                .on_hover_text(&command.name);
                                        });
                                        ui.horizontal(|ui| {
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
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if controls::tool(
                                                        ui,
                                                        t,
                                                        Icon::Trash,
                                                        "删除命令",
                                                        None,
                                                    )
                                                    .clicked()
                                                    {
                                                        self.dialog = Some(Dialog::Remove {
                                                            index,
                                                            name: command.name.clone(),
                                                        });
                                                    }
                                                    if controls::tool(
                                                        ui,
                                                        t,
                                                        Icon::Edit,
                                                        "编辑命令",
                                                        None,
                                                    )
                                                    .clicked()
                                                    {
                                                        self.dialog = Some(Dialog::Edit {
                                                            index: Some(index),
                                                            draft: command.clone(),
                                                        });
                                                    }
                                                },
                                            );
                                        });
                                    });
                            });
                        }
                    });
                action
            },
        )
        .inner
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
        let modal = egui::Modal::new(egui::Id::unique("command-dialog"))
            .backdrop_color(egui::Color32::TRANSPARENT)
            .frame(controls::modal_frame(t))
            .show(ctx, |ui| {
                let size = ctx.content_rect().size();
                ui.set_width((size.x - 64.).clamp(236., 470.));
                ui.horizontal(|ui| {
                    ui.heading(
                        egui::RichText::new(title)
                            .size(t.heading_font_size as f32)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::tool(ui, t, Icon::Close, "关闭", None).clicked() {
                            ui.close();
                        }
                    });
                });
                ui.separator();
                let button = match &mut dialog {
                    Dialog::Edit { draft, .. } => {
                        egui::ScrollArea::vertical()
                            .id_salt("command-editor")
                            .max_height((size.y - 143.).clamp(80., 280.))
                            .min_scrolled_height(0.)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label("名称");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.name)
                                            .char_limit(96)
                                            .hint_text("命令名称")
                                            .desired_width(f32::INFINITY),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.label("格式");
                                    egui::ComboBox::from_id_salt("command-format")
                                        .selected_text(format_label(draft.format))
                                        .icon(controls::chevron)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut draft.format,
                                                DisplayMode::Ascii,
                                                "ASCII",
                                            );
                                            ui.selectable_value(
                                                &mut draft.format,
                                                DisplayMode::Hex,
                                                "HEX",
                                            );
                                        });
                                });
                                ui.label("命令内容");
                                ui.add(
                                    egui::TextEdit::multiline(&mut draft.content)
                                        .hint_text(if draft.format == DisplayMode::Hex {
                                            "例如 01 03 FF"
                                        } else {
                                            "输入要发送的内容"
                                        })
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(5),
                                );
                            });
                        "保存"
                    }
                    Dialog::Remove { name, .. } => {
                        ui.label(format!("删除命令「{name}」？"));
                        "确认删除"
                    }
                };
                ui.separator();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let apply = ui.button(button).clicked();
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
        DisplayMode::Ascii => "ASCII",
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
    fn collapsed_by_default_and_bad_hex_cannot_be_saved() {
        assert!(!CommandPanel::default().open);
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
