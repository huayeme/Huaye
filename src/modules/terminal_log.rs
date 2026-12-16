use crate::core::config::DisplayMode;
use crate::core::data_pipeline::incomplete_utf8_suffix;
use chrono::{DateTime, Local};
use memchr::memchr2;
use std::cell::OnceCell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_FRAGMENT_BYTES: usize = 1024;
const MAX_DISPLAY_ROWS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct RecordId {
    packet: u64,
    offset: usize,
}

pub(super) struct PacketData {
    id: u64,
    time: DateTime<Local>,
    bytes: Vec<u8>,
    sent: bool,
    transfer: Option<(u64, bool)>,
}

pub(super) enum Packet {
    Data(PacketData),
    SessionBoundary,
    RxGap,
    TxGap,
}

impl Packet {
    #[cfg(test)]
    pub(super) fn data(time: DateTime<Local>, bytes: Vec<u8>, sent: bool) -> Self {
        Self::fragment(time, bytes, sent, None)
    }

    pub(super) fn fragment(
        time: DateTime<Local>,
        bytes: Vec<u8>,
        sent: bool,
        transfer: Option<(u64, bool)>,
    ) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self::Data(PacketData {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            time,
            bytes,
            sent,
            transfer,
        })
    }
}

struct LogRecord {
    id: RecordId,
    bytes: Vec<u8>,
}

#[derive(Clone)]
pub(super) struct LogLine {
    pub(super) id: RecordId,
    pub(super) sent: bool,
    pub(super) text: Rc<String>,
    prefix_len: usize,
    record: Rc<OnceCell<LogRecord>>,
    display_bytes: Range<usize>,
    mode: DisplayMode,
}

struct RawRow {
    id: RecordId,
    time: DateTime<Local>,
    sent: bool,
    record: Rc<OnceCell<LogRecord>>,
    bytes: Range<usize>,
}

impl RawRow {
    fn display_bytes(&self, mode: DisplayMode) -> Option<Range<usize>> {
        match mode {
            DisplayMode::Ascii => {
                let payload = line_payload(&self.record.get().expect("record is finalized").bytes);
                let visible = ascii_display_bytes(payload, &self.bytes);
                // The first fragment represents a genuinely empty logical line.
                (!visible.is_empty() || (payload.is_empty() && self.bytes.start == 0))
                    .then_some(visible)
            }
            DisplayMode::Hex => Some(self.bytes.clone()),
        }
    }
}

impl LogLine {
    fn new(row: RawRow, display_bytes: Range<usize>, mode: DisplayMode, timestamp: bool) -> Self {
        let bytes = &row
            .record
            .get()
            .expect("records are finalized before rendering")
            .bytes;
        let visible = &bytes[display_bytes.clone()];
        let mut text = String::new();
        if timestamp {
            let _ = write!(text, "[{}]", row.time.format("%H:%M:%S.%3f"));
            if row.sent || !visible.is_empty() {
                text.push(' ');
            }
        }
        if row.sent {
            text.push_str(">>>");
            if !visible.is_empty() {
                text.push(' ');
            }
        }
        let prefix_len = text.len();
        match mode {
            DisplayMode::Ascii => {
                text.push_str(&String::from_utf8_lossy(visible));
            }
            DisplayMode::Hex => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                text.reserve(visible.len() * 3);
                for (index, &byte) in visible.iter().enumerate() {
                    if index > 0 {
                        text.push(' ');
                    }
                    text.push(char::from(HEX[usize::from(byte >> 4)]));
                    text.push(char::from(HEX[usize::from(byte & 0x0f)]));
                }
            }
        }
        Self {
            id: row.id,
            sent: row.sent,
            text: Rc::new(text),
            prefix_len,
            record: row.record,
            display_bytes,
            mode,
        }
    }

    pub(super) fn record_id(&self) -> RecordId {
        self.record.get().expect("record is finalized").id
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.record.get().expect("record is finalized").bytes
    }

    pub(super) fn display_bytes(&self) -> Range<usize> {
        self.display_bytes.clone()
    }

    pub(super) fn display_format(&self) -> (DisplayMode, usize) {
        (self.mode, self.prefix_len)
    }

    pub(super) fn locate_bytes(&self) -> Range<usize> {
        let mut range = self.display_bytes();
        // Include the final zero-width position and ASCII line endings in
        // navigation, even though those bytes have no visible glyph.
        let visible_end = if self.mode == DisplayMode::Ascii {
            line_payload(self.bytes()).len()
        } else {
            self.bytes().len()
        };
        if range.end == visible_end {
            range.end = self.bytes().len() + 1;
        }
        range
    }

    pub(super) fn display_range(&self, raw: Range<usize>) -> Option<Range<usize>> {
        if raw.is_empty() {
            return self.locate_bytes().contains(&raw.start).then(|| {
                let caret = self.display_caret(raw.start);
                caret..caret
            });
        }
        let start = raw.start.max(self.display_bytes.start);
        let end = raw.end.min(self.display_bytes.end);
        if start >= end {
            return None;
        }
        let start_offset = start - self.display_bytes.start;
        let end_offset = end - self.display_bytes.start;
        let (start, end) = match self.mode {
            DisplayMode::Hex => (start_offset * 3, end_offset * 3 - 1),
            DisplayMode::Ascii => {
                let bytes = &self.bytes()[self.display_bytes.clone()];
                (
                    text_offset(bytes, start_offset, false),
                    text_offset(bytes, end_offset, true),
                )
            }
        };
        Some((self.prefix_len + start)..(self.prefix_len + end))
    }

    pub(super) fn display_caret(&self, byte: usize) -> usize {
        let local =
            byte.clamp(self.display_bytes.start, self.display_bytes.end) - self.display_bytes.start;
        match self.mode {
            DisplayMode::Hex => (self.prefix_len + local * 3).min(self.text.len()),
            DisplayMode::Ascii => {
                self.prefix_len
                    + text_offset(&self.bytes()[self.display_bytes.clone()], local, false)
            }
        }
    }
}

pub(super) fn line_payload(mut bytes: &[u8]) -> &[u8] {
    while let Some((b'\r' | b'\n', rest)) = bytes.split_last() {
        bytes = rest;
    }
    bytes
}

fn ascii_display_bytes(payload: &[u8], raw: &Range<usize>) -> Range<usize> {
    utf8_boundary(payload, raw.start.min(payload.len()))
        ..utf8_boundary(payload, raw.end.min(payload.len()))
}

// Keep a whole decoded character (including a replacement character) in the
// following display fragment when an arrival or width boundary cuts through it.
fn utf8_boundary(bytes: &[u8], at: usize) -> usize {
    let is_continuation = |byte: u8| byte & 0xc0 == 0x80;
    if at >= bytes.len() || !is_continuation(bytes[at]) {
        return at;
    }
    let Some(start) = (at.saturating_sub(3)..at)
        .rev()
        .find(|&i| !is_continuation(bytes[i]))
    else {
        return at;
    };
    let window = &bytes[start..bytes.len().min(start + 4)];
    let chunk = window.utf8_chunks().next().expect("window is not empty");
    let first = chunk
        .valid()
        .chars()
        .next()
        .map_or(chunk.invalid().len(), char::len_utf8);
    if start + first > at {
        start
    } else {
        at
    }
}

// A byte-level HEX result may cover only part of a decoded character.
fn text_offset(bytes: &[u8], at: usize, end: bool) -> usize {
    let (mut raw, mut rendered) = (0, 0);
    for chunk in bytes.utf8_chunks() {
        let text = chunk.valid();
        let valid_end = raw + text.len();
        if at <= valid_end {
            let offset = at - raw;
            let boundary = if end {
                text.ceil_char_boundary(offset)
            } else {
                text.floor_char_boundary(offset)
            };
            return rendered + boundary;
        }
        rendered += text.len();
        raw = valid_end + chunk.invalid().len();
        if at < raw {
            return rendered + if end { '�'.len_utf8() } else { 0 };
        }
        if !chunk.invalid().is_empty() {
            rendered += '�'.len_utf8();
        }
    }
    rendered
}

fn hex_digits(value: &str) -> impl Iterator<Item = char> + '_ {
    value.chars().filter(|ch| !ch.is_whitespace())
}

pub(super) fn validate_hex(value: &str) -> Result<(), &'static str> {
    let mut count = 0usize;
    for digit in hex_digits(value) {
        if !digit.is_ascii_hexdigit() {
            return Err("包含无效的 HEX 字符");
        }
        count += 1;
    }
    if !count.is_multiple_of(2) {
        return Err("HEX 字符数必须为偶数");
    }
    Ok(())
}

pub(super) fn parse_hex(value: &str) -> Result<Vec<u8>, &'static str> {
    validate_hex(value)?;
    let mut digits = hex_digits(value);
    let mut bytes = Vec::new();
    while let Some(high) = digits.next() {
        let low = digits.next().expect("validated even number of HEX digits");
        bytes.push((high.to_digit(16).unwrap() * 16 + low.to_digit(16).unwrap()) as u8);
    }
    Ok(bytes)
}

struct RawRows {
    fragments: VecDeque<(RawRow, bool)>,
    visible: usize,
    mode: DisplayMode,
}

impl RawRows {
    fn new(mode: DisplayMode) -> Self {
        Self {
            fragments: VecDeque::new(),
            visible: 0,
            mode,
        }
    }

    fn push(&mut self, row: RawRow, bytes: &[u8], finished: bool) {
        let visible = match self.mode {
            DisplayMode::Ascii => {
                let payload = line_payload(bytes);
                // A trailing partial character may move to a future fragment.
                // Count only rows that are certain to draw when evicting older rows.
                let stable_end = if !finished && payload.len() == bytes.len() {
                    payload.len() - incomplete_utf8_suffix(payload)
                } else {
                    payload.len()
                };
                let visible = ascii_display_bytes(&payload[..stable_end], &row.bytes);
                if visible.is_empty() && row.bytes.start != 0 && stable_end == payload.len() {
                    return;
                }
                !visible.is_empty() || (payload.is_empty() && row.bytes.start == 0)
            }
            DisplayMode::Hex => true,
        };
        self.visible += usize::from(visible);
        while self.visible > MAX_DISPLAY_ROWS {
            let (_, visible) = self.fragments.pop_front().expect("a visible row exists");
            self.visible -= usize::from(visible);
        }
        self.fragments.push_back((row, visible));
    }
}

#[derive(Default)]
struct RecordBuilder {
    bytes: Vec<u8>,
    record: Option<(RecordId, Rc<OnceCell<LogRecord>>)>,
    fragment: Option<(RecordId, DateTime<Local>, bool, usize)>,
}

impl RecordBuilder {
    fn push(&mut self, packet: &PacketData, rows: &mut RawRows) {
        let mut offset = 0;
        while offset < packet.bytes.len() {
            if self.bytes.last() == Some(&b'\r') {
                if packet.bytes[offset] == b'\n' {
                    self.push_part(packet, offset..offset + 1, rows);
                    offset += 1;
                }
                self.finish(rows);
            }
            if offset == packet.bytes.len() {
                break;
            }
            let remaining = &packet.bytes[offset..];
            let len = memchr2(b'\r', b'\n', remaining).map_or(remaining.len(), |index| index + 1);
            self.push_part(packet, offset..offset + len, rows);
            offset += len;
            if self.bytes.last() == Some(&b'\n') {
                self.finish(rows);
            }
        }
    }

    fn push_part(&mut self, packet: &PacketData, part: Range<usize>, rows: &mut RawRows) {
        let mut start = part.start;
        while start < part.end {
            let id = RecordId {
                packet: packet.id,
                offset: start,
            };
            self.record
                .get_or_insert_with(|| (id, Rc::new(OnceCell::new())));
            let (_, _, _, fragment_start) =
                *self
                    .fragment
                    .get_or_insert((id, packet.time, packet.sent, self.bytes.len()));
            let available = MAX_FRAGMENT_BYTES - (self.bytes.len() - fragment_start);
            let end = part.end.min(start + available);
            self.bytes.extend_from_slice(&packet.bytes[start..end]);
            start = end;
            if self.bytes.len() - fragment_start == MAX_FRAGMENT_BYTES {
                self.flush_fragment(rows, false);
            }
        }
    }

    fn flush_fragment(&mut self, rows: &mut RawRows, finished: bool) {
        if let Some((id, time, sent, start)) = self.fragment.take() {
            rows.push(
                RawRow {
                    id,
                    time,
                    sent,
                    record: Rc::clone(&self.record.as_ref().expect("fragment has a record").1),
                    bytes: start..self.bytes.len(),
                },
                &self.bytes,
                finished,
            );
        }
    }

    fn finish(&mut self, rows: &mut RawRows) {
        self.flush_fragment(rows, true);
        if let Some((id, record)) = self.record.take() {
            let bytes = std::mem::take(&mut self.bytes);
            assert!(record.set(LogRecord { id, bytes }).is_ok());
        }
    }
}

#[cfg(test)]
pub(super) fn log_lines<'a>(
    packets: impl IntoIterator<Item = &'a Packet>,
    mode: DisplayMode,
    timestamp: bool,
) -> Vec<LogLine> {
    LogCache::default().render(packets, mode, timestamp)
}

#[derive(Default)]
pub(super) struct LogCache {
    format: Option<(DisplayMode, bool)>,
    chunks: HashMap<(u64, u64, usize), Vec<LogLine>>,
}

impl LogCache {
    pub(super) fn render<'a>(
        &mut self,
        packets: impl IntoIterator<Item = &'a Packet>,
        mode: DisplayMode,
        timestamp: bool,
    ) -> Vec<LogLine> {
        let packets: Vec<_> = packets.into_iter().collect();
        if self.format != Some((mode, timestamp)) {
            self.chunks.clear();
            self.format = Some((mode, timestamp));
        }
        let mut split = vec![0];
        let mut rx_closed = true;
        let mut tx_closed = true;
        let mut bucket = None;
        for (index, packet) in packets.iter().enumerate() {
            match packet {
                Packet::SessionBoundary => (rx_closed, tx_closed) = (true, true),
                Packet::RxGap => rx_closed = true,
                Packet::TxGap => tx_closed = true,
                Packet::Data(packet) if !packet.bytes.is_empty() => {
                    if packet.sent {
                        tx_closed = packet.transfer.is_none_or(|(_, finished)| finished);
                    } else {
                        rx_closed = packet.bytes.last() == Some(&b'\n');
                    }
                    // Cut only between records in both directions. Packet IDs keep
                    // earlier cuts stable as data is appended or evicted.
                    let current = packet.id / 64;
                    if *bucket.get_or_insert(current) != current && rx_closed && tx_closed {
                        split.push(index + 1);
                        bucket = Some(current);
                    }
                }
                Packet::Data(_) => {}
            }
        }
        if split.last() != Some(&packets.len()) {
            split.push(packets.len());
        }
        let mut next = HashMap::new();
        let mut groups = Vec::new();
        let mut remaining = MAX_DISPLAY_ROWS;
        for bounds in split.windows(2).rev() {
            let range = &packets[bounds[0]..bounds[1]];
            let id = |p: &&Packet| match p {
                Packet::Data(data) => Some(data.id),
                _ => None,
            };
            let key = range
                .iter()
                .find_map(id)
                .zip(range.iter().rev().find_map(id))
                .map(|(first, last)| (first, last, range.len()));
            let lines = key
                .and_then(|key| self.chunks.remove(&key))
                .unwrap_or_else(|| build_log_lines(range, mode, timestamp));
            let count = remaining.min(lines.len());
            groups.push(lines[lines.len() - count..].to_vec());
            remaining -= count;
            if let Some(key) = key.filter(|_| count == lines.len()) {
                next.insert(key, lines);
            }
            if remaining == 0 {
                break;
            }
        }
        self.chunks = next;
        groups.into_iter().rev().flatten().collect()
    }
}

fn build_log_lines(packets: &[&Packet], mode: DisplayMode, timestamp: bool) -> Vec<LogLine> {
    let mut rows = RawRows::new(mode);
    let mut received = RecordBuilder::default();
    let mut sent = RecordBuilder::default();
    let mut transfer = None;
    for packet in packets {
        match packet {
            Packet::Data(packet) if packet.sent && !packet.bytes.is_empty() => {
                received.flush_fragment(&mut rows, false);
                let id = packet.transfer.map(|(id, _)| id);
                if transfer != id {
                    sent.finish(&mut rows);
                }
                transfer = id;
                sent.push(packet, &mut rows);
                if packet.transfer.is_none_or(|(_, finished)| finished) {
                    sent.finish(&mut rows);
                }
            }
            Packet::Data(packet) if !packet.sent && !packet.bytes.is_empty() => {
                sent.flush_fragment(&mut rows, false);
                received.push(packet, &mut rows);
            }
            Packet::SessionBoundary => {
                received.finish(&mut rows);
                sent.finish(&mut rows);
            }
            Packet::RxGap => received.finish(&mut rows),
            Packet::TxGap => sent.finish(&mut rows),
            Packet::Data(_) => {}
        }
    }
    received.finish(&mut rows);
    sent.finish(&mut rows);
    let mut lines: Vec<_> = rows
        .fragments
        .into_iter()
        .rev()
        .filter_map(|(row, _)| {
            let display_bytes = row.display_bytes(mode)?;
            Some(LogLine::new(row, display_bytes, mode, timestamp))
        })
        .take(MAX_DISPLAY_ROWS)
        .collect();
    lines.reverse();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_cache_reuses_closed_records_and_matches_full_build_after_eviction() {
        let now = Local::now();
        let mut packets = (0..180)
            .map(|index| Packet::data(now, format!("line {index}\n").into_bytes(), false))
            .collect::<Vec<_>>();
        let mut cache = LogCache::default();
        let first = cache.render(&packets, DisplayMode::Ascii, true);
        packets.push(Packet::fragment(
            now,
            vec![0xe4, 0xb8],
            true,
            Some((400, false)),
        ));
        packets.push(Packet::data(now, b"rx\n".to_vec(), false));
        packets.push(Packet::fragment(now, vec![0xad], true, Some((400, true))));
        let after = cache.render(&packets[2..], DisplayMode::Ascii, true);
        let full = build_log_lines(
            &packets[2..].iter().collect::<Vec<_>>(),
            DisplayMode::Ascii,
            true,
        );
        assert!(Rc::ptr_eq(&first[100].text, &after[98].text));
        assert_eq!(after.len(), full.len());
        for (cached, expected) in after.iter().zip(&full) {
            assert_eq!(
                (cached.id, cached.record_id(), cached.bytes(), &cached.text),
                (
                    expected.id,
                    expected.record_id(),
                    expected.bytes(),
                    &expected.text
                )
            );
        }
    }

    #[test]
    fn tx_fragments_share_a_record_but_not_across_gaps_or_sends() {
        let now = Local::now();
        let packets = [
            Packet::fragment(now, vec![0xe4, 0xb8], true, Some((1, false))),
            Packet::fragment(now, vec![0xad], true, Some((1, false))),
            Packet::TxGap,
            Packet::fragment(now, b"tail".to_vec(), true, Some((1, true))),
            Packet::fragment(now, b"next".to_vec(), true, Some((2, true))),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            [">>> 中", ">>> tail", ">>> next"]
        );
        assert_eq!(lines[0].bytes(), "中".as_bytes());
        assert_ne!(lines[0].record_id(), lines[1].record_id());
        assert_ne!(lines[1].record_id(), lines[2].record_id());
    }

    #[test]
    fn display_fragments_do_not_add_blank_lines_or_remove_real_ones() {
        let now = Local::now();
        for len in [3, MAX_FRAGMENT_BYTES - 1, MAX_FRAGMENT_BYTES] {
            let mut payload = vec![b'x'; len];
            payload.extend_from_slice(b"\r\n");
            for split in [len, len + 1, len + 2] {
                let packets = [
                    Packet::data(now, payload[..split].to_vec(), false),
                    Packet::data(now, b"ping".to_vec(), true),
                    Packet::data(now, payload[split..].to_vec(), false),
                    Packet::data(now, b"\r\nnext\n".to_vec(), false),
                ];
                let lines = log_lines(&packets, DisplayMode::Ascii, false);
                assert_eq!(lines.len(), 4, "len={len} split={split}");
                assert_eq!(lines[0].text.len(), len);
                assert_eq!(lines[0].bytes(), payload);
                assert_eq!(lines[1].text.as_str(), ">>> ping");
                assert!(lines[2].text.is_empty());
                assert_eq!(lines[3].text.as_str(), "next");
                let hex = log_lines(&packets, DisplayMode::Hex, false);
                let rx: Vec<_> = hex
                    .iter()
                    .filter(|l| !l.sent)
                    .flat_map(|l| parse_hex(&l.text).unwrap())
                    .collect();
                assert_eq!(rx, [payload.as_slice(), b"\r\nnext\n"].concat());
            }
        }
    }

    #[test]
    fn ascii_line_reassembles_unicode_and_crlf_across_reads() {
        let time = Local::now();
        let text = "温度\r\n".as_bytes();
        let packets = [
            Packet::data(time, text[..2].to_vec(), false),
            Packet::data(time, text[2..7].to_vec(), false),
            Packet::data(time, text[7..].to_vec(), false),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, true);
        assert_eq!(lines.len(), 1);
        assert_eq!(&lines[0].text[lines[0].prefix_len..], "温度");
        assert_eq!(lines[0].bytes(), text);
        assert!(!lines[0].sent);
    }

    #[test]
    fn arbitrary_reads_and_writes_preserve_records_and_width_fragments() {
        let time = Local::now();
        let mut bytes = vec![b'x'; MAX_FRAGMENT_BYTES - 1];
        bytes.extend_from_slice("😀温度\r\n\r\njust CR\rnext\n".as_bytes());
        bytes.extend_from_slice(&[0xe6, 0xb8, b'?', 0xff, b'\n', 0xf0, 0x9f, 0x92]);

        for sent in [false, true] {
            let whole = [Packet::data(time, bytes.clone(), sent)];
            for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
                let expected = log_lines(&whole, mode, true);
                for size in [1, 2, 3, 7, 63, 64, 65, 1023, 1024, 1025] {
                    let packets: Vec<_> = bytes
                        .chunks(size)
                        .enumerate()
                        .map(|(index, part)| {
                            let finished = (index + 1) * size >= bytes.len();
                            Packet::fragment(
                                time,
                                part.to_vec(),
                                sent,
                                sent.then_some((1, finished)),
                            )
                        })
                        .collect();
                    let actual = log_lines(&packets, mode, true);
                    assert_eq!(actual.len(), expected.len(), "fragment size {size}");
                    for (actual, expected) in actual.iter().zip(&expected) {
                        assert_eq!(actual.sent, expected.sent);
                        assert_eq!(actual.text, expected.text);
                        assert_eq!(actual.bytes(), expected.bytes());
                        assert_eq!(actual.display_bytes(), expected.display_bytes());
                        assert_eq!(actual.locate_bytes(), expected.locate_bytes());
                    }
                }
            }
        }
    }

    #[test]
    fn an_empty_record_spanning_directions_is_shown_once() {
        let time = Local::now();
        let packets = [
            Packet::data(time, b"\r".to_vec(), false),
            Packet::data(time, b"ping".to_vec(), true),
            Packet::data(time, b"\n".to_vec(), false),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].text.is_empty());
        assert_eq!(lines[0].bytes(), b"\r\n");
        assert_eq!(lines[1].text.as_str(), ">>> ping");
        let hex = log_lines(&packets, DisplayMode::Hex, false);
        assert_eq!(hex[0].text.as_str(), "0D");
        assert_eq!(hex[1].text.as_str(), ">>> 70 69 6E 67");
        assert_eq!(hex[2].text.as_str(), "0A");
    }

    #[test]
    fn gaps_and_session_boundaries_finalize_partial_characters() {
        let time = Local::now();
        let packets = [
            Packet::data(time, vec![0xe4, 0xb8], false),
            Packet::fragment(time, vec![0xe6, 0xb8], true, Some((1, false))),
            Packet::RxGap,
            Packet::data(time, vec![0xad, b'\r'], false),
            Packet::SessionBoundary,
            Packet::fragment(time, vec![0xa9], true, Some((1, true))),
            Packet::data(time, b"\n".to_vec(), false),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["�", ">>> �", "�", ">>> �", ""]
        );
        assert_eq!(lines[0].bytes(), [0xe4, 0xb8]);
        assert_eq!(lines[1].bytes(), [0xe6, 0xb8]);
        assert_eq!(lines[2].bytes(), [0xad, b'\r']);
        assert_eq!(lines[3].bytes(), [0xa9]);
        assert_eq!(lines[4].bytes(), b"\n");
    }

    #[test]
    fn tx_keeps_chronology_without_splitting_the_rx_record_or_utf8_character() {
        let time = Local::now();
        let packets = [
            Packet::data(time, "A温".as_bytes()[..3].to_vec(), false),
            Packet::data(time, b"first\nsecond".to_vec(), true),
            Packet::data(time, "温度\r\n".as_bytes()[2..].to_vec(), false),
        ];
        let ascii = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(
            ascii
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["A", ">>> first", ">>> second", "温度"]
        );
        assert_eq!(ascii[0].record_id(), ascii[3].record_id());
        assert_eq!(ascii[0].bytes(), "A温度\r\n".as_bytes());
        assert_eq!(ascii[1].bytes(), b"first\n");
        let hex = log_lines(&packets, DisplayMode::Hex, false);
        assert_eq!(hex[0].text.as_str(), "41 E6 B8");
        assert_eq!(hex[3].text.as_str(), "A9 E5 BA A6 0D 0A");
    }

    #[test]
    fn handles_cr_delimiters_and_does_not_reassemble_across_sessions() {
        let time = Local::now();
        let packets = [
            Packet::data(time, b"left".to_vec(), false),
            Packet::SessionBoundary,
            Packet::data(time, b"right\rnext\r".to_vec(), false),
            Packet::data(time, b"\nlast\n".to_vec(), false),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["left", "right", "next", "last"]
        );
        assert_eq!(lines[2].bytes(), b"next\r\n");
        assert_ne!(lines[0].record_id(), lines[1].record_id());
    }

    #[test]
    fn highlighting_byte_ranges_respects_utf8_and_hex_cells() {
        let time = Local::now();
        let packets = [Packet::data(
            time,
            vec![0xe6, 0xb8, 0xa9, 0xff, b'\r', b'\n'],
            false,
        )];
        let ascii = log_lines(&packets, DisplayMode::Ascii, true);
        let visual = |bytes| &ascii[0].text[ascii[0].display_range(bytes).unwrap()];
        assert_eq!(visual(1..2), "温");
        assert_eq!(visual(3..4), "�");
        assert!(ascii[0].display_range(4..6).is_none());
        let hex = log_lines(&packets, DisplayMode::Hex, false);
        assert_eq!(&hex[0].text[hex[0].display_range(4..6).unwrap()], "0D 0A");
    }

    #[test]
    fn display_width_does_not_split_utf8_or_change_logical_bytes() {
        let time = Local::now();
        let text = format!("{}温度", "a".repeat(MAX_FRAGMENT_BYTES - 1));
        let packets = [Packet::data(time, text.as_bytes().to_vec(), false)];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text.len(), MAX_FRAGMENT_BYTES - 1);
        assert_eq!(lines[1].text.as_str(), "温度");
        assert_eq!(lines[0].bytes(), text.as_bytes());
        assert_eq!(lines[0].record_id(), lines[1].record_id());
        assert_ne!(lines[0].id, lines[1].id);
    }

    #[test]
    fn keeps_the_latest_rows_within_the_display_bound() {
        let mut bytes = vec![b'\n'; MAX_DISPLAY_ROWS + 1];
        bytes.extend_from_slice(b"latest\n");
        let packets = [Packet::data(Local::now(), bytes, false)];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(lines.len(), MAX_DISPLAY_ROWS);
        assert_eq!(lines[0].id.offset, 2);
        assert_eq!(lines.last().unwrap().text.as_str(), "latest");
    }

    #[test]
    fn continuation_fragments_count_toward_the_temporary_row_bound() {
        let time = Local::now();
        let record = Rc::new(OnceCell::new());
        let bytes = vec![b'x'; MAX_DISPLAY_ROWS + 3];
        for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
            let mut rows = RawRows::new(mode);
            for offset in 0..bytes.len() {
                rows.push(
                    RawRow {
                        id: RecordId { packet: 0, offset },
                        time,
                        sent: false,
                        record: Rc::clone(&record),
                        bytes: offset..offset + 1,
                    },
                    &bytes[..offset + 1],
                    false,
                );
            }
            assert_eq!(rows.fragments.len(), MAX_DISPLAY_ROWS);
            assert_eq!(rows.fragments.front().unwrap().0.bytes.start, 3);
        }
    }

    #[test]
    fn cached_chunks_keep_the_same_records_after_the_display_limit() {
        let time = Local::now();
        let mut packets = vec![
            Packet::data(time, b"old start".to_vec(), false),
            Packet::data(time, b"old command".to_vec(), true),
            Packet::data(time, b"old end\r".to_vec(), false),
        ];
        packets.extend((0..500).map(|_| Packet::data(time, b"\nrecord\r".repeat(43), false)));
        packets.push(Packet::data(time, b"command".to_vec(), true));
        packets.push(Packet::data(time, b"\nlatest\r\n".to_vec(), false));
        for mode in [DisplayMode::Ascii, DisplayMode::Hex] {
            let optimized = log_lines(&packets, mode, true);
            let references: Vec<_> = packets.iter().collect();
            let complete = build_log_lines(&references, mode, true);
            assert_eq!(optimized.len(), MAX_DISPLAY_ROWS);
            assert!(optimized.iter().zip(complete.iter()).all(|(a, b)| {
                a.id == b.id
                    && a.record_id() == b.record_id()
                    && a.text == b.text
                    && a.bytes() == b.bytes()
            }));
        }
    }

    #[test]
    fn visible_tx_tail_can_still_match_bytes_from_before_the_display_limit() {
        let now = Local::now();
        let mut packets = vec![Packet::fragment(
            now,
            b"start".to_vec(),
            true,
            Some((1, false)),
        )];
        packets.extend((0..32).map(|_| Packet::data(now, vec![b'\n'; 1024], false)));
        packets.push(Packet::fragment(
            now,
            b"end".to_vec(),
            true,
            Some((1, true)),
        ));
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(lines.len(), MAX_DISPLAY_ROWS);
        let last = lines.last().unwrap();
        assert!(last.sent);
        assert_eq!(last.text.as_str(), ">>> end");
        assert_eq!(last.bytes(), b"startend");
    }

    #[test]
    fn hex_validation_matches_parser_and_keeps_error_priority() {
        for (input, expected) in [
            ("00 A9\u{3000}Ff", Ok(())),
            ("  ", Ok(())),
            ("F0 A", Err("HEX 字符数必须为偶数")),
            ("A X F", Err("包含无效的 HEX 字符")),
        ] {
            assert_eq!(validate_hex(input), expected);
            assert_eq!(parse_hex(input).map(|_| ()), expected);
        }
        assert_eq!(parse_hex("00 A9\u{3000}Ff"), Ok(vec![0x00, 0xa9, 0xff]));
    }
}
