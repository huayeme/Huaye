use super::icons::Icon;
use egui::{Pos2, Rect, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindowButton {
    Close,
    Maximize,
    Minimize,
    Settings,
    Commands,
}

impl WindowButton {
    pub fn icon(self, is_maximized: bool) -> Icon {
        match self {
            Self::Close => Icon::Close,
            Self::Maximize if is_maximized => Icon::RestoreWindow,
            Self::Maximize => Icon::Maximize,
            Self::Minimize => Icon::Minimize,
            Self::Settings => Icon::Settings,
            Self::Commands => Icon::PanelOpen,
        }
    }
}

pub fn caption_button_rect(center: Pos2, size: f32, pixels_per_point: f32) -> Rect {
    // Keep the hit box and circle on the same physical pixel center as the SVG.
    let snap = |axis: f32| ((axis * pixels_per_point).floor() + 0.5) / pixels_per_point;
    let center = Pos2::new(snap(center.x), snap(center.y));
    let odd_pixels = ((size * pixels_per_point - 1.0) / 2.0).round() * 2.0 + 1.0;
    Rect::from_center_size(center, Vec2::splat(odd_pixels / pixels_per_point))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::theme::{BTN_HOVER_SCALE, BTN_RADIUS_RATIO, BTN_SPACING_RATIO, SHADOW_MARGIN};

    #[test]
    fn caption_icons_share_the_hit_box_center_at_each_hover_size() {
        use egui::epaint::Shape;
        use egui::{Color32, Context, RawInput, ViewportId};

        let buttons = [
            WindowButton::Minimize,
            WindowButton::Maximize,
            WindowButton::Close,
        ];
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for (maximized, height) in [(false, 50.0), (false, 47.0), (true, 50.0)] {
                let margin = if maximized { 0.0 } else { SHADOW_MARGIN };
                let radius = height * BTN_RADIUS_RATIO;
                let pitch = 2.0 * radius + height * BTN_SPACING_RATIO;
                let close_x = 971.3 / scale - margin - height / 2.0;
                let mut input = RawInput::default();
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let mut centers = Vec::new();
                let ctx = Context::default();
                let output = ctx.run_ui(input, |ui| {
                    for (index, button) in buttons.into_iter().enumerate() {
                        let nominal_center =
                            Pos2::new(close_x - (2 - index) as f32 * pitch, margin + height / 2.0);
                        let rect =
                            caption_button_rect(nominal_center, (pitch - 2.0).min(30.0), scale);
                        let center = rect.center();
                        assert!(((center - nominal_center) * scale).abs().max_elem() <= 0.5001);
                        for edge in [rect.min.x, rect.min.y, rect.max.x, rect.max.y] {
                            assert!((edge * scale - (edge * scale).round()).abs() < 0.0002);
                        }
                        for hover in [0.0, 0.25, 0.5, 0.75, 1.0] {
                            let icon_size = radius * (1.0 + BTN_HOVER_SCALE * hover) * 1.45;
                            button.icon(maximized).paint_on_pixel_center(
                                ui.painter(),
                                center,
                                icon_size,
                                Color32::WHITE,
                            );
                            centers.push(center);
                        }
                    }
                });
                let meshes = output.shapes.iter().filter_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh) => Some(mesh),
                    _ => None,
                });
                assert_eq!(meshes.clone().count(), centers.len());
                for (mesh, center) in meshes.zip(centers) {
                    assert!(((mesh.calc_bounds().center() - center) * scale).length() < 0.0002);
                }
            }
        }
        assert_eq!(WindowButton::Maximize.icon(false), Icon::Maximize);
        assert_eq!(WindowButton::Maximize.icon(true), Icon::RestoreWindow);
    }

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
        set.insert(WindowButton::Commands);
        assert_eq!(set.len(), 5);
    }

    #[test]
    fn test_window_button_equality() {
        assert!(WindowButton::Close == WindowButton::Close);
        assert!(WindowButton::Maximize == WindowButton::Maximize);
        assert!(WindowButton::Minimize == WindowButton::Minimize);
        assert!(WindowButton::Settings == WindowButton::Settings);
        assert!(WindowButton::Close != WindowButton::Maximize);
    }

    #[test]
    fn test_window_button_all_variants() {
        let variants = [
            WindowButton::Close,
            WindowButton::Maximize,
            WindowButton::Minimize,
            WindowButton::Settings,
            WindowButton::Commands,
        ];
        assert_eq!(variants.len(), 5);
        for v in variants {
            assert!(
                matches!(v, WindowButton::Close)
                    || matches!(v, WindowButton::Maximize)
                    || matches!(v, WindowButton::Minimize)
                    || matches!(v, WindowButton::Settings)
                    || matches!(v, WindowButton::Commands)
            );
        }
    }
}
