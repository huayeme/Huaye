use crate::components::{controls, icons::Icon};
use crate::core::events::AppEvent;
use crate::core::module::AppModule;
use crate::core::state::GlobalState;
use crate::core::theme::ThemeConfig;
use eframe::egui;

pub struct SettingsModule {
    theme_receiver: Option<flume::Receiver<Result<String, String>>>,
    theme_load_handle: Option<std::thread::JoinHandle<()>>,
    local_theme: ThemeConfig,
    local_drag_transparent_enabled: bool,
    needs_sync: bool,
}

impl SettingsModule {
    pub fn new() -> Self {
        Self {
            theme_receiver: None,
            theme_load_handle: None,
            local_theme: ThemeConfig::default(),
            local_drag_transparent_enabled: true,
            needs_sync: true,
        }
    }

    fn choose_theme(&mut self, ctx: &egui::Context) {
        tracing::info!(target: "settings", action = "theme_file_dialog_opened");
        let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON Theme", &["json"])
            .set_title("选择花也主题文件")
            .pick_file()
        else {
            return;
        };

        tracing::info!(target: "settings", action = "theme_file_selected", path = %path.display());
        let (tx, rx) = flume::bounded(1);
        self.theme_receiver = Some(rx);
        let ctx = ctx.clone();
        self.theme_load_handle = Some(std::thread::spawn(move || {
            const MAX_THEME_FILE_SIZE: u64 = 1024 * 1024;
            let result = match std::fs::metadata(&path) {
                Ok(meta) if meta.len() > MAX_THEME_FILE_SIZE => Err(format!(
                    "文件过大 ({:.1} MB)，主题文件不应超过 1 MB",
                    meta.len() as f64 / 1024.0 / 1024.0
                )),
                Err(err) => Err(err.to_string()),
                Ok(_) => std::fs::read_to_string(&path).map_err(|err| err.to_string()),
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        }));
    }

    fn poll_theme(&mut self, tx: &flume::Sender<AppEvent>) {
        let Some(result) = self
            .theme_receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        else {
            return;
        };
        self.theme_receiver = None;
        if let Some(handle) = self.theme_load_handle.take() {
            let _ = handle.join();
        }

        let theme = result
            .map_err(|err| format!("文件读取失败: {err}"))
            .and_then(|json| {
                serde_json::from_str::<ThemeConfig>(&json)
                    .map_err(|err| format!("主题解析失败: {err}"))
            });
        let (text, is_error) = match theme {
            Ok(theme) => {
                self.local_theme = theme.clone();
                let _ = tx.try_send(AppEvent::UpdateTheme(theme));
                ("主题加载成功".to_string(), false)
            }
            Err(reason) => (reason, true),
        };
        let _ = tx.try_send(AppEvent::ToastRequest { text, is_error });
    }

    fn restore_defaults(&mut self, tx: &flume::Sender<AppEvent>) {
        tracing::info!(target: "settings", action = "reset_to_defaults");
        self.local_theme = ThemeConfig::default();
        self.local_drag_transparent_enabled = true;
        let _ = tx.try_send(AppEvent::UpdateTheme(self.local_theme.clone()));
        let _ = tx.try_send(AppEvent::UpdateDragTransparent(true));
        let _ = tx.try_send(AppEvent::ToastRequest {
            text: "已恢复所有默认设置".to_string(),
            is_error: false,
        });
    }
}

fn setting_icon(ui: &mut egui::Ui, theme: &ThemeConfig, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(36.0), egui::Sense::hover());
    ui.painter().rect_filled(
        rect,
        theme.control_radius(rect.size()),
        theme.logo_color.gamma_multiply(0.08),
    );
    icon.paint(ui.painter(), rect.center(), 20.0, theme.logo_color);
}

impl AppModule for SettingsModule {
    fn id(&self) -> &str {
        "settings"
    }

    fn name(&self) -> &str {
        "系统设置"
    }

    fn show_content(
        &mut self,
        ui: &mut egui::Ui,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
    ) {
        if self.needs_sync {
            self.local_theme = state.theme.clone();
            self.local_drag_transparent_enabled = state.drag_transparent_enabled;
            self.needs_sync = false;
        }
        self.poll_theme(tx);

        let width = ui.available_width().min(640.0);
        let top_gap = if ui.available_height() > 440.0 {
            32.0
        } else {
            4.0
        };
        let theme = &self.local_theme;
        let loading = self.theme_receiver.is_some();
        let mut import = false;
        let mut reset = false;
        let mut drag_changed = false;

        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add_space(top_gap);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.horizontal(|ui| {
                                controls::heading(ui, theme, Icon::Settings, "设置");
                            });
                            ui.add_space(12.0);
                            egui::Frame::NONE
                                .fill(theme.title_bg_color.gamma_multiply(theme.bg_opacity))
                                .stroke(controls::line(theme))
                                .corner_radius(theme.panel_radius())
                                .inner_margin(egui::Margin::symmetric(18, 12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        setting_icon(ui, theme, Icon::Palette);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let label = if loading {
                                                    "载入中…"
                                                } else {
                                                    "载入主题…"
                                                };
                                                let button = egui::Button::new(label)
                                                    .min_size(egui::vec2(96.0, 32.0));
                                                import = ui.add_enabled(!loading, button).clicked();
                                                ui.with_layout(
                                                    egui::Layout::top_down(egui::Align::Min),
                                                    |ui| {
                                                        ui.label("主题");
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(&theme.name)
                                                                    .color(controls::muted(theme)),
                                                            )
                                                            .truncate(),
                                                        )
                                                        .on_hover_text(&theme.name);
                                                    },
                                                );
                                            },
                                        );
                                    });

                                    ui.separator();

                                    ui.horizontal(|ui| {
                                        setting_icon(ui, theme, Icon::Move);
                                        ui.vertical(|ui| {
                                            ui.add_space(6.0);
                                            let response = controls::switch(
                                                ui,
                                                theme,
                                                "拖动时全透明",
                                                &mut self.local_drag_transparent_enabled,
                                            )
                                            .on_hover_text("按住 Alt 也可暂时隐藏窗口内容");
                                            drag_changed = response.changed();
                                        });
                                    });

                                    ui.separator();

                                    ui.horizontal(|ui| {
                                        setting_icon(ui, theme, Icon::Reset);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let button = egui::Button::new("恢复默认")
                                                    .min_size(egui::vec2(96.0, 32.0));
                                                reset = ui.add_enabled(!loading, button).clicked();
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.label("主题与窗口设置");
                                                    },
                                                );
                                            },
                                        );
                                    });
                                });
                        },
                    );
                });
            });

        if import {
            self.choose_theme(ui.ctx());
        }
        if reset {
            self.restore_defaults(tx);
            ui.ctx().request_repaint();
        } else if drag_changed {
            let value = self.local_drag_transparent_enabled;
            tracing::debug!(target: "settings", action = "drag_transparent_change_requested", enabled = value);
            let _ = tx.try_send(AppEvent::UpdateDragTransparent(value));
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn importing_an_existing_theme_still_applies_its_settings() {
        let mut module = SettingsModule::new();
        let (app_tx, app_rx) = flume::unbounded();
        let (file_tx, file_rx) = flume::bounded(1);
        module.theme_receiver = Some(file_rx);
        file_tx
            .send(Ok(include_str!("../../strawberry_theme.json").to_string()))
            .unwrap();

        module.poll_theme(&app_tx);

        let AppEvent::UpdateTheme(theme) = app_rx.try_recv().unwrap() else {
            panic!("导入主题后未更新主题");
        };
        assert_eq!(theme.name, "草莓奶白");
        assert_eq!(theme.ui_rounding, 8);
        assert_eq!(module.local_theme.name, theme.name);
        assert!(matches!(
            app_rx.try_recv().unwrap(),
            AppEvent::ToastRequest { is_error: false, .. }
        ));
    }

    #[test]
    fn restoring_defaults_applies_theme_and_behavior() {
        let mut module = SettingsModule::new();
        module.local_theme.name = "导入的主题".to_string();
        module.local_drag_transparent_enabled = false;
        let (app_tx, app_rx) = flume::unbounded();

        module.restore_defaults(&app_tx);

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
    fn test_settings_module_initialization() {
        let module = SettingsModule::new();
        assert_eq!(module.name(), "系统设置");
        assert!(module.needs_sync);
        assert_eq!(module.local_drag_transparent_enabled, true);
    }

    #[test]
    fn test_settings_local_theme_is_default() {
        let module = SettingsModule::new();
        assert_eq!(module.local_theme.name, "极简纯白");
        assert!(!module.local_theme.is_dark);
        assert_eq!(module.local_theme.title_bar_height, 50);
    }

    #[test]
    fn test_settings_theme_receiver_initially_none() {
        let module = SettingsModule::new();
        assert!(module.theme_receiver.is_none());
    }

    #[test]
    fn test_settings_status_bar_hint() {
        let module = SettingsModule::new();
        assert_eq!(module.status_bar_hint(), "就绪");
    }

    #[test]
    fn test_settings_on_exit_default() {
        let mut module = SettingsModule::new();
        module.on_exit();
    }

    #[test]
    fn test_settings_field_mutability() {
        let mut module = SettingsModule::new();
        assert!(module.needs_sync);
        module.needs_sync = false;
        assert!(!module.needs_sync);
    }

    #[test]
    fn test_settings_local_theme_mutability() {
        let mut module = SettingsModule::new();
        let original_name = module.local_theme.name.clone();
        module.local_theme.name = "自定义主题".to_string();
        assert_eq!(module.local_theme.name, "自定义主题");
        assert_ne!(module.local_theme.name, original_name);
    }

    #[test]
    fn test_settings_drag_transparent_mutability() {
        let mut module = SettingsModule::new();
        assert!(module.local_drag_transparent_enabled);
        module.local_drag_transparent_enabled = false;
        assert!(!module.local_drag_transparent_enabled);
    }
}
