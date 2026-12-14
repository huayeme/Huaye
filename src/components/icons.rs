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
    Brand => "comet.svg",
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
    Command => "command.svg",
    Clock => "clock.svg",
    PanelClose => "mingcute/layout-rightbar-close.svg",
    Edit => "mingcute/edit-2.svg",
    ChevronDown => "mingcute/down-small.svg",
    ChevronUp => "mingcute/up-small.svg",
    Success => "mingcute/check-circle.svg",
    Warning => "mingcute/alert.svg",
}

impl Icon {
    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        self.paint_svg(painter, center, size, color, false);
    }

    pub fn paint_on_pixel_center(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        self.paint_svg(painter, center, size, color, true);
    }

    fn paint_svg(
        self,
        painter: &Painter,
        center: Pos2,
        size: f32,
        color: Color32,
        pixel_centered: bool,
    ) {
        let scale = painter.pixels_per_point();
        let pixels = (size * scale).round().clamp(1.0, 256.0) as u32;
        // An even-sized SVG needs half a pixel of padding on each side to keep its center
        // on the same pixel as an odd-sized SVG when the hover animation changes size.
        let canvas = if pixel_centered { pixels | 1 } else { pixels };
        let ctx = painter.ctx();
        let id = Id::unique(("svg-icon", self, pixels, pixel_centered));
        let texture = ctx.data(|data| data.get_temp::<TextureHandle>(id));
        let texture = texture.unwrap_or_else(|| {
            let texture = ctx.load_texture(
                format!("{self:?}-{pixels}-{pixel_centered}"),
                self.rasterize(pixels, canvas, pixel_centered),
                TextureOptions::LINEAR,
            );
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
        let rect = Rect::from_center_size(center, Vec2::splat(canvas as f32 / scale));
        painter.image(
            texture.id(),
            rect.round_to_pixels(scale),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            color,
        );
    }

    fn rasterize(self, pixels: u32, canvas: u32, pixel_centered: bool) -> ColorImage {
        let tree = usvg::Tree::from_str(
            self.svg(),
            &usvg::Options::default(),
            &usvg::Resolvers::default(),
        )
        .expect("embedded SVG must be valid");
        let sampling = if pixel_centered && self != Self::Brand {
            4
        } else {
            1
        };
        let scale = (pixels * sampling) as f32 / tree.size().width();
        let inset = ((canvas - pixels) * sampling) as f32 * 0.5;
        let raster_width = canvas * sampling;
        let mut pixmap =
            tiny_skia::Pixmap::new(raster_width, raster_width).expect("bounded icon dimensions");
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale).post_translate(inset, inset),
            &mut pixmap.as_mut(),
        );
        let size = [canvas as usize; 2];

        if self == Self::Brand {
            ColorImage::from_rgba_premultiplied(size, pixmap.data())
        } else if sampling > 1 {
            // Average SVG coverage so antialiasing on thin strokes does not favor one edge.
            let width = raster_width as usize;
            let sampling = sampling as usize;
            let area = (sampling * sampling) as u32;
            let raster = pixmap.pixels();
            let mut mask = Vec::with_capacity(size[0] * size[1]);
            for y in 0..size[1] {
                for x in 0..size[0] {
                    let mut coverage = 0u32;
                    for sample_y in y * sampling..(y + 1) * sampling {
                        let start = sample_y * width + x * sampling;
                        coverage += raster[start..start + sampling]
                            .iter()
                            .map(|pixel| u32::from(pixel.alpha()))
                            .sum::<u32>();
                    }
                    mask.push(Color32::from_white_alpha(
                        ((coverage + area / 2) / area) as u8,
                    ));
                }
            }
            ColorImage::new(size, mask)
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
                let image = icon.rasterize(size, size, false);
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
    fn caption_svg_ink_stays_centered_with_odd_and_even_raster_sizes() {
        for icon in [
            Icon::Minimize,
            Icon::Maximize,
            Icon::RestoreWindow,
            Icon::Close,
        ] {
            for size in 8..=28 {
                let canvas = size | 1;
                let image = icon.rasterize(size, canvas, true);
                let width = canvas as usize;
                let midpoint = (width / 2) as f32;
                let mut weight = 0.0;
                let mut offset = Vec2::ZERO;
                for (index, pixel) in image.pixels().iter().enumerate() {
                    let alpha = f32::from(pixel.a());
                    offset += alpha
                        * Vec2::new(
                            (index % width) as f32 - midpoint,
                            (index / width) as f32 - midpoint,
                        );
                    weight += alpha;
                }
                let offset = offset / weight;
                assert!(offset.length() < 0.08, "{icon:?} {size}px: {offset:?}");
            }
        }
    }

    #[test]
    fn brand_retains_the_original_color_and_open_center() {
        let image = Icon::Brand.rasterize(60, 60, false);
        let pixel = |x: usize, y: usize| image.pixels()[y * 60 + x];
        assert_eq!(pixel(30, 5), Color32::from_rgb(195, 39, 43));
        assert_eq!(pixel(30, 30), Color32::TRANSPARENT);
    }
}
