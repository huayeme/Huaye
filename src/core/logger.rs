use crate::core::events::{AppEvent, GLOBAL_EVENT_TX};
use flume::Sender;
use std::fs;
use std::io;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

const LOG_PREFIX: &str = "comet_";

/// 初始化纯绿色本地日志系统与全局崩溃遥测
/// 返回的 WorkerGuard 必须在 main 函数中持有，否则非阻塞日志写入器会被提前关闭
pub fn init(event_tx: Sender<AppEvent>) -> tracing_appender::non_blocking::WorkerGuard {
    // 尽早初始化全局事件发送器，确保任何阶段 panic 都能发送 FatalError
    let _ = GLOBAL_EVENT_TX.get_or_init(|| event_tx);

    let file = super::portable_subdirectory("logs").and_then(|directory| {
        let now = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
        let filename = format!("{LOG_PREFIX}{now}_{}.log", std::process::id());
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.join(filename))?;
        cleanup_old_logs(&directory, 7);
        Ok(file)
    });
    let writer: Box<dyn io::Write + Send> = match file {
        Ok(file) => Box::new(file),
        Err(error) => {
            if let Some(tx) = GLOBAL_EVENT_TX.get() {
                let _ = tx.try_send(AppEvent::ToastRequest {
                    text: format!("无法在程序目录写入运行日志：{error}"),
                    is_error: true,
                });
            }
            Box::new(io::sink())
        }
    };
    let (non_blocking, _guard) = tracing_appender::non_blocking(writer);

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let subscriber = tracing_subscriber::registry().with(env_filter).with(
        tracing_subscriber::fmt::layer()
            .with_writer(non_blocking)
            .with_ansi(false)
            .with_thread_ids(true)
            .with_target(true)
            .with_file(true)
            .with_line_number(true),
    );

    let _ = subscriber.try_init();

    std::panic::set_hook(Box::new(|panic_info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let msg = match panic_info.payload().downcast_ref::<&'static str>() {
            Some(s) => *s,
            None => match panic_info.payload().downcast_ref::<String>() {
                Some(s) => &s[..],
                None => "Box<dyn Any>",
            },
        };

        let location_str = if let Some(loc) = panic_info.location() {
            format!("{}:{}:{}", loc.file(), loc.line(), loc.column())
        } else {
            "<unknown>".to_string()
        };
        let error_msg = format!(
            "致命崩溃 (Panic) 发生在 {}\n原因: {}\n\n堆栈跟踪:\n{}",
            location_str, msg, backtrace
        );

        tracing::error!("{}", error_msg);

        if let Some(tx) = GLOBAL_EVENT_TX.get() {
            let _ = tx.try_send(AppEvent::FatalError(error_msg));
        }
    }));

    tracing::info!("系统日志初始化完成，应用已启动");

    _guard
}

fn cleanup_old_logs(log_dir: &std::path::Path, max_age_days: u64) {
    let cutoff = match std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(max_age_days * 24 * 3600))
    {
        Some(t) => t,
        None => return, // 系统时钟异常，跳过清理
    };

    let entries = match fs::read_dir(log_dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        if !name.to_str().is_some_and(is_comet_log_name) {
            continue;
        }
        if entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff)
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn is_comet_log_name(name: &str) -> bool {
    let Some((timestamp, pid)) = name
        .strip_prefix(LOG_PREFIX)
        .and_then(|s| s.strip_suffix(".log"))
        .and_then(|s| s.rsplit_once('_'))
    else {
        return false;
    };
    timestamp.len() == 19
        && !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && pid.parse::<u32>().is_ok()
        && chrono::NaiveDateTime::parse_from_str(timestamp, "%Y%m%d_%H%M%S_%3f").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn cleanup_only_removes_expired_comet_logs() {
        let directory = crate::core::program_directory()
            .unwrap()
            .join("test-data")
            .join("logs")
            .join(std::process::id().to_string());
        fs::create_dir_all(&directory).unwrap();
        let expired = directory.join("comet_20210101_120000_000_123.log");
        let recent = directory.join("comet_20210109_120000_000_123.log");
        let previous = directory.join("previous_20210101_120000_123.log");
        let manual = directory.join("comet_manual_backup.log");
        let old_time = SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
        for path in [&expired, &previous, &manual] {
            fs::File::create(path)
                .unwrap()
                .set_modified(old_time)
                .unwrap();
        }
        fs::File::create(&recent).unwrap();
        cleanup_old_logs(&directory, 7);
        assert!(!expired.exists());
        fs::remove_file(manual).unwrap();
        fs::remove_file(previous).unwrap();
        fs::remove_file(recent).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
