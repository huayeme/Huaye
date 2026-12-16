pub mod capture;
pub mod commands;
pub mod config;
pub mod data_pipeline;
pub mod events;
pub mod logger;
pub mod state;
pub mod theme;
pub mod update;

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub fn program_directory() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let parent = exe
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法确定程序目录"))?;
    fs::canonicalize(parent)
}

fn resolve_portable_path(path: &Path) -> io::Result<Option<PathBuf>> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            let target = fs::canonicalize(path)?;
            let parent = fs::canonicalize(path.parent().expect("portable path has a parent"))?;
            if target.starts_with(&parent) && target != parent {
                Ok(Some(target))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "文件或目录链接到程序目录之外",
                ))
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn portable_subdirectory(name: &str) -> io::Result<PathBuf> {
    let path = program_directory()?.join(name);
    match fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let target = resolve_portable_path(&path)?.unwrap_or(path);
            if fs::metadata(&target)?.is_dir() {
                Ok(target)
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

pub fn explicit_path(input: &str) -> io::Result<PathBuf> {
    let input = input.trim();
    let path = Path::new(
        input
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(input)
            .trim(),
    );
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else if path.has_root()
        || matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(_))
        )
    {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请使用完整的绝对路径，或相对于程序目录的路径",
        ))
    } else {
        Ok(program_directory()?.join(path))
    }
}

fn read_portable_file<T>(
    path: &Path,
    read: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<Option<T>> {
    resolve_portable_path(path)?
        .map(|target| read(&target))
        .transpose()
}

fn write_atomic(target: &Path, bytes: &[u8], permissions: Option<Permissions>) -> io::Result<()> {
    static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);
    let (temporary, mut file) = loop {
        let suffix = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
        let temporary =
            target.with_file_name(format!(".comet-{}-{suffix}.pending", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let written = (|| {
        file.write_all(bytes)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()
    })();
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, target));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
