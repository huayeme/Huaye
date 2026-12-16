use super::{explicit_path, portable_subdirectory, program_directory, read_portable_file};
use super::{resolve_portable_path, theme::ThemeConfig, write_atomic};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const CONFIG_FILE: &str = "comet_config.json";
const LEGACY_CONFIG_FILE: &str = "huaye_config.json";
const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
pub const DEFAULT_CAPTURE_DIRECTORY: &str = "data";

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
            portable_subdirectory(DEFAULT_CAPTURE_DIRECTORY)
        } else {
            explicit_path(&self.directory)
        }
    }

    pub fn uses_default_directory(&self) -> bool {
        self.directory.trim().trim_matches('"').trim().is_empty()
    }

    pub fn default_directory() -> io::Result<PathBuf> {
        let path = program_directory()?.join(DEFAULT_CAPTURE_DIRECTORY);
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

pub struct ConfigFile {
    path: PathBuf,
    snapshots: Mutex<ConfigSnapshots>,
}

struct ConfigSnapshots {
    current: Option<Vec<u8>>,
    legacy: Option<Vec<u8>>,
}

fn read_config(path: &Path) -> Result<Option<Vec<u8>>, String> {
    read_portable_file(path, |path| {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "配置文件超过 2 MiB",
            ));
        }
        Ok(bytes)
    })
    .map_err(|error| format!("配置读取失败（{}）: {error}", path.display()))
}

impl ConfigFile {
    pub fn open() -> Result<(AppConfig, Self), String> {
        Self::open_at(AppConfig::get_config_path().map_err(|error| error.to_string())?)
    }

    fn open_at(path: PathBuf) -> Result<(AppConfig, Self), String> {
        let current = read_config(&path)?;
        let legacy_path = path.with_file_name(LEGACY_CONFIG_FILE);
        let legacy = if current.is_none() {
            read_config(&legacy_path)?
        } else {
            None
        };
        let config = match current.as_deref().or(legacy.as_deref()) {
            Some(bytes) => {
                let source = if current.is_some() {
                    &path
                } else {
                    &legacy_path
                };
                let invalid = |err: &dyn std::fmt::Display| {
                    format!("配置格式无效（{}）: {err}", source.display())
                };
                let text = std::str::from_utf8(bytes).map_err(|err| invalid(&err))?;
                AppConfig::from_saved_json(text).map_err(|err| invalid(&err))?
            }
            None => AppConfig::default(),
        };
        Ok((
            config,
            Self {
                path,
                snapshots: Mutex::new(ConfigSnapshots { current, legacy }),
            },
        ))
    }

    pub fn save(&self, config: &AppConfig) -> Result<(), String> {
        let bytes =
            serde_json::to_vec_pretty(config).map_err(|err| format!("配置序列化失败: {err}"))?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err("配置文件超过 2 MiB，未保存".to_owned());
        }
        let mut snapshots = self.snapshots.lock().map_err(|err| err.to_string())?;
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
            .map_err(|err| format!("无法打开配置锁: {err}"))?;
        lock.try_lock()
            .map_err(|err| format!("其他窗口正在保存配置: {err}"))?;
        if read_config(&self.path)? != snapshots.current
            || (snapshots.current.is_none()
                && read_config(&self.path.with_file_name(LEGACY_CONFIG_FILE))? != snapshots.legacy)
        {
            return Err(
                "配置已被其他窗口或程序修改。本窗口没有覆盖该文件，重新启动后可继续保存。"
                    .to_owned(),
            );
        }
        if snapshots.current.as_deref() != Some(&bytes) {
            replace_config(&self.path, &bytes).map_err(|err| format!("配置写入失败: {err}"))?;
            snapshots.current = Some(bytes);
            snapshots.legacy = None;
        }
        Ok(())
    }
}

impl AppConfig {
    fn get_config_path() -> io::Result<PathBuf> {
        Ok(program_directory()?.join(CONFIG_FILE))
    }

    #[cfg(test)]
    fn load_from(path: &Path) -> Result<Self, String> {
        ConfigFile::open_at(path.to_path_buf()).map(|(config, _)| config)
    }

    fn from_saved_json(content: &str) -> serde_json::Result<Self> {
        let mut config: Self = serde_json::from_str(content)?;
        config.theme.validate().map_err(|message| {
            serde_json::Error::io(io::Error::new(io::ErrorKind::InvalidData, message))
        })?;
        let defaults = CapturePreferences::default();
        if config.capture_preferences.segment_size_mib == 0 {
            config.capture_preferences.segment_size_mib = defaults.segment_size_mib;
        }
        if config.capture_preferences.segment_duration_minutes == 0 {
            config.capture_preferences.segment_duration_minutes = defaults.segment_duration_minutes;
        }
        let new_stock_theme = ThemeConfig::default();
        let radii = (config.theme.ui_rounding, config.theme.corner_proportion);
        let current_radii = (
            new_stock_theme.ui_rounding,
            new_stock_theme.corner_proportion,
        );
        let palette = (config.theme.bg_color, config.theme.widget_bg_color);
        let stock_palettes = [
            (new_stock_theme.bg_color, new_stock_theme.widget_bg_color),
            (new_stock_theme.bg_color, egui::Color32::from_gray(250)),
            (
                egui::Color32::from_rgb(243, 245, 249),
                egui::Color32::from_rgb(241, 244, 249),
            ),
        ];

        // 只更新与往版预设完全相同的样式，保留自定义主题和窗口行为。
        if [current_radii, (12, 0.60), (20, 0.92)].contains(&radii)
            && stock_palettes.contains(&palette)
            && config.theme
                == (ThemeConfig {
                    ui_rounding: radii.0,
                    corner_proportion: radii.1,
                    bg_color: palette.0,
                    widget_bg_color: palette.1,
                    ..new_stock_theme.clone()
                })
        {
            config.theme = new_stock_theme;
        }

        Ok(config)
    }

    #[cfg(test)]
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

    #[test]
    fn config_store_rejects_a_stale_snapshot_and_keeps_invalid_files() {
        let path = config_test_path("conflict");
        let (mut config, first) = ConfigFile::open_at(path.clone()).unwrap();
        let (_, stale) = ConfigFile::open_at(path.clone()).unwrap();
        config.drag_transparent_enabled = false;
        first.save(&config).unwrap();
        assert!(stale.save(&AppConfig::default()).is_err());
        assert!(
            !AppConfig::load_from(&path)
                .unwrap()
                .drag_transparent_enabled
        );

        let invalid = br#"{"theme":{"ui_spacing":9999}}"#;
        fs::write(&path, invalid).unwrap();
        assert!(ConfigFile::open_at(path.clone()).is_err());
        assert!(first.save(&config).is_err());
        assert_eq!(fs::read(&path).unwrap(), invalid);
        fs::remove_file(path.with_extension("json.lock")).unwrap();
        remove_config_test_path(&path);
    }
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
        for directory in ["保存记录", "captures"] {
            preferences.directory = directory.into();
            assert_eq!(
                preferences.prepare_directory().unwrap(),
                program_directory().unwrap().join(directory)
            );
        }

        let absolute = std::env::temp_dir().join("Comet 串口");
        preferences.directory = format!("  \"{}\"  ", absolute.display());
        assert_eq!(preferences.prepare_directory().unwrap(), absolute);
    }

    #[test]
    fn saved_stock_themes_use_current_defaults_without_resetting_window_behavior() {
        let defaults = ThemeConfig::default();
        for (bg_color, widget_bg_color, ui_rounding, corner_proportion) in [
            (
                defaults.bg_color,
                egui::Color32::from_gray(250),
                defaults.ui_rounding,
                defaults.corner_proportion,
            ),
            (
                egui::Color32::from_rgb(243, 245, 249),
                egui::Color32::from_rgb(241, 244, 249),
                12,
                0.60,
            ),
            (
                egui::Color32::from_rgb(243, 245, 249),
                egui::Color32::from_rgb(241, 244, 249),
                20,
                0.92,
            ),
        ] {
            let old = AppConfig {
                theme: ThemeConfig {
                    bg_color,
                    widget_bg_color,
                    ui_rounding,
                    corner_proportion,
                    ..defaults.clone()
                },
                drag_transparent_enabled: false,
                ..AppConfig::default()
            };
            let json = serde_json::to_string(&old).unwrap();
            let saved = AppConfig::from_saved_json(&json).unwrap();
            assert!(saved.theme == defaults);
            assert!(!saved.drag_transparent_enabled);
        }
    }

    #[test]
    fn saved_custom_theme_preserves_explicit_radii() {
        let mut old = AppConfig::default();
        old.theme.ui_rounding = 20;
        old.theme.corner_proportion = 0.92;
        old.theme.bg_color = egui::Color32::from_rgb(243, 245, 249);
        old.theme.widget_bg_color = egui::Color32::from_rgb(241, 244, 249);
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
