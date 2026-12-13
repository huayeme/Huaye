use super::icons::Icon;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindowButton {
    Close,
    Maximize,
    Minimize,
    Settings,
    AI,
}

impl WindowButton {
    pub fn icon(self, is_maximized: bool) -> Icon {
        match self {
            Self::Close => Icon::Close,
            Self::Maximize if is_maximized => Icon::RestoreWindow,
            Self::Maximize => Icon::Maximize,
            Self::Minimize => Icon::Minimize,
            Self::Settings => Icon::Settings,
            Self::AI => Icon::Ai,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_window_button_clone() {
        let btn = WindowButton::Close;
        let cloned = btn.clone();
        assert!(btn == cloned);
    }

    #[test]
    fn test_window_button_copy() {
        let btn = WindowButton::Minimize;
        let copied = btn;
        assert!(btn == copied);
    }

    #[test]
    fn test_window_button_hash() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert(WindowButton::Close);
        set.insert(WindowButton::Maximize);
        set.insert(WindowButton::Minimize);
        set.insert(WindowButton::Settings);
        set.insert(WindowButton::AI);
        assert_eq!(set.len(), 5);
    }

    #[test]
    fn test_window_button_equality() {
        assert!(WindowButton::Close == WindowButton::Close);
        assert!(WindowButton::Maximize == WindowButton::Maximize);
        assert!(WindowButton::Minimize == WindowButton::Minimize);
        assert!(WindowButton::Settings == WindowButton::Settings);
        assert!(WindowButton::AI == WindowButton::AI);
        assert!(WindowButton::Close != WindowButton::Maximize);
    }

    #[test]
    fn test_window_button_all_variants() {
        let variants = [
            WindowButton::Close,
            WindowButton::Maximize,
            WindowButton::Minimize,
            WindowButton::Settings,
            WindowButton::AI,
        ];
        assert_eq!(variants.len(), 5);
        for v in variants {
            assert!(
                matches!(v, WindowButton::Close)
                    || matches!(v, WindowButton::Maximize)
                    || matches!(v, WindowButton::Minimize)
                    || matches!(v, WindowButton::Settings)
                    || matches!(v, WindowButton::AI)
            );
        }
    }
}
