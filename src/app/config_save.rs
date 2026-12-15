use crate::core::config::{AppConfig, ConfigFile};
use eframe::egui;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
const SAVE_RETRY_DELAY: Duration = Duration::from_secs(5);
const EXIT_SAVE_TIMEOUT: Duration = Duration::from_secs(2);
const INTERRUPTED: &str = "配置保存线程提前退出";

type SaveResult = Result<(), String>;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ExitSaveError {
    TimedOut,
    WriteFailed(String),
}

#[derive(Default)]
pub(super) struct ConfigSaver {
    changed_at: Option<Instant>,
    in_flight: Option<flume::Receiver<SaveResult>>,
    retry_at: Option<Instant>,
    failure: Option<String>,
}

impl ConfigSaver {
    pub(super) fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub(super) fn mark_dirty(&mut self, now: Instant) {
        self.changed_at = Some(now);
    }

    pub(super) fn update(
        &mut self,
        ctx: &egui::Context,
        file: Arc<ConfigFile>,
        snapshot: impl FnOnce() -> AppConfig,
    ) -> Option<String> {
        let now = Instant::now();
        let notice = self.poll().and_then(|result| self.completed(now, result));
        let Some(deadline) = self.next_attempt() else {
            return notice;
        };

        if now < deadline {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
            return notice;
        }

        let config = snapshot();
        if let Err(message) = self.start(ctx.clone(), move || file.save(&config)) {
            ctx.request_repaint_after(SAVE_RETRY_DELAY);
            return self.completed(now, Err(message));
        }
        notice
    }

    fn next_attempt(&self) -> Option<Instant> {
        if self.in_flight.is_some() {
            return None;
        }
        let deadline = self.changed_at? + SAVE_DEBOUNCE;
        Some(deadline.max(self.retry_at.unwrap_or(deadline)))
    }

    fn start(
        &mut self,
        ctx: egui::Context,
        save: impl FnOnce() -> SaveResult + Send + 'static,
    ) -> SaveResult {
        self.in_flight = Some(spawn_save(save, Some(ctx))?);
        self.changed_at = None;
        Ok(())
    }

    fn poll(&mut self) -> Option<SaveResult> {
        let result = match self.in_flight.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(flume::TryRecvError::Empty) => return None,
            Err(flume::TryRecvError::Disconnected) => Err(INTERRUPTED.to_owned()),
        };
        self.in_flight = None;
        Some(result)
    }

    fn completed(&mut self, now: Instant, result: SaveResult) -> Option<String> {
        match result {
            Ok(()) => {
                self.retry_at = None;
                self.failure = None;
                None
            }
            Err(message) => {
                self.changed_at.get_or_insert(now);
                self.retry_at = Some(now + SAVE_RETRY_DELAY);
                let already_reported = self.failure.replace(message.clone()).is_some();
                (!already_reported).then_some(message)
            }
        }
    }

    pub(super) fn finish(
        self,
        save_latest: impl FnOnce() -> SaveResult + Send + 'static,
    ) -> Result<(), ExitSaveError> {
        self.finish_with_timeout(EXIT_SAVE_TIMEOUT, save_latest)
    }

    fn finish_with_timeout(
        self,
        timeout: Duration,
        save_latest: impl FnOnce() -> SaveResult + Send + 'static,
    ) -> Result<(), ExitSaveError> {
        // A single deadline covers the existing write and any final write.
        let deadline = Instant::now() + timeout;
        let previous_result = self
            .in_flight
            .map(|rx| wait_for_save(rx, deadline))
            .transpose()?;
        if self.changed_at.is_none() && previous_result.is_none_or(|result| result.is_ok()) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(ExitSaveError::TimedOut);
        }

        let final_write = spawn_save(save_latest, None).map_err(ExitSaveError::WriteFailed)?;
        wait_for_save(final_write, deadline)?.map_err(ExitSaveError::WriteFailed)
    }
}

fn spawn_save(
    save: impl FnOnce() -> SaveResult + Send + 'static,
    ctx: Option<egui::Context>,
) -> Result<flume::Receiver<SaveResult>, String> {
    let (tx, rx) = flume::bounded(1);
    std::thread::Builder::new()
        .name("comet-config-save".to_owned())
        .spawn(move || {
            let _ = tx.try_send(save());
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        })
        .map_err(|err| format!("无法启动配置保存线程: {err}"))?;
    Ok(rx)
}

fn wait_for_save(
    rx: flume::Receiver<SaveResult>,
    deadline: Instant,
) -> Result<SaveResult, ExitSaveError> {
    match rx.recv_deadline(deadline) {
        Ok(result) => Ok(result),
        Err(flume::RecvTimeoutError::Timeout) => Err(ExitSaveError::TimedOut),
        Err(flume::RecvTimeoutError::Disconnected) => Ok(Err(INTERRUPTED.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn retries_after_a_failure_and_reports_only_once_until_recovery() {
        let now = Instant::now();
        let mut saver = ConfigSaver::default();
        assert_eq!(
            saver
                .completed(now, Err("write failed".to_owned()))
                .as_deref(),
            Some("write failed")
        );
        assert_eq!(saver.next_attempt(), Some(now + SAVE_RETRY_DELAY));

        let edit = now + Duration::from_secs(1);
        saver.mark_dirty(edit);
        assert_eq!(saver.next_attempt(), Some(now + SAVE_RETRY_DELAY));

        let retry = now + SAVE_RETRY_DELAY;
        assert_eq!(
            saver.completed(retry, Err("still failing".to_owned())),
            None
        );
        assert_eq!(saver.next_attempt(), Some(retry + SAVE_RETRY_DELAY));

        saver.completed(retry + SAVE_RETRY_DELAY, Ok(()));
        assert_eq!(
            saver
                .completed(retry + SAVE_RETRY_DELAY, Err("new failure".to_owned()))
                .as_deref(),
            Some("new failure")
        );
    }

    #[test]
    fn a_successful_write_leaves_edits_made_during_the_write_pending() {
        let now = Instant::now();
        let mut saver = ConfigSaver::default();
        saver.mark_dirty(now);
        assert_eq!(saver.next_attempt(), Some(now + SAVE_DEBOUNCE));
        saver.mark_dirty(now + Duration::from_millis(250));
        assert_eq!(saver.next_attempt(), Some(now + Duration::from_millis(750)));

        saver.start(egui::Context::default(), || Ok(())).unwrap();
        assert_eq!(saver.changed_at, None);
        let edit = now + Duration::from_secs(1);
        saver.mark_dirty(edit);
        assert_eq!(saver.next_attempt(), None);

        let result = saver.in_flight.take().unwrap().recv().unwrap();
        assert_eq!(saver.completed(edit, result), None);
        assert_eq!(saver.next_attempt(), Some(edit + SAVE_DEBOUNCE));
    }

    #[test]
    fn exit_retries_a_reported_failure_without_waiting_for_the_retry_deadline() {
        let mut saver = ConfigSaver::default();
        saver.completed(Instant::now(), Err("write failed".to_owned()));
        let result = saver.finish(|| Err("exit write failed too".to_owned()));
        assert_eq!(
            result,
            Err(ExitSaveError::WriteFailed(
                "exit write failed too".to_owned()
            ))
        );
    }

    #[test]
    fn exit_retries_an_in_flight_failure_even_without_new_edits() {
        let mut saver = ConfigSaver::default();
        saver
            .start(egui::Context::default(), || Err("write failed".to_owned()))
            .unwrap();
        let result = saver.finish(|| Err("retried".to_owned()));
        assert_eq!(
            result,
            Err(ExitSaveError::WriteFailed("retried".to_owned()))
        );
    }

    #[test]
    fn exit_finishes_the_previous_write_before_saving_new_edits() {
        let mut saver = ConfigSaver::default();
        let written = Arc::new(AtomicBool::new(false));
        let worker_written = Arc::clone(&written);
        saver
            .start(egui::Context::default(), move || {
                worker_written.store(true, Ordering::Release);
                Ok(())
            })
            .unwrap();
        saver.mark_dirty(Instant::now());
        let result = saver.finish(move || {
            assert!(written.load(Ordering::Acquire));
            Err("latest write attempted".to_owned())
        });
        assert_eq!(
            result,
            Err(ExitSaveError::WriteFailed(
                "latest write attempted".to_owned()
            ))
        );
    }

    #[test]
    fn exit_does_not_repeat_a_successful_write_when_no_edits_followed_it() {
        let mut saver = ConfigSaver::default();
        saver.start(egui::Context::default(), || Ok(())).unwrap();
        saver.finish(|| panic!("no new config to write")).unwrap();
    }

    #[test]
    fn exit_does_not_start_another_write_after_the_previous_write_times_out() {
        let mut saver = ConfigSaver::default();
        let (release_writer, wait_for_release) = flume::bounded::<()>(1);
        let (record_attempt, attempted) = flume::bounded(1);
        saver
            .start(egui::Context::default(), move || {
                let _ = wait_for_release.recv_timeout(Duration::from_secs(1));
                Ok(())
            })
            .unwrap();
        saver.mark_dirty(Instant::now());

        let result = saver.finish_with_timeout(Duration::from_millis(20), move || {
            let _ = record_attempt.try_send(());
            Ok(())
        });

        let _ = release_writer.try_send(());
        assert_eq!(result, Err(ExitSaveError::TimedOut));
        assert_eq!(attempted.try_recv(), Err(flume::TryRecvError::Disconnected));
    }

    #[test]
    fn exit_bounds_the_wait_for_the_final_write_as_well() {
        let mut saver = ConfigSaver::default();
        saver.mark_dirty(Instant::now());
        let (release_writer, wait_for_release) = flume::bounded::<()>(1);
        let (record_attempt, attempted) = flume::bounded(1);

        let result = saver.finish_with_timeout(Duration::from_millis(20), move || {
            let _ = record_attempt.try_send(());
            let _ = wait_for_release.recv_timeout(Duration::from_secs(1));
            Ok(())
        });

        let _ = release_writer.try_send(());
        assert_eq!(result, Err(ExitSaveError::TimedOut));
        assert_eq!(attempted.recv_timeout(Duration::from_secs(2)), Ok(()));
    }
}
