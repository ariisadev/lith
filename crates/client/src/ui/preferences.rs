use crate::recorder::Settings;
use iced::{Color, Theme, theme::Palette};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub settings: Settings,
    pub mode: String,
    pub accent: String,
    pub export_presets: Vec<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            mode: "System".into(),
            accent: "Lavender".into(),
            export_presets: ["8", "10", "25"].map(String::from).to_vec(),
        }
    }
}

impl Preferences {
    pub fn validate(&self) -> Result<(), String> {
        self.settings.validate().map_err(|e| e.to_string())?;
        if !matches!(self.mode.as_str(), "System" | "Dark" | "Light")
            || !matches!(self.accent.as_str(), "Lavender" | "Blue" | "Teal")
        {
            return Err("Invalid appearance settings".into());
        }
        if !(1..=8).contains(&self.export_presets.len())
            || self
                .export_presets
                .iter()
                .any(|value| crate::smart_export::target_bytes(value).is_err())
        {
            return Err("Set 1–8 export presets between 0.01 and 10000 MB".into());
        }
        Ok(())
    }

    pub fn theme(&self, system_dark: bool) -> Theme {
        let dark = match self.mode.as_str() {
            "Dark" => true,
            "Light" => false,
            _ => system_dark,
        };
        let mut palette = if dark { Palette::DARK } else { Palette::LIGHT };
        palette.background = if dark {
            Color::from_rgb8(26, 25, 35)
        } else {
            Color::from_rgb8(247, 246, 252)
        };
        palette.text = if dark {
            Color::from_rgb8(236, 234, 245)
        } else {
            Color::from_rgb8(35, 32, 48)
        };
        palette.primary = match self.accent.as_str() {
            "Blue" => Color::from_rgb8(75, 135, 224),
            "Teal" => Color::from_rgb8(39, 155, 147),
            _ if dark => Color::from_rgb8(166, 148, 240),
            _ => Color::from_rgb8(115, 91, 190),
        };
        Theme::custom("Lith", palette)
    }
}

fn path() -> Result<PathBuf, String> {
    #[cfg(unix)]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .ok_or("No configuration directory available")?;
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("APPDATA is unavailable")?;
    Ok(base
        .join(if cfg!(windows) { "Lith" } else { "lith" })
        .join("settings.toml"))
}

pub fn load() -> Result<Preferences, String> {
    let path = path()?;
    let data = match fs::read_to_string(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(e.to_string()),
    };
    parse(&data)
}

fn parse(data: &str) -> Result<Preferences, String> {
    let mut prefs: Preferences = toml::from_str(data).map_err(|e| e.to_string())?;
    prefs.settings.microphone.volume = prefs.settings.microphone.volume.min(100);
    prefs.validate()?;
    Ok(prefs)
}

pub fn save(prefs: &Preferences) -> Result<(), String> {
    prefs.validate()?;
    let data = toml::to_string_pretty(prefs).map_err(|e| e.to_string())?;
    let path = path()?;
    let dir = path.parent().ok_or("Invalid configuration path")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let temp = dir.join(format!(".settings-{}-{nonce}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temp).map_err(|e| e.to_string())?;
    let result = (|| {
        file.write_all(data.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &path)
    })();
    let _ = fs::remove_file(temp);
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preferences_round_trip_and_validate() {
        let mut prefs = Preferences::default();
        prefs.settings.microphone.source = "usb-mic-1".into();
        prefs.settings.audio_tracks = crate::recorder::AudioTrackMode::Separate;
        let data = toml::to_string(&prefs).unwrap();
        let mut loaded: Preferences = toml::from_str(&data).unwrap();
        assert!(loaded.validate().is_ok());
        assert_eq!(loaded.settings.microphone.source, "usb-mic-1");
        assert_eq!(
            loaded.settings.audio_tracks,
            crate::recorder::AudioTrackMode::Separate
        );
        loaded.settings.filename_prefix = "../bad".into();
        assert!(loaded.validate().is_err());
    }

    #[test]
    fn clamps_invalid_microphone_gain_when_loading() {
        let mut prefs = Preferences::default();
        prefs.settings.microphone.volume = 255;
        let loaded = parse(&toml::to_string(&prefs).unwrap()).unwrap();
        assert_eq!(loaded.settings.microphone.volume, 100);
    }
}
