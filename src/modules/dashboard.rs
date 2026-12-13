use super::terminal::Terminal;
use crate::components::three_panel::{SplitterLabels, ThreePanelLayout};
use crate::core::{events::AppEvent, module::AppModule, state::GlobalState};
use eframe::egui;
use std::{cell::RefCell, rc::Rc};

/// 两个页面各自记录分栏比例。串口会话只在 UI 线程访问，后台线程通过通道通信。
pub struct SerialView {
    layout: ThreePanelLayout,
    session: Rc<RefCell<Terminal>>,
    detailed: bool,
}

impl SerialView {
    pub fn pair(terminal: Terminal) -> (Self, Self) {
        let session = Rc::new(RefCell::new(terminal));
        let view = |detailed| Self {
            session: Rc::clone(&session),
            detailed,
            layout: ThreePanelLayout::new(
                if detailed { 0.25 } else { 0.20 },
                0.20,
                SplitterLabels {
                    a_min: "控制面板已达最小宽度",
                    a_max: "数据区域已达最小宽度",
                    c_min: "发送区已达最小高度",
                    c_max: "接收区已达最小高度",
                },
            ),
        };
        (view(false), view(true))
    }
}

impl AppModule for SerialView {
    fn id(&self) -> &str {
        if self.detailed {
            "terminal"
        } else {
            "dashboard"
        }
    }
    fn name(&self) -> &str {
        if self.detailed {
            "串口终端"
        } else {
            "仪表盘"
        }
    }
    fn icon(&self) -> &str {
        if self.detailed {
            "🔌"
        } else {
            "📊"
        }
    }
    fn show_content(
        &mut self,
        ui: &mut egui::Ui,
        state: &GlobalState,
        tx: &flume::Sender<AppEvent>,
    ) {
        ui.push_id(self.id().to_owned(), |ui| {
            self.session
                .borrow_mut()
                .show_content(ui, state, tx, &mut self.layout, self.detailed);
        });
    }
    fn status_bar_hint(&self) -> &str {
        self.session.borrow().status_bar_hint()
    }
    fn poll(&mut self, tx: &flume::Sender<AppEvent>) {
        // 会话只消费一次，包括窗口最小化和显示设置页的时间。
        if !self.detailed {
            self.session.borrow_mut().handle_background_events(tx);
        }
    }
    fn on_exit(&mut self) {
        if !self.detailed {
            self.session.borrow_mut().on_exit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_dashboard_module() {
        let (home, detailed) = SerialView::pair(Terminal::default());
        assert_eq!(home.name(), "仪表盘");
        assert_eq!(home.icon(), "📊");
        assert_eq!(detailed.id(), "terminal");
    }
    #[test]
    fn test_dashboard_default_ratios() {
        let (home, detailed) = SerialView::pair(Terminal::default());
        assert_eq!(home.layout.left_ratio, 0.20);
        assert_eq!(home.layout.bottom_ratio, 0.20);
        assert_eq!(detailed.layout.left_ratio, 0.25);
    }
    #[test]
    fn test_dashboard_status_bar_hint() {
        let (home, detailed) = SerialView::pair(Terminal::default());
        assert_eq!(home.status_bar_hint(), "串口未连接");
        assert_eq!(home.status_bar_hint(), detailed.status_bar_hint());
    }
    #[test]
    fn shared_session_and_independent_layouts() {
        let (mut home, detailed) = SerialView::pair(Terminal::default());
        home.layout.left_ratio = 0.31;
        assert_eq!(detailed.layout.left_ratio, 0.25);
        assert!(Rc::ptr_eq(&home.session, &detailed.session));
    }
}
