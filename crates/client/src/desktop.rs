//! How Lith behaves around its window: login start, notifications and sounds.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Behavior {
    pub start_at_login: bool,
    pub start_buffer: bool,
    pub notify: bool,
    pub sound: bool,
    /// How long footage can still be saved after replay is turned off. Zero deletes it at once.
    pub keep_seconds: u16,
    /// Keep clips that were opened in Studio in memory and prepare playback ahead of time.
    pub keep_loaded: bool,
    /// Turn instant replay on when a Steam game starts.
    pub replay_with_games: bool,
    /// And off again when it ends.
    pub stop_with_games: bool,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            start_at_login: false,
            start_buffer: false,
            notify: true,
            sound: true,
            keep_seconds: 60,
            keep_loaded: false,
            replay_with_games: false,
            stop_with_games: false,
        }
    }
}

impl Behavior {
    /// Report a saved or failed replay to someone who cannot see the window.
    pub async fn report_save(self, result: Result<String, String>) {
        if self.sound {
            sound(result.is_ok());
        }
        if self.notify {
            match result {
                Ok(name) => notify("Replay saved", &name).await,
                Err(error) => notify("Replay not saved", &error).await,
            }
        }
    }
}

pub fn sound(ok: bool) {
    std::thread::spawn(move || {
        if let Err(error) = play(ok) {
            eprintln!("Lith: could not play the sound: {error}");
        }
    });
}

#[cfg(target_os = "linux")]
pub async fn notify(title: &str, body: &str) {
    use ashpd::desktop::notification::{Notification, NotificationProxy};
    let send = async {
        NotificationProxy::new()
            .await?
            .add_notification("lith", Notification::new(title).body(body))
            .await
    };
    match tokio::time::timeout(Duration::from_secs(5), send).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Lith: could not show a notification: {error}"),
        Err(_) => eprintln!("Lith: could not show a notification: timed out"),
    }
}

#[cfg(windows)]
pub async fn notify(title: &str, body: &str) {
    if !crate::tray::windows::notify(title, body) {
        eprintln!("Lith: could not show a notification: no tray icon");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Video,
    Picture,
    Music,
}

impl FileKind {
    /// What a file is, by its name.
    pub fn of(path: &std::path::Path) -> Option<Self> {
        let ending = path.extension()?.to_str()?.to_lowercase();
        [Self::Video, Self::Picture, Self::Music]
            .into_iter()
            .find(|kind| kind.describe().1.iter().any(|name| name[2..] == ending))
    }

    fn describe(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Video => (
                "Videos",
                &[
                    "*.mp4", "*.mkv", "*.mov", "*.webm", "*.avi", "*.m4v", "*.ts",
                ],
            ),
            Self::Picture => (
                "Pictures",
                &["*.png", "*.jpg", "*.jpeg", "*.webp", "*.bmp", "*.gif"],
            ),
            Self::Music => (
                "Music",
                &[
                    "*.mp3", "*.ogg", "*.opus", "*.flac", "*.wav", "*.m4a", "*.aac",
                ],
            ),
        }
    }
}

/// Ask for a file with the desktop's own window. Nothing is returned if the user cancels.
#[cfg(target_os = "linux")]
pub async fn pick_file(kind: FileKind) -> Result<Option<PathBuf>, String> {
    use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
    let (name, patterns) = kind.describe();
    let filter = patterns
        .iter()
        .fold(FileFilter::new(name), |filter, pattern| {
            // Portals match these patterns by case.
            filter.glob(pattern).glob(&pattern.to_uppercase())
        });
    let request = SelectedFiles::open_file().title(name).filter(filter);
    picked(request.send().await).await
}

/// Ask for a folder with the desktop's own window.
#[cfg(target_os = "linux")]
pub async fn pick_folder() -> Result<Option<PathBuf>, String> {
    use ashpd::desktop::file_chooser::SelectedFiles;
    let request = SelectedFiles::open_file()
        .title("Clip folder")
        .directory(true);
    picked(request.send().await).await
}

#[cfg(target_os = "linux")]
async fn picked(
    request: Result<
        ashpd::desktop::Request<ashpd::desktop::file_chooser::SelectedFiles>,
        ashpd::Error,
    >,
) -> Result<Option<PathBuf>, String> {
    use ashpd::desktop::ResponseError;
    match request.and_then(|request| request.response()) {
        Ok(files) => files
            .uris()
            .first()
            .map(|uri| {
                uri.to_file_path()
                    .map_err(|()| "Lith can only use files on this computer".to_owned())
            })
            .transpose(),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(windows)]
pub async fn pick_file(kind: FileKind) -> Result<Option<std::path::PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OPENFILENAMEW,
    };
    tokio::task::spawn_blocking(move || {
        let (name, patterns) = kind.describe();
        let filter: Vec<u16> = format!("{name}\0{}\0\0", patterns.join(";"))
            .encode_utf16()
            .collect();
        let mut path = vec![0_u16; 32_768];
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: path.len() as u32,
            Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
            // Zero stands for a cancelled dialog rather than an error.
            return match unsafe { CommDlgExtendedError() } {
                0 => Ok(None),
                code => Err(format!("Windows could not open the file window ({code})")),
            };
        }
        let length = path.iter().position(|unit| *unit == 0).unwrap_or(0);
        Ok(Some(std::ffi::OsString::from_wide(&path[..length]).into()))
    })
    .await
    .map_err(|error| error.to_string())?
}

const NOTE: f32 = 0.09;

/// Two short notes, rising for success and falling for failure.
fn tone(time: f32, ok: bool) -> f32 {
    let second = time >= NOTE;
    let frequency = if second == ok { 880.0 } else { 587.0 };
    let place = (time % NOTE) / NOTE;
    // The envelope reaches zero at both ends of a note, so it does not click.
    (time * frequency * std::f32::consts::TAU).sin() * (place * std::f32::consts::PI).sin() * 0.15
}

fn play(ok: bool) -> Result<(), String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no default audio output")?;
    let config = device
        .supported_output_configs()
        .map_err(|error| error.to_string())?
        .filter(|range| range.sample_format() == cpal::SampleFormat::F32 && range.channels() == 2)
        .find_map(|range| range.try_with_standard_sample_rate())
        .ok_or("no stereo float output")?;
    let rate = config.sample_rate() as f32;
    let mut sample = 0.0;
    let stream = device
        .build_output_stream(
            config.config(),
            move |output: &mut [f32], _| {
                for frame in output.chunks_mut(2) {
                    let time = sample / rate;
                    frame.fill(if time < 2.0 * NOTE {
                        tone(time, ok)
                    } else {
                        0.0
                    });
                    sample += 1.0;
                }
            },
            |_| {},
            None,
        )
        .map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    std::thread::sleep(Duration::from_millis(600));
    Ok(())
}

/// Add or remove Lith's entry in the desktop's login programs.
// shortcut: writes the file directly, use the Background portal when Lith ships as a Flatpak.
#[cfg(target_os = "linux")]
pub fn set_start_at_login(enabled: bool) -> Result<(), String> {
    let path = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or("no configuration directory")?
        .join("autostart/org.lith.Client.desktop");
    let result = if enabled {
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        // A replaced binary reads as "lith-client (deleted)" until Lith restarts.
        if !program.exists() {
            return Err("Lith was updated; restart it first".into());
        }
        std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| std::fs::write(&path, login_entry(&program)?))
    } else {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    };
    result.map_err(|error| error.to_string())
}

/// Add Lith to the programs that Windows starts after login, or remove it. Only for this user, and
/// people can also turn it off in the Task Manager.
#[cfg(windows)]
pub fn set_start_at_login(enabled: bool) -> Result<(), String> {
    set_login_program("Lith", enabled)
}

/// A text that Windows keeps for this user.
#[cfg(windows)]
pub fn registry_string(key: windows_sys::core::PCWSTR, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::RRF_RT_REG_SZ;
    let data = registry_value(key, name, RRF_RT_REG_SZ)?;
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .take_while(|unit| *unit != 0)
        .collect();
    (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

#[cfg(windows)]
fn registry_value(key: windows_sys::core::PCWSTR, name: &str, kind: u32) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegGetValueW};
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // The longest path that Windows allows, in bytes.
    let mut data = vec![0_u8; 65_536];
    let mut length = data.len() as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name.as_ptr(),
            kind,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut length,
        )
    };
    (code == ERROR_SUCCESS).then(|| {
        data.truncate(length as usize);
        data
    })
}

#[cfg(windows)]
fn set_login_program(name: &str, enabled: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
    };
    let key = windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let code = if enabled {
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        // Names of files cannot hold quotes on Windows.
        let mut command: Vec<u16> = vec![u16::from(b'"')];
        command.extend(std::os::windows::ffi::OsStrExt::encode_wide(
            program.as_os_str(),
        ));
        command.extend("\" --background\0".encode_utf16());
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                name.as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name.as_ptr()) }
    };
    match code {
        ERROR_SUCCESS => Ok(()),
        ERROR_FILE_NOT_FOUND if !enabled => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
    }
}

#[cfg(target_os = "linux")]
fn login_entry(program: &Path) -> std::io::Result<String> {
    let program = program
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or_else(|| std::io::Error::other("Lith's path cannot be written to a login entry"))?;
    let mut quoted = String::new();
    for character in program.chars() {
        match character {
            // Quoted once for the Exec key and once for the string value.
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(character);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(character),
        }
    }
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Lith\nComment=Save instant replay clips\nExec=\"{quoted}\" --background\nIcon=video-display\nTerminal=false\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn login_entry_quotes_the_program_path() {
        let entry = login_entry(Path::new(r#"/opt/my "$apps"/100%/lith"#)).unwrap();
        assert!(
            entry.contains(r#"Exec="/opt/my \\"\\$apps\\"/100%%/lith" --background"#),
            "{entry}"
        );
        assert!(login_entry(Path::new("/opt/a\nExec=evil")).is_err());
    }

    #[test]
    #[cfg(windows)]
    fn windows_starts_lith_after_login_only_if_asked_to() {
        // Another name, so that the test leaves a real entry alone.
        let name = format!("Lith test {}", std::process::id());
        let read = || {
            let output = std::process::Command::new("reg")
                .args([
                    "query",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                ])
                .arg(&name)
                .output()
                .unwrap();
            let words = String::from_utf8_lossy(&output.stdout).into_owned();
            output.status.success().then_some(words)
        };
        assert_eq!(read(), None);
        set_login_program(&name, true).unwrap();
        let entry = read().unwrap();
        let program = std::env::current_exe().unwrap();
        let expected = format!("\"{}\" --background", program.display());
        assert!(entry.contains(&expected), "{entry}");
        set_login_program(&name, false).unwrap();
        assert_eq!(read(), None);
        // Turning it off twice is no problem.
        set_login_program(&name, false).unwrap();
    }

    #[test]
    fn save_sound_is_quiet_and_does_not_click() {
        for ok in [true, false] {
            assert!((0..8640).all(|i| tone(i as f32 / 48_000.0, ok).abs() <= 0.15));
            assert!(tone(0.0, ok).abs() < 0.001 && tone(2.0 * NOTE - 0.00002, ok).abs() < 0.001);
        }
    }
}
