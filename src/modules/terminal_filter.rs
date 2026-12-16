use super::terminal_log::{line_payload, parse_hex, LogLine, RecordId};
use crate::components::{controls, icons::Icon};
use crate::core::config::DisplayMode;
use crate::core::theme::ThemeConfig;
use eframe::egui;
use memchr::memmem::Finder;
use regex_automata::meta::Regex;
use std::collections::HashMap;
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
            Self::Text => Matcher::Text(Finder::new(value.as_bytes()).into_owned()),
            Self::Hex => {
                let bytes = parse_hex(value).map_err(str::to_owned)?;
                if bytes.is_empty() {
                    return Ok(None);
                }
                Matcher::Hex(Finder::new(&bytes).into_owned())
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
    Text(Finder<'static>),
    Hex(Finder<'static>),
    Regex(Regex),
}

impl Matcher {
    fn matches(&self, raw: &[u8]) -> bool {
        match self {
            Self::Text(finder) => finder.find(line_payload(raw)).is_some(),
            Self::Hex(finder) => finder.find(raw).is_some(),
            Self::Regex(regex) => regex.is_match(line_payload(raw)),
        }
    }

    fn search_ranges(&self, raw: &[u8], start: usize, limit: usize) -> Vec<Range<usize>> {
        match self {
            Self::Text(finder) | Self::Hex(finder) => {
                let bytes = if matches!(self, Self::Text(_)) {
                    line_payload(raw)
                } else {
                    raw
                };
                let first = start.saturating_sub(finder.needle().len() - 1);
                literal_ranges(finder, bytes, first..bytes.len(), limit)
            }
            Self::Regex(regex) => regex
                .find_iter(line_payload(raw))
                .skip_while(|found| found.end() <= start && found.start() < start)
                .take(limit)
                .map(|found| found.start()..found.end())
                .collect(),
        }
    }

    fn ranges_overlapping(
        &self,
        raw: &[u8],
        view: Range<usize>,
        limit: usize,
    ) -> Vec<Range<usize>> {
        match self {
            Self::Text(finder) | Self::Hex(finder) => {
                let haystack = if matches!(self, Self::Text(_)) {
                    line_payload(raw)
                } else {
                    raw
                };
                if view.is_empty() {
                    return Vec::new();
                }
                let extra = finder.needle().len() - 1;
                let start = view.start.saturating_sub(extra).min(haystack.len());
                let end = view.end.saturating_add(extra).min(haystack.len());
                literal_ranges(finder, haystack, start..end, limit)
            }
            Self::Regex(regex) => regex
                .find_iter(line_payload(raw))
                .take_while(|found| found.start() <= view.end)
                .filter(|found| {
                    found.end() > view.start || found.is_empty() && found.start() >= view.start
                })
                .take(limit)
                .map(|found| found.start()..found.end())
                .collect(),
        }
    }
}

fn literal_ranges(
    finder: &Finder<'_>,
    haystack: &[u8],
    window: Range<usize>,
    limit: usize,
) -> Vec<Range<usize>> {
    let mut offset = window.start;
    std::iter::from_fn(|| {
        let start = offset + finder.find(haystack.get(offset..window.end)?)?;
        // Advancing by one byte preserves overlapping text and HEX matches.
        offset = start + 1;
        Some(start..start + finder.needle().len())
    })
    .take(limit)
    .collect()
}

#[derive(Default)]
struct Pattern {
    value: String,
    kind: MatchKind,
    matcher: Option<Matcher>,
    error: Option<String>,
}

impl Pattern {
    fn edit(&mut self, ui: &mut egui::Ui, t: &ThemeConfig, hint: &str) -> egui::Response {
        controls::field(ui, t, controls::singleline(&mut self.value, t, Some(hint)))
    }

    fn kind_menu(&mut self, ui: &mut egui::Ui, t: &ThemeConfig) -> bool {
        let before = self.kind;
        controls::combo_box(
            ui,
            t,
            "kind",
            controls::COMPACT_SELECT_WIDTH,
            self.kind.label(),
            |ui| {
                for kind in MatchKind::ALL {
                    controls::dropdown_value(ui, &mut self.kind, kind, kind.label());
                }
            },
        );
        self.kind != before
    }

    fn update(&mut self, changed: bool) {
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
    }
}

#[derive(Default)]
struct Rule {
    id: u64,
    exclude: bool,
    pattern: Pattern,
}

#[derive(Clone)]
pub(super) struct SearchJump {
    pub(super) row: usize,
    pub(super) bytes: Range<usize>,
}

#[derive(Clone)]
struct SearchHit {
    record: RecordId,
    fragment: RecordId,
    display_format: (DisplayMode, usize),
    jump: SearchJump,
}

struct RecordMatches {
    visible: bool,
    search: Vec<Range<usize>>,
    search_window: Option<(usize, usize)>,
    bytes: usize,
    included_by: u8,
}

#[derive(Default)]
pub(super) struct TerminalFilters {
    focus_search: bool,
    search: Pattern,
    rules: Vec<Rule>,
    next_rule_id: u64,
    pub(super) visible: Vec<usize>,
    records: HashMap<RecordId, RecordMatches>,
    regex_highlights: HashMap<(usize, usize), Vec<Range<usize>>>,
    regex_view: Vec<(RecordId, usize, Range<usize>)>,
    hits: Vec<SearchHit>,
    selected: Option<usize>,
    jump_to: Option<SearchJump>,
    search_truncated: bool,
    first_hit_pending: bool,
    dirty: bool,
}

impl TerminalFilters {
    pub(super) fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn invalidate_patterns(&mut self) {
        self.records.clear();
        self.regex_view.clear();
        self.regex_highlights.clear();
        self.invalidate();
    }

    pub(super) fn has_search(&self) -> bool {
        self.search.matcher.is_some()
    }

    pub(super) fn has_search_hits(&self) -> bool {
        !self.hits.is_empty()
    }

    pub(super) fn active(&self) -> bool {
        self.has_search() || self.active_rule_count() != 0
    }

    pub(super) fn active_rule_count(&self) -> usize {
        self.rules
            .iter()
            .filter(|rule| rule.pattern.matcher.is_some())
            .count()
    }

    #[cfg(test)]
    pub(super) fn set_test_search(&mut self, value: &str) {
        self.search = Pattern {
            value: value.into(),
            kind: MatchKind::Text,
            matcher: MatchKind::Text.compile(value).unwrap(),
            error: None,
        };
        self.selected = None;
        self.first_hit_pending = true;
        self.invalidate_patterns();
    }

    #[cfg(test)]
    pub(super) fn set_test_inclusion(&mut self, value: &str) {
        self.rules = vec![Rule {
            id: 1,
            exclude: false,
            pattern: Pattern {
                value: value.into(),
                kind: MatchKind::Text,
                matcher: MatchKind::Text.compile(value).unwrap(),
                error: None,
            },
        }];
        self.invalidate_patterns();
    }

    pub(super) fn focus_search(&mut self) {
        self.focus_search = true;
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, t: &ThemeConfig) {
        let kind_changed = ui
            .horizontal(|ui| {
                ui.label(controls::title(t, "搜索内容"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.search.kind_menu(ui, t)
                })
                .inner
            })
            .inner;
        let edit = self.search.edit(ui, t, "搜索收发记录");
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.navigate(!ui.input(|i| i.modifiers.shift));
            edit.request_focus();
        }
        if std::mem::take(&mut self.focus_search) {
            edit.request_focus();
            edit.scroll_to_me(None);
        }
        let changed = edit.changed() || kind_changed;
        self.search.update(changed);
        if changed {
            self.invalidate_patterns();
            self.first_hit_pending = true;
            self.selected = None;
            self.jump_to = None;
        }
        let status = ui.horizontal(|ui| {
            if self.search.error.is_none() {
                let number = self.selected.map_or(0, |index| index + 1);
                let extra = if self.search_truncated { "+" } else { "" };
                let status = if self.search.value.is_empty() {
                    "搜索仅高亮匹配内容".to_owned()
                } else if self.hits.is_empty() {
                    "未找到匹配项".to_owned()
                } else {
                    format!("第 {number} 项，共 {}{extra} 项", self.hits.len())
                };
                ui.label(controls::secondary(t, status));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!self.hits.is_empty(), |ui| {
                    if controls::tool(ui, t, Icon::Down, "下一个匹配 (Enter)", None).clicked()
                    {
                        self.navigate(true);
                    }
                    if controls::tool(ui, t, Icon::Up, "上一个匹配 (Shift+Enter)", None).clicked()
                    {
                        self.navigate(false);
                    }
                });
                ui.available_rect_before_wrap().x_range()
            })
            .inner
        });
        if let Some(error) = &self.search.error {
            let rect = egui::Rect::from_x_y_ranges(status.inner, status.response.rect.y_range());
            controls::validation_hint(ui, t, rect, error);
            edit.on_hover_text(error);
        }
        ui.add_space(3.);
        ui.separator();
        ui.add_space(3.);
        let mut added = false;
        ui.horizontal(|ui| {
            ui.label(controls::title(t, "筛选规则"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        self.rules.len() < MAX_RULES,
                        egui::Button::new(egui::RichText::new("＋ 添加规则").color(t.logo_color)),
                    )
                    .on_disabled_hover_text(format!("最多添加 {MAX_RULES} 条规则"))
                    .clicked()
                {
                    self.next_rule_id += 1;
                    self.rules.push(Rule {
                        id: self.next_rule_id,
                        ..Rule::default()
                    });
                    added = true;
                }
            });
        });
        ui.label(controls::secondary(
            t,
            "包含规则满足一条即可，排除规则优先。",
        ));
        let mut remove = None;
        let mut rules_changed = false;
        let rule_count = self.rules.len();
        for (index, rule) in self.rules.iter_mut().enumerate() {
            ui.add_space(3.);
            ui.push_id(rule.id, |ui| {
                egui::Frame::NONE
                    .fill(t.title_bg_color.gamma_multiply(0.60))
                    .stroke(controls::line(t))
                    .corner_radius(t.control_radius(egui::vec2(100., 28.)))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        let header = ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.;
                            let (dot, _) = ui
                                .allocate_exact_size(egui::Vec2::splat(14.), egui::Sense::hover());
                            ui.painter()
                                .circle_filled(dot.center(), 4., rule_color(index));
                            let before = rule.exclude;
                            controls::combo_box(
                                ui,
                                t,
                                "rule-operation",
                                controls::COMPACT_SELECT_WIDTH,
                                if rule.exclude { "排除" } else { "包含" },
                                |ui| {
                                    controls::dropdown_value(ui, &mut rule.exclude, false, "包含");
                                    controls::dropdown_value(ui, &mut rule.exclude, true, "排除");
                                },
                            );
                            let changed = rule.pattern.kind_menu(ui, t);
                            (before, changed, ui.available_rect_before_wrap().x_range())
                        });
                        let (before, kind_changed, hint_range) = header.inner;
                        let edit = ui
                            .horizontal(|ui| {
                                let edit_width = (ui.available_width()
                                    - controls::TOOL_SIZE
                                    - ui.spacing().item_spacing.x)
                                    .max(1.);
                                let edit = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(edit_width, controls::field_height(ui, t)),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| rule.pattern.edit(ui, t, "匹配内容"),
                                    )
                                    .inner;
                                if controls::tool(ui, t, Icon::Trash, "移除此规则", None).clicked()
                                {
                                    remove = Some(index);
                                }
                                edit
                            })
                            .inner;
                        if added && index + 1 == rule_count {
                            edit.request_focus();
                            edit.scroll_to_me(None);
                        }
                        let changed = edit.changed() || kind_changed;
                        rule.pattern.update(changed);
                        if let Some(error) = &rule.pattern.error {
                            let rect = egui::Rect::from_x_y_ranges(
                                hint_range,
                                header.response.rect.y_range(),
                            );
                            controls::validation_hint(ui, t, rect, error);
                            ui.painter().rect_stroke(
                                edit.rect,
                                t.control_radius(edit.rect.size()),
                                egui::Stroke::new(1., t.btn_close_bg),
                                egui::StrokeKind::Inside,
                            );
                            edit.on_hover_text(error);
                        }
                        rules_changed |= changed || before != rule.exclude;
                    });
            });
        }
        if let Some(index) = remove {
            self.rules.remove(index);
            rules_changed = true;
        }
        if rules_changed {
            self.invalidate_patterns();
        }
        if self.dirty {
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn refresh(&mut self, lines: &[LogLine]) {
        if !self.dirty {
            return;
        }
        let previous = self
            .selected
            .and_then(|index| self.hits.get(index))
            .cloned();
        let pending_jump = self.jump_to.take().is_some();
        self.visible.clear();
        let mut previous_records = std::mem::take(&mut self.records);
        self.hits.clear();
        self.search_truncated = false;
        self.dirty = false;

        if !self.has_search() && self.active_rule_count() == 0 {
            self.visible.extend(0..lines.len());
            self.selected = None;
            self.first_hit_pending = false;
            return;
        }
        let has_inclusions = self
            .rules
            .iter()
            .any(|rule| !rule.exclude && rule.pattern.matcher.is_some());

        for (index, line) in lines.iter().enumerate() {
            let record = line.record_id();
            let matches = self.records.entry(record).or_insert_with(|| {
                let len = line.bytes().len();
                let start = line.locate_bytes().start;
                let limit = MAX_SEARCH_HITS + 1 - self.hits.len();
                let searcher = self
                    .search
                    .matcher
                    .as_ref()
                    .filter(|_| !self.search_truncated);
                if let Some(mut cached) = previous_records
                    .remove(&record)
                    .filter(|cached| cached.bytes == len)
                {
                    if let Some(matcher) = searcher.filter(|_| cached.visible) {
                        let reusable =
                            cached.search_window.is_some_and(|(old_start, old_limit)| {
                                old_start == start
                                    && (old_limit >= limit || cached.search.len() < old_limit)
                            });
                        if !reusable {
                            cached.search = matcher.search_ranges(line.bytes(), start, limit);
                            cached.search_window = Some((start, limit));
                        } else if cached.search.len() > limit {
                            cached.search.truncate(limit);
                            cached.search.shrink_to_fit();
                            cached.search_window = Some((start, limit));
                        }
                    } else {
                        cached.search = Vec::new();
                        cached.search_window = None;
                    }
                    return cached;
                }
                let mut included_by = 0;
                let mut visible = true;
                for (rule_index, rule) in self.rules.iter().enumerate() {
                    if rule
                        .pattern
                        .matcher
                        .as_ref()
                        .is_some_and(|matcher| matcher.matches(line.bytes()))
                    {
                        if rule.exclude {
                            visible = false;
                            break;
                        }
                        included_by |= 1 << rule_index;
                    }
                }
                visible &= !has_inclusions || included_by != 0;
                let searcher = searcher.filter(|_| visible);
                RecordMatches {
                    visible,
                    search: searcher.map_or_else(Vec::new, |matcher| {
                        matcher.search_ranges(line.bytes(), start, limit)
                    }),
                    search_window: searcher.map(|_| (start, limit)),
                    bytes: len,
                    included_by,
                }
            });
            if !matches.visible {
                continue;
            }
            let row = self.visible.len();
            self.visible.push(index);
            if self.search_truncated {
                continue;
            }
            let bounds = line.locate_bytes();
            let first = if matches
                .search_window
                .is_some_and(|(start, _)| start == bounds.start)
            {
                // A match may start in an evicted fragment and continue into the
                // first surviving row. Its jump belongs to that row.
                0
            } else {
                matches
                    .search
                    .partition_point(|bytes| bytes.start < bounds.start)
            };
            for bytes in matches.search[first..]
                .iter()
                .take_while(|bytes| bytes.start < bounds.end)
            {
                if self.hits.len() == MAX_SEARCH_HITS {
                    self.search_truncated = true;
                    break;
                }
                self.hits.push(SearchHit {
                    record,
                    fragment: line.id,
                    display_format: line.display_format(),
                    jump: SearchJump {
                        row,
                        bytes: bytes.clone(),
                    },
                });
            }
        }

        if self.hits.is_empty() {
            self.selected = None;
            self.first_hit_pending = self.has_search();
            return;
        }
        let same = previous.as_ref().and_then(|previous| {
            self.hits.iter().position(|hit| {
                hit.record == previous.record && hit.jump.bytes.start == previous.jump.bytes.start
            })
        });
        let current = same.unwrap_or_else(|| match previous.as_ref() {
            Some(previous) => self
                .hits
                .partition_point(|hit| {
                    (hit.fragment, hit.jump.bytes.start)
                        < (previous.fragment, previous.jump.bytes.start)
                })
                .min(self.hits.len() - 1),
            None => 0,
        });
        self.selected = Some(current);
        let hit = &self.hits[current];
        let moved = previous.as_ref().is_some_and(|previous| {
            previous.jump.row != hit.jump.row
                || previous.fragment != hit.fragment
                || previous.display_format != hit.display_format
        });
        if self.first_hit_pending || pending_jump || moved || previous.is_some() && same.is_none() {
            self.jump_to = Some(hit.jump.clone());
        }
        self.first_hit_pending = false;
    }

    fn navigate(&mut self, forward: bool) {
        if let Some(current) = self.selected {
            let next = if forward {
                (current + 1) % self.hits.len()
            } else {
                current.checked_sub(1).unwrap_or(self.hits.len() - 1)
            };
            self.selected = Some(next);
            self.jump_to = Some(self.hits[next].jump.clone());
        }
    }

    pub(super) fn take_jump(&mut self, panel_open: bool) -> Option<SearchJump> {
        self.jump_to.take().filter(|_| panel_open)
    }

    pub(super) fn target_x(
        &self,
        ui: &egui::Ui,
        line: &LogLine,
        t: &ThemeConfig,
        bytes: Range<usize>,
    ) -> f32 {
        let offset = line.display_caret(bytes.start);
        let cursor = egui::text::CCursor::new(line.text[..offset].chars().count());
        let galley = ui.fonts_mut(|fonts| {
            fonts.layout_job(egui::text::LayoutJob::simple_singleline(
                line.text.as_ref().clone(),
                egui::FontId::monospace(t.body_font_size as f32),
                t.text_color,
            ))
        });
        galley.pos_from_cursor(cursor).min.x
    }

    pub(super) fn prepare_regex_highlights(&mut self, lines: &[LogLine], rows: Range<usize>) {
        if !self
            .rules
            .iter()
            .any(|rule| !rule.exclude && matches!(rule.pattern.matcher, Some(Matcher::Regex(_))))
        {
            return;
        }
        let view: Vec<_> = rows
            .clone()
            .map(|row| {
                let line = &lines[self.visible[row]];
                (line.id, line.bytes().len(), line.display_bytes())
            })
            .collect();
        if self.regex_view == view {
            return;
        }
        self.regex_view = view;
        self.regex_highlights.clear();
        let mut by_record: HashMap<RecordId, Vec<usize>> = HashMap::new();
        for row in rows.clone() {
            let line = &lines[self.visible[row]];
            by_record.entry(line.record_id()).or_default().push(row);
        }
        for (record, row_indices) in by_record {
            let Some(matches) = self.records.get(&record) else {
                continue;
            };
            let last = self.regex_view[row_indices[row_indices.len() - 1] - rows.start]
                .2
                .end;
            let line = &lines[self.visible[row_indices[0]]];
            for (rule_index, rule) in self.rules.iter().enumerate() {
                if matches.included_by & (1 << rule_index) == 0 {
                    continue;
                }
                let Some(Matcher::Regex(regex)) = &rule.pattern.matcher else {
                    continue;
                };
                let mut first = 0;
                for found in regex
                    .find_iter(line_payload(line.bytes()))
                    .take_while(|found| found.start() <= last)
                {
                    let range = found.start()..found.end();
                    while let Some(&row) = row_indices.get(first) {
                        if self.regex_view[row - rows.start].2.end >= range.start {
                            break;
                        }
                        first += 1;
                    }
                    for &row in &row_indices[first..] {
                        let bounds = &self.regex_view[row - rows.start].2;
                        if bounds.start > range.end {
                            break;
                        }
                        if (range.end > bounds.start
                            || range.is_empty() && range.start >= bounds.start)
                            && lines[self.visible[row]]
                                .display_range(range.clone())
                                .is_some()
                        {
                            let matches = self
                                .regex_highlights
                                .entry((row - rows.start, rule_index))
                                .or_default();
                            if matches.len() < MAX_ROW_HIGHLIGHTS {
                                matches.push(range.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) fn label(
        &self,
        row: usize,
        line: &LogLine,
        t: &ThemeConfig,
        viewport_start: usize,
    ) -> impl egui::Widget {
        let foreground = if line.sent {
            t.logo_color
        } else {
            t.text_color
        };
        let mut highlights = Vec::new();
        if let Some(matches) = self.records.get(&line.record_id()) {
            for (index, rule) in self.rules.iter().enumerate() {
                if matches.included_by & (1 << index) == 0 {
                    continue;
                }
                if let Some(matcher) = &rule.pattern.matcher {
                    let raw = if matches!(matcher, Matcher::Regex(_)) {
                        self.regex_highlights
                            .get(&(row - viewport_start, index))
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        matcher.ranges_overlapping(
                            line.bytes(),
                            line.display_bytes(),
                            MAX_ROW_HIGHLIGHTS,
                        )
                    };
                    highlights.extend(
                        raw.into_iter()
                            .filter_map(|range| line.display_range(range))
                            .map(|range| (range, rule_color(index).gamma_multiply(0.16))),
                    );
                }
            }

            let view = line.display_bytes();
            let first = matches
                .search
                .partition_point(|bytes| bytes.end < view.start);
            highlights.extend(
                matches.search[first..]
                    .iter()
                    .take_while(|bytes| bytes.start <= view.end)
                    .filter_map(|bytes| line.display_range(bytes.clone()))
                    .take(MAX_ROW_HIGHLIGHTS)
                    .map(|range| (range, t.logo_color.gamma_multiply(0.12))),
            );
        }
        if let Some(hit) = self.selected.and_then(|index| self.hits.get(index)) {
            if hit.record == line.record_id() {
                let range = line.display_range(hit.jump.bytes.clone()).or_else(|| {
                    if hit.jump.row == row {
                        let caret = line.display_caret(hit.jump.bytes.start);
                        Some(caret..caret)
                    } else {
                        None
                    }
                });
                if let Some(range) = range {
                    let background = if range.is_empty() {
                        t.logo_color
                    } else {
                        t.logo_color.gamma_multiply(0.24)
                    };
                    highlights.push((range, background));
                }
            }
        }
        let mut boundaries = vec![0, line.text.len()];
        for (range, _) in &highlights {
            boundaries.extend([range.start, range.end]);
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        let mut job = egui::text::LayoutJob {
            break_on_newline: false,
            ..Default::default()
        };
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
                    color: if background == egui::Color32::TRANSPARENT {
                        foreground
                    } else {
                        t.text_color
                    },
                    background,
                    ..Default::default()
                },
            );
        }
        let carets: Vec<_> = highlights
            .into_iter()
            .filter(|(range, _)| range.is_empty())
            .map(|(range, color)| (line.text[..range.start].chars().count(), color))
            .collect();

        move |ui: &mut egui::Ui| {
            let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
            if job.text.is_empty() {
                // Empty galleys have no height. Keep blank log rows aligned with
                // the virtual list and give a zero-width match room to paint.
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(2., row_height), egui::Sense::hover());
                for (_, color) in carets {
                    ui.painter().vline(
                        rect.center().x,
                        rect.y_range(),
                        egui::Stroke::new(2., color),
                    );
                }
                return response;
            }
            job.first_row_min_height = row_height;
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            let response = ui.add(egui::Label::new(galley.clone()).extend());
            for (index, color) in carets {
                let cursor = egui::text::CCursor::new(index);
                let x = response.rect.left() + galley.pos_from_cursor(cursor).min.x;
                ui.painter()
                    .vline(x, response.rect.y_range(), egui::Stroke::new(2., color));
            }
            response
        }
    }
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
    use crate::modules::terminal_log::{log_lines, Packet};

    fn pattern(kind: MatchKind, value: &str) -> Pattern {
        Pattern {
            value: value.into(),
            kind,
            matcher: kind.compile(value).unwrap(),
            error: None,
        }
    }

    #[test]
    fn rule_groups_keep_focused_inputs_and_remove_buttons_inside_the_scroll_viewport() {
        for (font_size, scale, width) in [(14., 1., 283.), (20., 1.25, 238.), (21., 1.5, 251.)] {
            let ctx = egui::Context::default();
            crate::setup_custom_fonts(&ctx);
            ctx.global_style_mut(|style| {
                style.spacing.scroll = controls::scroll_style();
                for text_style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                    style.text_styles.get_mut(&text_style).unwrap().size = font_size;
                }
            });
            let t = ThemeConfig::default();
            let mut filters = TerminalFilters {
                rules: (1..=7)
                    .map(|id| Rule {
                        id,
                        exclude: false,
                        pattern: pattern(MatchKind::Text, &format!("Rule {id}")),
                    })
                    .collect(),
                ..Default::default()
            };
            let mut render = |events| {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 370.),
                    )),
                    events,
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let mut viewport = egui::Rect::NOTHING;
                let mut frame = ctx.run_ui(input, |ui| {
                    viewport = controls::scroll_area(egui::ScrollArea::vertical())
                        .auto_shrink([false, false])
                        .show(ui, |ui| filters.show(ui, &t))
                        .inner_rect;
                });
                frame.textures_delta.clear();
                (frame, viewport)
            };
            let (frame, viewport) = render(vec![]);
            let text = |value| {
                frame
                    .shapes
                    .iter()
                    .find_map(|item| match &item.shape {
                        egui::Shape::Text(text) if text.galley.job.text == value => {
                            Some(text.visual_bounding_rect())
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let first = text("Rule 1");
            let second = text("Rule 2");
            let rule_card_fill = t.title_bg_color.gamma_multiply(0.60);
            let cards: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Rect(shape) if shape.fill == rule_card_fill => Some(shape.rect),
                    _ => None,
                })
                .collect();
            assert!(cards[0].contains_rect(first));
            assert!(cards[1].contains_rect(second));
            assert!(cards[1].top() - cards[0].bottom() >= 7.);
            let remove = frame
                .shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Mesh(mesh) => {
                        let bounds = mesh.calc_bounds();
                        (cards[1].contains_rect(bounds)
                            && bounds.center().x > cards[1].right() - 38.
                            && (bounds.center().y - second.center().y).abs() < 3.)
                            .then_some(bounds.center())
                    }
                    _ => None,
                })
                .unwrap();
            let pointer = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![
                egui::Event::PointerMoved(second.center()),
                pointer(second.center(), true),
            ]);
            let (focused_frame, _) = render(vec![
                pointer(second.center(), false),
                egui::Event::Text("X".into()),
            ]);
            let focused = ctx.memory(|m| m.focused()).unwrap();
            let edit = ctx.read_response(focused).unwrap();
            assert!(viewport.contains_rect(edit.rect.expand(1.)));
            assert!(edit.rect.right() + 4. < remove.x - controls::TOOL_SIZE / 2.);
            let outline = focused_frame
                .shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Rect(outline)
                        if outline.stroke.color == t.logo_color
                            && outline.rect.contains(edit.rect.center()) =>
                    {
                        assert!(item
                            .clip_rect
                            .contains_rect(outline.rect.expand(0.5 / scale)));
                        Some(outline.rect)
                    }
                    _ => None,
                })
                .expect("focused input outline");
            assert!(outline.right() > edit.rect.right() - 1.5);
            let scroll_pointer = egui::pos2(viewport.right() - 2., viewport.center().y);
            let (_, hover_viewport) = render(vec![egui::Event::PointerMoved(scroll_pointer)]);
            assert_eq!(viewport, hover_viewport);
            assert_eq!(ctx.read_response(focused).unwrap().rect, edit.rect);
            render(vec![
                egui::Event::PointerMoved(remove),
                pointer(remove, true),
            ]);
            render(vec![pointer(remove, false)]);
            assert_eq!(filters.rules.len(), 6);
            assert_eq!(filters.rules[0].id, 1);
            assert_eq!(filters.rules[1].id, 3);
        }
    }

    #[test]
    fn regex_anchors_use_the_line_payload_and_hex_can_match_crlf() {
        let line = b"OK\r\n";
        let regex = MatchKind::Regex.compile("^OK$").unwrap().unwrap();
        let bytes = MatchKind::Hex.compile("0D 0A").unwrap().unwrap();
        assert!(regex.matches(line));
        assert_eq!(
            regex.search_ranges(line, 0, 8).as_slice(),
            std::slice::from_ref(&(0..2))
        );
        assert_eq!(
            bytes.search_ranges(line, 0, 8).as_slice(),
            std::slice::from_ref(&(2..4))
        );
    }

    #[test]
    fn hex_is_byte_aligned_and_regex_errors_are_recoverable() {
        let bytes = MatchKind::Hex.compile("1A 0b").unwrap().unwrap();
        assert!(!bytes.matches(&[0x01, 0xa0, 0xb0]));
        assert_eq!(
            bytes.search_ranges(&[0, 0x1a, 0x0b], 0, 8).as_slice(),
            std::slice::from_ref(&(1..3))
        );
        assert!(MatchKind::Hex.compile("1").is_err());
        assert!(MatchKind::Regex.compile("[").is_err());
        let regex = MatchKind::Regex.compile("温度\\s*[0-9]+").unwrap().unwrap();
        assert!(regex.matches("温度 42".as_bytes()));
    }

    #[test]
    fn fast_literal_matching_keeps_overlapping_ranges() {
        for (kind, pattern) in [(MatchKind::Text, "aa"), (MatchKind::Hex, "61 61")] {
            let matcher = kind.compile(pattern).unwrap().unwrap();
            assert_eq!(matcher.search_ranges(b"aaa\r\n", 0, 8), [0..2, 1..3]);
            assert_eq!(matcher.search_ranges(b"aaa\r\n", 1, 8), [0..2, 1..3]);
            assert_eq!(
                matcher.search_ranges(b"aaa\r\n", 2, 8).as_slice(),
                std::slice::from_ref(&(1..3))
            );
            assert_eq!(
                matcher.ranges_overlapping(b"aaa\r\n", 1..2, 8),
                [0..2, 1..3]
            );
        }
    }

    #[test]
    fn rules_and_search_only_match_payload_and_preserve_the_original_records() {
        let time = chrono::Local::now();
        let packets = [
            Packet::data(time, "温度 42\n".as_bytes().to_vec(), false),
            Packet::data(time, "温度 99 无效\n".as_bytes().to_vec(), false),
            Packet::data(time, b"sent".to_vec(), true),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, true);
        let mut filters = TerminalFilters {
            dirty: true,
            search: pattern(MatchKind::Text, "42"),
            rules: vec![
                Rule {
                    id: 1,
                    exclude: false,
                    pattern: pattern(MatchKind::Regex, "温度|sent"),
                },
                Rule {
                    id: 2,
                    exclude: true,
                    pattern: pattern(MatchKind::Text, "无效"),
                },
                Rule {
                    id: 3,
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
                .display_range(filters.hits[0].jump.bytes.clone())
                .unwrap()],
            "42"
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn search_and_rules_share_logical_records_across_modes_reads_and_continuations() {
        let time = chrono::Local::now();
        let mut interleaved = b"needle".to_vec();
        interleaved.extend_from_slice(b"\r\n");
        let packets = [
            Packet::data(time, b"needle".to_vec(), true),
            Packet::data(time, b"ne".to_vec(), false),
            Packet::data(time, b"ping".to_vec(), true),
            Packet::data(time, interleaved[2..].to_vec(), false),
        ];
        for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
            let lines = log_lines(&packets, mode, false);
            assert_eq!(lines.len(), 4);
            for (kind, value) in [
                (MatchKind::Text, "needle"),
                (MatchKind::Regex, "^needle$"),
                (MatchKind::Hex, "6E 65 65 64 6C 65"),
            ] {
                let mut filters = TerminalFilters {
                    search: pattern(kind, value),
                    rules: vec![Rule {
                        id: 1,
                        exclude: false,
                        pattern: pattern(kind, value),
                    }],
                    dirty: true,
                    ..Default::default()
                };
                filters.refresh(&lines);
                assert_eq!(filters.visible, [0, 1, 3]);
                assert_eq!(filters.hits.len(), 2);
                assert_eq!(filters.hits[1].jump.bytes, 0..6);
                assert!(lines[3]
                    .display_range(filters.hits[1].jump.bytes.clone())
                    .is_some());
                filters.rules[0].exclude = true;
                filters.invalidate_patterns();
                filters.refresh(&lines);
                assert_eq!(filters.visible, [2]);
                assert!(filters.hits.is_empty());
            }
            let mut filters = TerminalFilters {
                search: pattern(MatchKind::Hex, "0D 0A"),
                dirty: true,
                ..Default::default()
            };
            filters.refresh(&lines);
            assert_eq!(filters.hits.len(), 1);
            assert_eq!(filters.hits[0].jump.bytes, 6..8);
        }
    }

    #[test]
    fn split_unicode_matches_once_at_the_display_fragment_that_contains_the_glyph() {
        let time = chrono::Local::now();
        let bytes = "温度".as_bytes();
        let packets = [
            Packet::data(time, bytes[..2].to_vec(), false),
            Packet::data(time, b"ping".to_vec(), true),
            Packet::data(time, bytes[2..].to_vec(), false),
        ];
        let mut filters = TerminalFilters {
            search: pattern(MatchKind::Text, "温度"),
            dirty: true,
            ..Default::default()
        };
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        filters.refresh(&lines);
        assert_eq!(filters.hits.len(), 1);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text.as_str(), ">>> ping");
        assert_eq!(filters.hits[0].jump.row, 1);
        assert_eq!(lines[1].text.as_str(), "温度");
        let hex = log_lines(&packets, DisplayMode::Hex, false);
        filters.invalidate();
        filters.refresh(&hex);
        assert_eq!(filters.hits.len(), 1);
        assert_eq!(filters.hits[0].jump.row, 0);
        assert_eq!(filters.selected, Some(0));
    }

    #[test]
    fn width_continuation_is_not_a_match_boundary() {
        let line = format!("{}needle\n", "a".repeat(1022));
        let packets = [Packet::data(chrono::Local::now(), line.into_bytes(), false)];
        for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
            let lines = log_lines(&packets, mode, false);
            let mut filters = TerminalFilters {
                search: pattern(MatchKind::Regex, "needle$"),
                dirty: true,
                ..Default::default()
            };
            filters.refresh(&lines);
            assert_eq!(filters.hits.len(), 1);
            assert_eq!(filters.hits[0].jump.bytes, 1022..1028);
            assert!(lines[0]
                .display_range(filters.hits[0].jump.bytes.clone())
                .is_some());
            assert!(lines[1]
                .display_range(filters.hits[0].jump.bytes.clone())
                .is_some());
        }
    }

    #[test]
    fn search_keeps_only_matches_intersecting_the_surviving_rows() {
        let line = format!("needle{}needle\n", "a".repeat(1016));
        let packets = [Packet::data(chrono::Local::now(), line.into_bytes(), false)];
        for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
            let lines = log_lines(&packets, mode, false);
            for (kind, value) in [
                (MatchKind::Text, "needle"),
                (MatchKind::Regex, "needle"),
                (MatchKind::Hex, "6e 65 65 64 6c 65"),
            ] {
                let mut filters = TerminalFilters {
                    search: pattern(kind, value),
                    dirty: true,
                    ..Default::default()
                };
                filters.set_test_inclusion("needle");
                filters.refresh(&lines);
                assert_eq!(filters.hits.len(), 2);
                filters.invalidate();
                filters.refresh(&lines[1..]);
                assert_eq!(filters.hits.len(), 1);
                assert_eq!(filters.hits[0].jump.row, 0);
                let bytes = filters.hits[0].jump.bytes.clone();
                assert_eq!(bytes, 1022..1028);
                let visible = lines[1].display_range(bytes).unwrap();
                let expected = if mode == DisplayMode::Ascii {
                    "edle"
                } else {
                    "65 64 6C 65"
                };
                assert_eq!(&lines[1].text[visible], expected);
            }
        }
    }

    #[test]
    fn valid_zero_width_search_and_rule_find_an_empty_line() {
        let packets = [Packet::data(
            chrono::Local::now(),
            b"\r\nOK\n".to_vec(),
            false,
        )];
        for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
            let lines = log_lines(&packets, mode, false);
            let mut filters = TerminalFilters {
                search: pattern(MatchKind::Regex, "^$"),
                rules: vec![Rule {
                    id: 1,
                    exclude: false,
                    pattern: pattern(MatchKind::Regex, "^$"),
                }],
                dirty: true,
                first_hit_pending: true,
                ..Default::default()
            };
            filters.refresh(&lines);
            assert_eq!(filters.visible, [0]);
            assert_eq!(filters.hits.len(), 1);
            assert_eq!(filters.take_jump(true).unwrap().bytes, 0..0);
            assert_eq!(lines[0].display_range(0..0), Some(0..0));
        }
    }

    #[test]
    fn zero_width_match_paints_a_caret_on_a_full_height_blank_row() {
        let packets = [Packet::data(chrono::Local::now(), b"\n".to_vec(), false)];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        let mut filters = TerminalFilters {
            search: pattern(MatchKind::Regex, "^$"),
            dirty: true,
            ..Default::default()
        };
        filters.refresh(&lines);
        let ctx = egui::Context::default();
        let theme = ThemeConfig::default();
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
            let response = ui.add(filters.label(0, &lines[0], &theme, 0));
            assert!(response.rect.height() >= row_height);
        });
        frame.textures_delta.clear();
        assert!(frame.shapes.iter().any(|shape| matches!(
            shape.shape, egui::Shape::LineSegment { stroke, .. } if stroke.width == 2.0
        )));
    }

    #[test]
    fn search_box_navigates_forward_and_backward_without_losing_focus() {
        let ctx = egui::Context::default();
        let theme = ThemeConfig::default();
        let packets = [Packet::data(
            chrono::Local::now(),
            b"abc abc abc".to_vec(),
            false,
        )];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        let mut filters = TerminalFilters::default();
        filters.set_test_search("abc");
        filters.refresh(&lines);
        filters.focus_search();
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| filters.show(ui, &theme));
        frame.textures_delta.clear();
        for (modifiers, expected) in [
            (egui::Modifiers::NONE, 1),
            (egui::Modifiers::SHIFT, 0),
            (egui::Modifiers::SHIFT, 2),
        ] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            };
            let mut frame = ctx.run_ui(input, |ui| filters.show(ui, &theme));
            frame.textures_delta.clear();
            assert_eq!(filters.selected, Some(expected));
        }
    }

    #[test]
    fn first_live_match_jumps_only_while_the_panel_is_open() {
        let time = chrono::Local::now();
        let packets = [
            Packet::data(time, b"initial\n".to_vec(), false),
            Packet::data(time, b"found\n".to_vec(), false),
        ];
        let mut filters = TerminalFilters::default();
        filters.set_test_search("found");
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        filters.refresh(&lines[..1]);
        assert!(filters.take_jump(true).is_none());
        filters.invalidate();
        filters.refresh(&lines);
        assert_eq!(filters.take_jump(true).unwrap().row, 1);

        filters.set_test_search("found");
        filters.refresh(&lines[..1]);
        filters.invalidate();
        filters.refresh(&lines);
        assert!(filters.has_search_hits());
        assert!(filters.take_jump(false).is_none());
        assert!(filters.take_jump(true).is_none());
    }

    #[test]
    fn removing_an_earlier_match_keeps_the_current_identity_and_updates_the_row() {
        let packets = [Packet::data(
            chrono::Local::now(),
            b"match one\nmatch two\nmatch three\n".to_vec(),
            false,
        )];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        let mut filters = TerminalFilters::default();
        filters.set_test_search("match");
        filters.refresh(&lines);
        filters.navigate(true);
        assert_eq!(filters.take_jump(true).unwrap().row, 1);
        filters.rules.push(Rule {
            id: 1,
            exclude: true,
            pattern: pattern(MatchKind::Text, "one"),
        });
        filters.invalidate_patterns();
        filters.refresh(&lines);
        assert_eq!(filters.selected, Some(0));
        let jump = filters.take_jump(true).unwrap();
        assert_eq!(jump.row, 0);
        assert_eq!(lines[filters.visible[jump.row]].text.as_str(), "match two");
    }

    #[test]
    fn changing_display_mode_repositions_the_match_even_on_the_same_row() {
        let packets = [Packet::data(
            chrono::Local::now(),
            b"prefix target\n".to_vec(),
            false,
        )];
        let mut filters = TerminalFilters::default();
        filters.set_test_search("target");
        filters.refresh(&log_lines(&packets, DisplayMode::Ascii, false));
        assert_eq!(filters.take_jump(true).unwrap().row, 0);
        filters.invalidate();
        filters.refresh(&log_lines(&packets, DisplayMode::Hex, false));
        let jump = filters.take_jump(true).unwrap();
        assert_eq!(jump.row, 0);
        assert_eq!(jump.bytes, 7..13);
    }

    #[test]
    fn regex_rule_highlights_a_long_record_near_the_end_of_the_viewport() {
        let now = chrono::Local::now();
        let packets = (0..512)
            .map(|_| Packet::data(now, b"ax".repeat(512), false))
            .collect::<Vec<_>>();
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        let mut filters = TerminalFilters {
            rules: vec![Rule {
                id: 1,
                exclude: false,
                pattern: pattern(MatchKind::Regex, "ax"),
            }],
            dirty: true,
            ..Default::default()
        };
        filters.refresh(&lines);
        let last = lines.len() - 2;
        filters.prepare_regex_highlights(&lines, last..lines.len());
        assert_eq!(filters.regex_highlights[&(0, 0)].len(), MAX_ROW_HIGHLIGHTS);
        assert_eq!(filters.regex_highlights[&(0, 0)][0].start, last * 1024);
        assert_eq!(
            filters.regex_highlights[&(1, 0)][0].start,
            (last + 1) * 1024
        );
        filters.prepare_regex_highlights(&lines, 0..1);
        assert_eq!(filters.regex_highlights[&(0, 0)][0], 0..2);
    }

    #[test]
    fn search_limit_marker_requires_an_additional_match() {
        let mut filters = TerminalFilters::default();
        filters.set_test_search("x");
        for more in [false, true] {
            let len = MAX_SEARCH_HITS + usize::from(more);
            let packets = [Packet::data(chrono::Local::now(), vec![b'x'; len], false)];
            filters.invalidate();
            filters.refresh(&log_lines(&packets, DisplayMode::Ascii, false));
            assert_eq!(filters.hits.len(), MAX_SEARCH_HITS);
            assert_eq!(filters.search_truncated, more);
        }
    }
}
