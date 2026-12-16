use eframe::egui;
use serde::{Deserialize, Serialize};

// ==========================================
// 窗口与控件常量
// ==========================================
pub const MIN_VISUAL_WIDTH: f32 = 800.0;
pub const MIN_VISUAL_HEIGHT: f32 = 560.0;
pub const DEFAULT_VISUAL_WIDTH: f32 = 1000.0;
pub const DEFAULT_VISUAL_HEIGHT: f32 = 620.0;
pub const SHADOW_MARGIN: f32 = 16.0;

pub const RESIZE_EDGE_WIDTH: f32 = 6.0;
pub const RESIZE_CORNER_SIZE: f32 = 14.0;

pub const LOGO_OUTER_RATIO: f32 = 0.25;
pub const TITLE_SPACING_RATIO: f32 = 0.25;
pub const BTN_RADIUS_RATIO: f32 = 0.15;
pub const BTN_SPACING_RATIO: f32 = 0.38;
pub const BTN_STROKE_WIDTH: f32 = 0.5;
pub const BTN_STROKE_ALPHA: u8 = 40;
pub const BTN_HOVER_SCALE: f32 = 0.08;

pub const ANIM_DURATION: f32 = 0.1;
pub const PEEK_SHADOW_MULTIPLIER: f32 = 0.8;
pub const PEEK_SHADOW_MIN_ALPHA: f32 = 40.0;
pub const PEEK_BORDER_MIN_WIDTH: f32 = 1.5;
pub const UI_FADE_THRESHOLD: f32 = 0.01;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

pub struct ThemeConfig {
    pub appearance: Appearance,

    pub bg_color: egui::Color32,
    pub title_bg_color: egui::Color32,
    pub text_color: egui::Color32,
    pub border_color: egui::Color32,
    pub shadow_color: egui::Color32,
    pub scrollbar_color: egui::Color32,
    pub logo_color: egui::Color32,
    pub widget_bg_color: egui::Color32,
    pub tx_icon_color: egui::Color32,

    pub corner_proportion: f32,
    pub title_bar_height: u32,
    pub shadow_blur: u32,
    pub shadow_spread: u32,
    pub border_thickness: u32,

    pub ui_rounding: u8,
    pub ui_spacing: f32,
    pub heading_font_size: u32,
    pub body_font_size: u32,

    pub btn_close_bg: egui::Color32,
    pub btn_close_icon: egui::Color32,
    pub btn_max_bg: egui::Color32,
    pub btn_max_icon: egui::Color32,
    pub btn_min_bg: egui::Color32,
    pub btn_min_icon: egui::Color32,
}

impl ThemeConfig {
    pub fn for_appearance(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Light => Self::default(),
            Appearance::Dark => Self {
                appearance,
                bg_color: egui::Color32::from_rgb(22, 25, 30),
                title_bg_color: egui::Color32::from_rgb(32, 37, 44),
                text_color: egui::Color32::from_rgb(232, 237, 244),
                border_color: egui::Color32::from_rgba_unmultiplied(157, 170, 187, 66),
                shadow_color: egui::Color32::from_black_alpha(115),
                scrollbar_color: egui::Color32::from_rgb(129, 144, 162),
                logo_color: egui::Color32::from_rgb(132, 184, 252),
                widget_bg_color: egui::Color32::from_rgb(46, 53, 64),
                tx_icon_color: egui::Color32::from_rgb(100, 207, 165),
                btn_close_bg: egui::Color32::from_rgb(255, 133, 129),
                btn_min_bg: egui::Color32::from_rgb(244, 191, 91),
                btn_max_bg: egui::Color32::from_rgb(108, 211, 143),
                ..Self::default()
            },
        }
    }

    pub fn panel_radius(&self) -> u8 {
        // 外层圆角沿着内层留白放大，限制增量以保留面板的直边。
        self.ui_rounding.saturating_add(self.ui_rounding.min(8))
    }

    pub fn control_radius(&self, size: egui::Vec2) -> u8 {
        self.ui_rounding.min((size.min_elem() / 2.0) as u8)
    }
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            appearance: Appearance::Light,
            bg_color: egui::Color32::from_rgb(245, 246, 247),
            title_bg_color: egui::Color32::from_rgb(255, 255, 255),
            text_color: egui::Color32::from_rgb(29, 35, 47),
            border_color: egui::Color32::from_rgba_premultiplied(0, 0, 0, 25),
            shadow_color: egui::Color32::from_rgba_premultiplied(0, 0, 0, 38),
            scrollbar_color: egui::Color32::from_rgb(170, 179, 194),
            logo_color: egui::Color32::from_rgb(0, 112, 232),
            widget_bg_color: egui::Color32::from_rgb(232, 233, 234),
            tx_icon_color: egui::Color32::from_rgb(31, 168, 112),

            corner_proportion: 0.72,
            title_bar_height: 50,
            shadow_blur: 12,
            shadow_spread: 1,
            border_thickness: 1,

            ui_rounding: 8,
            ui_spacing: 12.0,
            heading_font_size: 17,
            body_font_size: 14,

            btn_close_bg: egui::Color32::from_rgb(255, 95, 86),
            btn_close_icon: egui::Color32::from_rgb(77, 0, 0),
            btn_max_bg: egui::Color32::from_rgb(39, 201, 63),
            btn_max_icon: egui::Color32::from_rgb(0, 77, 0),
            btn_min_bg: egui::Color32::from_rgb(255, 189, 46),
            btn_min_icon: egui::Color32::from_rgb(90, 48, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_theme_default_values() {
        let default_theme = ThemeConfig::default();
        assert_eq!(default_theme.appearance, Appearance::Light);
        assert_eq!(default_theme.title_bar_height, 50);
        assert_eq!(default_theme.ui_rounding, 8);
        assert_eq!(default_theme.corner_proportion, 0.72);
    }

    #[test]
    fn control_radii_fit_their_bounds_and_follow_the_theme() {
        let mut theme = ThemeConfig::default();
        assert_eq!(theme.panel_radius(), 16);
        assert_eq!(theme.control_radius(egui::vec2(116.0, 28.0)), 8);
        assert_eq!(theme.control_radius(egui::vec2(10.0, 28.0)), 5);

        theme.ui_rounding = 4;
        assert_eq!(theme.panel_radius(), 8);
        assert_eq!(theme.control_radius(egui::vec2(116.0, 28.0)), 4);

        theme.ui_rounding = 0;
        assert_eq!(theme.panel_radius(), 0);
        assert_eq!(theme.control_radius(egui::vec2(116.0, 28.0)), 0);
    }

    #[test]
    fn dark_appearance_separates_surfaces_without_changing_layout() {
        let light = ThemeConfig::for_appearance(Appearance::Light);
        let dark = ThemeConfig::for_appearance(Appearance::Dark);
        let luma = |color| {
            let [red, green, blue, _] = egui::Rgba::from(color).to_array();
            red * 0.2126 + green * 0.7152 + blue * 0.0722
        };
        assert!(luma(dark.bg_color) < luma(dark.title_bg_color));
        assert!(luma(dark.title_bg_color) < luma(dark.widget_bg_color));
        assert!((luma(dark.text_color) + 0.05) / (luma(dark.widget_bg_color) + 0.05) > 4.5);
        assert_eq!(dark.panel_radius(), light.panel_radius());
        assert_eq!(dark.body_font_size, light.body_font_size);
    }
}
