use crate::core::capture::{CaptureDirection, CaptureSession};
use crate::core::config::CapturePreferences;
use crate::core::events::AppEvent;
use chrono::{DateTime, Local};
use eframe::egui;
use flume::{Receiver, Sender};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(super) const COMMAND_QUEUE_CAPACITY: usize = 100;
pub(super) const DISPLAY_QUEUE_CAPACITY: usize = 100;

pub(super) enum BackgroundCommand {
    Send { bytes: Vec<u8>, editor: bool },
    StartTimed(TimedSend),
}

pub(super) enum BackgroundEvent {
    Opened(String),
    Closed(Option<String>),
    Data {
        direction: CaptureDirection,
        time: DateTime<Local>,
        bytes: Vec<u8>,
    },
    DisplayGap {
        rx_bytes: u64,
        tx_bytes: u64,
    },
    EditorDrained,
    TimedFinished {
        sent: u64,
        stopped: bool,
    },
}

#[derive(Default)]
pub(super) struct TimedProgress {
    pub(super) stop_requested: AtomicBool,
    pub(super) sent: AtomicU64,
}

pub(super) struct TimedSend {
    bytes: Arc<Vec<u8>>,
    interval: Duration,
    count: u32,
    progress: Arc<TimedProgress>,
    next: Instant,
}

impl TimedSend {
    pub(super) fn new(
        bytes: Vec<u8>,
        interval: Duration,
        count: u32,
        progress: Arc<TimedProgress>,
    ) -> Self {
        Self {
            bytes: Arc::new(bytes),
            interval,
            count,
            progress,
            next: Instant::now() + interval,
        }
    }

    fn outcome(&self) -> Option<BackgroundEvent> {
        let stopped = self.stop_requested();
        let sent = self.progress.sent.load(Ordering::Relaxed);
        (stopped || (self.count != 0 && sent >= u64::from(self.count)))
            .then_some(BackgroundEvent::TimedFinished { sent, stopped })
    }

    fn stop_requested(&self) -> bool {
        self.progress.stop_requested.load(Ordering::Relaxed)
    }

    fn drained(&mut self) {
        self.progress.sent.fetch_add(1, Ordering::Relaxed);
        // Keep one write in flight and leave a full interval after it drains.
        self.next = Instant::now() + self.interval;
    }
}

#[derive(Default)]
struct EventQueue {
    events: VecDeque<BackgroundEvent>,
    data_events: usize,
    connected: bool,
}

#[derive(Default)]
pub(super) struct EventReceiver(Arc<Mutex<EventQueue>>);

impl EventReceiver {
    pub(super) fn take(&self) -> (VecDeque<BackgroundEvent>, bool) {
        let mut queue = self.0.lock().unwrap_or_else(|err| err.into_inner());
        queue.data_events = 0;
        (std::mem::take(&mut queue.events), queue.connected)
    }
}

pub(super) struct EventSender {
    queue: Weak<Mutex<EventQueue>>,
    ctx: egui::Context,
}

pub(super) fn event_channel(ctx: egui::Context) -> (EventSender, EventReceiver) {
    let queue = Arc::new(Mutex::new(EventQueue {
        connected: true,
        ..EventQueue::default()
    }));
    let sender = EventSender {
        queue: Arc::downgrade(&queue),
        ctx,
    };
    (sender, EventReceiver(queue))
}

impl EventSender {
    fn update(&self, update: impl FnOnce(&mut EventQueue)) -> bool {
        let Some(queue) = self.queue.upgrade() else {
            return false;
        };
        let repaint = {
            let mut queue = queue.lock().unwrap_or_else(|err| err.into_inner());
            let was_empty = queue.events.is_empty();
            update(&mut queue);
            was_empty
        };
        if repaint {
            self.ctx.request_repaint();
        }
        true
    }

    pub(super) fn control(&self, event: BackgroundEvent) -> bool {
        // The UI consumes each editor or timed completion before starting another
        // of its kind. Control events stay ordered with data and use no display slot.
        debug_assert!(matches!(
            event,
            BackgroundEvent::Opened(_)
                | BackgroundEvent::Closed(_)
                | BackgroundEvent::EditorDrained
                | BackgroundEvent::TimedFinished { .. }
        ));
        self.update(|queue| queue.events.push_back(event))
    }

    pub(super) fn data(
        &self,
        direction: CaptureDirection,
        time: DateTime<Local>,
        bytes: &[u8],
    ) -> bool {
        self.update(|queue| {
            if queue.data_events < DISPLAY_QUEUE_CAPACITY {
                queue.events.push_back(BackgroundEvent::Data {
                    direction,
                    time,
                    bytes: bytes.to_vec(),
                });
                queue.data_events += 1;
                return;
            }

            // A completion event can split a saturated batch into separate gaps.
            // Taking this batch frees the display slots again.
            if !matches!(
                queue.events.back(),
                Some(BackgroundEvent::DisplayGap { .. })
            ) {
                queue.events.push_back(BackgroundEvent::DisplayGap {
                    rx_bytes: 0,
                    tx_bytes: 0,
                });
            }
            if let Some(BackgroundEvent::DisplayGap { rx_bytes, tx_bytes }) =
                queue.events.back_mut()
            {
                match direction {
                    CaptureDirection::Rx => *rx_bytes += bytes.len() as u64,
                    CaptureDirection::Tx => *tx_bytes += bytes.len() as u64,
                }
            }
        })
    }
}

impl Drop for EventSender {
    fn drop(&mut self) {
        if let Some(queue) = self.queue.upgrade() {
            queue
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .connected = false;
            self.ctx.request_repaint();
        }
    }
}

pub(super) struct PortSettings {
    pub(super) name: String,
    pub(super) baud_rate: u32,
    pub(super) data_bits: serialport::DataBits,
    pub(super) parity: serialport::Parity,
    pub(super) stop_bits: serialport::StopBits,
}

pub(super) struct SerialWorker {
    pub(super) capture_active: Arc<AtomicBool>,
    pub(super) close_requested: Arc<AtomicBool>,
    pub(super) commands: Sender<BackgroundCommand>,
    pub(super) events: EventReceiver,
    pub(super) thread: JoinHandle<()>,
}

impl SerialWorker {
    pub(super) fn spawn(
        settings: PortSettings,
        preferences: &CapturePreferences,
        app_events: &Sender<AppEvent>,
        ctx: egui::Context,
    ) -> io::Result<Self> {
        let timeout_ms = (12_000u64.div_ceil(u64::from(settings.baud_rate)) + 20).clamp(50, 250);
        let write_chunk = (settings.baud_rate / 500).clamp(1, 512) as usize;
        let builder = serialport::new(&settings.name, settings.baud_rate)
            .data_bits(settings.data_bits)
            .parity(settings.parity)
            .stop_bits(settings.stop_bits)
            .timeout(Duration::from_millis(timeout_ms));
        let (commands, worker_commands) = flume::bounded(COMMAND_QUEUE_CAPACITY);
        let (worker_events, events) = event_channel(ctx);
        let capture_active = Arc::new(AtomicBool::new(false));
        let close_requested = Arc::new(AtomicBool::new(false));
        let worker_close = Arc::clone(&close_requested);
        let capture = preferences.enabled().then(|| SerialCapture {
            preferences: preferences.clone(),
            active: Arc::clone(&capture_active),
            app_events: app_events.clone(),
        });
        let thread = std::thread::Builder::new()
            .name("comet-serial".to_owned())
            .spawn(move || {
                serve_port(
                    builder.open(),
                    settings.name,
                    worker_commands,
                    worker_events,
                    capture.as_ref(),
                    &worker_close,
                    write_chunk,
                );
            })?;

        Ok(Self {
            capture_active,
            close_requested,
            commands,
            events,
            thread,
        })
    }
}

pub(super) fn wait_for_workers(workers: &mut Vec<JoinHandle<()>>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        workers.retain(|worker| !worker.is_finished());
        if workers.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            tracing::warn!("等待串口关闭或自动保存排空超时");
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct SerialCapture {
    preferences: CapturePreferences,
    active: Arc<AtomicBool>,
    app_events: Sender<AppEvent>,
}

impl SerialCapture {
    fn start(&self, port: &str, ctx: &egui::Context) -> Option<CaptureSession> {
        self.active.store(true, Ordering::Relaxed);
        let active = self.active.clone();
        let app_events = self.app_events.clone();
        let ctx = ctx.clone();
        let capture = CaptureSession::start(&self.preferences, port, move |error| {
            active.store(false, Ordering::Relaxed);
            tracing::warn!("{error}");
            let _ = app_events.try_send(AppEvent::ToastRequest {
                text: error,
                is_error: true,
            });
            ctx.request_repaint();
        });
        if capture.is_none() {
            self.active.store(false, Ordering::Relaxed);
        }
        capture
    }
}

trait SerialIo: Read + Write {
    fn input_ready(&self) -> io::Result<usize>;
    fn output_queued(&self) -> io::Result<u32>;
}

impl SerialIo for Box<dyn serialport::SerialPort> {
    fn input_ready(&self) -> io::Result<usize> {
        self.bytes_to_read()
            .map(|bytes| bytes as usize)
            .map_err(Into::into)
    }

    fn output_queued(&self) -> io::Result<u32> {
        self.bytes_to_write().map_err(Into::into)
    }
}

struct PendingWrite {
    bytes: Arc<Vec<u8>>,
    offset: usize,
    drain: Option<DrainTarget>,
    progress: Instant,
}

impl PendingWrite {
    fn new(bytes: Arc<Vec<u8>>, drain: Option<DrainTarget>) -> Self {
        Self {
            bytes,
            offset: 0,
            drain,
            progress: Instant::now(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrainTarget {
    Editor,
    Timed,
}

fn record_transfer(
    events: &EventSender,
    capture: &mut Option<CaptureSession>,
    direction: CaptureDirection,
    bytes: &[u8],
) -> bool {
    let time = Local::now();
    if let Some(capture) = capture {
        capture.record(direction, time, bytes);
    }
    events.data(direction, time, bytes)
}

fn read_available(
    port: &mut impl SerialIo,
    buffer: &mut [u8],
    events: &EventSender,
    capture: &mut Option<CaptureSession>,
) -> io::Result<bool> {
    let available = port.input_ready()?.min(buffer.len());
    if available == 0 {
        return Ok(false);
    }
    match port.read(&mut buffer[..available]) {
        Ok(0) => Ok(false),
        Ok(count) => {
            if !record_transfer(events, capture, CaptureDirection::Rx, &buffer[..count]) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(true)
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn communicate(
    port: &mut impl SerialIo,
    commands: &Receiver<BackgroundCommand>,
    events: &EventSender,
    capture: &mut Option<CaptureSession>,
    close_requested: &AtomicBool,
    write_chunk: usize,
) -> Option<String> {
    const POLL_INTERVAL: Duration = Duration::from_millis(2);
    const CLOSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
    const OUTPUT_STALL_TIMEOUT: Duration = Duration::from_secs(1);

    let output_window = (write_chunk * 2) as u32;
    let mut buffer = [0; 1024];
    let mut pending: Option<PendingWrite> = None;
    let mut awaiting_drain: Option<(DrainTarget, Instant)> = None;
    let mut timed: Option<TimedSend> = None;
    let mut closing = None;
    let mut cancellation = None;
    loop {
        if closing.is_none()
            && (close_requested.load(Ordering::Relaxed) || commands.is_disconnected())
        {
            let interrupted = pending
                .take()
                .map(|write| format!("当前发送已接受 {}/{} 字节", write.offset, write.bytes.len()));
            let queued = commands.len();
            cancellation = match (interrupted, queued) {
                (None, 0) => None,
                (None, _) => Some(format!("已取消队列中尚未发送的 {queued} 条数据")),
                (Some(interrupted), 0) => Some(format!("发送已取消，{interrupted}")),
                (Some(interrupted), _) => Some(format!(
                    "发送已取消，{interrupted}，队列中还有 {queued} 条未发送"
                )),
            };
            closing = Some(Instant::now());
        }

        let read = match read_available(port, &mut buffer, events, capture) {
            Ok(read) => read,
            Err(error) => return Some(format!("读取错误: {error}")),
        };

        if let Some(closing) = closing {
            match port.output_queued() {
                Ok(0) => {
                    if matches!(awaiting_drain, Some((DrainTarget::Editor, _))) {
                        events.control(BackgroundEvent::EditorDrained);
                    }
                    return cancellation;
                }
                Ok(queued) if closing.elapsed() >= CLOSE_DRAIN_TIMEOUT => {
                    return Some(match cancellation {
                        Some(cancelled) => format!("{cancelled}，串口还有 {queued} 字节未排空"),
                        None => format!("串口关闭时还有 {queued} 字节未排空"),
                    });
                }
                Ok(_) => {}
                Err(error) => return Some(format!("关闭串口时无法确认输出队列: {error}")),
            }
            if !read {
                std::thread::sleep(POLL_INTERVAL);
            }
            continue;
        }

        if let Some((target, accepted_at)) = awaiting_drain {
            match port.output_queued() {
                Ok(0) => {
                    match target {
                        DrainTarget::Editor => {
                            if !events.control(BackgroundEvent::EditorDrained) {
                                return None;
                            }
                        }
                        DrainTarget::Timed => {
                            if let Some(plan) = timed.as_mut() {
                                plan.drained();
                            }
                        }
                    }
                    awaiting_drain = None;
                }
                Ok(queued) if accepted_at.elapsed() >= OUTPUT_STALL_TIMEOUT => {
                    return Some(format!("发送超时，串口还有 {queued} 字节未排空"));
                }
                Ok(_) => {
                    if !read {
                        std::thread::sleep(POLL_INTERVAL);
                    }
                    continue;
                }
                Err(error) => return Some(format!("无法确认串口发送完成: {error}")),
            }
        }

        if pending.is_none() {
            if let Some(outcome) = timed.as_ref().and_then(TimedSend::outcome) {
                timed = None;
                if !events.control(outcome) {
                    return None;
                }
            }
            match commands.try_recv() {
                Ok(BackgroundCommand::Send { bytes, editor }) => {
                    pending = Some(PendingWrite::new(
                        Arc::new(bytes),
                        editor.then_some(DrainTarget::Editor),
                    ));
                }
                Ok(BackgroundCommand::StartTimed(plan)) => timed = Some(plan),
                Err(_) => {
                    if let Some(plan) = timed
                        .as_ref()
                        .filter(|plan| Instant::now() >= plan.next && !plan.stop_requested())
                    {
                        pending = Some(PendingWrite::new(
                            Arc::clone(&plan.bytes),
                            Some(DrainTarget::Timed),
                        ));
                    }
                }
            }
        }
        if pending
            .as_ref()
            .is_some_and(|write| write.drain == Some(DrainTarget::Timed) && write.offset == 0)
            && timed.as_ref().is_some_and(TimedSend::stop_requested)
        {
            pending = None;
            continue;
        }
        if let Some(write) = pending.as_mut() {
            let queued = match port.output_queued() {
                Ok(queued) => queued,
                Err(error) => return Some(format!("无法查询串口输出队列: {error}")),
            };
            if queued < output_window {
                let size = write_chunk.min((output_window - queued) as usize);
                let end = (write.offset + size).min(write.bytes.len());
                let bytes = &write.bytes[write.offset..end];
                let count = match port.write(bytes) {
                    Ok(0) => Err(io::ErrorKind::WriteZero.into()),
                    Ok(count) => Ok(count),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => Err(error),
                };
                let count = match count {
                    Ok(count) => count,
                    Err(error) => {
                        return Some(format!(
                            "写入错误（串口已接受 {}/{} 字节）: {error}",
                            write.offset,
                            write.bytes.len()
                        ));
                    }
                };
                let bytes = &bytes[..count];
                write.offset += count;
                write.progress = Instant::now();
                let finished = write.offset == write.bytes.len();
                if !record_transfer(events, capture, CaptureDirection::Tx, bytes) {
                    return None;
                }
                if finished {
                    awaiting_drain = write.drain.map(|target| (target, write.progress));
                    pending = None;
                }
                continue;
            }
            if write.progress.elapsed() >= OUTPUT_STALL_TIMEOUT {
                return Some(format!(
                    "发送超时（串口已接受 {}/{} 字节）",
                    write.offset,
                    write.bytes.len()
                ));
            }
        }
        if !read {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

fn serve_port(
    port: Result<impl SerialIo, serialport::Error>,
    port_name: String,
    commands: Receiver<BackgroundCommand>,
    events: EventSender,
    capture_config: Option<&SerialCapture>,
    close_requested: &AtomicBool,
    write_chunk: usize,
) {
    let mut capture = None;
    let error = match port {
        Ok(mut port) => {
            if let Some(config) = capture_config {
                capture = config.start(&port_name, &events.ctx);
            }
            if events.control(BackgroundEvent::Opened(port_name)) {
                communicate(
                    &mut port,
                    &commands,
                    &events,
                    &mut capture,
                    close_requested,
                    write_chunk,
                )
            } else {
                None
            }
        }
        Err(err) => Some(format!("无法打开串口 {port_name}: {err}")),
    };
    drop(commands);
    if let Some(config) = capture_config {
        config.active.store(false, Ordering::Relaxed);
    }
    events.control(BackgroundEvent::Closed(error));
    if let Some(capture) = capture {
        capture.finish();
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturated_batch_keeps_control_events_between_display_gaps() {
        let (events, receiver) = event_channel(egui::Context::default());
        let now = Local::now();
        assert!(events.control(BackgroundEvent::Opened("test".to_owned())));
        for _ in 0..DISPLAY_QUEUE_CAPACITY {
            assert!(events.data(CaptureDirection::Rx, now, b"retained"));
        }
        assert!(events.data(CaptureDirection::Rx, now, b"absent"));
        assert!(events.control(BackgroundEvent::EditorDrained));
        for _ in 0..10_000 {
            assert!(events.data(CaptureDirection::Tx, now, b"another gap"));
        }
        assert!(events.control(BackgroundEvent::Closed(None)));
        drop(events);

        let (mut batch, connected) = receiver.take();
        assert!(!connected);
        assert_eq!(batch.len(), DISPLAY_QUEUE_CAPACITY + 5);
        assert!(matches!(
            batch.pop_front(),
            Some(BackgroundEvent::Opened(_))
        ));
        assert!(matches!(
            batch.pop_back(),
            Some(BackgroundEvent::Closed(None))
        ));
        assert!(matches!(
            batch.pop_back(),
            Some(BackgroundEvent::DisplayGap {
                rx_bytes: 0,
                tx_bytes: 110_000
            })
        ));
        assert!(matches!(
            batch.pop_back(),
            Some(BackgroundEvent::EditorDrained)
        ));
        assert!(matches!(
            batch.pop_back(),
            Some(BackgroundEvent::DisplayGap {
                rx_bytes: 6,
                tx_bytes: 0
            })
        ));
        assert!(batch
            .into_iter()
            .all(|event| matches!(event, BackgroundEvent::Data { .. })));
    }

    #[test]
    fn failed_writes_report_partial_bytes_then_close_after_dropping_port() {
        struct PartialPort<'a> {
            events: &'a EventReceiver,
            queued_on_drop: &'a std::cell::Cell<Option<usize>>,
            wrote: bool,
        }

        impl Read for PartialPort<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("写入失败后不得继续读取");
            }
        }

        impl Write for PartialPort<'_> {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                if self.wrote {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                self.wrote = true;
                Ok(2)
            }

            fn flush(&mut self) -> io::Result<()> {
                panic!("写入失败后不得刷新");
            }
        }

        impl SerialIo for PartialPort<'_> {
            fn input_ready(&self) -> io::Result<usize> {
                Ok(0)
            }

            fn output_queued(&self) -> io::Result<u32> {
                Ok(0)
            }
        }

        impl Drop for PartialPort<'_> {
            fn drop(&mut self) {
                let queue = self.events.0.lock().unwrap();
                self.queued_on_drop.set(Some(queue.events.len()));
            }
        }

        let queued_on_drop = std::cell::Cell::new(None);
        let (commands, command_rx) = flume::unbounded();
        commands
            .send(BackgroundCommand::Send {
                bytes: b"data".to_vec(),
                editor: true,
            })
            .unwrap();

        let (events, event_rx) = event_channel(egui::Context::default());
        serve_port(
            Ok(PartialPort {
                events: &event_rx,
                queued_on_drop: &queued_on_drop,
                wrote: false,
            }),
            String::from("COM-test"),
            command_rx,
            events,
            None,
            &AtomicBool::new(false),
            512,
        );

        assert_eq!(queued_on_drop.get(), Some(2));
        assert!(commands.is_disconnected());
        let (batch, connected) = event_rx.take();
        assert!(!connected);
        let mut events = batch.into_iter();
        assert!(matches!(events.next(), Some(BackgroundEvent::Opened(_))));
        assert!(matches!(
            events.next(),
            Some(BackgroundEvent::Data { direction: CaptureDirection::Tx, bytes, .. }) if bytes == b"da"
        ));
        assert!(matches!(
            events.next(),
            Some(BackgroundEvent::Closed(Some(error))) if error.contains("2/4")
        ));
        assert!(events.next().is_none());
    }

    #[test]
    fn saturated_display_leaves_loopback_capture_and_close_intact() {
        struct Loopback<'a> {
            buffer: Vec<u8>,
            read: usize,
            target: usize,
            close: &'a AtomicBool,
        }

        impl Read for Loopback<'_> {
            fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
                let count = output.len().min(self.buffer.len());
                output[..count].copy_from_slice(&self.buffer[..count]);
                self.buffer.drain(..count);
                self.read += count;
                if self.read == self.target {
                    self.close.store(true, Ordering::Relaxed);
                }
                Ok(count)
            }
        }

        impl Write for Loopback<'_> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                assert!(data.len() <= 512);
                assert!(self.buffer.is_empty());
                self.buffer.extend_from_slice(data);
                Ok(data.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                panic!("串口线程不可在发送后阻塞等待")
            }
        }

        impl SerialIo for Loopback<'_> {
            fn input_ready(&self) -> io::Result<usize> {
                Ok(self.buffer.len())
            }

            fn output_queued(&self) -> io::Result<u32> {
                Ok(0)
            }
        }

        let payload: Vec<u8> = (0..40_000).map(|value| (value % 251) as u8).collect();
        let (commands, command_rx) = flume::unbounded();
        let (events, event_rx) = event_channel(egui::Context::default());
        commands
            .send(BackgroundCommand::Send {
                bytes: payload.clone(),
                editor: true,
            })
            .unwrap();

        struct CaptureDirectory(std::path::PathBuf);
        impl Drop for CaptureDirectory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let directory = CaptureDirectory(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target/capture-tests")
                .join(format!(
                    "serial-loopback-{}-{}",
                    std::process::id(),
                    Local::now().timestamp_nanos_opt().unwrap(),
                )),
        );
        let (app_events, notices) = flume::unbounded();
        let capture = SerialCapture {
            preferences: CapturePreferences {
                raw: true,
                readable: false,
                directory: directory.0.to_str().unwrap().to_owned(),
                ..CapturePreferences::default()
            },
            active: Arc::new(AtomicBool::new(false)),
            app_events,
        };
        let target = payload.len();
        let (finished, completion) = flume::bounded(1);
        let worker = std::thread::spawn(move || {
            let close = AtomicBool::new(false);
            serve_port(
                Ok(Loopback {
                    buffer: Vec::new(),
                    read: 0,
                    target,
                    close: &close,
                }),
                "loopback".to_owned(),
                command_rx,
                events,
                Some(&capture),
                &close,
                512,
            );
            finished.send(()).unwrap();
        });
        completion.recv_timeout(Duration::from_secs(5)).unwrap();
        worker.join().unwrap();
        if let Ok(AppEvent::ToastRequest { text, .. }) = notices.try_recv() {
            panic!("{text}");
        }

        let (mut batch, connected) = event_rx.take();
        assert!(!connected);
        assert_eq!(batch.len(), DISPLAY_QUEUE_CAPACITY + 4);
        assert!(matches!(
            batch.pop_front(),
            Some(BackgroundEvent::Opened(_))
        ));
        assert!(matches!(
            batch.pop_back(),
            Some(BackgroundEvent::Closed(None))
        ));
        assert!(matches!(
            batch.pop_back(),
            Some(BackgroundEvent::EditorDrained)
        ));
        let Some(BackgroundEvent::DisplayGap { rx_bytes, tx_bytes }) = batch.pop_back() else {
            panic!("missing display gap");
        };
        let mut rx = Vec::new();
        let mut tx = Vec::new();
        for event in batch {
            let BackgroundEvent::Data {
                direction, bytes, ..
            } = event
            else {
                panic!("unexpected event before display gap");
            };
            match direction {
                CaptureDirection::Rx => rx.extend(bytes),
                CaptureDirection::Tx => tx.extend(bytes),
            }
        }
        assert!(rx_bytes > 0 && tx_bytes > 0);
        assert_eq!(rx.len() as u64 + rx_bytes, target as u64);
        assert_eq!(tx.len() as u64 + tx_bytes, target as u64);
        assert!(payload.starts_with(&rx));
        assert!(payload.starts_with(&tx));

        let session = std::fs::read_dir(&directory.0)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read(session.join("000001-rx.bin")).unwrap(),
            payload
        );
        assert_eq!(
            std::fs::read(session.join("000001-tx.bin")).unwrap(),
            payload
        );
    }
}
