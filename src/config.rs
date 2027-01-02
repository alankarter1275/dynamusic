use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_CONFIG_TOML: &str = r#"# dynamusic configuration
# Any omitted key falls back to its built-in default.

[mpd]
# host = "127.0.0.1"
# port = 6600
# music_dir = "~/Music"

[commands]
music_client = "footclient-themed -e rmpc"
terminal = "footclient-themed"
wifi_tui = "footclient-themed -e impala"
bt_tui = "footclient-themed -e bluetui"
audio_tui = "footclient-themed -e wiremix"
power_tui = "footclient-themed -e jolt"

[visualizer]
# source = "auto" | "fifo" | "parec"
source = "auto"
fifo_path = "/tmp/mpd.fifo"
sample_rate = 44100
num_bars = 8
fps = 60

[ui]
collapsed_width = 180
expanded_width = 530
expanded_height = 430
margin_top = 8
# toast_corner = "top_right" | "under_pill"
toast_corner = "top_right"

[rooms]
drop_tray = true
action_center = true
clipboard = true
launcher = true
notifications = true
extras = true
"#;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub mpd: MpdConfig,
    pub commands: CommandsConfig,
    pub visualizer: VisualizerConfig,
    pub ui: UiConfig,
    pub rooms: RoomsConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MpdConfig {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub music_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CommandsConfig {
    pub music_client: String,
    pub terminal: String,
    pub wifi_tui: String,
    pub bt_tui: String,
    pub audio_tui: String,
    pub power_tui: String,
}

impl Default for CommandsConfig {
    fn default() -> Self {
        Self {
            music_client: "footclient-themed -e rmpc".to_string(),
            terminal: "footclient-themed".to_string(),
            wifi_tui: "footclient-themed -e impala".to_string(),
            bt_tui: "footclient-themed -e bluetui".to_string(),
            audio_tui: "footclient-themed -e wiremix".to_string(),
            power_tui: "footclient-themed -e jolt".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VisSource {
    #[default]
    Auto,
    Fifo,
    Parec,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct VisualizerConfig {
    pub source: VisSource,
    pub fifo_path: String,
    pub sample_rate: u32,
    pub num_bars: usize,
    pub fps: u32,
}

impl Default for VisualizerConfig {
    fn default() -> Self {
        Self {
            source: VisSource::Auto,
            fifo_path: "/tmp/mpd.fifo".to_string(),
            sample_rate: 44100,
            num_bars: 8,
            fps: 60,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToastCorner {
    #[default]
    TopRight,
    UnderPill,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UiConfig {
    pub collapsed_width: i32,
    pub expanded_width: i32,
    pub expanded_height: i32,
    pub margin_top: i32,
    pub toast_corner: ToastCorner,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            collapsed_width: 180,
            expanded_width: 530,
            expanded_height: 430,
            margin_top: 8,
            toast_corner: ToastCorner::TopRight,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RoomsConfig {
    pub drop_tray: bool,
    pub action_center: bool,
    pub clipboard: bool,
    pub launcher: bool,
    pub notifications: bool,
    pub extras: bool,
}

impl Default for RoomsConfig {
    fn default() -> Self {
        Self {
            drop_tray: true,
            action_center: true,
            clipboard: true,
            launcher: true,
            notifications: true,
            extras: true,
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn xdg_config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"))
}

// Reserved for M1–M6 cache directories.
#[allow(dead_code)]
fn xdg_cache_home() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cache"))
}

pub fn config_dir() -> PathBuf {
    xdg_config_home().join("dynamusic")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn style_path() -> PathBuf {
    config_dir().join("style.css")
}

pub fn legacy_style_path() -> PathBuf {
    xdg_config_home().join("wayland-widget").join("style.css")
}

// Reserved for M1–M6 cache directories.
#[allow(dead_code)]
pub fn cache_dir() -> PathBuf {
    xdg_cache_home().join("dynamusic")
}

pub fn load_or_create() -> Config {
    let path = config_path();
    if !path.exists() {
        if let Some(parent) = path.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                eprintln!(
                    "dynamusic: failed to create config directory {}: {}",
                    parent.display(),
                    err
                );
                return Config::default();
            }
        }
        if let Err(err) = fs::write(&path, DEFAULT_CONFIG_TOML) {
            eprintln!(
                "dynamusic: failed to write default config {}: {}",
                path.display(),
                err
            );
        }
        return Config::default();
    }
    load_from_path(&path)
}

pub fn load_from_path(path: &Path) -> Config {
    let contents = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!(
                "dynamusic: failed to read config {}: {}",
                path.display(),
                err
            );
            return Config::default();
        }
    };
    match toml::from_str::<Config>(&contents) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!(
                "dynamusic: failed to parse config {}: {}",
                path.display(),
                err
            );
            Config::default()
        }
    }
}

pub fn ensure_style_file(target: &Path, legacy: &Path, default_css: &str) -> PathBuf {
    if target.exists() {
        return target.to_path_buf();
    }
    if let Some(parent) = target.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!(
                "dynamusic: failed to create style directory {}: {}",
                parent.display(),
                err
            );
            return target.to_path_buf();
        }
    }
    if legacy.exists() {
        match fs::copy(legacy, target) {
            Ok(_) => return target.to_path_buf(),
            Err(err) => eprintln!(
                "dynamusic: failed to migrate legacy style {} to {}: {}",
                legacy.display(),
                target.display(),
                err
            ),
        }
    }
    if let Err(err) = fs::write(target, default_css) {
        eprintln!(
            "dynamusic: failed to write default style {}: {}",
            target.display(),
            err
        );
    }
    target.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_default_config_roundtrips_toml() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.visualizer.sample_rate, 44100);
        assert_eq!(parsed.visualizer.num_bars, 8);
        assert_eq!(parsed.ui.expanded_width, 530);
        assert_eq!(parsed.ui.expanded_height, 430);
    }

    #[test]
    fn test_partial_toml_uses_defaults() {
        let parsed: Config = toml::from_str("[visualizer]\nsample_rate = 48000\n").unwrap();
        assert_eq!(parsed.visualizer.sample_rate, 48000);
        assert_eq!(parsed.visualizer.fifo_path, "/tmp/mpd.fifo");
        assert!(parsed.rooms.drop_tray);
    }

    #[test]
    fn test_ensure_style_file_migrates_legacy() {
        let tmp = std::env::temp_dir().join(format!("dyn_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let target = tmp.join("dynamusic/style.css");
        let legacy = tmp.join("wayland-widget/style.css");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, "/* legacy */").unwrap();
        ensure_style_file(&target, &legacy, "/* default */");
        assert_eq!(fs::read_to_string(&target).unwrap(), "/* legacy */");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_ensure_style_file_writes_default_when_missing() {
        let tmp = std::env::temp_dir().join(format!("dyn_cfg_def_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let target = tmp.join("dynamusic/style.css");
        let legacy = tmp.join("wayland-widget/style.css");
        ensure_style_file(&target, &legacy, "/* default */");
        assert_eq!(fs::read_to_string(&target).unwrap(), "/* default */");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_corrupt_toml_falls_back_to_default() {
        let tmp = std::env::temp_dir().join(format!("dyn_cfg_bad_{}.toml", std::process::id()));
        fs::write(&tmp, "not = [valid toml").unwrap();
        let cfg = load_from_path(&tmp);
        assert_eq!(cfg.visualizer.num_bars, 8);
        let _ = fs::remove_file(&tmp);
    }
}
