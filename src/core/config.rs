use super::{explicit_path, portable_subdirectory, program_directory, read_portable_file};
use super::{resolve_portable_path, theme::ThemeConfig, write_atomic};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapturePreferences {
    pub raw: bool,
    pub readable: bool,
    pub directory: String,
    pub segment_size_mib: u32,
    pub segment_duration_minutes: u32,
}

impl Default for CapturePreferences {
    fn default() -> Self {
        Self {
            raw: false,
            readable: false,
            directory: String::new(),
            segment_size_mib: 64,
            segment_duration_minutes: 30,
        }
    }
}

impl CapturePreferences {
    pub fn enabled(&self) -> bool {
        self.raw || self.readable
    }

    pub fn prepare_directory(&self) -> io::Result<PathBuf> {
        if self.uses_default_directory() {
            portable_subdirectory("captures")
        } else {
            explicit_path(&self.directory)
        }
    }

    pub fn uses_default_directory(&self) -> bool {
        self.directory.trim().trim_matches('"').trim().is_empty()
    }

    pub fn default_directory() -> io::Result<PathBuf> {
        let path = program_directory()?.join("captures");
        Ok(resolve_portable_path(&path).ok().flatten().unwrap_or(path))
    }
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
    fn get_config_path() -> io::Result<PathBuf> {
        Ok(program_directory()?.join(CONFIG_FILE))
    }

    /// 启动时加载配置
    pub fn load() -> Self {
        Self::get_config_path()
            .map_err(|error| error.to_string())
            .and_then(|path| Self::load_from(&path))
            .unwrap_or_else(|error| {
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
        let defaults = CapturePreferences::default();
        if config.capture_preferences.segment_size_mib == 0 {
            config.capture_preferences.segment_size_mib = defaults.segment_size_mib;
        }
        if config.capture_preferences.segment_duration_minutes == 0 {
            config.capture_preferences.segment_duration_minutes = defaults.segment_duration_minutes;
        }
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
        let path = Self::get_config_path().map_err(|error| error.to_string())?;
        self.save_to(&path)
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("配置序列化失败: {}", e))?;
        replace_config(path, json.as_bytes()).map_err(|e| format!("配置写入失败: {e}"))
    }
}

fn replace_config(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (target, permissions) = match resolve_portable_path(path)? {
        Some(target) => {
            if fs::canonicalize(path.with_file_name(LEGACY_CONFIG_FILE))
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
        None => (path.to_path_buf(), None),
    };
    write_atomic(&target, bytes, permissions)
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
            segment_size_mib: 128,
            segment_duration_minutes: 15,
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
        preferences.directory = "保存记录".into();
        assert_eq!(
            preferences.prepare_directory().unwrap(),
            program_directory().unwrap().join("保存记录")
        );

        let absolute = std::env::temp_dir().join("Comet 串口");
        preferences.directory = format!("  \"{}\"  ", absolute.display());
        assert_eq!(preferences.prepare_directory().unwrap(), absolute);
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
        let path = AppConfig::get_config_path().unwrap();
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
            ..CapturePreferences::default()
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
        let directory = crate::core::program_directory()
            .unwrap()
            .join("test-data")
            .join("config")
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
