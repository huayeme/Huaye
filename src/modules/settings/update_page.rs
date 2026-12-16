use super::{action_button, action_width, divider, setting_row, settings_box, settings_card};
use crate::components::{controls, icons::Icon};
use crate::core::theme::ThemeConfig;
use crate::core::update::{InstallOutcome, ReleaseNotes, Updater, REPOSITORY, VERSION};
use egui::{self, Color32};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use pulldown_cmark::{Event, Parser, Tag};
use semver::Version;
use std::time::Duration;

pub(super) const UPDATE_DOT: Color32 = Color32::from_rgb(222, 64, 72);

pub(super) fn open_row(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    new_version: Option<&Version>,
) -> bool {
    let version = match new_version {
        Some(version) => format!("V{version}"),
        None => format!("V{VERSION}"),
    };
    let height = controls::field_height(ui, theme)
        + if ui.available_width() < 240. {
            16.
        } else {
            28.
        };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let description = if new_version.is_some() {
        format!("当前版本 V{VERSION}，有新版本 {version}，查看更新内容")
    } else {
        format!("当前版本 {version}，查看更新内容")
    };
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, description.as_str()));
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            theme.control_radius(rect.size()),
            egui::Stroke::new(1., theme.logo_color),
            egui::StrokeKind::Inside,
        );
    }

    let icon_size = controls::TOOL_ICON_SIZE;
    let arrow = rect.right_center() - egui::vec2(icon_size * 0.5, 0.);
    let ink = controls::muted(theme);
    Icon::ChevronRight.paint(ui.painter(), arrow, icon_size, ink);
    let version_end = arrow.x - icon_size * 0.5 - ui.spacing().item_spacing.x;
    let version = egui::WidgetText::from(egui::RichText::new(version).color(ink)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() * 0.48 - 12.).max(0.),
        egui::TextStyle::Body,
    );
    let version_start = version_end - version.size().x;
    let dot_space = if new_version.is_some() {
        ui.painter().circle_filled(
            egui::pos2(version_start - 9., rect.center().y),
            3.5,
            UPDATE_DOT,
        );
        16.
    } else {
        0.
    };
    let label = egui::WidgetText::from("当前版本").into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (version_start - dot_space - rect.left() - 8.).max(0.),
        egui::TextStyle::Body,
    );
    controls::paint_centered_text(
        ui.painter(),
        rect.left_center(),
        egui::Align::Min,
        label,
        theme.text_color,
    );
    controls::paint_centered_text(
        ui.painter(),
        egui::pos2(version_end, rect.center().y),
        egui::Align::Max,
        version,
        ink,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

pub(super) fn show(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    updater: &mut Updater,
    notes_cache: &mut CommonMarkCache,
) {
    if updater.release().is_none() {
        updater.load_current_notes(ui.ctx());
    }
    let notes = match updater.release() {
        Some(release) => Some(Ok(&release.notes)),
        None => updater.current_notes().map(Result::as_ref),
    };
    let title = match notes {
        Some(Ok(notes)) => format!("V{} 更新内容", notes.version),
        _ => format!("V{VERSION} 更新内容"),
    };
    settings_box(ui, theme, Icon::Info, &title, |ui, _| {
        ui.add_space(14.);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            match notes {
                Some(Ok(notes)) => show_release_notes(ui, theme, notes_cache, notes),
                Some(Err(error)) => {
                    ui.add(egui::Label::new(controls::secondary(theme, error)).wrap());
                }
                None => {
                    ui.label(controls::secondary(theme, "正在读取当前版本的发布说明…"));
                }
            }
        });
        ui.add_space(14.);
    });

    let progress = updater.progress();
    let status = match progress {
        Some((received, total)) if received == total => "下载完成，正在校验并准备安装…",
        _ => updater.status(),
    }
    .to_owned();
    let has_update = updater.release().is_some();
    let action = if has_update {
        "更新版本"
    } else {
        "检查更新"
    };
    let mut contents = |ui: &mut egui::Ui| {
        let width = action_width(ui, theme, action);
        setting_row(ui, theme, &status, None, width, |ui| {
            if has_update {
                let size = egui::vec2(ui.available_width(), controls::field_height(ui, theme));
                let enabled = updater.can_update();
                let button = if enabled {
                    controls::filled_button(action, theme.logo_color)
                } else {
                    egui::Button::new(action)
                };
                if controls::button_activated(&ui.add_enabled(enabled, button.min_size(size))) {
                    updater.update(ui.ctx());
                }
            } else if action_button(ui, theme, action, !updater.can_check()).clicked() {
                updater.check(ui.ctx(), false);
            }
        });
        if let Some((received, total)) = progress {
            const MIB: f64 = (1024 * 1024) as f64;
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            ui.add(
                egui::ProgressBar::new(received as f32 / total as f32)
                    .fill(theme.logo_color)
                    .show_percentage(),
            );
            ui.add_space(5.);
            ui.label(controls::secondary(
                theme,
                format!(
                    "{:.1} / {:.1} MiB",
                    received as f64 / MIB,
                    total as f64 / MIB
                ),
            ));
            ui.add_space(14.);
        }
        if let Some(outcome) = &updater.install_outcome {
            let message = match outcome {
                InstallOutcome::Installed => format!("已更新到 v{VERSION}。"),
                InstallOutcome::Failed(error) => format!("安装失败，请重试。{error}"),
            };
            divider(ui, theme);
            ui.add_space(12.);
            ui.add(egui::Label::new(message).wrap());
            ui.add_space(12.);
        }
    };
    if has_update {
        settings_card(ui, theme, contents);
    } else {
        settings_box(ui, theme, Icon::Refresh, "检查更新", |ui, _| {
            contents(ui)
        });
    }
}

fn show_release_notes(
    ui: &mut egui::Ui,
    theme: &ThemeConfig,
    cache: &mut CommonMarkCache,
    notes: &ReleaseNotes,
) {
    if notes.body.trim().is_empty() {
        ui.label(controls::secondary(theme, "这一版本暂未填写更新说明。"));
    } else {
        ui.scope(|ui| {
            // CommonMark wraps list text in a horizontal row using the interaction height.
            // Give it a text-height row so the marker and the first line share a center.
            ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
            let visuals = ui.visuals_mut();
            visuals.override_text_color = None;
            visuals.widgets.noninteractive.fg_stroke.color = theme.text_color;
            CommonMarkViewer::new().show(ui, cache, &notes.body);
        });
    }
    let has_release_link = Parser::new(&notes.body).any(|event| {
        let Event::Start(Tag::Link { dest_url, .. }) = event else {
            return false;
        };
        let destination = dest_url
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .trim_end_matches('/');
        destination == notes.page
            || destination
                .strip_prefix(REPOSITORY)
                .is_some_and(|path| path.starts_with("/compare/"))
    });
    if !has_release_link {
        ui.hyperlink_to("在 GitHub 查看发布页", &notes.page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notes_align_wrapped_list_markers_and_keep_one_release_link() {
        let ctx = egui::Context::default();
        crate::setup_custom_fonts(&ctx);
        let theme = ThemeConfig::default();
        let mut cache = CommonMarkCache::default();
        let mut notes = ReleaseNotes {
            version: Version::new(0, 6, 2),
            page: format!("{REPOSITORY}/releases/tag/v0.6.2"),
            body: format!(
                "- 第一项文字比较长，需要换行后继续显示后面的更新说明，并保持圆点对齐。\n- 最后一条内容。\n\n[查看完整改动]({REPOSITORY}/compare/v0.6.1...v0.6.2)"
            ),
        };
        let mut render = |notes: &ReleaseNotes| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_max_width(215.);
                ui.spacing_mut().interact_size.y = 32.;
                ui.visuals_mut().override_text_color = Some(theme.text_color);
                ui.visuals_mut().hyperlink_color = theme.logo_color;
                show_release_notes(ui, &theme, &mut cache, notes);
            });
            output.textures_delta.clear();
            output
        };
        let output = render(&notes);
        let text = |output: &egui::FullOutput, query: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with(query) => {
                    Some(text.clone())
                }
                _ => None,
            })
        };
        let markers: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Circle(circle) => Some(circle.center),
                _ => None,
            })
            .collect();
        assert_eq!(markers.len(), 2);
        let first = text(&output, "第一项文字比较长").unwrap();
        let last = text(&output, "最后一条内容。").unwrap();
        assert!(first.galley.rows.len() > 1);
        for (marker, line) in markers.iter().zip([first, last]) {
            let row = line.galley.rows[0].rect().translate(line.pos.to_vec2());
            assert!(
                (row.center().y - marker.y).abs() <= 2.,
                "{row:?} vs {marker:?}"
            );
            assert!(marker.x < row.left());
        }
        let compare = text(&output, "查看完整改动").unwrap();
        assert_eq!(compare.fallback_color, theme.logo_color);
        assert!(text(&output, "在 GitHub 查看发布页").is_none());

        notes.body = "最后一条内容。".to_owned();
        let output = render(&notes);
        assert!(text(&output, "在 GitHub 查看发布页").is_some());
    }
}
