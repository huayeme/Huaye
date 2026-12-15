use crate::core::capture::{CaptureDirection, CaptureSession};
use crate::core::config::CapturePreferences;
use crate::core::events::AppEvent;
use chrono::{DateTime, Local};
use eframe::egui;
use flume::{Receiver, Sender};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(super) const COMMAND_QUEUE_CAPACITY: usize = 100;
pub(super) const DISPLAY_QUEUE_CAPACITY: usize = 100;
pub(super) type TimedId = u64;

pub(super) enum BackgroundCommand {
    Send {
        bytes: Vec<u8>,
        editor: Option<Arc<AtomicUsize>>,
    },
    StartTimed(TimedSend),
}

pub(super) enum BackgroundEvent {
    Opened(String),
    Closed(Option<String>),
    Data {
        direction: CaptureDirection,
        time: DateTime<Local>,
        bytes: Vec<u8>,
        transfer: Option<(u64, bool)>,
    },
    DisplayGap {
        rx_bytes: u64,
        tx_bytes: u64,
    },
    EditorDrained,
    TimedFinished {
        id: TimedId,
        run: Arc<TimedProgress>,
        sent: u64,
        stopped: bool,
    },
}

#[derive(Default)]
pub(super) struct TimedProgress {
    running: AtomicBool,
    stop_requested: AtomicBool,
    sent: AtomicU64,
}

impl TimedProgress {
    pub(super) fn stop(&self) {
        self.stop_requested.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.stop_requested.load(Ordering::Relaxed)
    }

    pub(super) fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub(super) fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }
}

pub(super) struct TimedSend {
    id: TimedId,
    bytes: Arc<Vec<u8>>,
    interval: Duration,
    count: u32,
    progress: Arc<TimedProgress>,
    next: Instant,
}

impl TimedSend {
    pub(super) fn new(
        id: TimedId,
        bytes: Vec<u8>,
        interval: Duration,
        count: u32,
        progress: Arc<TimedProgress>,
    ) -> Self {
        Self {
            id,
            bytes: Arc::new(bytes),
            interval,
            count,
            progress,
            next: Instant::now() + interval,
        }
    }

    fn outcome(&self) -> Option<BackgroundEvent> {
        let sent = self.progress.sent();
        let completed = self.count != 0 && sent >= u64::from(self.count);
        (completed || self.progress.is_stopping()).then(|| BackgroundEvent::TimedFinished {
            id: self.id,
            run: Arc::clone(&self.progress),
            sent,
            stopped: !completed,
        })
    }

    fn drained(&mut self, now: Instant) {
        self.progress.sent.fetch_add(1, Ordering::Relaxed);
        // Missed intervals never become queued writes.
        self.next = now + self.interval;
    }
}

fn due_task(tasks: &[TimedSend], now: Instant) -> Option<&TimedSend> {
    tasks
        .iter()
        .filter(|task| task.next <= now && !task.progress.is_stopping())
        .min_by_key(|task| task.next)
}

fn finish_timed(tasks: &mut Vec<TimedSend>, in_flight: Option<DrainTarget>, events: &EventSender) {
    tasks.retain(|task| {
        if in_flight == Some(DrainTarget::Timed(task.id)) {
            return true;
        }
        if let Some(outcome) = task.outcome() {
            events.control(outcome);
            return false;
        }
        true
    });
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
        // The UI consumes each editor or task completion before starting it again.
        // Control events stay ordered with data and use no display slot.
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
        transfer: Option<(u64, bool)>,
    ) -> bool {
        self.update(|queue| {
            if queue.data_events < DISPLAY_QUEUE_CAPACITY {
                queue.events.push_back(BackgroundEvent::Data {
                    direction,
                    time,
                    bytes: bytes.to_vec(),
                    transfer,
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
    pub(super) capture_failed: Arc<AtomicBool>,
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
        let capture_failed = Arc::new(AtomicBool::new(false));
        let close_requested = Arc::new(AtomicBool::new(false));
        let worker_close = Arc::clone(&close_requested);
        let capture = preferences.enabled().then(|| SerialCapture {
            preferences: preferences.clone(),
            active: Arc::clone(&capture_active),
            failed: Arc::clone(&capture_failed),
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
            capture_failed,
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
    failed: Arc<AtomicBool>,
    app_events: Sender<AppEvent>,
}

impl SerialCapture {
    fn start(&self, port: &str, ctx: &egui::Context) -> Option<CaptureSession> {
        self.active.store(true, Ordering::Relaxed);
        let active = self.active.clone();
        let failed = self.failed.clone();
        let app_events = self.app_events.clone();
        let ctx = ctx.clone();
        let capture = CaptureSession::start(&self.preferences, port, move |error| {
            failed.store(true, Ordering::Relaxed);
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
    editor_bytes: Option<Arc<AtomicUsize>>,
    progress: Instant,
}

impl PendingWrite {
    fn new(bytes: Arc<Vec<u8>>, drain: Option<DrainTarget>) -> Self {
        Self {
            bytes,
            offset: 0,
            drain,
            editor_bytes: None,
            progress: Instant::now(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrainTarget {
    Editor,
    Timed(TimedId),
}

fn write_drained(target: DrainTarget, tasks: &mut [TimedSend], events: &EventSender) -> bool {
    match target {
        DrainTarget::Editor => events.control(BackgroundEvent::EditorDrained),
        DrainTarget::Timed(id) => {
            if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
                task.drained(Instant::now());
                events.ctx.request_repaint();
            }
            true
        }
    }
}

fn record_transfer(
    events: &EventSender,
    capture: &mut Option<CaptureSession>,
    direction: CaptureDirection,
    bytes: &[u8],
    transfer: Option<(u64, bool)>,
) -> bool {
    let time = Local::now();
    if let Some(capture) = capture {
        capture.record(direction, time, bytes);
    }
    events.data(direction, time, bytes, transfer)
}

fn read_available(
    port: &mut impl SerialIo,
    buffer: &mut [u8],
    events: &EventSender,
    capture: &mut Option<CaptureSession>,
) -> io::Result<usize> {
    let available = port.input_ready()?.min(buffer.len());
    if available == 0 {
        return Ok(0);
    }
    match port.read(&mut buffer[..available]) {
        Ok(count) => {
            if count != 0
                && !record_transfer(
                    events,
                    capture,
                    CaptureDirection::Rx,
                    &buffer[..count],
                    None,
                )
            {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(count)
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(0)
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
    const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(6);
    const IDLE_AFTER: Duration = Duration::from_millis(500);
    const CLOSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
    const OUTPUT_STALL_TIMEOUT: Duration = Duration::from_secs(1);

    let output_window = (write_chunk * 2) as u32;
    let mut buffer = [0; 1024];
    let mut pending: Option<PendingWrite> = None;
    let mut awaiting_drain: Option<(DrainTarget, Instant)> = None;
    let mut timed = Vec::new();
    let mut prefer_manual = true;
    let mut closing = None;
    let mut cancellation = None;
    let mut closing_rx = 0;
    let mut last_io = Instant::now();
    static NEXT_TRANSFER: AtomicU64 = AtomicU64::new(0);
    let mut transfer = NEXT_TRANSFER.fetch_add(1, Ordering::Relaxed);
    loop {
        if let Some(capture) = capture.as_mut() {
            capture.flush_due();
        }
        if closing.is_none()
            && (close_requested.load(Ordering::Relaxed) || commands.is_disconnected())
        {
            let interrupted = pending
                .take()
                .map(|write| format!("当前发送已接受 {}/{} 字节", write.offset, write.bytes.len()));
            let queued = commands.len();
            cancellation = match (interrupted, queued) {
                (None, 0) => None,
                (None, _) => Some(format!("已取消队列中尚未执行的 {queued} 项操作")),
                (Some(interrupted), 0) => Some(format!("发送已取消，{interrupted}")),
                (Some(interrupted), _) => Some(format!(
                    "发送已取消，{interrupted}，队列中还有 {queued} 项操作未执行"
                )),
            };
            closing = Some(Instant::now());
            closing_rx = match port.input_ready() {
                Ok(bytes) => bytes,
                Err(error) => return Some(format!("关闭串口时无法查询接收队列: {error}")),
            };
        }

        let read = match read_available(port, &mut buffer, events, capture) {
            Ok(read) => read,
            Err(error) => return Some(format!("读取错误: {error}")),
        };
        if read != 0 {
            last_io = Instant::now();
        }

        if let Some(closing) = closing {
            closing_rx = closing_rx.saturating_sub(read);
            match port.output_queued() {
                Ok(queued) => {
                    if queued == 0 {
                        if let Some((target, _)) = awaiting_drain.take() {
                            write_drained(target, &mut timed, events);
                            finish_timed(&mut timed, None, events);
                        }
                        if closing_rx == 0 {
                            return cancellation;
                        }
                    }
                    if closing.elapsed() >= CLOSE_DRAIN_TIMEOUT {
                        let remaining =
                            format!("串口关闭超时，待接收 {closing_rx} 字节，待发送 {queued} 字节");
                        return Some(match cancellation {
                            Some(cancelled) => format!("{cancelled}，{remaining}"),
                            None => remaining,
                        });
                    }
                }
                Err(error) => return Some(format!("关闭串口时无法确认输出队列: {error}")),
            }
            if read == 0 {
                std::thread::sleep(POLL_INTERVAL);
            }
            continue;
        }

        let in_flight = awaiting_drain
            .map(|(target, _)| target)
            .or_else(|| pending.as_ref().and_then(|write| write.drain));
        finish_timed(&mut timed, in_flight, events);

        if let Some((target, accepted_at)) = awaiting_drain {
            match port.output_queued() {
                Ok(0) => {
                    if !write_drained(target, &mut timed, events) {
                        return None;
                    }
                    awaiting_drain = None;
                    finish_timed(&mut timed, None, events);
                }
                Ok(queued) if accepted_at.elapsed() >= OUTPUT_STALL_TIMEOUT => {
                    return Some(format!("发送超时，串口还有 {queued} 字节未排空"));
                }
                Ok(_) => {
                    if read == 0 {
                        std::thread::sleep(POLL_INTERVAL);
                    }
                    continue;
                }
                Err(error) => return Some(format!("无法确认串口发送完成: {error}")),
            }
        }

        if pending.is_none() {
            let now = Instant::now();
            // When both sources have work, alternate between the oldest due task and
            // the FIFO command queue. Nothing adds repeated writes to that queue.
            if prefer_manual || due_task(&timed, now).is_none() {
                match commands.try_recv() {
                    Ok(BackgroundCommand::Send { bytes, editor }) => {
                        let mut write = PendingWrite::new(
                            Arc::new(bytes),
                            editor.as_ref().map(|_| DrainTarget::Editor),
                        );
                        write.editor_bytes = editor;
                        pending = Some(write);
                        prefer_manual = false;
                    }
                    Ok(BackgroundCommand::StartTimed(mut task)) => {
                        if let Some(outcome) = task.outcome() {
                            events.control(outcome);
                        } else {
                            task.next = now + task.interval;
                            task.progress.running.store(true, Ordering::Relaxed);
                            timed.push(task);
                            events.ctx.request_repaint();
                        }
                        if due_task(&timed, now).is_none() {
                            continue;
                        }
                    }
                    Err(_) => {}
                }
            }
            if pending.is_none() {
                if let Some(task) = due_task(&timed, now) {
                    pending = Some(PendingWrite::new(
                        Arc::clone(&task.bytes),
                        Some(DrainTarget::Timed(task.id)),
                    ));
                    prefer_manual = true;
                }
            }
        }
        if let Some(write) = pending.as_mut() {
            let queued = match port.output_queued() {
                Ok(queued) => queued,
                Err(error) => return Some(format!("无法查询串口输出队列: {error}")),
            };
            if let Some(DrainTarget::Timed(id)) = write.drain {
                if write.offset == 0
                    && timed
                        .iter()
                        .any(|task| task.id == id && task.progress.is_stopping())
                {
                    pending = None;
                    continue;
                }
            }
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
                if let Some(accepted) = &write.editor_bytes {
                    accepted.store(write.offset, Ordering::Relaxed);
                }
                write.progress = Instant::now();
                last_io = write.progress;
                let finished = write.offset == write.bytes.len();
                if !record_transfer(
                    events,
                    capture,
                    CaptureDirection::Tx,
                    bytes,
                    Some((transfer, finished)),
                ) {
                    return None;
                }
                if finished {
                    awaiting_drain = write.drain.map(|target| (target, write.progress));
                    pending = None;
                    transfer = NEXT_TRANSFER.fetch_add(1, Ordering::Relaxed);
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
        if read == 0 {
            let idle = pending.is_none()
                && awaiting_drain.is_none()
                && timed.is_empty()
                && last_io.elapsed() >= IDLE_AFTER
                && capture.is_none();
            std::thread::sleep(if idle {
                IDLE_POLL_INTERVAL
            } else {
                POLL_INTERVAL
            });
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
    fn tasks_keep_separate_deadlines_and_skip_missed_intervals() {
        let now = Instant::now();
        let mut tasks: Vec<_> = [(1, 1000), (2, 500), (3, 200)]
            .into_iter()
            .map(|(id, milliseconds)| {
                let interval = Duration::from_millis(milliseconds);
                let mut task = TimedSend::new(id, vec![id as u8], interval, 0, Arc::default());
                task.next = now + interval;
                task
            })
            .collect();
        let at = |elapsed| now + Duration::from_millis(elapsed);
        assert!(due_task(&tasks, at(199)).is_none());
        for (elapsed, id) in [(200, 3), (400, 3), (500, 2), (600, 3), (800, 3)] {
            let due = due_task(&tasks, at(elapsed)).unwrap().id;
            assert_eq!(due, id);
            tasks
                .iter_mut()
                .find(|task| task.id == due)
                .unwrap()
                .drained(at(elapsed));
        }
        // All three share the same deadline. A blocked link services each once,
        // then every task waits for its own interval again.
        for id in [1, 2, 3] {
            let due = due_task(&tasks, at(3000)).unwrap().id;
            assert_eq!(due, id);
            tasks
                .iter_mut()
                .find(|task| task.id == due)
                .unwrap()
                .drained(at(3000));
        }
        assert!(due_task(&tasks, at(3199)).is_none());
        assert_eq!(due_task(&tasks, at(3200)).unwrap().id, 3);
        assert_eq!(tasks[0].progress.sent(), 1);
        assert_eq!(tasks[1].progress.sent(), 2);
        assert_eq!(tasks[2].progress.sent(), 5);
    }

    #[test]
    fn stopping_one_task_finishes_its_partial_write_and_preserves_other_work() {
        struct Port<'a> {
            writes: Vec<u8>,
            a: &'a TimedProgress,
            b: &'a TimedProgress,
            close: &'a AtomicBool,
            timeout: Instant,
        }
        impl Read for Port<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Ok(0)
            }
        }
        impl Write for Port<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.writes.push(bytes[0]);
                if self.writes == b"A" {
                    self.a.stop();
                }
                Ok(1)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl SerialIo for Port<'_> {
            fn input_ready(&self) -> io::Result<usize> {
                if self.b.sent() == 3 && self.writes.ends_with(b"M2") {
                    self.close.store(true, Ordering::Relaxed);
                }
                if Instant::now() >= self.timeout {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Ok(0)
            }
            fn output_queued(&self) -> io::Result<u32> {
                Ok(0)
            }
        }

        let (tx, rx) = flume::bounded(5);
        let a = Arc::new(TimedProgress::default());
        let b = Arc::new(TimedProgress::default());
        let c = Arc::new(TimedProgress::default());
        c.stop();
        for (id, bytes, count, progress) in
            [(1, b"AAA", 0, &a), (2, b"BBB", 3, &b), (3, b"CCC", 0, &c)]
        {
            // Always-due plans exercise the scheduler under continuous contention.
            assert!(tx
                .try_send(BackgroundCommand::StartTimed(TimedSend::new(
                    id,
                    bytes.to_vec(),
                    Duration::ZERO,
                    count,
                    progress.clone()
                )))
                .is_ok());
        }
        for (bytes, editor) in [(b"M1", false), (b"M2", true)] {
            assert!(tx
                .try_send(BackgroundCommand::Send {
                    bytes: bytes.to_vec(),
                    editor: editor.then(Arc::default),
                })
                .is_ok());
        }
        let close = AtomicBool::new(false);
        let mut port = Port {
            writes: Vec::new(),
            a: &a,
            b: &b,
            close: &close,
            timeout: Instant::now() + Duration::from_secs(2),
        };
        let (events, receiver) = event_channel(egui::Context::default());
        assert_eq!(
            communicate(&mut port, &rx, &events, &mut None, &close, 4),
            None
        );
        assert_eq!(port.writes, b"AAABBBBBBM1BBBM2");
        let (events, _) = receiver.take();
        let results: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                BackgroundEvent::TimedFinished {
                    id, sent, stopped, ..
                } => Some((*id, *sent, *stopped)),
                _ => None,
            })
            .collect();
        assert_eq!(results, [(1, 1, true), (3, 0, true), (2, 3, false)]);
        assert!(matches!(
            events.back(),
            Some(BackgroundEvent::EditorDrained)
        ));
        assert!(!c.is_running());
    }

    #[test]
    fn saturated_batch_keeps_control_events_between_display_gaps() {
        let (events, receiver) = event_channel(egui::Context::default());
        let now = Local::now();
        assert!(events.control(BackgroundEvent::Opened("test".to_owned())));
        for _ in 0..DISPLAY_QUEUE_CAPACITY {
            assert!(events.data(CaptureDirection::Rx, now, b"retained", None));
        }
        assert!(events.data(CaptureDirection::Rx, now, b"absent", None));
        assert!(events.control(BackgroundEvent::EditorDrained));
        for _ in 0..10_000 {
            assert!(events.data(CaptureDirection::Tx, now, b"another gap", None));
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
    fn closing_drains_rx_backlog_even_if_tx_is_empty() {
        struct RxOnly(io::Cursor<Vec<u8>>);
        impl Read for RxOnly {
            fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
                self.0.read(output)
            }
        }
        impl Write for RxOnly {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                panic!("unexpected write")
            }
            fn flush(&mut self) -> io::Result<()> {
                panic!("unexpected flush")
            }
        }
        impl SerialIo for RxOnly {
            fn input_ready(&self) -> io::Result<usize> {
                Ok(self.0.get_ref().len() - self.0.position() as usize)
            }
            fn output_queued(&self) -> io::Result<u32> {
                Ok(0)
            }
        }
        let bytes: Vec<_> = (0..4097).map(|index| (index % 251) as u8).collect();
        let (_tx, commands) = flume::bounded(1);
        let (events, rx) = event_channel(egui::Context::default());
        let mut port = RxOnly(io::Cursor::new(bytes.clone()));
        assert_eq!(
            communicate(
                &mut port,
                &commands,
                &events,
                &mut None,
                &AtomicBool::new(true),
                512
            ),
            None
        );
        let received: Vec<_> = rx
            .take()
            .0
            .into_iter()
            .flat_map(|event| match event {
                BackgroundEvent::Data {
                    direction: CaptureDirection::Rx,
                    bytes,
                    ..
                } => bytes,
                _ => panic!("unexpected event"),
            })
            .collect();
        assert_eq!(received, bytes);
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
        let accepted = Arc::new(AtomicUsize::new(0));
        let (commands, command_rx) = flume::unbounded();
        commands
            .send(BackgroundCommand::Send {
                bytes: b"data".to_vec(),
                editor: Some(Arc::clone(&accepted)),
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
        assert_eq!(accepted.load(Ordering::Relaxed), 2);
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
                editor: Some(Arc::default()),
            })
            .unwrap();

        struct CaptureDirectory(std::path::PathBuf);
        impl Drop for CaptureDirectory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let capture_root = crate::core::program_directory()
            .unwrap()
            .join("test-data")
            .join("captures");
        let directory = CaptureDirectory(capture_root.join(format!(
            "serial-loopback-{}-{}",
            std::process::id(),
            Local::now().timestamp_nanos_opt().unwrap(),
        )));
        let (app_events, notices) = flume::unbounded();
        let capture = SerialCapture {
            preferences: CapturePreferences {
                raw: true,
                readable: false,
                directory: directory.0.to_str().unwrap().to_owned(),
                ..CapturePreferences::default()
            },
            active: Arc::new(AtomicBool::new(false)),
            failed: Arc::new(AtomicBool::new(false)),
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
