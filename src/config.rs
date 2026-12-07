//! Configuration and XDG paths.
//!
//! Everything lives under the usual XDG directories:
//!
//! * config:  `~/.config/ou-clip/config.toml`
//! * data:    `~/.local/share/ou-clip/history.db`
//! * runtime: `$XDG_RUNTIME_DIR/ou-clip/daemon.sock`

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const APP_DIR: &str = "ou-clip";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeMode::Auto => "auto",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub history: HistoryConfig,
    pub daemon: DaemonConfig,
    pub paste: PasteConfig,
    pub ui: UiConfig,
}

impl Config {
    /// Load the user config, falling back to defaults when it does not exist.
    pub fn load() -> Self {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut config) => {
                    config.sanitize();
                    config
                }
                Err(error) => {
                    log::warn!("invalid config {}: {error}; using defaults", path.display());
                    Config::default()
                }
            },
            Err(error) if error.kind() == ErrorKind::NotFound => Config::default(),
            Err(error) => {
                log::warn!("cannot read {}: {error}; using defaults", path.display());
                Config::default()
            }
        }
    }

    /// Write a commented-free default config the first time the daemon runs.
    pub fn write_default_if_missing(&self) -> Result<()> {
        let path = config_path();
        if path.exists() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self).context("serializing config")?;
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    fn sanitize(&mut self) {
        self.history.max_items = self.history.max_items.clamp(1, 100_000);
        self.history.max_total_bytes = self.history.max_total_bytes.max(1024);
        let max_total = self.history.max_total_bytes;
        self.history.max_item_bytes = self.history.max_item_bytes.clamp(1, max_total);
        self.daemon.poll_interval_ms = self.daemon.poll_interval_ms.clamp(50, 10_000);
        self.paste.delay_ms = self.paste.delay_ms.min(5_000);
        self.ui.popup_width = self.ui.popup_width.clamp(320.0, 1600.0);
        self.ui.popup_height = self.ui.popup_height.clamp(240.0, 1400.0);
        self.ui.quick_limit = self.ui.quick_limit.clamp(1, 100);
        self.history
            .sensitive_patterns
            .retain(|pattern| !pattern.trim().is_empty());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    /// Maximum number of stored items. Pinned items are never trimmed.
    pub max_items: usize,
    /// Maximum total size of the history in bytes.
    pub max_total_bytes: u64,
    /// Items larger than this are ignored (a 10 MB screenshot still fits).
    pub max_item_bytes: u64,
    /// Case-insensitive substrings that mark an item as sensitive. Matching
    /// items are not stored at all.
    pub sensitive_patterns: Vec<String>,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            max_items: 500,
            max_total_bytes: 50 * 1024 * 1024,
            max_item_bytes: 10 * 1024 * 1024,
            sensitive_patterns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    /// How often the watcher checks its stop channel. Clipboard changes on
    /// X11 arrive as events, so this is not a polling latency.
    pub poll_interval_ms: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 500,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PasteConfig {
    /// Paste automatically after picking an item.
    pub auto_paste: bool,
    /// Command run to synthesize the paste key. `sh -c` is used.
    pub paste_command: String,
    /// Delay before running the command so the popup can hide and focus can
    /// return to the previous window.
    pub delay_ms: u64,
}

impl Default for PasteConfig {
    fn default() -> Self {
        Self {
            auto_paste: true,
            paste_command: "xdotool key --clearmodifiers ctrl+v".to_string(),
            delay_ms: 200,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// `auto` follows OU Desktop's day/night mode.
    pub theme: ThemeMode,
    /// Read accent and mode from `~/.config/ou-desktop/config.json`.
    pub respect_ou_desktop: bool,
    pub popup_width: f32,
    pub popup_height: f32,
    /// Open the popup at the mouse pointer instead of the screen centre.
    pub popup_at_cursor: bool,
    /// Number of entries shown by the quick (`Super+V`) variant.
    pub quick_limit: usize,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Auto,
            respect_ou_desktop: true,
            popup_width: 560.0,
            popup_height: 520.0,
            popup_at_cursor: true,
            quick_limit: 10,
        }
    }
}

fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| home_dir().join(".config"))
        .join(APP_DIR)
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| home_dir().join(".local/share"))
        .join(APP_DIR)
}

pub fn db_path() -> PathBuf {
    data_dir().join("history.db")
}

/// Runtime directory for the daemon socket and lock file.
pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join(APP_DIR);
        }
    }
    PathBuf::from(format!("/tmp/{}-{}", APP_DIR, unsafe { libc::geteuid() }))
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("daemon.sock")
}

pub fn lock_path() -> PathBuf {
    runtime_dir().join("daemon.lock")
}

/// Create the runtime directory with owner-only permissions.
pub fn ensure_runtime_dir() -> Result<PathBuf> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Create the data directory.
pub fn ensure_data_dir() -> Result<PathBuf> {
    let dir = data_dir();
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let config = Config::default();
        assert_eq!(config.history.max_items, 500);
        assert!(config.paste.auto_paste);
        assert_eq!(config.ui.theme, ThemeMode::Auto);
    }

    #[test]
    fn partial_toml_keeps_defaults() {
        let mut config: Config = toml::from_str("[history]\nmax_items = 12\n").unwrap();
        config.sanitize();
        assert_eq!(config.history.max_items, 12);
        assert_eq!(config.history.max_total_bytes, 50 * 1024 * 1024);
    }

    #[test]
    fn sanitize_clamps_bad_values() {
        let mut config = Config::default();
        config.history.max_items = 0;
        config.history.max_total_bytes = 10;
        config.history.max_item_bytes = 10_000;
        config.ui.quick_limit = 0;
        config.sanitize();
        assert_eq!(config.history.max_items, 1);
        assert_eq!(config.history.max_total_bytes, 1024);
        assert_eq!(config.history.max_item_bytes, 1024);
        assert_eq!(config.ui.quick_limit, 1);
    }

    #[test]
    fn roundtrips_through_toml() {
        let config = Config::default();
        let text = toml::to_string_pretty(&config).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.paste.paste_command, config.paste.paste_command);
    }
}
