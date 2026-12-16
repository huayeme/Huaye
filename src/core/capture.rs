use crate::core::config::CapturePreferences;
use crate::core::data_pipeline::incomplete_utf8_suffix;
use chrono::{DateTime, Local};
use flume::{Receiver, Sender, TrySendError};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FREE_RESERVE: u64 = 256 * 1024 * 1024;
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
const CHECK_BYTES: u64 = 1024 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const CHUNK_BYTES: usize = 16 * 1024;
const QUEUE_BATCHES: usize = 512;
const BATCH_BYTES: usize = 4 * 1024;
const BATCH_RECORDS: usize = 32;
const BATCH_DELAY: Duration = Duration::from_millis(5);
const FILE_BUFFER: usize = 128 * 1024;

#[derive(Clone, Copy)]
pub enum CaptureDirection {
    Rx,
    Tx,
}

impl CaptureDirection {
    fn text(self) -> &'static str {
        match self {
            Self::Rx => "RX",
            Self::Tx => "TX",
        }
    }

    fn file(self) -> usize {
        match self {
            Self::Rx => 0,
            Self::Tx => 1,
        }
    }
}

struct CaptureRecord {
    direction: CaptureDirection,
    time: DateTime<Local>,
    bytes: Vec<u8>,
}

struct Notice {
    notified: AtomicBool,
    interrupted: AtomicBool,
    callback: Box<dyn Fn(String) + Send + Sync>,
}

impl Notice {
    fn error(&self, reason: impl std::fmt::Display) {
        if !self.notified.swap(true, Ordering::AcqRel) {
            (self.callback)(format!("本次连接的自动保存已停止：{reason}"));
        }
    }
}

pub struct CaptureSession {
    sender: Option<Sender<Vec<CaptureRecord>>>,
    batch: Vec<CaptureRecord>,
    batch_bytes: usize,
    batch_since: Option<Instant>,
    completion: Receiver<()>,
    worker: Option<std::thread::JoinHandle<()>>,
    notice: Arc<Notice>,
}

impl CaptureSession {
    pub fn start(
        preferences: &CapturePreferences,
        port: &str,
        notify: impl Fn(String) + Send + Sync + 'static,
    ) -> Option<Self> {
        if !preferences.enabled() {
            return None;
        }
        let port = port.to_owned();
        let preferences = preferences.clone();
        let (sender, records) = flume::bounded(QUEUE_BATCHES);
        let (complete, completion) = flume::bounded(1);
        let notice = Arc::new(Notice {
            notified: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
            callback: Box::new(notify),
        });
        let worker_notice = Arc::clone(&notice);
        let worker = match std::thread::Builder::new()
            .name("serial-capture".to_owned())
            .spawn(move || {
                capture_worker(&preferences, &port, records, &worker_notice);
                let _ = complete.try_send(());
            }) {
            Ok(worker) => worker,
            Err(err) => {
                notice.error(format_args!("无法启动保存线程：{err}"));
                return None;
            }
        };
        Some(Self {
            sender: Some(sender),
            batch: Vec::new(),
            batch_bytes: 0,
            batch_since: None,
            completion,
            worker: Some(worker),
            notice,
        })
    }

    pub fn record(&mut self, direction: CaptureDirection, time: DateTime<Local>, bytes: &[u8]) {
        for chunk in bytes.chunks(CHUNK_BYTES) {
            if self.batch_bytes + chunk.len() > BATCH_BYTES {
                self.flush_batch();
            }
            if self.sender.is_none() {
                return;
            }
            self.batch_since.get_or_insert_with(Instant::now);
            self.batch_bytes += chunk.len();
            self.batch.push(CaptureRecord {
                direction,
                time,
                bytes: chunk.to_vec(),
            });
            if self.batch_bytes >= BATCH_BYTES || self.batch.len() == BATCH_RECORDS {
                self.flush_batch();
            }
        }
    }

    pub fn flush_due(&mut self) {
        if self
            .batch_since
            .is_some_and(|since| since.elapsed() >= BATCH_DELAY)
        {
            self.flush_batch();
        }
    }

    fn flush_batch(&mut self) {
        let Some(sender) = &self.sender else { return };
        if self.batch.is_empty() {
            return;
        }
        self.batch_since = None;
        self.batch_bytes = 0;
        match sender.try_send(std::mem::take(&mut self.batch)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.notice.interrupted.store(true, Ordering::Release);
                self.sender = None;
                self.notice.error("保存队列已满，部分收发字节没有保存");
            }
            Err(TrySendError::Disconnected(_)) => {
                self.sender = None;
                self.notice.error("保存线程已退出");
            }
        }
    }

    pub fn finish(mut self) {
        let deadline = Instant::now() + DRAIN_TIMEOUT;
        if let Some(sender) = self.sender.take() {
            if !self.batch.is_empty()
                && sender
                    .send_deadline(std::mem::take(&mut self.batch), deadline)
                    .is_err()
            {
                self.notice.interrupted.store(true, Ordering::Release);
                self.notice.error("最后一批收发数据未能提交到保存线程");
            }
        }
        match self.completion.recv_deadline(deadline) {
            Ok(()) => {}
            Err(flume::RecvTimeoutError::Timeout) => {
                self.notice.interrupted.store(true, Ordering::Release);
                self.notice
                    .error("等待保存队列写完超时，目录中可能有未完成的 .partial 文件");
            }
            Err(flume::RecvTimeoutError::Disconnected) => self.notice.error("保存线程意外退出"),
        }
        // Closed was already posted. Keep the capture worker tied to the owning
        // serial worker even after warning about a slow disk; exit still has a deadline.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy)]
struct CaptureModes {
    raw: bool,
    readable: bool,
}

struct CaptureLimits {
    segment_bytes: u64,
    segment_age: Duration,
    disk_reserve: u64,
}

impl From<&CapturePreferences> for CaptureLimits {
    fn from(preferences: &CapturePreferences) -> Self {
        Self {
            segment_bytes: u64::from(preferences.segment_size_mib.max(1)) * 1024 * 1024,
            segment_age: Duration::from_secs(
                u64::from(preferences.segment_duration_minutes.max(1)) * 60,
            ),
            disk_reserve: FREE_RESERVE,
        }
    }
}

#[cfg(test)]
impl Default for CaptureLimits {
    fn default() -> Self {
        Self::from(&CapturePreferences::default())
    }
}

fn capture_worker(
    preferences: &CapturePreferences,
    port: &str,
    records: Receiver<Vec<CaptureRecord>>,
    notice: &Notice,
) {
    let directory = match preferences.prepare_directory().and_then(|base| {
        new_session_dir(&base, port)
            .map_err(|error| io::Error::new(error.kind(), format!("{}：{error}", base.display())))
    }) {
        Ok(dir) => dir,
        Err(err) => {
            notice.error(format_args!("无法准备保存目录：{err}"));
            return;
        }
    };
    let modes = CaptureModes {
        raw: preferences.raw,
        readable: preferences.readable,
    };
    let result = run_capture(
        &directory,
        modes,
        preferences.into(),
        &records,
        notice,
        &mut available_space,
    );
    if let Err(err) = result {
        notice.error(format_args!("{err}，保存目录 {}", directory.display()));
    }
}

fn run_capture(
    directory: &Path,
    modes: CaptureModes,
    limits: CaptureLimits,
    records: &Receiver<Vec<CaptureRecord>>,
    notice: &Notice,
    probe: &mut impl FnMut(&Path) -> io::Result<u64>,
) -> io::Result<()> {
    let mut writer = CaptureWriter::new(directory, modes, limits, Instant::now());
    writer.check_space(0, Instant::now(), probe)?;
    let mut maintenance = Instant::now() + CHECK_INTERVAL;
    let result = (|| {
        loop {
            let now = Instant::now();
            if now >= maintenance {
                writer.maintain(now, probe)?;
                maintenance = now + CHECK_INTERVAL;
            }
            match records.recv_deadline(maintenance) {
                Ok(batch) => {
                    for record in batch {
                        writer.write(&record, Instant::now(), probe)?;
                    }
                }
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    })();
    if let Err(err) = result {
        // Flush earlier valid records and leave the current segment marked partial.
        let _ = writer.finish_segment(false);
        return Err(err);
    }
    let complete = !notice.interrupted.load(Ordering::Acquire);
    if let Err(error) = writer.flush_text_tails(Instant::now(), probe, complete) {
        let _ = writer.finish_segment(false);
        return Err(error);
    }
    writer.finish_segment(complete && !notice.interrupted.load(Ordering::Acquire))
}

fn new_session_dir(base: &Path, port: &str) -> io::Result<PathBuf> {
    static NEXT_SESSION: AtomicU64 = AtomicU64::new(0);
    let port: String = port
        .chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    fs::create_dir_all(base)?;
    let time = Local::now().format("%Y%m%d_%H%M%S_%3f");
    loop {
        let sequence = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("{time}_{port}_{}_{sequence}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
}

struct CaptureWriter<'a> {
    directory: &'a Path,
    modes: CaptureModes,
    limits: CaptureLimits,
    files: [Option<CaptureFile>; 3],
    segment: u64,
    started: Instant,
    checked: Instant,
    bytes_since_check: u64,
    text: Vec<u8>,
    text_tails: [Option<CaptureRecord>; 2],
    text_input: Vec<u8>,
}

impl<'a> CaptureWriter<'a> {
    fn new(directory: &'a Path, modes: CaptureModes, limits: CaptureLimits, now: Instant) -> Self {
        Self {
            directory,
            modes,
            limits,
            files: [None, None, None],
            segment: 1,
            started: now,
            checked: now,
            bytes_since_check: 0,
            text: Vec::new(),
            text_tails: [None, None],
            text_input: Vec::new(),
        }
    }

    fn write(
        &mut self,
        record: &CaptureRecord,
        now: Instant,
        probe: &mut impl FnMut(&Path) -> io::Result<u64>,
    ) -> io::Result<()> {
        let raw_length = if self.modes.raw {
            record.bytes.len() as u64
        } else {
            0
        };
        if self.modes.readable {
            self.encode_text_record(record)?;
        }
        let text_length = if self.modes.readable {
            self.text.len() as u64
        } else {
            0
        };
        let raw_file = record.direction.file();
        if raw_length.max(text_length) > self.limits.segment_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "单条记录超过分段容量",
            ));
        }
        let has_records = self.files.iter().any(Option::is_some);
        let rotate = self.needs_rotation(now, raw_file, raw_length, text_length);
        if rotate {
            self.rotate(now, true)?;
        }
        if !has_records {
            self.started = now;
        }
        let incoming = raw_length + text_length;
        if rotate
            || !has_records
            || now.duration_since(self.checked) >= CHECK_INTERVAL
            || self.bytes_since_check + incoming >= CHECK_BYTES
        {
            self.check_space(incoming, now, probe)?;
        }
        if self.modes.raw {
            Self::write_file(
                &mut self.files[raw_file],
                self.directory,
                self.segment,
                raw_file,
                &record.bytes,
            )?;
        }
        if text_length != 0 {
            Self::write_file(
                &mut self.files[2],
                self.directory,
                self.segment,
                2,
                &self.text,
            )?;
        }
        self.bytes_since_check += incoming;
        Ok(())
    }

    fn encode_text_record(&mut self, record: &CaptureRecord) -> io::Result<()> {
        let tail = &mut self.text_tails[record.direction.file()];
        let previous = tail.take();
        let bytes = if let Some(previous) = &previous {
            self.text_input.clear();
            self.text_input.extend_from_slice(&previous.bytes);
            self.text_input.extend_from_slice(&record.bytes);
            self.text_input.as_slice()
        } else {
            &record.bytes
        };
        let end = bytes.len() - incomplete_utf8_suffix(bytes);
        self.text.clear();
        let mut start = 0;
        if let Some(previous) = previous.as_ref().filter(|_| end != 0) {
            if previous.time != record.time {
                // Only the character assembled from the pending bytes belongs
                // to the earlier event. The rest arrived with this record.
                let first = bytes[..end].utf8_chunks().next().expect("nonempty input");
                start = first
                    .valid()
                    .chars()
                    .next()
                    .map_or(first.invalid().len(), char::len_utf8);
                encode_line(
                    &mut self.text,
                    previous.time,
                    record.direction,
                    &bytes[..start],
                )?;
            }
        }
        if start < end {
            encode_line(
                &mut self.text,
                record.time,
                record.direction,
                &bytes[start..end],
            )?;
        }
        if end != bytes.len() {
            *tail = Some(CaptureRecord {
                direction: record.direction,
                time: previous
                    .filter(|_| end == 0)
                    .map_or(record.time, |previous| previous.time),
                bytes: bytes[end..].to_vec(),
            });
        }
        Ok(())
    }

    fn flush_text_tails(
        &mut self,
        now: Instant,
        probe: &mut impl FnMut(&Path) -> io::Result<u64>,
        complete: bool,
    ) -> io::Result<()> {
        let mut tails = std::mem::take(&mut self.text_tails);
        tails.sort_by_key(|tail| tail.as_ref().map(|record| record.time));
        for record in tails.into_iter().flatten() {
            self.text.clear();
            encode_line(&mut self.text, record.time, record.direction, &record.bytes)?;
            let incoming = self.text.len() as u64;
            if self.needs_rotation(now, record.direction.file(), 0, incoming) {
                self.rotate(now, complete)?;
            }
            self.check_space(incoming, now, probe)?;
            Self::write_file(
                &mut self.files[2],
                self.directory,
                self.segment,
                2,
                &self.text,
            )?;
        }
        Ok(())
    }

    fn maintain(
        &mut self,
        now: Instant,
        probe: &mut impl FnMut(&Path) -> io::Result<u64>,
    ) -> io::Result<()> {
        if self.files.iter().all(Option::is_none) {
            return Ok(());
        }
        self.check_space(0, now, probe)?;
        if now.duration_since(self.started) >= self.limits.segment_age {
            return self.rotate(now, true);
        }
        for file in self.files.iter_mut().flatten() {
            file.output.flush()?;
        }
        Ok(())
    }

    fn needs_rotation(
        &self,
        now: Instant,
        raw_file: usize,
        raw_length: u64,
        text_length: u64,
    ) -> bool {
        self.files.iter().any(Option::is_some)
            && (now.duration_since(self.started) >= self.limits.segment_age
                || self.file_length(raw_file) + raw_length > self.limits.segment_bytes
                || self.file_length(2) + text_length > self.limits.segment_bytes)
    }

    fn rotate(&mut self, now: Instant, complete: bool) -> io::Result<()> {
        self.finish_segment(complete)?;
        self.segment += 1;
        self.started = now;
        Ok(())
    }

    fn file_length(&self, index: usize) -> u64 {
        self.files[index].as_ref().map_or(0, |file| file.length)
    }

    fn check_space(
        &mut self,
        incoming: u64,
        now: Instant,
        probe: &mut impl FnMut(&Path) -> io::Result<u64>,
    ) -> io::Result<()> {
        let free = probe(self.directory)
            .map_err(|err| io::Error::new(err.kind(), format!("无法检查磁盘可用空间：{err}")))?;
        if free < self.limits.disk_reserve.saturating_add(incoming) {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "磁盘可用空间不足",
            ));
        }
        self.checked = now;
        self.bytes_since_check = 0;
        Ok(())
    }

    fn write_file(
        file: &mut Option<CaptureFile>,
        directory: &Path,
        segment: u64,
        index: usize,
        bytes: &[u8],
    ) -> io::Result<()> {
        if file.is_none() {
            let suffix = ["-rx.bin", "-tx.bin", ".log"][index];
            let name = format!("{segment:06}{suffix}");
            let temporary = directory.join(format!("{name}.partial"));
            let output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            *file = Some(CaptureFile {
                destination: directory.join(name),
                temporary,
                output: BufWriter::with_capacity(FILE_BUFFER, output),
                length: 0,
            });
        }
        let file = file.as_mut().expect("capture file is open");
        file.output.write_all(bytes)?;
        file.length += bytes.len() as u64;
        Ok(())
    }

    fn finish_segment(&mut self, complete: bool) -> io::Result<()> {
        // Close every stream even if one fails. A failed file keeps its .partial suffix.
        let mut result = Ok(());
        for file in std::mem::take(&mut self.files).into_iter().flatten() {
            if let Err(err) = file.finish(complete) {
                if result.is_ok() {
                    result = Err(err);
                }
            }
        }
        result
    }
}

struct CaptureFile {
    destination: PathBuf,
    temporary: PathBuf,
    output: BufWriter<File>,
    length: u64,
}

impl CaptureFile {
    fn finish(mut self, complete: bool) -> io::Result<()> {
        self.output.flush()?;
        self.output.get_ref().sync_all()?;
        drop(self.output);
        if complete {
            fs::rename(self.temporary, self.destination)?;
        }
        Ok(())
    }
}

fn encode_line(
    output: &mut Vec<u8>,
    time: DateTime<Local>,
    direction: CaptureDirection,
    bytes: &[u8],
) -> io::Result<()> {
    write!(
        output,
        "[{}] {} ",
        time.format("%Y-%m-%d %H:%M:%S%.3f"),
        direction.text()
    )?;
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            match ch {
                '\\' => output.extend_from_slice(b"\\\\"),
                '\r' => output.extend_from_slice(b"\\r"),
                '\n' => output.extend_from_slice(b"\\n"),
                '\t' => output.extend_from_slice(b"\\t"),
                ch if ch.is_control()
                    || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') =>
                {
                    let mut bytes = [0; 4];
                    escape_hex(output, ch.encode_utf8(&mut bytes).as_bytes());
                }
                ch => {
                    let mut bytes = [0; 4];
                    output.extend_from_slice(ch.encode_utf8(&mut bytes).as_bytes());
                }
            }
        }
        escape_hex(output, chunk.invalid());
    }
    output.push(b'\n');
    Ok(())
}

fn escape_hex(output: &mut Vec<u8>, bytes: &[u8]) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in bytes {
        output.extend_from_slice(&[
            b'\\',
            b'x',
            DIGITS[(byte >> 4) as usize],
            DIGITS[(byte & 15) as usize],
        ]);
    }
}

#[cfg(windows)]
fn available_space(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let name: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0;
    // The name is null-terminated and the only non-null output points to a live u64.
    if unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(unix)]
fn available_space(path: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs fills the supplied structure when it succeeds.
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    Ok((u128::from(info.f_bavail) * u128::from(info.f_frsize)).min(u128::from(u64::MAX)) as u64)
}

#[cfg(not(any(windows, unix)))]
fn available_space(_: &Path) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "当前平台无法检查磁盘可用空间",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let base = crate::core::program_directory()
                .unwrap()
                .join("test-data")
                .join("captures");
            Self(new_session_dir(&base, "TEST").unwrap())
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn packet(direction: CaptureDirection, bytes: &[u8]) -> CaptureRecord {
        CaptureRecord {
            direction,
            time: Local::now(),
            bytes: bytes.to_vec(),
        }
    }

    fn unrestricted(_: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }

    fn limits(segment_bytes: u64, segment_age: Duration) -> CaptureLimits {
        CaptureLimits {
            segment_bytes,
            segment_age,
            disk_reserve: 256,
        }
    }

    #[test]
    fn saves_both_directions_and_readable_log_independently() {
        let data = [0, 0xff, b'\r', b'\n', b'\\'];
        for (raw, readable) in [(true, false), (false, true), (true, true)] {
            let dir = TestDirectory::new();
            let now = Instant::now();
            let mut writer = CaptureWriter::new(
                &dir.0,
                CaptureModes { raw, readable },
                CaptureLimits::default(),
                now,
            );
            writer
                .write(&packet(CaptureDirection::Rx, &data), now, &mut unrestricted)
                .unwrap();
            writer
                .write(
                    &packet(CaptureDirection::Tx, "串口".as_bytes()),
                    now,
                    &mut unrestricted,
                )
                .unwrap();
            writer.finish_segment(true).unwrap();
            let rx = dir.0.join("000001-rx.bin");
            let tx = dir.0.join("000001-tx.bin");
            let log = dir.0.join("000001.log");
            assert_eq!(rx.exists(), raw);
            assert_eq!(tx.exists(), raw);
            assert_eq!(log.exists(), readable);
            if raw {
                assert_eq!(fs::read(rx).unwrap(), data);
                assert_eq!(fs::read(tx).unwrap(), "串口".as_bytes());
            }
            if readable {
                let text = fs::read_to_string(log).unwrap();
                let lines: Vec<_> = text.lines().collect();
                assert_eq!(lines.len(), 2);
                assert!(lines[0].ends_with(r"] RX \x00\xFF\r\n\\"));
                assert!(lines[1].ends_with("] TX 串口"));
                assert_eq!(&lines[0][20..21], ".");
                assert!(lines[0][21..24].bytes().all(|b| b.is_ascii_digit()));
            }
        }
    }

    #[test]
    fn rotates_on_size_and_on_idle_age_and_does_not_overwrite_previous_segments() {
        let dir = TestDirectory::new();
        let now = Instant::now();
        let age = Duration::from_secs(30 * 60);
        let mut writer = CaptureWriter::new(
            &dir.0,
            CaptureModes {
                raw: true,
                readable: false,
            },
            limits(8, age),
            now,
        );
        writer
            .write(
                &packet(CaptureDirection::Rx, b"12345678"),
                now,
                &mut unrestricted,
            )
            .unwrap();
        writer
            .write(
                &packet(CaptureDirection::Rx, b"abc"),
                now,
                &mut unrestricted,
            )
            .unwrap();
        assert_eq!(fs::read(dir.0.join("000001-rx.bin")).unwrap(), b"12345678");
        writer.maintain(now + age, &mut unrestricted).unwrap();
        assert_eq!(fs::read(dir.0.join("000002-rx.bin")).unwrap(), b"abc");
        writer
            .write(
                &packet(CaptureDirection::Tx, b"new"),
                now + age,
                &mut unrestricted,
            )
            .unwrap();
        writer.finish_segment(true).unwrap();
        assert_eq!(fs::read(dir.0.join("000003-tx.bin")).unwrap(), b"new");
        assert_eq!(fs::read(dir.0.join("000002-rx.bin")).unwrap(), b"abc");
    }

    #[test]
    fn at_32_mib_the_readable_file_can_rotate_with_only_25_mib_of_rx() {
        let now = Instant::now();
        let time = Local::now();
        let preferences = CapturePreferences {
            segment_size_mib: 32,
            ..CapturePreferences::default()
        };
        assert_eq!(CaptureLimits::from(&preferences).segment_bytes, 33_554_432);

        let mut payload = vec![b'x'; 1024];
        payload[768..].fill(b'\n');
        let rx = CaptureRecord {
            direction: CaptureDirection::Rx,
            time,
            bytes: payload,
        };
        let tx = CaptureRecord {
            direction: CaptureDirection::Tx,
            time,
            bytes: b"OK".to_vec(),
        };
        for raw in [false, true] {
            let dir = TestDirectory::new();
            let mut writer = CaptureWriter::new(
                &dir.0,
                CaptureModes {
                    raw,
                    readable: true,
                },
                CaptureLimits::from(&preferences),
                now,
            );
            writer.write(&tx, now, &mut unrestricted).unwrap();
            for _ in 0..25_614 {
                writer.write(&rx, now, &mut unrestricted).unwrap();
            }
            assert_eq!(writer.segment, 1);
            assert_eq!(writer.file_length(2), 33_554_372);

            writer.write(&rx, now, &mut unrestricted).unwrap();
            assert_eq!(writer.segment, 2);
            writer.write(&tx, now, &mut unrestricted).unwrap();
            writer.finish_segment(true).unwrap();

            let length = |name: &str| fs::metadata(dir.0.join(name)).unwrap().len();
            assert_eq!(length("000001.log"), 33_554_372);
            assert_eq!(length("000002.log"), 1_342);
            if raw {
                assert_eq!(length("000001-rx.bin"), 26_228_736);
                assert_eq!(length("000001-tx.bin"), 2);
                assert_eq!(length("000002-rx.bin"), 1024);
                assert_eq!(length("000002-tx.bin"), 2);
            } else {
                assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
            }
        }
    }

    #[test]
    fn binary_only_allows_exactly_32_mib_per_direction() {
        let dir = TestDirectory::new();
        let now = Instant::now();
        let mut writer = CaptureWriter::new(
            &dir.0,
            CaptureModes {
                raw: true,
                readable: false,
            },
            CaptureLimits::from(&CapturePreferences {
                segment_size_mib: 32,
                ..CapturePreferences::default()
            }),
            now,
        );
        let rx = packet(CaptureDirection::Rx, &[0xff; CHUNK_BYTES]);
        let tx = packet(CaptureDirection::Tx, b"OK");
        writer.write(&tx, now, &mut unrestricted).unwrap();
        for _ in 0..2048 {
            writer.write(&rx, now, &mut unrestricted).unwrap();
        }
        assert_eq!(writer.segment, 1);
        assert_eq!(writer.file_length(0), 33_554_432);

        writer.write(&tx, now, &mut unrestricted).unwrap();
        assert_eq!(writer.segment, 1);
        writer.write(&rx, now, &mut unrestricted).unwrap();
        assert_eq!(writer.segment, 2);
        writer.finish_segment(true).unwrap();

        let length = |name: &str| fs::metadata(dir.0.join(name)).unwrap().len();
        assert_eq!(length("000001-rx.bin"), 33_554_432);
        assert_eq!(length("000001-tx.bin"), 4);
        assert_eq!(length("000002-rx.bin"), CHUNK_BYTES as u64);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    }

    #[test]
    fn closing_text_tails_respects_age_from_the_first_write() {
        let now = Instant::now();
        let age = Duration::from_secs(60);
        for (elapsed, final_segment) in [(age - Duration::from_millis(1), 1), (age, 2)] {
            let dir = TestDirectory::new();
            let mut writer = CaptureWriter::new(
                &dir.0,
                CaptureModes {
                    raw: true,
                    readable: true,
                },
                limits(32 * 1024 * 1024, age),
                now,
            );
            let start = now + age;
            writer
                .write(
                    &packet(CaptureDirection::Rx, b"A\xf0"),
                    start,
                    &mut unrestricted,
                )
                .unwrap();
            writer
                .flush_text_tails(start + elapsed, &mut unrestricted, true)
                .unwrap();
            assert_eq!(writer.segment, final_segment);
            writer.finish_segment(true).unwrap();

            assert_eq!(fs::read(dir.0.join("000001-rx.bin")).unwrap(), b"A\xf0");
            let log = fs::read_to_string(dir.0.join(format!("{final_segment:06}.log"))).unwrap();
            assert!(log.ends_with(" RX \\xF0\n"));
            assert_eq!(log.contains(" RX A\n"), final_segment == 1);
            assert!(!dir.0.join("000002-rx.bin").exists());
        }
    }

    #[test]
    fn age_rotation_keeps_the_session_directory_and_reconnect_restarts_numbering() {
        let base = TestDirectory::new();
        let now = Instant::now();
        let age = Duration::from_secs(60);
        let modes = CaptureModes {
            raw: true,
            readable: true,
        };
        let first = new_session_dir(&base.0, "COM5").unwrap();
        let mut writer = CaptureWriter::new(&first, modes, limits(1024, age), now);
        let rx = packet(CaptureDirection::Rx, b"rx");
        let tx = packet(CaptureDirection::Tx, b"tx");
        writer.write(&rx, now, &mut unrestricted).unwrap();
        writer.write(&tx, now, &mut unrestricted).unwrap();
        writer.maintain(now + age, &mut unrestricted).unwrap();
        assert_eq!(fs::read_dir(&first).unwrap().count(), 3);
        assert!(first.join("000001-rx.bin").is_file());
        assert!(first.join("000001-tx.bin").is_file());
        assert!(first.join("000001.log").is_file());
        writer.write(&rx, now + age, &mut unrestricted).unwrap();
        writer.finish_segment(true).unwrap();
        assert!(first.join("000002-rx.bin").is_file());
        assert!(first.join("000002.log").is_file());
        assert!(!first.join("000002-tx.bin").exists());

        let second = new_session_dir(&base.0, "COM5").unwrap();
        assert_ne!(first, second);
        let mut writer = CaptureWriter::new(&second, modes, limits(1024, age), now + age);
        writer.write(&rx, now + age, &mut unrestricted).unwrap();
        writer.finish_segment(true).unwrap();
        assert!(second.join("000001-rx.bin").is_file());
        assert!(second.join("000001.log").is_file());
        assert!(!second.join("000002-rx.bin").exists());
    }

    #[test]
    fn low_space_and_io_errors_fail_without_replacing_existing_files() {
        let dir = TestDirectory::new();
        let now = Instant::now();
        let mut writer = CaptureWriter::new(
            &dir.0,
            CaptureModes {
                raw: true,
                readable: true,
            },
            CaptureLimits::default(),
            now,
        );
        let record = packet(CaptureDirection::Rx, b"bytes");
        let free = writer
            .write(&record, now, &mut |_| Ok(FREE_RESERVE))
            .unwrap_err();
        assert_eq!(free.kind(), io::ErrorKind::StorageFull);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
        let pending = dir.0.join("000001-rx.bin.partial");
        fs::write(&pending, b"existing").unwrap();
        let failure = writer.write(&record, now, &mut unrestricted).unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(pending).unwrap(), b"existing");
        assert!(!dir.0.join("000001.log").exists());
    }

    #[test]
    fn queue_full_notifies_once_and_retains_already_queued_data() {
        let (sender, records) = flume::bounded(1);
        let (_complete, completion) = flume::bounded(0);
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let reported = Arc::clone(&warnings);
        let mut session = CaptureSession {
            sender: Some(sender),
            batch: Vec::new(),
            batch_bytes: 0,
            batch_since: None,
            completion,
            worker: None,
            notice: Arc::new(Notice {
                notified: AtomicBool::new(false),
                interrupted: AtomicBool::new(false),
                callback: Box::new(move |text| reported.lock().unwrap().push(text)),
            }),
        };
        session.record(CaptureDirection::Rx, Local::now(), b"already queued");
        session.flush_batch();
        session.record(CaptureDirection::Rx, Local::now(), b"not saved");
        session.flush_batch();
        session.record(CaptureDirection::Tx, Local::now(), b"not sent to queue");
        assert!(session.notice.interrupted.load(Ordering::Acquire));
        assert_eq!(warnings.lock().unwrap().len(), 1);
        let dir = TestDirectory::new();
        run_capture(
            &dir.0,
            CaptureModes {
                raw: true,
                readable: false,
            },
            CaptureLimits::default(),
            &records,
            &session.notice,
            &mut unrestricted,
        )
        .unwrap();
        assert_eq!(
            fs::read(dir.0.join("000001-rx.bin.partial")).unwrap(),
            b"already queued"
        );
        assert!(!dir.0.join("000001-rx.bin").exists());
    }

    #[test]
    fn capture_decodes_split_utf8_per_direction_and_keeps_raw_bytes() {
        let dir = TestDirectory::new();
        let (sender, records) = flume::bounded(4);
        for (direction, bytes) in [
            (CaptureDirection::Rx, &[0xe4, 0xb8][..]),
            (CaptureDirection::Tx, b"OK"),
            (CaptureDirection::Rx, &[0xad, 0xf0]),
        ] {
            sender.try_send(vec![packet(direction, bytes)]).unwrap();
        }
        drop(sender);
        let notice = Notice {
            notified: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
            callback: Box::new(|message| panic!("{message}")),
        };
        run_capture(
            &dir.0,
            CaptureModes {
                raw: true,
                readable: true,
            },
            CaptureLimits::default(),
            &records,
            &notice,
            &mut unrestricted,
        )
        .unwrap();
        let log = fs::read_to_string(dir.0.join("000001.log")).unwrap();
        assert!(log.contains(" TX OK\n"));
        assert!(log.contains(" RX 中\n"));
        assert!(log.ends_with(" RX \\xF0\n"));
        assert_eq!(
            fs::read(dir.0.join("000001-rx.bin")).unwrap(),
            [0xe4, 0xb8, 0xad, 0xf0]
        );
    }

    #[test]
    fn readable_capture_preserves_escaped_content_across_every_read_boundary() {
        let dir = TestDirectory::new();
        let now = Instant::now();
        let time = Local::now();
        let input = [
            "开头😀\r\n\r\n\\结尾\r".as_bytes(),
            &[0xff, 0xe6, 0xb8, b'!', 0xf0, 0x9f],
        ]
        .concat();
        let expected = r"开头😀\r\n\r\n\\结尾\r\xFF\xE6\xB8!\xF0\x9F";
        for split in 0..=input.len() {
            let mut writer = CaptureWriter::new(
                &dir.0,
                CaptureModes {
                    raw: true,
                    readable: true,
                },
                CaptureLimits::default(),
                now,
            );
            writer.segment = split as u64 + 1;
            for (direction, bytes) in [
                (CaptureDirection::Rx, &input[..split]),
                (CaptureDirection::Tx, b"\r\n"),
                (CaptureDirection::Rx, &input[split..]),
            ] {
                if !bytes.is_empty() {
                    writer
                        .write(
                            &CaptureRecord {
                                direction,
                                time,
                                bytes: bytes.to_vec(),
                            },
                            now,
                            &mut unrestricted,
                        )
                        .unwrap();
                }
            }
            writer
                .flush_text_tails(now, &mut unrestricted, true)
                .unwrap();
            writer.finish_segment(true).unwrap();
            let segment = writer.segment;
            let text = fs::read_to_string(dir.0.join(format!("{segment:06}.log"))).unwrap();
            let decoded: String = text
                .lines()
                .filter_map(|line| line.split_once("] RX ").map(|(_, body)| body))
                .collect();
            assert_eq!(decoded, expected, "split at {split}");
            assert!(text.contains("] TX \\r\\n\n"));
            assert_eq!(
                fs::read(dir.0.join(format!("{segment:06}-rx.bin"))).unwrap(),
                input
            );
            assert_eq!(
                fs::read(dir.0.join(format!("{segment:06}-tx.bin"))).unwrap(),
                b"\r\n"
            );
        }
    }

    #[test]
    fn completing_a_utf8_character_does_not_change_the_timestamp_of_following_bytes() {
        let dir = TestDirectory::new();
        let now = Instant::now();
        let mut writer = CaptureWriter::new(
            &dir.0,
            CaptureModes {
                raw: false,
                readable: true,
            },
            CaptureLimits::default(),
            now,
        );
        let first = Local::now();
        let second = first + chrono::TimeDelta::seconds(1);
        let third = second + chrono::TimeDelta::seconds(1);
        for (direction, time, bytes) in [
            (CaptureDirection::Rx, first, &[0xe4, 0xb8][..]),
            (CaptureDirection::Tx, second, b"interleaved"),
            (CaptureDirection::Rx, third, &[0xad, b'x', b'\r', b'\n']),
        ] {
            writer
                .write(
                    &CaptureRecord {
                        direction,
                        time,
                        bytes: bytes.to_vec(),
                    },
                    now,
                    &mut unrestricted,
                )
                .unwrap();
        }
        writer.finish_segment(true).unwrap();
        let text = fs::read_to_string(dir.0.join("000001.log")).unwrap();
        let format = "%Y-%m-%d %H:%M:%S%.3f";
        assert_eq!(
            text,
            format!(
                "[{}] TX interleaved\n[{}] RX 中\n[{}] RX x\\r\\n\n",
                second.format(format),
                first.format(format),
                third.format(format)
            )
        );
    }

    #[test]
    fn worker_drains_the_queue_on_disconnect() {
        let dir = TestDirectory::new();
        let (sender, records) = flume::bounded(2);
        let notice = Notice {
            notified: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
            callback: Box::new(|message| panic!("{message}")),
        };
        sender
            .try_send(vec![packet(CaptureDirection::Rx, b"first")])
            .unwrap();
        sender
            .try_send(vec![packet(CaptureDirection::Rx, b"second")])
            .unwrap();
        drop(sender);
        run_capture(
            &dir.0,
            CaptureModes {
                raw: true,
                readable: false,
            },
            CaptureLimits::default(),
            &records,
            &notice,
            &mut unrestricted,
        )
        .unwrap();
        assert_eq!(
            fs::read(dir.0.join("000001-rx.bin")).unwrap(),
            b"firstsecond"
        );
    }
}
