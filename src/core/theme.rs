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
pub const TITLE_FONT_RATIO: f32 = 1.42;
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

// ==========================================
// 内存中的 Color32 在 JSON 中存为十六进制
// ==========================================
pub mod color_hex {
    use eframe::egui::Color32;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(color: &Color32, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        let hex = format!("#{r:02X}{g:02X}{b:02X}{a:02X}");
        serializer.serialize_str(&hex)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Color32, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Color32::from_hex(&s)
            .map_err(|_| serde::de::Error::custom("需要有效的 RGB 或 RGBA 十六进制颜色"))
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeConfig {
    pub name: String,
    pub is_dark: bool,

    #[serde(with = "color_hex")]
    pub bg_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub title_bg_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub text_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub border_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub shadow_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub scrollbar_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub logo_color: egui::Color32,
    #[serde(with = "color_hex")]
    pub widget_bg_color: egui::Color32,

    pub bg_opacity: f32,
    pub corner_proportion: f32,
    pub shadow_intensity: f32,
    pub title_bar_height: u32,
    pub shadow_blur: u32,
    pub shadow_spread: u32,
    pub border_thickness: u32,

    pub ui_rounding: u8,
    pub ui_spacing: f32,
    pub heading_font_size: u32,
    pub body_font_size: u32,

    #[serde(with = "color_hex")]
    pub btn_close_bg: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_close_icon: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_max_bg: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_max_icon: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_min_bg: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_min_icon: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_set_bg: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_set_icon: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_ai_bg: egui::Color32,
    #[serde(with = "color_hex")]
    pub btn_ai_icon: egui::Color32,
}

impl ThemeConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(0.0..=1.0).contains(&self.bg_opacity) {
            return Err("背景透明度必须在 0～1 之间");
        }
        if !(0.0..=1.0).contains(&self.corner_proportion) {
            return Err("圆角比例必须在 0～1 之间");
        }
        if !(0.0..=3.0).contains(&self.shadow_intensity)
            || self.shadow_spread > 16
            || self.shadow_blur > 64
        {
            return Err("阴影强度或尺寸超出有效范围");
        }
        if !(32..=100).contains(&self.title_bar_height)
            || !(10..=48).contains(&self.heading_font_size)
            || !(10..=32).contains(&self.body_font_size)
        {
            return Err("标题栏高度或字号超出有效范围");
        }
        if !(0.0..=32.0).contains(&self.ui_spacing) || self.border_thickness > 8 {
            return Err("界面间距或边框宽度超出有效范围");
        }
        Ok(())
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
            name: "极简纯白".to_string(),
            is_dark: false,
            bg_color: egui::Color32::from_rgb(243, 245, 249),
            title_bg_color: egui::Color32::from_rgb(255, 255, 255),
            text_color: egui::Color32::from_rgb(29, 35, 47),
            border_color: egui::Color32::from_rgba_premultiplied(0, 0, 0, 25),
            shadow_color: egui::Color32::from_rgba_premultiplied(0, 0, 0, 38),
            scrollbar_color: egui::Color32::from_rgb(170, 179, 194),
            logo_color: egui::Color32::from_rgb(0, 112, 232),
            widget_bg_color: egui::Color32::from_rgb(241, 244, 249),

            bg_opacity: 1.0,
            corner_proportion: 0.72,
            shadow_intensity: 1.0,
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
            btn_set_bg: egui::Color32::from_rgb(178, 102, 255),
            btn_set_icon: egui::Color32::from_rgb(60, 0, 120),
            btn_ai_bg: egui::Color32::from_rgb(64, 196, 255), // 清新的天蓝色
            btn_ai_icon: egui::Color32::from_rgb(0, 70, 120),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_theme_default_values() {
        let default_theme = ThemeConfig::default();
        assert_eq!(default_theme.name, "极简纯白");
        assert!(!default_theme.is_dark);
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
    fn test_theme_color_hex_invalid() {
        assert!(
            serde_json::from_str::<ThemeConfig>(r#"{"border_color":"invalid_color"}"#).is_err()
        );
    }

    #[test]
    fn translucent_theme_colors_survive_repeated_round_trips() {
        let first: ThemeConfig =
            serde_json::from_str(include_str!("../../strawberry_theme.json")).unwrap();
        let mut theme = first.clone();
        for _ in 0..5 {
            theme = serde_json::from_str(&serde_json::to_string(&theme).unwrap()).unwrap();
        }
        assert_eq!(theme.border_color, first.border_color);
        assert_eq!(theme.shadow_color, first.shadow_color);
    }

    #[test]
    fn test_theme_serialization() {
        let theme = ThemeConfig::default();
        let json_str = serde_json::to_string(&theme).expect("Failed to serialize ThemeConfig");

        // 验证序列化后必定包含我们使用 hex 转换的某些颜色属性
        assert!(
            json_str.contains("\"bg_color\":\"#F3F5F9\"")
                || json_str.contains("\"bg_color\":\"#F3F5F9FF\"")
        );
        assert!(json_str.contains("\"name\":\"极简纯白\""));
    }

    #[test]
    fn test_theme_deserialization() {
        // 使用一个精简版的 JSON 测试反序列化
        let json_data = r###"{
            "name": "测试主题",
            "is_dark": true,
            "bg_color": "#000000FF",
            "title_bg_color": "#111111FF",
            "text_color": "#FFFFFFFF",
            "border_color": "#222222FF",
            "shadow_color": "#333333FF",
            "scrollbar_color": "#444444FF",
            "logo_color": "#555555FF",
            "widget_bg_color": "#666666FF",
            "bg_opacity": 0.8,
            "corner_proportion": 0.5,
            "shadow_intensity": 1.5,
            "title_bar_height": 40,
            "shadow_blur": 10,
            "shadow_spread": 2,
            "border_thickness": 2,
            "ui_rounding": 4,
            "ui_spacing": 20.0,
            "heading_font_size": 24,
            "body_font_size": 16,
            "btn_close_bg": "#FF0000FF",
            "btn_close_icon": "#FFFFFF",
            "btn_max_bg": "#00FF00FF",
            "btn_max_icon": "#FFFFFF",
            "btn_min_bg": "#0000FFFF",
            "btn_min_icon": "#FFFFFF",
            "btn_set_bg": "#888888FF",
            "btn_set_icon": "#FFFFFF",
            "btn_ai_bg": "#40C4FFFF",
            "btn_ai_icon": "#004678FF"
        }"###;

        let parsed_theme: ThemeConfig =
            serde_json::from_str(json_data).expect("Failed to parse JSON");

        assert_eq!(parsed_theme.name, "测试主题");
        assert!(parsed_theme.is_dark);
        assert_eq!(parsed_theme.bg_opacity, 0.8);
        assert_eq!(parsed_theme.title_bar_height, 40);
        assert_eq!(parsed_theme.ui_rounding, 4);
        assert_eq!(parsed_theme.corner_proportion, 0.5);

        // 验证自定义颜色反序列化是否生效 (16进制解析)
        assert_eq!(
            parsed_theme.bg_color,
            egui::Color32::from_rgba_unmultiplied(0, 0, 0, 255)
        );
        assert_eq!(
            parsed_theme.btn_close_bg,
            egui::Color32::from_rgba_unmultiplied(255, 0, 0, 255)
        );
    }
}
