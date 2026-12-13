use crate::core::config::DisplayMode;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

pub const MAX_COMMANDS: usize = 128;
const MAX_BOOK_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct StoredCommand {
    pub name: String,
    pub content: String,
    pub format: DisplayMode,
}

pub struct CommandStore {
    path: PathBuf,
    snapshot: Option<Vec<u8>>,
    pub entries: Vec<StoredCommand>,
}

impl CommandStore {
    pub fn open() -> Result<Self, String> {
        let path = std::env::current_exe()
            .map_err(|err| err.to_string())?
            .with_file_name("huaye_commands.json");
        Self::load(path)
    }

    fn load(path: PathBuf) -> Result<Self, String> {
        let snapshot = read_existing(&path)?;
        let entries: Vec<StoredCommand> = snapshot
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .map_err(|err| format!("常用命令文件格式无效: {err}"))?
            .unwrap_or_default();
        if entries.len() > MAX_COMMANDS {
            return Err(format!("常用命令最多保存 {MAX_COMMANDS} 条"));
        }
        Ok(Self {
            path,
            snapshot,
            entries,
        })
    }

    pub fn save(&mut self, entries: Vec<StoredCommand>) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&entries).map_err(|err| err.to_string())?;
        if entries.len() > MAX_COMMANDS || bytes.len() as u64 > MAX_BOOK_BYTES {
            return Err("常用命令已超出保存容量".to_owned());
        }
        if self.snapshot.as_deref() == Some(&bytes) {
            return Ok(());
        }
        let pending = self.path.with_extension("json.pending");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&pending)
            .map_err(|err| err.to_string())?;
        // 同目录的待写文件也用于协调并行保存，提交前再校验读取到的版本。
        file.try_lock()
            .map_err(|err| format!("常用命令正在保存，请重试: {err}"))?;
        if read_existing(&self.path)? != self.snapshot {
            return Err("常用命令已在其他窗口中修改，请重新打开面板后再编辑".to_owned());
        }
        file.set_len(0)
            .and_then(|_| file.write_all(&bytes))
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&pending, &self.path))
            .map_err(|err| format!("常用命令保存失败: {err}"))?;
        self.entries = entries;
        self.snapshot = Some(bytes);
        Ok(())
    }
}

fn read_existing(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.to_string()),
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
mod tests {
    use super::*;

    #[test]
    fn commands_round_trip_and_conflicting_instances_keep_the_saved_version() {
        let path = std::env::temp_dir().join(format!("huaye-commands-{}.json", std::process::id()));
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
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("json.pending"));
    }
}
