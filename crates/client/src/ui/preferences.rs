use crate::desktop::Behavior;
use crate::recorder::Settings;
use iced::theme::palette::{Background, Extended, Pair};
use iced::{Color, Theme, theme::Palette};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub settings: Settings,
    pub mode: String,
    pub accent: String,
    pub export_presets: Vec<String>,
    /// On for new installations. Settings from before this existed keep it off.
    #[serde(default)]
    pub auto_game_detection: bool,
    pub behavior: Behavior,
    /// Steam app ids of games that do not turn instant replay on.
    pub never_replay_for: Vec<String>,
    /// Keeps the recording light steady instead of blinking.
    pub reduce_motion: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            mode: "System".into(),
            accent: "Lavender".into(),
            export_presets: ["8", "10", "25"].map(String::from).to_vec(),
            auto_game_detection: true,
            behavior: Behavior::default(),
            never_replay_for: Vec::new(),
            reduce_motion: false,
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
}

pub fn theme(mode: &str, accent: &str, system_dark: bool) -> Theme {
    let dark = match mode {
        "Dark" => true,
        "Light" => false,
        _ => system_dark,
    };
    let color = |dark_hex: u32, light_hex: u32| {
        let [_, r, g, b] = (if dark { dark_hex } else { light_hex }).to_be_bytes();
        Color::from_rgb8(r, g, b)
    };
    let pair = |background, text| Pair::new(background, text);
    // The accent on this theme's surfaces, and the same accent for the panel that inverts them.
    let ((dark_accent, dark_text), (light_accent, light_text)) = match accent {
        "Blue" => ((0xa9c8ff, 0x0e2c55), (0x2f5fb0, 0xffffff)),
        "Teal" => ((0x8fdcd3, 0x063733), (0x14706a, 0xffffff)),
        _ => ((0xcdbbff, 0x2a1659), (0x6848b8, 0xffffff)),
    };
    let palette = Palette {
        background: color(0x242321, 0xfbf8f1),
        text: color(0xf4eee1, 0x2a2826),
        primary: color(dark_accent, light_accent),
        success: color(0x9fdcb9, 0x24744c),
        warning: color(0xffcb7d, 0x8a5300),
        danger: color(0xffa3a3, 0xb42f3f),
    };
    Theme::custom_with_fn("Lith", palette, move |palette| {
        let mut extended = Extended::generate(palette);
        let tone = |dark, light| pair(color(dark, light), palette.text);
        // Greys with ivory on them, or ivory with greys around it: the window's backdrop, the
        // page, raised containers, controls and outlines.
        extended.background = Background {
            base: tone(0x242321, 0xfbf8f1),
            weakest: tone(0x181716, 0xd9d6cf),
            weaker: tone(0x181716, 0xd9d6cf),
            weak: tone(0x2f2d2b, 0xf1ede3),
            neutral: tone(0x3a3835, 0xe7e2d7),
            strong: tone(0x474440, 0xdcd6ca),
            stronger: tone(0x57534e, 0xcbc4b7),
            strongest: tone(0x87817a, 0x857e73),
        };
        extended.primary.base = pair(palette.primary, color(dark_text, light_text));
        // Ivory on grey and graphite on ivory, with the accent that is readable there.
        extended.primary.weak = pair(color(0xf0e9da, 0x353330), color(0x2a2826, 0xf6f0e3));
        extended.primary.strong = pair(
            color(light_accent, dark_accent),
            color(light_text, dark_text),
        );
        extended.danger.base = pair(palette.danger, color(0x4a1018, 0xffffff));
        // The secondary color is the muted text color.
        extended.secondary.base = pair(color(0xb7b0a4, 0x635e57), palette.background);
        extended
    })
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

/// The saved settings, or the defaults, and what the user should know about them.
pub fn load() -> (Preferences, Option<String>) {
    match path() {
        Ok(path) => load_from(&path),
        Err(error) => (Preferences::default(), Some(error)),
    }
}

fn load_from(path: &Path) -> (Preferences, Option<String>) {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (Preferences::default(), None);
        }
        Err(e) => {
            let words = format!("Could not read your settings: {e}");
            return (Preferences::default(), Some(words));
        }
    };
    let data = String::from_utf8_lossy(&data);
    let error = match parse(&data) {
        Ok(prefs) => return (prefs, None),
        Err(error) => error,
    };
    let (prefs, rescued) = rescue(&data);
    let state = if rescued {
        "Some settings could not be read and are back to their defaults."
    } else {
        "Your settings could not be read, so the defaults are used."
    };
    // The next save would replace the only copy.
    let words = match crate::platform::set_aside(path) {
        Ok(kept) => {
            if let Err(error) = save_to(path, &prefs) {
                eprintln!("Lith: could not save the repaired settings: {error}");
            }
            format!("{state} The old file is kept as {}.", kept.display())
        }
        Err(kept) => format!("{state} The old file could not be set aside: {kept}"),
    };
    eprintln!("Lith: settings: {error}");
    (prefs, Some(words))
}

/// Every setting that is valid by itself, and whether there was any.
fn rescue(data: &str) -> (Preferences, bool) {
    let defaults = Preferences {
        // Whoever has settings may have turned this off.
        auto_game_detection: false,
        ..Preferences::default()
    };
    let (Ok(found), Ok(mut table)) = (
        toml::from_str::<toml::Table>(data),
        toml::Table::try_from(&defaults),
    ) else {
        return (defaults, false);
    };
    let mut rescued = false;
    merge(&found, &mut Vec::new(), &mut |place, value| {
        let mut candidate = table.clone();
        let (last, parents) = place.split_last()?;
        let mut inner = &mut candidate;
        for parent in parents {
            inner = inner.get_mut(*parent)?.as_table_mut()?;
        }
        inner.insert((*last).to_owned(), value.clone());
        if parse(&candidate.to_string()).is_ok() {
            table = candidate;
            rescued = true;
        }
        Some(())
    });
    let prefs = parse(&table.to_string()).unwrap_or(defaults);
    (prefs, rescued)
}

/// Offer each value of a table, with the names that lead to it.
fn merge<'a>(
    table: &'a toml::Table,
    place: &mut Vec<&'a str>,
    offer: &mut impl FnMut(&[&str], &toml::Value) -> Option<()>,
) {
    for (name, value) in table {
        place.push(name);
        match value {
            toml::Value::Table(inner) => merge(inner, place, offer),
            value => {
                offer(place, value);
            }
        }
        place.pop();
    }
}

fn parse(data: &str) -> Result<Preferences, String> {
    let mut prefs: Preferences = toml::from_str(data).map_err(|e| e.to_string())?;
    prefs.settings.microphone.volume = prefs.settings.microphone.volume.min(100);
    prefs.validate()?;
    Ok(prefs)
}

pub fn save(prefs: &Preferences) -> Result<(), String> {
    save_to(&path()?, prefs)
}

fn save_to(path: &Path, prefs: &Preferences) -> Result<(), String> {
    prefs.validate()?;
    let data = toml::to_string_pretty(prefs).map_err(|e| e.to_string())?;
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
        fs::rename(&temp, path)
    })();
    let _ = fs::remove_file(temp);
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_focus_ring_stands_out_wherever_it_is_drawn() {
        use crate::ui::style;
        let contrast = |a: iced::Color, b: iced::Color| {
            let (a, b) = (a.relative_luminance(), b.relative_luminance());
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for mode in ["Dark", "Light"] {
            for accent in ["Lavender", "Blue", "Teal"] {
                let theme = theme(mode, accent, false);
                let page = theme.palette().background;
                assert!(contrast(style::accent(&theme), page) >= 3.0);
                let panel = style::container_color(&theme);
                assert!(contrast(style::on_container(&theme), panel) >= 3.0);
            }
        }
    }
    #[test]
    fn preferences_round_trip_and_validate() {
        let mut prefs = Preferences::default();
        prefs.settings.microphone.source = "usb-mic-1".into();
        prefs.settings.audio_tracks = crate::recorder::AudioTrackMode::Separate;
        prefs.behavior.start_at_login = true;
        let data = toml::to_string(&prefs).unwrap();
        let mut loaded: Preferences = toml::from_str(&data).unwrap();
        assert!(loaded.validate().is_ok());
        assert_eq!(loaded.settings.microphone.source, "usb-mic-1");
        assert_eq!(
            loaded.settings.audio_tracks,
            crate::recorder::AudioTrackMode::Separate
        );
        assert_eq!(loaded.behavior, prefs.behavior);
        loaded.settings.filename_prefix = "../bad".into();
        assert!(loaded.validate().is_err());
    }

    #[test]
    fn only_new_installations_recognize_games_unasked() {
        let dir = std::env::temp_dir().join(format!("lith-games-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("settings.toml");
        assert!(load_from(&file).0.auto_game_detection);
        // Turned off, saved before the setting existed, and a damaged file without it.
        for old in [
            "auto_game_detection = false",
            "mode = \"Dark\"",
            "accent = \"Pink\"\nmode = \"Dark\"",
        ] {
            fs::write(&file, old).unwrap();
            assert!(!load_from(&file).0.auto_game_detection, "{old}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clamps_invalid_microphone_gain_when_loading() {
        let mut prefs = Preferences::default();
        prefs.settings.microphone.volume = 255;
        let loaded = parse(&toml::to_string(&prefs).unwrap()).unwrap();
        assert_eq!(loaded.settings.microphone.volume, 100);
    }

    #[test]
    fn damaged_settings_are_kept_and_the_valid_ones_still_apply() {
        let dir = std::env::temp_dir().join(format!("lith-settings-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("settings.toml");
        assert!(load_from(&file).1.is_none(), "a first start is no problem");

        // One value that this version does not know must not cost the others.
        let mut prefs = Preferences::default();
        prefs.settings.fps = 60;
        prefs.settings.filename_prefix = "match".into();
        prefs.behavior.keep_seconds = 300;
        let odd = toml::to_string(&prefs)
            .unwrap()
            .replace("audio_tracks = \"mixed\"", "audio_tracks = \"surround\"")
            .replace("accent = \"Lavender\"", "accent = \"Pink\"");
        fs::write(&file, &odd).unwrap();
        let (loaded, note) = load_from(&file);
        assert_eq!(loaded.settings, prefs.settings);
        assert_eq!(
            (loaded.behavior, loaded.accent.as_str()),
            (prefs.behavior, "Lavender")
        );
        assert!(note.unwrap().starts_with("Some settings"));
        let kept = dir.join("settings.toml.damaged");
        assert_eq!(fs::read_to_string(&kept).unwrap(), odd);
        // The repaired ones are saved, so the next start has them without a word.
        let (again, note) = load_from(&file);
        assert_eq!((again.settings, note), (prefs.settings, None));

        fs::write(&file, b"fps = \xff").unwrap();
        let (loaded, note) = load_from(&file);
        assert_eq!(loaded.settings, Settings::default());
        assert!(note.unwrap().contains("settings.toml.damaged-1"));
        assert_eq!(
            fs::read_to_string(&kept).unwrap(),
            odd,
            "the first copy stays"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
