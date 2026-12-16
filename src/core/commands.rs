use super::{
    config::DisplayMode, program_directory, read_portable_file, resolve_portable_path, write_atomic,
};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_COMMANDS: usize = 128;
const MAX_BOOK_BYTES: u64 = 4 * 1024 * 1024;
const COMMANDS_FILE: &str = "comet_commands.json";
const LEGACY_COMMANDS_FILE: &str = "huaye_commands.json";

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct StoredCommand {
    pub name: String,
    pub content: String,
    pub format: DisplayMode,
}

#[derive(Clone)]
pub struct CommandStore {
    path: PathBuf,
    snapshot: Option<Vec<u8>>,
    legacy_snapshot: Option<Vec<u8>>,
    pub entries: Vec<StoredCommand>,
}

impl CommandStore {
    pub fn open() -> Result<Self, String> {
        let path = program_directory()
            .map_err(|err| err.to_string())?
            .join(COMMANDS_FILE);
        Self::load(path)
    }

    fn load(path: PathBuf) -> Result<Self, String> {
        let snapshot = read_existing(&path)?;
        let legacy_snapshot = if snapshot.is_none() {
            read_existing(&path.with_file_name(LEGACY_COMMANDS_FILE))?
        } else {
            None
        };
        let entries: Vec<StoredCommand> = snapshot
            .as_ref()
            .or(legacy_snapshot.as_ref())
            .map(|bytes| serde_json::from_slice(bytes))
            .transpose()
            .map_err(|err| format!("常用命令文件格式无效: {err}"))?
            .unwrap_or_default();
        if entries.len() > MAX_COMMANDS {
            return Err(format!("常用命令最多保存 {MAX_COMMANDS} 条"));
        }
        Ok(Self {
            path,
            snapshot,
            legacy_snapshot,
            entries,
        })
    }

    pub fn save(&mut self, entries: Vec<StoredCommand>) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&entries).map_err(|err| err.to_string())?;
        if entries.len() > MAX_COMMANDS || bytes.len() as u64 > MAX_BOOK_BYTES {
            return Err("常用命令已超出保存容量".to_owned());
        }
        // A stable lock coordinates writers. Each edit writes to a new temporary file.
        let lock_path = self.path.with_extension("json.lock");
        let lock_path = resolve_portable_path(&lock_path)
            .map_err(|err| err.to_string())?
            .unwrap_or(lock_path);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|err| err.to_string())?;
        lock.try_lock()
            .map_err(|err| format!("常用命令正在保存，请重试: {err}"))?;
        if read_existing(&self.path)? != self.snapshot
            || (self.snapshot.is_none()
                && read_existing(&self.path.with_file_name(LEGACY_COMMANDS_FILE))?
                    != self.legacy_snapshot)
        {
            return Err("常用命令已在其他窗口中修改，请重新打开面板后再编辑".to_owned());
        }
        if self.snapshot.as_deref() != Some(&bytes) {
            write_atomic(&self.path, &bytes, None)
                .map_err(|err| format!("常用命令保存失败: {err}"))?;
            self.snapshot = Some(bytes);
            self.legacy_snapshot = None;
        }
        self.entries = entries;
        Ok(())
    }
}

fn read_existing(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let Some(file) = read_portable_file(path, |path| File::open(path))
        .map_err(|err| format!("无法读取 {}: {err}", path.display()))?
    else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_BOOK_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if bytes.len() as u64 > MAX_BOOK_BYTES {
        return Err("常用命令文件超过 4 MB".to_owned());
    }
    Ok(Some(bytes))
}

#[cfg(test)]
pub(crate) fn round_trip_command_fixture(entries: Vec<StoredCommand>) -> CommandStore {
    let path = tests::command_test_path("serial-send");
    let mut store = CommandStore::load(path.clone()).unwrap();
    store.save(entries).unwrap();
    let loaded = CommandStore::load(path.clone()).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(path.with_extension("json.lock")).unwrap();
    std::fs::remove_dir(path.parent().unwrap()).unwrap();
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn commands_round_trip_and_conflicting_instances_keep_the_saved_version() {
        let path = command_test_path("concurrent");
        let mut current = CommandStore::load(path.clone()).unwrap();
        let mut stale = CommandStore::load(path.clone()).unwrap();
        let command = StoredCommand {
            name: "读取状态".to_owned(),
            content: "01 FE".to_owned(),
            format: DisplayMode::Hex,
        };
        current.save(vec![command.clone()]).unwrap();
        assert!(CommandStore::load(path.clone()).unwrap().entries == [command]);
        assert!(stale.save(Vec::new()).is_err());
        current.save(Vec::new()).unwrap();
        assert!(CommandStore::load(path.clone()).unwrap().entries.is_empty());
        fs::remove_file(&path).unwrap();
        fs::remove_file(path.with_extension("json.lock")).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn legacy_commands_are_read_once_and_never_overwritten() {
        let path = command_test_path("rename");
        let legacy = path.with_file_name(LEGACY_COMMANDS_FILE);
        let original = br#"[{"name":"old","content":"01 FE","format":"Hex"}]"#;
        let updated = br#"[{"name":"updated","content":"02 FE","format":"Hex"}]"#;
        fs::write(&legacy, original).unwrap();

        let mut stale = CommandStore::load(path.clone()).unwrap();
        assert_eq!(stale.entries[0].name, "old");
        assert!(!path.exists());
        fs::write(&legacy, updated).unwrap();
        assert!(stale.save(Vec::new()).is_err());
        assert!(!path.exists());

        let mut current = CommandStore::load(path.clone()).unwrap();
        assert_eq!(current.entries[0].name, "updated");
        current.save(Vec::new()).unwrap();
        assert!(CommandStore::load(path.clone()).unwrap().entries.is_empty());
        assert_eq!(fs::read(&legacy).unwrap(), updated);
        fs::write(&path, b"invalid").unwrap();
        assert!(CommandStore::load(path.clone()).is_err());
        assert_eq!(fs::read(&legacy).unwrap(), updated);

        fs::remove_file(&path).unwrap();
        fs::remove_file(legacy).unwrap();
        fs::remove_file(path.with_extension("json.lock")).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    pub(super) fn command_test_path(test: &str) -> PathBuf {
        let directory = crate::core::program_directory()
            .unwrap()
            .join("test-data")
            .join("commands")
            .join(format!("{test}-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        directory.join(COMMANDS_FILE)
    }
}
