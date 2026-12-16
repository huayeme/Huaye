use super::{InstallOutcome, StagedUpdate, PENDING, STAGING_PREFIX};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::ops::ControlFlow;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Command;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, ReleaseMutex, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

const HELPER: &str = "comet-update.exe";
const APPLY: &str = "--comet-apply-update";
const CLEANUP: &str = "--comet-update-cleanup";

pub(super) fn launch(staged: StagedUpdate) -> io::Result<()> {
    let name = staged.target.file_name().ok_or_else(invalid_path)?;
    let helper = staged.directory.path().join(HELPER);
    fs::copy(&staged.target, &helper)?;
    Command::new(helper)
        .arg(APPLY)
        .arg(name)
        .arg(std::process::id().to_string())
        .spawn()?;
    // The relaunched app removes the staging files after this helper exits.
    let _ = staged.directory.keep();
    Ok(())
}

pub fn handle_arguments() -> ControlFlow<(), Option<InstallOutcome>> {
    let mut args = std::env::args_os().skip(1);
    let Some(action) = args.next() else {
        return ControlFlow::Continue(None);
    };
    if action != APPLY && action != CLEANUP {
        return ControlFlow::Continue(None);
    }
    let Some((name, pid)) = args.next().zip(
        args.next()
            .and_then(|pid| pid.to_str()?.parse::<u32>().ok()),
    ) else {
        return if action == APPLY {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(None)
        };
    };
    if action == APPLY {
        if let Err(error) = apply(&name, pid) {
            show_error(&error.to_string());
        }
        return ControlFlow::Break(());
    }
    let _ = std::thread::Builder::new()
        .name("comet-update-cleanup".to_owned())
        .spawn(move || {
            if let Ok(root) = crate::core::program_directory() {
                let stage = root.join(&name);
                if is_staging_name(&name)
                    && is_staging_directory(&root, &stage)
                    && wait_for_exit(pid).is_ok()
                {
                    let _ = fs::remove_file(stage.join(PENDING));
                    let _ = fs::remove_file(stage.join(HELPER));
                    let _ = fs::remove_dir(stage);
                }
            }
        });
    let outcome = match args.next().as_deref().and_then(OsStr::to_str) {
        Some("installed") => Some(InstallOutcome::Installed),
        Some("failed") => args
            .next()
            .map(|error| InstallOutcome::Failed(error.to_string_lossy().into_owned())),
        _ => None,
    };
    ControlFlow::Continue(outcome)
}

fn apply(name: &OsStr, pid: u32) -> io::Result<()> {
    let helper = std::env::current_exe()?;
    let stage = crate::core::program_directory()?;
    let root = stage.parent().ok_or_else(invalid_path)?;
    let stage_name = stage.file_name().ok_or_else(invalid_path)?;
    let filename = Path::new(name);
    if helper.file_name() != Some(OsStr::new(HELPER))
        || !is_staging_name(stage_name)
        || !is_staging_directory(root, &stage)
        || filename.file_name() != Some(name)
        || !filename
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid_path());
    }
    wait_for_exit(pid)?;

    let target = root.join(filename);
    let outcome = replace(&stage, &helper, &target);
    restart(&target, stage_name, outcome)
}

fn replace(stage: &Path, helper: &Path, target: &Path) -> io::Result<()> {
    let key = Sha256::digest(target.to_string_lossy().to_lowercase().as_bytes());
    let name: Vec<u16> = format!("Local\\CometUpdate-{key:x}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mutex = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }?;
    // Own the mutex handle even if waiting for it fails.
    let mutex = unsafe { OwnedHandle::from_raw_handle(mutex.0) };
    let handle = HANDLE(mutex.as_raw_handle());
    match unsafe { WaitForSingleObject(handle, 5_000) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => {}
        WAIT_TIMEOUT => return Err(io::Error::other("其他窗口正在安装更新。")),
        _ => return Err(io::Error::last_os_error()),
    }
    let result = (|| {
        if !fs::symlink_metadata(target)?.file_type().is_file()
            || digest(helper)? != digest(target)?
        {
            return Err(io::Error::other(
                "程序文件已变更，请在当前版本重新检查更新。",
            ));
        }
        // Same-volume rename replaces the binary in one operation, or leaves it in place on failure.
        fs::rename(stage.join(PENDING), target)
    })();
    let _ = unsafe { ReleaseMutex(handle) };
    result
}

fn restart(target: &Path, stage_name: &OsStr, outcome: io::Result<()>) -> io::Result<()> {
    let mut command = Command::new(target);
    command
        .arg(CLEANUP)
        .arg(stage_name)
        .arg(std::process::id().to_string());
    match outcome {
        Ok(()) => command.arg("installed"),
        Err(error) => command.arg("failed").arg(error.to_string()),
    };
    command.spawn().map(|_| ()).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("无法重新打开 Comet，请手动启动。\n{error}"),
        )
    })
}

fn digest(path: &Path) -> io::Result<sha2::digest::Output<Sha256>> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(hash.finalize())
}

fn wait_for_exit(pid: u32) -> io::Result<()> {
    if pid == 0 || pid == std::process::id() {
        return Err(io::Error::other("更新进程参数无效。"));
    }
    let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => handle,
        Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // Own the process handle so it is closed even when the wait fails.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    match unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), 20_000) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "等待 Comet 退出超时，请重新打开程序后重试。",
        )),
        _ => Err(io::Error::last_os_error()),
    }
}

fn is_staging_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(STAGING_PREFIX))
        .is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

fn is_staging_directory(root: &Path, stage: &Path) -> bool {
    stage.parent() == Some(root) && fs::canonicalize(stage).is_ok_and(|resolved| resolved == stage)
}

fn invalid_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "更新文件路径无效。")
}

pub(super) fn show_error(message: &str) {
    let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            w!("Comet 更新"),
            MB_ICONERROR | MB_OK,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_binary_preserves_preferences_and_rejects_a_stale_update() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let stage = root.join(".comet-update-test");
        fs::create_dir(&stage).unwrap();
        let target = root.join("Comet 串口.exe");
        let helper = stage.join(HELPER);
        let pending = stage.join(PENDING);
        let config = root.join("comet_config.json");
        let preferences =
            br#"{"appearance":"Dark","capture_preferences":{"directory":"captures"}}"#;
        fs::write(&config, preferences).unwrap();
        fs::write(&target, b"previous binary").unwrap();
        fs::write(&helper, b"previous binary").unwrap();
        fs::write(&pending, b"new binary").unwrap();

        replace(&stage, &helper, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new binary");
        assert_eq!(fs::read(&config).unwrap(), preferences);
        assert!(!pending.exists());

        fs::write(&pending, b"stale binary").unwrap();
        assert!(replace(&stage, &helper, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"new binary");
    }
}
