//! The remembered monitor choice.
//!
//! Kept as a tiny `key = value` text file so it can be read, edited and
//! diffed by hand. Nothing secret is stored here.

use std::path::{Path, PathBuf};

/// How the client window fills the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenMode {
    /// Borderless window covering the monitor; the default.
    Borderless,
    /// Exclusive fullscreen through the swap chain; experimental.
    Exclusive,
}

impl FullscreenMode {
    pub fn from_label(label: &str) -> Option<Self> {
        match label.to_ascii_lowercase().as_str() {
            "borderless" | "windowed" => Some(Self::Borderless),
            "exclusive" => Some(Self::Exclusive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Borderless => "borderless",
            Self::Exclusive => "exclusive",
        }
    }
}

/// Persisted settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientConfig {
    /// Monitor device name, for example `\\.\DISPLAY2`.
    pub monitor: Option<String>,
    pub mode: Option<FullscreenMode>,
    /// Keep the window above other windows. This is a normal display option for
    /// a second screen; it is not a way to hide system notifications.
    pub topmost: bool,
    pub range: Option<String>,
}

impl ClientConfig {
    pub fn parse(text: &str) -> Self {
        let mut config = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "monitor" if !value.is_empty() => config.monitor = Some(value.to_string()),
                "mode" => config.mode = FullscreenMode::from_label(value),
                "topmost" => config.topmost = matches!(value, "1" | "true" | "yes"),
                "range" if !value.is_empty() => config.range = Some(value.to_string()),
                _ => {}
            }
        }
        config
    }

    pub fn render(&self) -> String {
        let mut out = String::from("# second-screen client settings\n");
        if let Some(monitor) = &self.monitor {
            out.push_str(&format!("monitor = {monitor}\n"));
        }
        if let Some(mode) = self.mode {
            out.push_str(&format!("mode = {}\n", mode.as_str()));
        }
        if let Some(range) = &self.range {
            out.push_str(&format!("range = {range}\n"));
        }
        out.push_str(&format!(
            "topmost = {}\n",
            if self.topmost { "1" } else { "0" }
        ));
        out
    }

    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.render())
    }
}

/// `%LOCALAPPDATA%\second-screen\client.conf` on Windows, a temp path elsewhere
/// so the tests never touch a real user profile.
pub fn config_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(base) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(base)
                .join("second-screen")
                .join("client.conf");
        }
    }
    std::env::temp_dir()
        .join("second-screen")
        .join("client.conf")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_settings() {
        let config = ClientConfig {
            monitor: Some(r"\\.\DISPLAY2".to_string()),
            mode: Some(FullscreenMode::Exclusive),
            topmost: true,
            range: Some("limited".to_string()),
        };
        let text = config.render();
        assert_eq!(ClientConfig::parse(&text), config);
    }

    #[test]
    fn tolerates_comments_blanks_and_garbage() {
        let text = "# comment\n\nmonitor = \\\\.\\DISPLAY1\nnonsense\nmode = BORDERLESS\n";
        let config = ClientConfig::parse(text);
        assert_eq!(config.monitor.as_deref(), Some(r"\\.\DISPLAY1"));
        assert_eq!(config.mode, Some(FullscreenMode::Borderless));
        assert!(!config.topmost);
    }

    #[test]
    fn unknown_mode_falls_back_to_default() {
        let config = ClientConfig::parse("mode = triplescreen\n");
        assert_eq!(config.mode, None);
    }

    #[test]
    fn save_and_load_use_the_same_text() {
        let dir = std::env::temp_dir().join(format!("ss-config-test-{}", std::process::id()));
        let path = dir.join("client.conf");
        let config = ClientConfig {
            monitor: Some(r"\\.\DISPLAY3".to_string()),
            mode: Some(FullscreenMode::Borderless),
            topmost: false,
            range: None,
        };
        config.save(&path).unwrap();
        assert_eq!(ClientConfig::load(&path), config);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = std::env::temp_dir().join("ss-config-missing/client.conf");
        assert_eq!(ClientConfig::load(&path), ClientConfig::default());
    }
}
