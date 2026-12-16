use crate::core::config::{CapturePreferences, SerialPreferences};
use crate::core::theme::ThemeConfig;

#[allow(dead_code)]
pub struct GlobalState {
    pub version: String,
    pub theme: ThemeConfig,
    pub drag_transparent_enabled: bool,
    pub serial_preferences: SerialPreferences,
    pub capture_preferences: CapturePreferences,
}

impl Default for GlobalState {
    fn default() -> Self {
        Self {
            version: format!("{} (Modular)", env!("CARGO_PKG_VERSION")),
            theme: ThemeConfig::default(),
            drag_transparent_enabled: true,
            serial_preferences: SerialPreferences::default(),
            capture_preferences: CapturePreferences::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_global_state_default() {
        let state = GlobalState::default();
        assert!(state.drag_transparent_enabled);
        assert!(state.version.ends_with("(Modular)"));
        assert_eq!(
            state.theme.appearance,
            crate::core::theme::Appearance::Light
        );
    }

    #[test]
    fn test_global_state_modification() {
        let state = GlobalState {
            drag_transparent_enabled: false,
            version: "1.0.0".to_string(),
            ..GlobalState::default()
        };

        assert!(!state.drag_transparent_enabled);
        assert_eq!(state.version, "1.0.0");
    }
}
