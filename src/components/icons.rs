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
    Info => "mingcute/information.svg",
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
    ChevronLeft => "chevron-left.svg",
    ChevronRight => "chevron-right.svg",
    ChevronUp => "mingcute/up-small.svg",
    Success => "mingcute/check-circle.svg",
    Warning => "mingcute/alert.svg",
}

#[derive(Clone)]
struct IconTexture {
    handle: TextureHandle,
    ink_center_y: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    Rounded,
    Caption,
    Label,
}

impl Icon {
    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        self.paint_svg(painter, center, size, color, Placement::Rounded);
    }

    pub fn paint_on_pixel_center(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        self.paint_svg(painter, center, size, color, Placement::Caption);
    }

    pub fn paint_for_label(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        self.paint_svg(painter, center, size, color, Placement::Label);
    }

    fn paint_svg(
        self,
        painter: &Painter,
        center: Pos2,
        size: f32,
        color: Color32,
        placement: Placement,
    ) {
        let scale = painter.pixels_per_point();
        let pixels = (size * scale).round().clamp(1.0, 256.0) as u32;
        let pixel_centered = placement == Placement::Caption;
        // An even-sized SVG needs half a pixel of padding on each side to keep its center
        // on the same pixel as an odd-sized SVG when the hover animation changes size.
        let canvas = if pixel_centered { pixels | 1 } else { pixels };
        let ctx = painter.ctx();
        let id = Id::unique(("svg-icon", self, pixels, pixel_centered));
        let texture = ctx.data(|data| data.get_temp::<IconTexture>(id));
        let texture = texture.unwrap_or_else(|| {
            let image = self.rasterize(pixels, canvas, pixel_centered);
            let ink_center_y = ink_center_y(&image);
            let texture = IconTexture {
                handle: ctx.load_texture(
                    format!("{self:?}-{pixels}-{pixel_centered}"),
                    image,
                    TextureOptions::LINEAR,
                ),
                ink_center_y,
            };
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
        let size = Vec2::splat(canvas as f32 / scale);
        let rect = if placement == Placement::Label {
            // Match the text's painted center after pixel snapping. The SVG canvas can
            // contain different amounts of empty space above and below its visible pixels.
            let x = (center.x - size.x * 0.5).round_to_pixels(scale);
            let y = center.y - texture.ink_center_y / scale;
            Rect::from_min_size(Pos2::new(x, y), size)
        } else {
            Rect::from_center_size(center, size).round_to_pixels(scale)
        };
        painter.image(
            texture.handle.id(),
            rect,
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

fn ink_center_y(image: &ColorImage) -> f32 {
    let mut rows = image
        .pixels()
        .chunks_exact(image.resolution()[0])
        .enumerate()
        .filter(|(_, row)| row.iter().any(|pixel| pixel.a() > 24));
    if let Some((first, _)) = rows.next() {
        let last = rows.next_back().map_or(first, |(index, _)| index);
        (first + last + 1) as f32 * 0.5
    } else {
        image.resolution()[1] as f32 * 0.5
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
    fn navigation_chevrons_have_the_same_visible_height_as_close() {
        for scale in [1, 2] {
            let size = super::super::controls::TOOL_ICON_SIZE as u32 * scale;
            let ink_height = |icon: Icon| {
                icon.rasterize(size, size, false)
                    .pixels()
                    .chunks_exact(size as usize)
                    .filter(|row| row.iter().any(|pixel| pixel.a() > 32))
                    .count()
            };
            for arrow in [Icon::ChevronLeft, Icon::ChevronRight] {
                assert!(ink_height(arrow).abs_diff(ink_height(Icon::Close)) <= scale as usize);
            }
        }
    }

    #[test]
    fn labeled_icons_share_the_painted_text_center_at_each_scale() {
        for scale in [1., 1.25, 1.5] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            for (icon, label) in [
                (Icon::Command, "命令"),
                (Icon::Settings, "设置"),
                (Icon::Send, "数据发送"),
            ] {
                let mut input = egui::RawInput::default();
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let mut output = ctx.run_ui(input, |ui| {
                    let color = Color32::BLACK;
                    let center_y = super::super::controls::centered_label(
                        ui.painter(),
                        Pos2::new(48.3, 19.2),
                        egui::Align::Min,
                        label,
                        egui::FontId::proportional(14.),
                        color,
                    );
                    icon.paint_for_label(ui.painter(), Pos2::new(30.3, center_y), 17., color);
                });
                output.textures_delta.clear();
                let text_y = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => {
                            Some(text.pos.y + text.galley.mesh_bounds.center().y)
                        }
                        _ => None,
                    })
                    .expect("painted caption");
                let top = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds().top()),
                        _ => None,
                    })
                    .expect("painted icon");
                let pixels = (17_f32 * scale).round() as u32;
                let ink_y = top + ink_center_y(&icon.rasterize(pixels, pixels, false)) / scale;
                assert!(
                    (ink_y - text_y).abs() < 0.01,
                    "{icon:?} at {scale}: {ink_y} vs {text_y}"
                );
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
