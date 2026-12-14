use super::{CommandAction, Terminal};
use crate::components::{controls, icons::Icon, three_panel::minimum_workbench_width};
use crate::core::{events::AppEvent, theme::ThemeConfig};
use eframe::egui::{self, pos2, vec2, Align, Color32, Rect, Stroke, Ui};
use flume::Sender;

const TITLE_LABELED_PITCH: f32 = 70.;
const TITLE_ICON_PITCH: f32 = 34.;
const TITLE_TOOL_COUNT: usize = 4;
pub const TITLE_COMPACT_WIDTH: f32 = TITLE_ICON_PITCH * TITLE_TOOL_COUNT as f32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Tool {
    Filter,
    Commands,
    Timer,
}

impl Tool {
    fn labels(self) -> (Icon, &'static str, &'static str) {
        match self {
            Self::Filter => (Icon::Filter, "筛选", "搜索与筛选"),
            Self::Commands => (Icon::Command, "命令", "常用命令"),
            Self::Timer => (Icon::Clock, "定时", "定时发送"),
        }
    }
}

pub(super) fn panel_rect(area: Rect, spacing: f32) -> (Rect, bool) {
    let width = (area.width() * 0.26).clamp(272., 330.).min(area.width());
    let rect = Rect::from_min_max(pos2(area.right() - width, area.top()), area.max);
    (
        rect,
        area.width() - width - spacing < minimum_workbench_width(spacing),
    )
}

fn title_tool_layout(area: Rect) -> (bool, [Rect; TITLE_TOOL_COUNT]) {
    let labeled = area.width() >= TITLE_LABELED_PITCH * TITLE_TOOL_COUNT as f32;
    let pitch = (area.width() / TITLE_TOOL_COUNT as f32).min(if labeled {
        TITLE_LABELED_PITCH
    } else {
        TITLE_ICON_PITCH
    });
    let rects = std::array::from_fn(|index| {
        let center = pos2(area.right() - (3.5 - index as f32) * pitch, area.center().y);
        Rect::from_center_size(
            center,
            vec2((pitch - 3.).max(1.), 30_f32.min(area.height())),
        )
    });
    (labeled, rects)
}

impl Terminal {
    pub(super) fn toggle_tool(&mut self, tool: Tool, tx: &Sender<AppEvent>) {
        if self.sidebar == Some(tool) {
            self.sidebar = None;
        } else {
            if tool == Tool::Commands {
                self.commands.load(tx);
            } else if tool == Tool::Filter {
                self.filters.focus_search();
            }
            self.sidebar = Some(tool);
        }
    }

    pub fn show_tools(
        &mut self,
        ui: &Ui,
        t: &ThemeConfig,
        area: Rect,
        opacity: f32,
        tx: &Sender<AppEvent>,
        settings_open: &mut bool,
    ) -> bool {
        if !area.is_positive() {
            return false;
        }
        let mut painter = ui.painter().clone();
        painter.multiply_opacity(opacity);
        let (labeled, rects) = title_tool_layout(area);
        let mut hovered = false;
        for (rect, tool) in rects.into_iter().zip(
            [
                Some(Tool::Filter),
                Some(Tool::Commands),
                Some(Tool::Timer),
                None,
            ]
            .into_iter(),
        ) {
            let (icon, label, title) = tool.map_or((Icon::Settings, "设置", "设置"), Tool::labels);
            let center = rect.center();
            let response = ui
                .interact(
                    rect,
                    ui.scope_id().with(("sidebar-tool", tool)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            hovered |= response.hovered();
            if response.clicked() && !self.dialog_open() {
                if let Some(tool) = tool {
                    if !*settings_open || self.sidebar != Some(tool) {
                        self.toggle_tool(tool, tx);
                    }
                    *settings_open = false;
                } else {
                    *settings_open = !*settings_open;
                }
            }
            let selected = tool.map_or(*settings_open, |tool| {
                !*settings_open && self.sidebar == Some(tool)
            });
            let ongoing = match tool {
                Some(Tool::Filter) => self.filters.active(),
                Some(Tool::Timer) => self.timer.active_count() != 0,
                _ => false,
            };
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, title)
            });
            let radius = t.control_radius(rect.size());
            if selected || response.hovered() {
                let fill = if selected {
                    t.logo_color.gamma_multiply(0.10)
                } else {
                    t.widget_bg_color
                };
                painter.rect_filled(rect, radius, fill);
            }
            if response.has_focus() {
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1., t.logo_color),
                    egui::StrokeKind::Inside,
                );
            }
            let color = if selected || response.hovered() || ongoing {
                t.logo_color
            } else {
                t.text_color
            };
            let size = (rect.width() - 2.).clamp(1., 17.);
            icon.paint(
                &painter,
                center - vec2(if labeled { 17. } else { 0. }, 0.),
                size,
                color,
            );
            if labeled {
                controls::centered_label(
                    &painter,
                    center + vec2(11., 0.),
                    Align::Center,
                    label,
                    controls::body_font(t),
                    color,
                );
            }
            if ongoing {
                painter.circle_filled(
                    rect.right_top() + vec2(-6., 6.),
                    3.,
                    if tool == Some(Tool::Timer) {
                        t.btn_max_bg
                    } else {
                        t.logo_color
                    },
                );
            }
            response.on_hover_text(match (tool, selected) {
                (None, true) => "关闭设置".to_owned(),
                (_, true) => format!("收起{title}  Esc"),
                (Some(Tool::Filter), false) => format!("{title}  Ctrl+F"),
                (Some(Tool::Timer), false) if ongoing => {
                    format!("{title} · {} 个任务", self.timer.active_count())
                }
                _ => title.to_owned(),
            });
        }
        hovered
    }

    pub(super) fn show_sidebar(
        &mut self,
        ui: &mut Ui,
        t: &ThemeConfig,
        tx: &Sender<AppEvent>,
        tool: Tool,
        rect: Rect,
        compact: bool,
    ) -> Option<CommandAction> {
        if compact {
            let [r, g, b, _] = t.title_bg_color.to_srgba_unmultiplied();
            ui.painter()
                .rect_filled(rect, t.panel_radius(), Color32::from_rgb(r, g, b));
        }
        controls::card(ui, t, rect);
        let inner = rect.shrink2(vec2(17., 14.));
        if !inner.is_positive() {
            return None;
        }
        ui.scope_builder(
            egui::UiBuilder::new().id_salt("sidebar").max_rect(inner),
            |ui| {
                ui.shrink_clip_rect(inner.expand(2.));
                let (icon, _, title) = tool.labels();
                ui.horizontal(|ui| {
                    ui.set_min_height(28.);
                    controls::heading(ui, t, icon, title);
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if controls::tool(ui, t, Icon::PanelClose, "收起侧栏 (Esc)", None).clicked()
                        {
                            self.sidebar = None;
                        }
                        if tool == Tool::Timer && self.timer.active_count() > 0 {
                            self.stop_all_in_sidebar(ui);
                        }
                    });
                });
                ui.add_space(3.);
                ui.separator();
                ui.add_space(5.);
                controls::scroll_area(egui::ScrollArea::vertical())
                    .id_salt(tool)
                    .min_scrolled_height(0.)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.push_id(tool, |ui| {
                            match tool {
                                Tool::Filter => self.filters.show(ui, t),
                                Tool::Commands => {
                                    return self.commands.show_panel(
                                        ui,
                                        t,
                                        self.is_open(),
                                        self.timer.has_capacity(),
                                    )
                                }
                                Tool::Timer => {
                                    self.timer_actions(ui, t, tx);
                                    self.timer_list(ui, t, tx);
                                }
                            }
                            None
                        })
                        .inner
                    })
                    .inner
            },
        )
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::terminal::ConnectionState;
    use std::sync::atomic::Ordering;

    #[test]
    fn all_four_title_tools_switch_at_the_same_width_and_settings_stays_clickable() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let theme = ThemeConfig::default();
        let (tx, _) = flume::unbounded();
        let mut terminal = Terminal::default();
        let mut settings = false;
        let max_width = TITLE_LABELED_PITCH * TITLE_TOOL_COUNT as f32;
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(430., 100.));
        let mut render = |area, events| {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    terminal.show_tools(ui, &theme, area, 1., &tx, &mut settings);
                },
            );
            frame.textures_delta.clear();
            frame
        };
        for (width, labeled) in [
            (TITLE_COMPACT_WIDTH, false),
            (max_width - 1., false),
            (max_width, true),
        ] {
            let area = Rect::from_min_size(pos2(25., 15.), vec2(width, 50.));
            let labels: Vec<_> = render(area, vec![])
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            if labeled {
                assert_eq!(labels, ["筛选", "命令", "定时", "设置"]);
            } else {
                assert!(labels.is_empty());
            }
            let (_, rects) = title_tool_layout(area);
            assert!(rects.iter().all(|rect| area.contains_rect(*rect)));
            assert!(rects
                .windows(2)
                .all(|pair| pair[0].right() < pair[1].left()));
        }
        let area = Rect::from_min_size(pos2(25., 15.), vec2(TITLE_COMPACT_WIDTH, 50.));
        render(area, vec![]);
        let pos = title_tool_layout(area).1[3].center();
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(area, vec![egui::Event::PointerMoved(pos), pointer(true)]);
        render(area, vec![pointer(false)]);
        assert!(settings);
        assert_eq!(terminal.sidebar, None);
    }

    #[test]
    fn compact_backdrop_dismisses_without_triggering_underlying_controls() {
        use crate::components::three_panel::{SplitterLabels, ThreePanelLayout};
        use crate::core::state::GlobalState;
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let (tx, _events) = flume::unbounded();
        let mut layout = ThreePanelLayout::new(
            0.25,
            0.2,
            SplitterLabels {
                a_min: "",
                a_max: "",
                c_min: "",
                c_max: "",
            },
        );
        let state = GlobalState::default();
        let mut term = Terminal {
            sidebar: Some(Tool::Timer),
            connection: ConnectionState::Open,
            ..Terminal::default()
        };
        let mut render = |events| {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 560.))),
                    events,
                    ..Default::default()
                },
                |ui| term.show_content(ui, &state, &tx, &mut layout),
            );
            frame.textures_delta.clear();
            frame
        };
        let frame = render(vec![]);
        let center = |label: &str| {
            frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("找不到 {label}"))
        };
        let pos = center("关闭串口");
        assert!(center("定时发送").x > 528.);
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(vec![egui::Event::PointerMoved(pos), pointer(true)]);
        render(vec![pointer(false)]);
        assert_eq!(term.sidebar, None);
        assert!(term.is_open());
        assert!(!term.close_requested.load(Ordering::Relaxed));
    }

    #[test]
    fn sidebar_docks_only_when_the_workbench_has_room() {
        for width in [776., 873., 874., 960., 1256., 1920.] {
            let area = Rect::from_min_size(pos2(12., 62.), vec2(width, 420.));
            let (panel, overlay) = panel_rect(area, 12.);
            assert!(area.contains_rect(panel));
            assert_eq!(panel.right(), area.right());
            assert_eq!(panel.height(), area.height());
            assert_eq!(overlay, width < 874.);
            if !overlay {
                assert!(panel.left() - area.left() - 12. >= minimum_workbench_width(12.));
            }
        }
    }
}
