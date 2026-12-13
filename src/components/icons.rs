use egui::emath::GuiRounding as _;
use egui::{Color32, ColorImage, Id, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use resvg::{tiny_skia, usvg};

macro_rules! svg_icons {
    ($($icon:ident => $asset:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Icon {
            $($icon,)+
        }

        impl Icon {
            fn svg(self) -> &'static str {
                match self {
                    $(Self::$icon => include_str!(concat!("../static/icons/", $asset)),)+
                }
            }

            #[cfg(test)]
            const ALL: &'static [Self] = &[$(Self::$icon,)+];
        }
    };
}

svg_icons! {
    Brand => "huaye.svg",
    Sliders => "mingcute/settings-horizontal.svg",
    Wave => "mingcute/audio-waveform.svg",
    Send => "mingcute/send-plane.svg",
    Refresh => "mingcute/refresh-2.svg",
    Down => "mingcute/arrow-down.svg",
    Up => "mingcute/arrow-up.svg",
    Trash => "mingcute/delete.svg",
    Chart => "mingcute/chart-vertical.svg",
    Copy => "mingcute/copy.svg",
    Pause => "mingcute/pause.svg",
    Play => "mingcute/play.svg",
    Cpu => "mingcute/chip.svg",
    Memory => "mingcute/memory-stick.svg",
    Close => "mingcute/close.svg",
    Maximize => "mingcute/add.svg",
    RestoreWindow => "mingcute/fullscreen-exit-2.svg",
    Minimize => "mingcute/minimize.svg",
    Settings => "mingcute/settings-3.svg",
    Search => "mingcute/search.svg",
    Filter => "mingcute/filter.svg",
    PanelOpen => "mingcute/layout-rightbar-open.svg",
    PanelClose => "mingcute/layout-rightbar-close.svg",
    Edit => "mingcute/edit-2.svg",
    ChevronDown => "mingcute/down-small.svg",
    ChevronUp => "mingcute/up-small.svg",
    Success => "mingcute/check-circle.svg",
    Warning => "mingcute/alert.svg",
}

impl Icon {
    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        let scale = painter.pixels_per_point();
        let pixels = (size * scale).round().clamp(1.0, 256.0) as u32;
        let ctx = painter.ctx();
        let id = Id::unique(("svg-icon", self, pixels));
        let texture = ctx.data(|data| data.get_temp::<TextureHandle>(id));
        let texture = texture.unwrap_or_else(|| {
            let texture = ctx.load_texture(
                format!("{self:?}-{pixels}"),
                self.rasterize(pixels),
                TextureOptions::LINEAR,
            );
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
        let rect = Rect::from_center_size(center, Vec2::splat(pixels as f32 / scale));
        painter.image(
            texture.id(),
            rect.round_to_pixels(scale),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            color,
        );
    }

    fn rasterize(self, pixels: u32) -> ColorImage {
        let tree = usvg::Tree::from_str(
            self.svg(),
            &usvg::Options::default(),
            &usvg::Resolvers::default(),
        )
        .expect("embedded SVG must be valid");
        let scale = pixels as f32 / tree.size().width();
        let mut pixmap = tiny_skia::Pixmap::new(pixels, pixels).expect("bounded icon dimensions");
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        let size = [pixels as usize; 2];

        if self == Self::Brand {
            ColorImage::from_rgba_premultiplied(size, pixmap.data())
        } else {
            let mask = pixmap
                .pixels()
                .iter()
                .map(|pixel| Color32::from_white_alpha(pixel.alpha()))
                .collect();
            ColorImage::new(size, mask)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icons_render_at_ui_and_high_dpi_sizes() {
        for icon in Icon::ALL.iter().copied() {
            for size in [12, 48] {
                let image = icon.rasterize(size);
                assert_eq!(image.resolution(), [size as usize; 2], "{icon:?}");
                assert!(
                    image.pixels().iter().any(|color| color.a() > 120),
                    "{icon:?}"
                );
                assert_eq!(image.pixels()[0].a(), 0, "{icon:?}");
            }
        }
    }

    #[test]
    fn brand_retains_the_original_color_and_open_center() {
        let image = Icon::Brand.rasterize(60);
        let pixel = |x: usize, y: usize| image.pixels()[y * 60 + x];
        assert_eq!(pixel(30, 5), Color32::from_rgb(195, 39, 43));
        assert_eq!(pixel(30, 30), Color32::TRANSPARENT);
    }
}
