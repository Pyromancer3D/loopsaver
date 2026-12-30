use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// Whole picture visible, black bars where needed.
    Fit,
    /// Fill the screen, cropping edges.
    Fill,
    /// Fill the screen, ignoring proportions.
    Stretch,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub file: Option<PathBuf>,
    pub fit: Fit,
    /// Derive the position from the time of day so separate PCs line up.
    pub clock_sync: bool,
    /// Internet time server for clock sync, as a name or name:port.
    pub time_server: String,
    /// Command that locks the screen, for desktops without a built-in locker.
    pub lock_command: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config { file: None, fit: Fit::Fit, clock_sync: false, time_server: "time.cloudflare.com".into(), lock_command: None }
    }
}

#[cfg(unix)]
pub fn path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("loopsaver/config.json")
}
#[cfg(windows)]
pub fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Loopsaver").join("config.json")
}

impl Config {
    pub fn load() -> Config {
        let Ok(text) = std::fs::read_to_string(path()) else { return Config::default() };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("loopsaver: ignoring unreadable settings file: {e}");
            Config::default()
        })
    }
    pub fn save(&self) -> anyhow::Result<()> {
        let p = path();
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}
