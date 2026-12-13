pub mod capture;
pub mod commands;
pub mod config;
pub mod data_pipeline;
pub mod events;
pub mod logger;
pub mod state;
pub mod theme;

use std::{fs, io, path::Path};

fn read_portable_file<T>(
    path: &Path,
    read: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<Option<T>> {
    match read(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(path) {
            Err(metadata_error) if metadata_error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(metadata_error) => Err(metadata_error),
            // A dangling link still occupies this name. Report the error instead of falling back.
            Ok(_) => Err(error),
        },
        Err(error) => Err(error),
    }
}
