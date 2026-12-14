use crate::core::events::AppEvent;
use eframe::egui::{pos2, vec2, CursorIcon, Rect, Sense, Ui};
use flume::Sender;

const MIN_SIDE_WIDTH: f32 = 228.;
const MIN_DATA_WIDTH: f32 = 280.;
const DEFAULT_SIDE_RATIO: f32 = 0.25;

pub struct ThreePanelLayout {
    left: Splitter,
    right: Splitter,
    bottom: Splitter,
}

pub struct PanelRects {
    pub connection: Rect,
    pub receive: Rect,
    pub send: Rect,
    pub tools: Option<Rect>,
    total: Rect,
    left: Split,
    right: Option<Split>,
    bottom: Split,
}

#[derive(Clone, Copy)]
struct Split {
    grip: Rect,
    size: f32,
    min: f32,
    max: f32,
    scale: f32,
}

#[derive(Clone, Copy, Debug, Hash)]
enum Side {
    Left,
    Right,
    Bottom,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Limit {
    Min,
    Max,
}

struct Splitter {
    ratio: f32,
    limit: Option<Limit>,
}

impl Splitter {
    fn new(ratio: f32) -> Self {
        Self { ratio, limit: None }
    }

    fn show(&mut self, ui: &Ui, split: Split, side: Side, tx: &Sender<AppEvent>) {
        let (cursor, name, messages) = match side {
            Side::Left => (
                CursorIcon::ResizeHorizontal,
                "调整左栏宽度",
                ["左侧栏已达最小宽度", "左侧栏已达最大宽度"],
            ),
            Side::Right => (
                CursorIcon::ResizeHorizontal,
                "调整右栏宽度",
                ["右侧栏已达最小宽度", "右侧栏已达最大宽度"],
            ),
            Side::Bottom => (
                CursorIcon::ResizeVertical,
                "调整发送区高度",
                ["发送区已达最小高度", "收发记录已达最小高度"],
            ),
        };
        let response = ui
            .interact(split.grip, ui.scope_id().with(side), Sense::drag())
            .on_hover_cursor(cursor)
            .on_hover_text(name);
        if response.dragged() {
            ui.ctx().set_cursor_icon(cursor);
        }
        let delta = response.drag_delta();
        let delta = match side {
            Side::Left => delta.x,
            Side::Right => -delta.x,
            Side::Bottom => -delta.y,
        };
        if response.drag_stopped() {
            self.limit = None;
        }
        if delta == 0. || split.scale == 0. {
            return;
        }

        let target = split.size + delta;
        let limit = if target <= split.min && delta < 0. {
            Some(Limit::Min)
        } else if target >= split.max && delta > 0. {
            Some(Limit::Max)
        } else {
            None
        };
        if limit != self.limit {
            self.limit = limit;
            if let Some(limit) = limit {
                let text = messages[usize::from(limit == Limit::Max)];
                let _ = tx.try_send(AppEvent::ToastRequest {
                    text: text.to_owned(),
                    is_error: false,
                });
            }
        }
        let size = target.clamp(split.min, split.max);
        if size == split.size {
            return;
        }
        self.ratio = size / split.scale;
        ui.ctx().request_repaint();
    }
}

impl Default for ThreePanelLayout {
    fn default() -> Self {
        Self {
            left: Splitter::new(DEFAULT_SIDE_RATIO),
            right: Splitter::new(DEFAULT_SIDE_RATIO),
            bottom: Splitter::new(0.20),
        }
    }
}

impl ThreePanelLayout {
    pub fn compute(&self, total: Rect, spacing: f32, show_tools: bool) -> PanelRects {
        let spacing = spacing
            .max(8.)
            .min(total.width() / 4.)
            .min(total.height() / 3.);
        let width_scale = total.width() - spacing;
        let docked_width = width_scale - spacing;
        let floor_scale = (docked_width / (2. * MIN_SIDE_WIDTH + MIN_DATA_WIDTH)).min(1.);
        let min_side = MIN_SIDE_WIDTH * floor_scale;
        let min_data = (MIN_DATA_WIDTH * floor_scale).max(docked_width * 0.30);
        // 两侧各自可用一半侧栏空间，拖动任意一侧只改变中栏宽度。
        let max_side = ((docked_width - min_data) / 2.).max(min_side);
        let side_width = |ratio: f32| (width_scale * ratio).clamp(min_side, max_side);
        let left_width = side_width(self.left.ratio);
        let right_width = if show_tools {
            side_width(self.right.ratio)
        } else {
            0.
        };
        let column_width = if show_tools {
            docked_width
        } else {
            width_scale
        };
        let data_width = (column_width - left_width - right_width).max(0.);

        let height_scale = total.height() - spacing;
        let min_send = (height_scale * 0.20).max(100_f32.min(height_scale * 0.40));
        let max_send = height_scale * 0.70;
        let send_height = (height_scale * self.bottom.ratio).clamp(min_send, max_send);
        let receive_height = height_scale - send_height;

        let connection = Rect::from_min_size(total.min, vec2(left_width, total.height()));
        let receive = Rect::from_min_size(
            pos2(connection.right() + spacing, total.top()),
            vec2(data_width, receive_height),
        );
        let send = Rect::from_min_size(
            pos2(receive.left(), receive.bottom() + spacing),
            vec2(data_width, send_height),
        );
        let tools = show_tools.then(|| {
            Rect::from_min_size(
                pos2(total.right() - right_width, total.top()),
                vec2(right_width, total.height()),
            )
        });

        PanelRects {
            connection,
            receive,
            send,
            tools,
            total,
            left: Split {
                grip: Rect::from_min_size(connection.right_top(), vec2(spacing, total.height())),
                size: left_width,
                min: min_side,
                max: max_side,
                scale: width_scale,
            },
            right: tools.map(|tools| Split {
                grip: Rect::from_min_max(receive.right_top(), tools.left_bottom()),
                size: right_width,
                min: min_side,
                max: max_side,
                scale: width_scale,
            }),
            bottom: Split {
                grip: Rect::from_min_max(receive.left_bottom(), send.right_top()),
                size: send_height,
                min: min_send,
                max: max_send,
                scale: height_scale,
            },
        }
    }

    pub fn handle_splitters(&mut self, ui: &mut Ui, rects: &PanelRects, tx: &Sender<AppEvent>) {
        self.left.show(ui, rects.left, Side::Left, tx);
        if let Some(split) = rects.right {
            self.right.show(ui, split, Side::Right, tx);
        }
        self.bottom.show(ui, rects.bottom, Side::Bottom, tx);
        ui.allocate_rect(rects.total, Sense::hover());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    #[test]
    fn tools_fit_beside_the_workbench_at_the_minimum_window_width() {
        let layout = ThreePanelLayout::default();
        let screen = Rect::from_min_size(pos2(12., 62.), vec2(776., 432.));
        let closed = layout.compute(screen, 12., false);
        let open = layout.compute(screen, 12., true);
        let tools = open.tools.unwrap();
        assert!(closed.tools.is_none());
        assert_eq!(closed.connection, open.connection);
        assert_eq!(open.receive.bottom() + 12., open.send.top());
        assert_eq!(open.receive.right() + 12., tools.left());
        assert_eq!(tools.right(), screen.right());
        assert!(open.receive.width() >= MIN_DATA_WIDTH);
        assert_eq!(tools.width(), open.connection.width());
        assert!(closed.receive.width() > open.receive.width());
    }

    fn drag_splitter(
        layout: &mut ThreePanelLayout,
        screen: Rect,
        grip: egui::Pos2,
        moved: egui::Pos2,
    ) {
        let ctx = egui::Context::default();
        let (tx, _) = flume::unbounded();
        for events in [
            vec![],
            vec![
                egui::Event::PointerMoved(grip),
                egui::Event::PointerButton {
                    pos: grip,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![egui::Event::PointerMoved(moved)],
            vec![egui::Event::PointerButton {
                pos: moved,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let rects = layout.compute(screen, 12., true);
                    layout.handle_splitters(ui, &rects, &tx);
                },
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn dragging_the_right_splitter_only_resizes_the_tools_and_center() {
        let mut layout = ThreePanelLayout::default();
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(1000., 560.));
        let original = layout.compute(screen, 12., true);
        let grip = original.right.unwrap().grip.center();
        drag_splitter(&mut layout, screen, grip, grip - vec2(70., 0.));
        let resized = layout.compute(screen, 12., true);
        assert_eq!(resized.connection, original.connection);
        assert_eq!(
            resized.tools.unwrap().width() - original.tools.unwrap().width(),
            70.
        );
        assert_eq!(original.receive.width() - resized.receive.width(), 70.);
        assert_eq!(original.send.width() - resized.send.width(), 70.);
        assert!(layout.compute(screen, 12., false).tools.is_none());
        assert_eq!(layout.compute(screen, 12., true).tools, resized.tools);
    }

    #[test]
    fn both_sidebars_reach_the_same_width_limits_independently() {
        let mut layout = ThreePanelLayout::default();
        let screen = Rect::from_min_size(pos2(0., 0.), vec2(776., 432.));
        let original = layout.compute(screen, 12., true);
        let left_grip = original.left.grip.center();
        drag_splitter(&mut layout, screen, left_grip, left_grip + vec2(80., 0.));
        let resized = layout.compute(screen, 12., true);
        assert_eq!(resized.tools, original.tools);
        assert_eq!(resized.connection.width(), 236.);
        let right_grip = resized.right.unwrap().grip.center();
        drag_splitter(&mut layout, screen, right_grip, right_grip - vec2(80., 0.));
        let widest = layout.compute(screen, 12., true);
        assert_eq!(widest.connection.width(), 236.);
        assert_eq!(widest.tools.unwrap().width(), 236.);
        assert_eq!(widest.receive.width(), MIN_DATA_WIDTH);

        let left_grip = widest.left.grip.center();
        drag_splitter(&mut layout, screen, left_grip, left_grip - vec2(80., 0.));
        let resized = layout.compute(screen, 12., true);
        assert_eq!(resized.tools, widest.tools);
        let right_grip = resized.right.unwrap().grip.center();
        drag_splitter(&mut layout, screen, right_grip, right_grip + vec2(80., 0.));
        let narrowest = layout.compute(screen, 12., true);
        assert_eq!(narrowest.connection.width(), MIN_SIDE_WIDTH);
        assert_eq!(narrowest.tools.unwrap().width(), MIN_SIDE_WIDTH);
    }
}
