use super::{read_portable_file, theme::ThemeConfig};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const CONFIG_FILE: &str = "comet_config.json";
const LEGACY_CONFIG_FILE: &str = "huaye_config.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayMode {
    #[default]
    Ascii,
    Hex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialPreferences {
    pub receive_format: DisplayMode,
    pub send_format: DisplayMode,
    pub show_timestamp: bool,
    pub auto_scroll: bool,
    pub append_crlf: bool,
}

impl Default for SerialPreferences {
    fn default() -> Self {
        Self {
            receive_format: DisplayMode::Ascii,
            send_format: DisplayMode::Ascii,
            show_timestamp: false,
            auto_scroll: true,
            append_crlf: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapturePreferences {
    pub raw: bool,
    pub readable: bool,
    pub directory: String,
}

impl CapturePreferences {
    pub fn enabled(&self) -> bool {
        self.raw || self.readable
    }

    pub fn directory_path(&self) -> PathBuf {
        let path = self.directory.trim();
        let path = path
            .strip_prefix('"')
            .and_then(|path| path.strip_suffix('"'))
            .unwrap_or(path);
        program_directory().join(if path.is_empty() { "captures" } else { path })
    }
}

fn program_directory() -> PathBuf {
    env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 全局应用配置
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeConfig,
    pub drag_transparent_enabled: bool,
    pub serial_preferences: SerialPreferences,
    pub capture_preferences: CapturePreferences,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeConfig::default(),
            drag_transparent_enabled: true,
            serial_preferences: SerialPreferences::default(),
            capture_preferences: CapturePreferences::default(),
        }
    }
}

impl AppConfig {
    /// 获取绿色配置文件的路径 (存放在当前 exe 目录下)
    fn get_config_path() -> PathBuf {
        program_directory().join(CONFIG_FILE)
    }

    /// 启动时加载配置
    pub fn load() -> Self {
        Self::load_from(&Self::get_config_path()).unwrap_or_else(|error| {
            tracing::warn!("{error}");
            Self::default()
        })
    }

    fn load_from(path: &Path) -> Result<Self, String> {
        let read = |path: &Path| {
            let content = read_portable_file(path, |path| fs::read_to_string(path))
                .map_err(|error| format!("配置读取失败（{}）: {error}", path.display()))?;
            content
                .map(|content| {
                    Self::from_saved_json(&content)
                        .map_err(|error| format!("配置格式无效（{}）: {error}", path.display()))
                })
                .transpose()
        };
        if let Some(config) = read(path)? {
            return Ok(config);
        }
        Ok(read(&path.with_file_name(LEGACY_CONFIG_FILE))?.unwrap_or_default())
    }

    fn from_saved_json(content: &str) -> serde_json::Result<Self> {
        let mut config: Self = serde_json::from_str(content)?;
        let new_stock_theme = ThemeConfig::default();
        let old_radii = (config.theme.ui_rounding, config.theme.corner_proportion);

        // 只更新与往版预设完全相同的样式，保留自定义主题和窗口行为。
        if [(12, 0.60), (20, 0.92)].contains(&old_radii)
            && config.theme
                == (ThemeConfig {
                    ui_rounding: old_radii.0,
                    corner_proportion: old_radii.1,
                    ..new_stock_theme.clone()
                })
        {
            config.theme = new_stock_theme;
        }

        Ok(config)
    }

    /// 保存配置到本地，返回错误信息（如有）
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::get_config_path())
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("配置序列化失败: {}", e))?;
        replace_config(path, json.as_bytes()).map_err(|e| format!("配置写入失败: {e}"))
    }
}

fn replace_config(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (target, permissions) = match fs::symlink_metadata(path) {
        Ok(metadata) => {
            // Preserve an existing symlink by replacing the resolved file in its
            // own directory. A dangling link is reported without replacing it.
            let target = fs::canonicalize(path)?;
            if metadata.file_type().is_symlink()
                && fs::canonicalize(path.with_file_name(LEGACY_CONFIG_FILE))
                    .is_ok_and(|legacy| legacy == target)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "新配置文件链接到旧配置文件",
                ));
            }
            let current = OpenOptions::new().write(true).open(&target)?;
            let permissions = current.metadata()?.permissions();
            if permissions.readonly() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "配置文件为只读",
                ));
            }
            (target, Some(permissions))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (path.to_path_buf(), None),
        Err(error) => return Err(error),
    };
    static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);
    let (temporary, mut file) = loop {
        let suffix = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
        let temporary = target.with_file_name(format!(
            ".comet-config-{}-{suffix}.pending",
            std::process::id()
        ));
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
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, &target));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_config_serialization() {
        let config = AppConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("theme"));

        let deserialized: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.theme.name, "极简纯白");
    }

    #[test]
    fn serial_preferences_round_trip_and_old_configs_supply_defaults() {
        let previous =
            AppConfig::from_saved_json(r#"{ "drag_transparent_enabled": false }"#).unwrap();
        assert_eq!(previous.serial_preferences, SerialPreferences::default());
        let options = SerialPreferences {
            receive_format: DisplayMode::Hex,
            show_timestamp: true,
            append_crlf: true,
            ..SerialPreferences::default()
        };
        let json = serde_json::to_string(&AppConfig {
            serial_preferences: options,
            ..previous
        })
        .unwrap();
        assert_eq!(
            AppConfig::from_saved_json(&json)
                .unwrap()
                .serial_preferences,
            options
        );
    }

    #[test]
    fn capture_preferences_default_off_and_round_trip_independently() {
        let previous =
            AppConfig::from_saved_json(r#"{ "drag_transparent_enabled": false }"#).unwrap();
        assert_eq!(previous.capture_preferences, CapturePreferences::default());
        assert!(!previous.capture_preferences.enabled());

        let previous =
            AppConfig::from_saved_json(r#"{ "capture_preferences": {"readable": true}}"#).unwrap();
        assert!(previous.capture_preferences.readable);
        assert!(!previous.capture_preferences.raw);
        assert!(previous.capture_preferences.directory.is_empty());

        let preferences = CapturePreferences {
            raw: true,
            readable: false,
            directory: "串口归档".to_owned(),
        };
        let json = serde_json::to_string(&AppConfig {
            capture_preferences: preferences.clone(),
            ..AppConfig::default()
        })
        .unwrap();
        assert_eq!(
            AppConfig::from_saved_json(&json)
                .unwrap()
                .capture_preferences,
            preferences,
        );
    }

    #[test]
    fn capture_directory_accepts_pasted_absolute_and_portable_relative_paths() {
        let mut preferences = CapturePreferences::default();
        assert_eq!(
            preferences.directory_path(),
            program_directory().join("captures")
        );
        preferences.directory = "保存记录".into();
        assert_eq!(
            preferences.directory_path(),
            program_directory().join("保存记录")
        );

        let absolute = std::env::temp_dir().join("Comet 串口");
        preferences.directory = format!("  \"{}\"  ", absolute.display());
        assert_eq!(preferences.directory_path(), absolute);
    }

    #[test]
    fn saved_stock_radii_use_current_defaults_without_resetting_window_behavior() {
        for (ui_rounding, corner_proportion) in [(12, 0.60), (20, 0.92)] {
            let old = AppConfig {
                theme: ThemeConfig {
                    ui_rounding,
                    corner_proportion,
                    ..ThemeConfig::default()
                },
                drag_transparent_enabled: false,
                ..AppConfig::default()
            };
            let json = serde_json::to_string(&old).unwrap();
            let saved = AppConfig::from_saved_json(&json).unwrap();
            assert!(saved.theme == ThemeConfig::default());
            assert!(!saved.drag_transparent_enabled);
        }
    }

    #[test]
    fn saved_custom_theme_preserves_explicit_radii() {
        let mut old = AppConfig::default();
        old.theme.ui_rounding = 20;
        old.theme.corner_proportion = 0.92;
        old.theme.body_font_size = 19;
        let json = serde_json::to_string(&old).unwrap();
        let saved = AppConfig::from_saved_json(&json).unwrap();
        assert!(saved.theme == old.theme);
    }

    #[test]
    fn test_get_config_path_format() {
        let path = AppConfig::get_config_path();
        assert_eq!(path.file_name().unwrap(), CONFIG_FILE);
    }

    #[test]
    fn new_config_takes_priority_and_saving_preserves_the_legacy_file() {
        let path = config_test_path("rename");
        let legacy = path.with_file_name(LEGACY_CONFIG_FILE);
        assert!(
            AppConfig::load_from(&path)
                .unwrap()
                .drag_transparent_enabled
        );
        let original = br#"{"drag_transparent_enabled":false}"#;
        fs::write(&legacy, original).unwrap();
        let mut config = AppConfig::load_from(&path).unwrap();
        assert!(!config.drag_transparent_enabled);
        assert!(!path.exists());
        config.drag_transparent_enabled = true;
        config.save_to(&path).unwrap();
        assert!(
            AppConfig::load_from(&path)
                .unwrap()
                .drag_transparent_enabled
        );
        assert_eq!(fs::read(&legacy).unwrap(), original);
        fs::write(&path, b"invalid").unwrap();
        let error = AppConfig::load_from(&path).err().unwrap();
        assert!(error.contains(CONFIG_FILE));
        assert_eq!(fs::read(&legacy).unwrap(), original);
        fs::remove_file(legacy).unwrap();
        remove_config_test_path(&path);
    }

    #[test]
    fn saving_capture_settings_replaces_existing_config_and_leaves_no_pending_file() {
        let tmp_path = config_test_path("replace");
        let mut config = AppConfig::default();
        config.save_to(&tmp_path).unwrap();
        config.theme.name = "TestTheme".into();
        config.capture_preferences = CapturePreferences {
            raw: true,
            readable: true,
            directory: "串口归档".into(),
        };
        config.save_to(&tmp_path).unwrap();

        let loaded = AppConfig::from_saved_json(&fs::read_to_string(&tmp_path).unwrap()).unwrap();
        assert_eq!(loaded.theme.name, "TestTheme");
        assert_eq!(loaded.capture_preferences, config.capture_preferences);
        remove_config_test_path(&tmp_path);
    }

    #[test]
    fn failed_save_preserves_previous_capture_settings() {
        let tmp_path = config_test_path("read-only");
        let mut config = AppConfig::default();
        config.capture_preferences.raw = true;
        config.save_to(&tmp_path).unwrap();
        let before = fs::read(&tmp_path).unwrap();
        let permissions = fs::metadata(&tmp_path).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&tmp_path, readonly).unwrap();
        config.capture_preferences.raw = false;
        config.capture_preferences.readable = true;
        assert!(config.save_to(&tmp_path).is_err());
        assert_eq!(fs::read(&tmp_path).unwrap(), before);
        fs::set_permissions(&tmp_path, permissions).unwrap();
        remove_config_test_path(&tmp_path);
    }

    fn config_test_path(test: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/config-tests")
            .join(format!("{test}-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        directory.join(CONFIG_FILE)
    }

    fn remove_config_test_path(path: &Path) {
        let directory = path.parent().unwrap();
        assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
        fs::remove_file(path).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
