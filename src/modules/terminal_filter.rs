use super::terminal_log::{line_payload, parse_hex, LogLine};
use crate::components::{controls, icons::Icon};
use crate::core::theme::ThemeConfig;
use eframe::egui;
use regex_automata::meta::Regex;
use std::ops::Range;

const MAX_RULES: usize = 8;
const MAX_PATTERN_BYTES: usize = 512;
const MAX_SEARCH_HITS: usize = 10_000;
const MAX_ROW_HIGHLIGHTS: usize = 64;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum MatchKind {
    #[default]
    Text,
    Regex,
    Hex,
}

impl MatchKind {
    const ALL: [Self; 3] = [Self::Text, Self::Regex, Self::Hex];

    fn label(self) -> &'static str {
        match self {
            Self::Text => "文本",
            Self::Regex => "正则",
            Self::Hex => "HEX",
        }
    }

    fn compile(self, value: &str) -> Result<Option<Matcher>, String> {
        if value.is_empty() {
            return Ok(None);
        }
        if value.len() > MAX_PATTERN_BYTES {
            return Err(format!("表达式最多 {MAX_PATTERN_BYTES} 字节"));
        }
        let matcher = match self {
            Self::Text => Matcher::Text(value.as_bytes().to_vec()),
            Self::Hex => {
                let bytes = parse_hex(value).map_err(str::to_owned)?;
                if bytes.is_empty() {
                    return Ok(None);
                }
                Matcher::Hex(bytes)
            }
            Self::Regex => Matcher::Regex(
                Regex::builder()
                    .configure(Regex::config().nfa_size_limit(Some(256 * 1024)))
                    .build(value)
                    .map_err(|err| format!("正则表达式无效: {err}"))?,
            ),
        };
        Ok(Some(matcher))
    }
}

enum Matcher {
    Text(Vec<u8>),
    Hex(Vec<u8>),
    Regex(Regex),
}

impl Matcher {
    fn matches(&self, raw: &[u8]) -> bool {
        match self {
            Self::Text(bytes) => line_payload(raw)
                .windows(bytes.len())
                .any(|slice| slice == bytes),
            Self::Hex(bytes) => raw.windows(bytes.len()).any(|slice| slice == bytes),
            Self::Regex(regex) => regex.is_match(line_payload(raw)),
        }
    }

    fn ranges(&self, raw: &[u8], limit: usize) -> Vec<Range<usize>> {
        match self {
            Self::Text(bytes) | Self::Hex(bytes) => (if matches!(self, Self::Text(_)) {
                line_payload(raw)
            } else {
                raw
            })
            .windows(bytes.len())
            .enumerate()
            .filter(|(_, window)| *window == bytes)
            .take(limit)
            .map(|(index, _)| index..index + bytes.len())
            .collect(),
            Self::Regex(regex) => regex
                .find_iter(line_payload(raw))
                .filter(|found| !found.is_empty())
                .take(limit)
                .map(|found| found.start()..found.end())
                .collect(),
        }
    }
}

#[derive(Default)]
struct Pattern {
    value: String,
    kind: MatchKind,
    matcher: Option<Matcher>,
    error: Option<String>,
}

impl Pattern {
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        t: &ThemeConfig,
        key: &str,
        hint: &str,
        width: f32,
    ) -> bool {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.value)
                .desired_width(width)
                .hint_text(hint),
        );
        let before = self.kind;
        egui::ComboBox::from_id_salt(key)
            .width(59.)
            .selected_text(self.kind.label())
            .icon(controls::chevron)
            .show_ui(ui, |ui| {
                for kind in MatchKind::ALL {
                    ui.selectable_value(&mut self.kind, kind, kind.label());
                }
            });
        let changed = edit.changed() || self.kind != before;
        if changed {
            match self.kind.compile(&self.value) {
                Ok(matcher) => {
                    self.matcher = matcher;
                    self.error = None;
                }
                Err(error) => {
                    self.matcher = None;
                    self.error = Some(error);
                }
            }
        }
        if let Some(error) = &self.error {
            badge(ui, Icon::Warning, t.btn_close_bg).on_hover_text(error);
        }
        changed
    }
}

#[derive(Default)]
struct Rule {
    exclude: bool,
    pattern: Pattern,
}

struct SearchHit {
    row: usize,
    bytes: Range<usize>,
}

#[derive(Default)]
pub(super) struct TerminalFilters {
    pub(super) open: bool,
    search: Pattern,
    rules: Vec<Rule>,
    pub(super) visible: Vec<usize>,
    hits: Vec<SearchHit>,
    selected: Option<usize>,
    jump_to: Option<usize>,
    first_hit_pending: bool,
    dirty: bool,
}

impl TerminalFilters {
    pub(super) fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub(super) fn has_search(&self) -> bool {
        self.search.matcher.is_some()
    }

    pub(super) fn active(&self) -> bool {
        self.has_search() || self.rules.iter().any(|rule| rule.pattern.matcher.is_some())
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, t: &ThemeConfig) {
        let width = (ui.available_width() * 0.30).clamp(105., 205.);
        ui.horizontal_wrapped(|ui| {
            if self
                .search
                .show(ui, t, "search-kind", "搜索收发内容", width)
            {
                self.dirty = true;
                self.first_hit_pending = true;
                self.selected = None;
            }
            ui.add_enabled_ui(!self.hits.is_empty(), |ui| {
                if controls::tool(ui, t, Icon::Up, "上一个匹配", None).clicked() {
                    self.navigate(false);
                }
                if controls::tool(ui, t, Icon::Down, "下一个匹配", None).clicked() {
                    self.navigate(true);
                }
            });
            if !self.search.value.is_empty() {
                let number = self.selected.map_or(0, |index| index + 1);
                let extra = if self.hits.len() == MAX_SEARCH_HITS {
                    "+"
                } else {
                    ""
                };
                ui.label(format!("{number} / {}{extra}", self.hits.len()));
            }
            if ui
                .add_enabled(self.rules.len() < MAX_RULES, egui::Button::new("添加规则"))
                .clicked()
            {
                self.rules.push(Rule::default());
            }
        });

        if !self.rules.is_empty() {
            let mut remove = None;
            let max_height = (ui.available_height() * 0.43).clamp(32., 116.);
            egui::ScrollArea::vertical()
                .id_salt("filter-rules")
                .max_height(max_height)
                .min_scrolled_height(0.)
                .show(ui, |ui| {
                    for (index, rule) in self.rules.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let (dot, _) = ui.allocate_exact_size(
                                    egui::Vec2::splat(16.),
                                    egui::Sense::hover(),
                                );
                                ui.painter()
                                    .circle_filled(dot.center(), 4., rule_color(index));
                                let before = rule.exclude;
                                egui::ComboBox::from_id_salt("rule-operation")
                                    .width(56.)
                                    .selected_text(if rule.exclude { "排除" } else { "包含" })
                                    .icon(controls::chevron)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(&mut rule.exclude, false, "包含");
                                        ui.selectable_value(&mut rule.exclude, true, "排除");
                                    });
                                if rule.pattern.show(ui, t, "rule-kind", "匹配内容", width)
                                    || before != rule.exclude
                                {
                                    self.dirty = true;
                                }
                                if controls::tool(ui, t, Icon::Close, "移除此规则", None).clicked()
                                {
                                    remove = Some(index);
                                }
                            });
                        });
                    }
                });
            if let Some(index) = remove {
                self.rules.remove(index);
                self.dirty = true;
            }
        }
    }

    pub(super) fn refresh(&mut self, lines: &[LogLine]) {
        if !self.dirty {
            return;
        }
        self.visible.clear();
        self.hits.clear();
        let has_inclusions = self
            .rules
            .iter()
            .any(|rule| !rule.exclude && rule.pattern.matcher.is_some());

        for (index, line) in lines.iter().enumerate() {
            let mut included = !has_inclusions;
            let mut excluded = false;
            for rule in &self.rules {
                if rule
                    .pattern
                    .matcher
                    .as_ref()
                    .is_some_and(|rule| rule.matches(&line.bytes))
                {
                    if rule.exclude {
                        excluded = true;
                        break;
                    }
                    included = true;
                }
            }
            if included && !excluded {
                let row = self.visible.len();
                self.visible.push(index);
                if let Some(search) = &self.search.matcher {
                    let remaining = MAX_SEARCH_HITS - self.hits.len();
                    if remaining > 0 {
                        self.hits.extend(
                            search
                                .ranges(&line.bytes, remaining)
                                .into_iter()
                                .map(|bytes| SearchHit { row, bytes }),
                        );
                    }
                }
            }
        }
        if self.hits.is_empty() {
            self.selected = None;
            self.jump_to = None;
        } else {
            let current = self.selected.unwrap_or(0).min(self.hits.len() - 1);
            self.selected = Some(current);
            if self.first_hit_pending {
                self.jump_to = Some(self.hits[current].row);
            }
        }
        self.first_hit_pending = false;
        self.dirty = false;
    }

    fn navigate(&mut self, forward: bool) {
        if let Some(current) = self.selected {
            let next = if forward {
                (current + 1) % self.hits.len()
            } else {
                current.checked_sub(1).unwrap_or(self.hits.len() - 1)
            };
            self.selected = Some(next);
            self.jump_to = Some(self.hits[next].row);
        }
    }

    pub(super) fn take_jump(&mut self) -> Option<usize> {
        self.jump_to.take()
    }

    pub(super) fn label(&self, row: usize, line: &LogLine, t: &ThemeConfig) -> egui::Label {
        let foreground = if line.sent {
            t.logo_color
        } else {
            t.text_color
        };
        let mut highlights = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if rule.exclude {
                continue;
            }
            if let Some(matcher) = &rule.pattern.matcher {
                highlights.extend(
                    matcher
                        .ranges(&line.bytes, MAX_ROW_HIGHLIGHTS)
                        .into_iter()
                        .filter_map(|range| line.display_range(range))
                        .map(|range| (range, rule_color(index).gamma_multiply(0.26))),
                );
            }
        }
        if let Some(search) = &self.search.matcher {
            highlights.extend(
                search
                    .ranges(&line.bytes, MAX_ROW_HIGHLIGHTS)
                    .into_iter()
                    .filter_map(|range| line.display_range(range))
                    .map(|range| (range, t.logo_color.gamma_multiply(0.20))),
            );
            if let Some(hit) = self
                .selected
                .and_then(|index| self.hits.get(index))
                .filter(|hit| hit.row == row)
            {
                if let Some(range) = line.display_range(hit.bytes.clone()) {
                    highlights.push((range, t.logo_color.gamma_multiply(0.44)));
                }
            }
        }
        if highlights.is_empty() {
            return egui::Label::new(
                egui::RichText::new(&line.text)
                    .monospace()
                    .color(foreground),
            )
            .extend();
        }
        let mut boundaries = vec![0, line.text.len()];
        for (range, _) in &highlights {
            boundaries.extend([range.start, range.end]);
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        let mut job = egui::text::LayoutJob::default();
        let font = egui::FontId::monospace(t.body_font_size as f32);
        for bounds in boundaries.windows(2) {
            let start = bounds[0];
            let end = bounds[1];
            let background = highlights
                .iter()
                .rev()
                .find(|(range, _)| range.contains(&start))
                .map_or(egui::Color32::TRANSPARENT, |(_, color)| *color);
            job.append(
                &line.text[start..end],
                0.,
                egui::TextFormat {
                    font_id: font.clone(),
                    color: foreground,
                    background,
                    ..Default::default()
                },
            );
        }
        egui::Label::new(job).extend()
    }
}

fn badge(ui: &mut egui::Ui, icon: Icon, color: egui::Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(17.), egui::Sense::hover());
    icon.paint(ui.painter(), rect.center(), 17., color);
    response
}

fn rule_color(index: usize) -> egui::Color32 {
    let [r, g, b] = [
        [240, 156, 38],
        [18, 168, 110],
        [146, 97, 226],
        [234, 92, 129],
        [58, 163, 194],
        [194, 166, 36],
        [214, 106, 53],
        [107, 139, 61],
    ][index % MAX_RULES];
    egui::Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::DisplayMode;
    use crate::modules::terminal_log::log_lines;

    fn pattern(kind: MatchKind, value: &str) -> Pattern {
        Pattern {
            value: value.into(),
            kind,
            matcher: kind.compile(value).unwrap(),
            error: None,
        }
    }

    #[test]
    fn regex_anchors_use_the_line_payload_and_hex_can_match_crlf() {
        let line = b"OK\r\n";
        let regex = MatchKind::Regex.compile("^OK$").unwrap().unwrap();
        let bytes = MatchKind::Hex.compile("0D 0A").unwrap().unwrap();
        assert!(regex.matches(line));
        assert_eq!(regex.ranges(line, 8), [0..2]);
        assert_eq!(bytes.ranges(line, 8), [2..4]);
    }

    #[test]
    fn hex_is_byte_aligned_and_regex_errors_are_recoverable() {
        let bytes = MatchKind::Hex.compile("1A 0b").unwrap().unwrap();
        assert!(!bytes.matches(&[0x01, 0xa0, 0xb0]));
        assert_eq!(bytes.ranges(&[0, 0x1a, 0x0b], 8), [1..3]);
        assert!(MatchKind::Hex.compile("1").is_err());
        assert!(MatchKind::Regex.compile("[").is_err());
        let regex = MatchKind::Regex.compile("温度\\s*[0-9]+").unwrap().unwrap();
        assert!(regex.matches("温度 42".as_bytes()));
    }

    #[test]
    fn rules_and_search_only_match_payload_and_preserve_the_original_records() {
        let time = chrono::Local::now();
        let packets = [
            (time, "温度 42\n".as_bytes().to_vec(), false),
            (time, "温度 99 无效\n".as_bytes().to_vec(), false),
            (time, b"sent".to_vec(), true),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, true);
        let mut filters = TerminalFilters {
            dirty: true,
            search: pattern(MatchKind::Text, "42"),
            rules: vec![
                Rule {
                    exclude: false,
                    pattern: pattern(MatchKind::Regex, "温度|sent"),
                },
                Rule {
                    exclude: true,
                    pattern: pattern(MatchKind::Text, "无效"),
                },
                Rule {
                    exclude: true,
                    pattern: pattern(MatchKind::Text, ">>>"),
                },
            ],
            ..Default::default()
        };
        filters.refresh(&lines);
        assert_eq!(filters.visible, [0, 2]);
        assert_eq!(filters.hits.len(), 1);
        assert_eq!(
            &lines[0].text[lines[0]
                .display_range(filters.hits[0].bytes.clone())
                .unwrap()],
            "42"
        );
        assert_eq!(lines.len(), 3);
    }
}
