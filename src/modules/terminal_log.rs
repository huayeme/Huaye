use crate::core::config::DisplayMode;
use chrono::{DateTime, Local};
use std::fmt::Write as _;
use std::ops::Range;

pub(super) type Packet = (DateTime<Local>, Vec<u8>, bool);

pub(super) struct LogLine {
    pub(super) bytes: Vec<u8>,
    pub(super) prefix_len: usize,
    pub(super) sent: bool,
    pub(super) text: String,
    mode: DisplayMode,
}

impl LogLine {
    fn new(
        bytes: Vec<u8>,
        time: &DateTime<Local>,
        sent: bool,
        mode: DisplayMode,
        timestamp: bool,
    ) -> Self {
        let mut text = String::new();
        if timestamp {
            let _ = write!(text, "[{}] ", time.format("%H:%M:%S.%3f"));
        }
        if sent {
            text.push_str(">>> ");
        }
        let prefix_len = text.len();
        match mode {
            DisplayMode::Ascii => {
                let payload = String::from_utf8_lossy(&bytes);
                text.push_str(payload.trim_end_matches(['\r', '\n']));
            }
            DisplayMode::Hex => {
                let mut bytes = bytes.iter();
                if let Some(first) = bytes.next() {
                    let _ = write!(text, "{first:02X}");
                    for byte in bytes {
                        let _ = write!(text, " {byte:02X}");
                    }
                }
            }
        }
        Self {
            bytes,
            prefix_len,
            sent,
            text,
            mode,
        }
    }

    pub(super) fn display_range(&self, raw: Range<usize>) -> Option<Range<usize>> {
        if raw.is_empty() || raw.end > self.bytes.len() {
            return None;
        }
        let (start, end) = match self.mode {
            DisplayMode::Hex => (raw.start * 3, raw.end * 3 - 1),
            DisplayMode::Ascii => {
                let bytes = line_payload(&self.bytes);
                let visible = bytes.len();
                if raw.start >= visible {
                    return None;
                }
                (
                    text_offset(bytes, raw.start, false),
                    text_offset(bytes, raw.end.min(visible), true),
                )
            }
        };
        (start < end).then_some((self.prefix_len + start)..(self.prefix_len + end))
    }
}

pub(super) fn line_payload(mut bytes: &[u8]) -> &[u8] {
    while let Some((b'\r' | b'\n', rest)) = bytes.split_last() {
        bytes = rest;
    }
    bytes
}

// 高亮匹配字节，若跨过 UTF-8 字符内部或替换字符，则覆盖整个显示字符。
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

pub(super) fn parse_hex(value: &str) -> Result<Vec<u8>, &'static str> {
    let digits: Vec<_> = value.chars().filter(|ch| !ch.is_whitespace()).collect();
    if digits.iter().any(|ch| !ch.is_ascii_hexdigit()) {
        return Err("包含无效的 HEX 字符");
    }
    if !digits.len().is_multiple_of(2) {
        return Err("HEX 字符数必须为偶数");
    }
    Ok(digits
        .chunks_exact(2)
        .map(|pair| (pair[0].to_digit(16).unwrap() * 16 + pair[1].to_digit(16).unwrap()) as u8)
        .collect())
}

pub(super) fn log_lines<'a>(
    packets: impl IntoIterator<Item = &'a Packet>,
    mode: DisplayMode,
    timestamp: bool,
) -> Vec<LogLine> {
    let mut lines = Vec::new();
    let mut pending = Vec::new();
    let mut pending_time = None;

    for (time, bytes, sent) in packets {
        if *sent || mode == DisplayMode::Hex {
            if let Some(time) = pending_time.take() {
                lines.push(LogLine::new(
                    std::mem::take(&mut pending),
                    time,
                    false,
                    mode,
                    timestamp,
                ));
            }
            if mode == DisplayMode::Hex {
                lines.push(LogLine::new(bytes.clone(), time, *sent, mode, timestamp));
            } else {
                for line in bytes.split_inclusive(|byte| *byte == b'\n') {
                    lines.push(LogLine::new(line.to_vec(), time, true, mode, timestamp));
                }
            }
            continue;
        }
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            let first_arrival = *pending_time.get_or_insert(time);
            pending.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                lines.push(LogLine::new(
                    std::mem::take(&mut pending),
                    first_arrival,
                    false,
                    mode,
                    timestamp,
                ));
                pending_time = None;
            }
        }
    }
    if let Some(time) = pending_time {
        lines.push(LogLine::new(pending, time, false, mode, timestamp));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_line_reassembles_unicode_and_crlf_across_reads() {
        let time = Local::now();
        let text = "温度\r\n".as_bytes();
        let packets = [
            (time, text[..2].to_vec(), false),
            (time, text[2..].to_vec(), false),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, true);
        assert_eq!(lines.len(), 1);
        assert_eq!(&lines[0].text[lines[0].prefix_len..], "温度");
        assert_eq!(lines[0].bytes, text);
        assert!(!lines[0].sent);
    }

    #[test]
    fn tx_and_rx_are_separate_and_keep_original_bytes() {
        let time = Local::now();
        let packets = [
            (time, b">>> literal".to_vec(), false),
            (time, b"first\nsecond".to_vec(), true),
        ];
        let lines = log_lines(&packets, DisplayMode::Ascii, false);
        assert_eq!(
            lines
                .iter()
                .map(|value| value.text.as_str())
                .collect::<Vec<_>>(),
            [">>> literal", ">>> first", ">>> second"]
        );
        assert!(!lines[0].sent);
        assert!(lines[1].sent);
        assert_eq!(lines[0].prefix_len, 0);
        assert_eq!(lines[1].prefix_len, 4);
        assert_eq!(lines[1].bytes, b"first\n");
    }

    #[test]
    fn highlighting_byte_ranges_respects_utf8_and_hex_cells() {
        let time = Local::now();
        let packets = [(time, vec![0xe6, 0xb8, 0xa9, 0xff, b'\r', b'\n'], false)];
        let ascii = log_lines(&packets, DisplayMode::Ascii, true);
        let visual = |bytes| &ascii[0].text[ascii[0].display_range(bytes).unwrap()];
        assert_eq!(visual(1..2), "温");
        assert_eq!(visual(3..4), "�");
        assert!(ascii[0].display_range(4..6).is_none());

        let hex = log_lines(&packets, DisplayMode::Hex, false);
        assert_eq!(&hex[0].text[hex[0].display_range(4..6).unwrap()], "0D 0A");
    }
}
