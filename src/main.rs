#![windows_subsystem = "windows"]

mod app;
mod components;
mod core;
mod modules;

use eframe::egui;

fn main() -> Result<(), eframe::Error> {
    #[cfg(windows)]
    let update_outcome = match core::update::handle_arguments() {
        std::ops::ControlFlow::Break(()) => return Ok(()),
        std::ops::ControlFlow::Continue(outcome) => outcome,
    };
    #[cfg(not(windows))]
    let update_outcome = None;

    // 创建事件通道 (在日志初始化之前，以便 panic hook 能发送 FatalError)
    let (event_tx, event_rx) = flume::bounded(50_000);

    // 初始化日志与全局遥测 (GLOBAL_EVENT_TX 在此初始化)
    // _log_guard 必须存活到 main 结束，否则非阻塞日志写入器会被关闭
    let _log_guard = core::logger::init(event_tx);

    // 加载图标
    let icon_data = if let Ok(image) = image::load_from_memory_with_format(
        include_bytes!("static/app_icon.png"),
        image::ImageFormat::Png,
    ) {
        let image = image.into_rgba8();
        let (width, height) = image.dimensions();
        Some(std::sync::Arc::new(egui::IconData {
            rgba: image.into_raw(),
            width,
            height,
        }))
    } else {
        None
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_decorations(false)
        .with_transparent(true)
        .with_visible(false)
        .with_inner_size([
            core::theme::DEFAULT_VISUAL_WIDTH + core::theme::SHADOW_MARGIN * 2.0,
            core::theme::DEFAULT_VISUAL_HEIGHT + core::theme::SHADOW_MARGIN * 2.0,
        ])
        .with_min_inner_size([
            core::theme::MIN_VISUAL_WIDTH + core::theme::SHADOW_MARGIN * 2.0,
            core::theme::MIN_VISUAL_HEIGHT + core::theme::SHADOW_MARGIN * 2.0,
        ]);

    if let Some(icon) = icon_data {
        viewport = viewport.with_icon(icon);
    }

    // 初始化 eframe 应用
    let options = eframe::NativeOptions {
        viewport,
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "Comet · 串口工作台",
        options,
        Box::new(|cc| {
            // egui-winit 默认给无边框窗口加矩形阴影，和自绘的圆角阴影冲突。
            #[cfg(windows)]
            if let Some(window) = cc.winit_window() {
                use winit::platform::windows::WindowExtWindows;
                window.set_undecorated_shadow(false);
            }
            setup_custom_fonts(&cc.egui_ctx);
            Ok(Box::new(app::MyApp::new(event_rx, update_outcome)))
        }),
    )
}

fn setup_custom_fonts(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.visuals.text_options.color_transfer_function =
            egui::epaint::FontColorTransferFunction::Gamma(0.8);
    });
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "harmony".to_owned(),
        egui::FontData::from_static(include_bytes!("static/HarmonyOS.ttf")).into(),
    );

    if let Some(vec) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        vec.insert(0, "harmony".to_owned());
    }
    if let Some(vec) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        vec.push("harmony".to_owned());
    }

    let titles = fonts.families[&egui::FontFamily::Proportional].clone();
    #[cfg(windows)]
    let titles = {
        static BOLD: std::sync::OnceLock<Option<std::sync::Arc<egui::FontData>>> =
            std::sync::OnceLock::new();
        let bold = BOLD.get_or_init(|| {
            let windows = std::path::PathBuf::from(std::env::var_os("SystemRoot")?);
            let bytes = std::fs::read(windows.join("Fonts/msyhbd.ttc")).ok()?;
            Some(egui::FontData::from_owned(bytes).into())
        });
        let mut titles = titles;
        if let Some(data) = bold {
            fonts.font_data.insert("yahei-bold".into(), data.clone());
            titles.insert(0, "yahei-bold".into());
        }
        titles
    };
    fonts
        .families
        .insert(components::controls::window_title_family(), titles);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_digits_and_separators_have_the_same_advance() {
        let ctx = egui::Context::default();
        setup_custom_fonts(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::FontId::monospace(14.);
            ui.fonts_mut(|fonts| {
                let cell = fonts.glyph_width(&font, '0');
                assert!(cell > 0.);
                for character in "123456789ABCDEF []:>. ".chars() {
                    assert_eq!(fonts.glyph_width(&font, character), cell, "{character:?}");
                }
            });
        });
        output.textures_delta.clear();
    }
}
