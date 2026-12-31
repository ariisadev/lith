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

/// Whether the system asks programs not to move things about.
#[cfg(target_os = "linux")]
pub async fn reduced_motion() -> bool {
    let read = async {
        let settings = ashpd::desktop::settings::Settings::new().await?;
        // Newer portals have one setting for all desktops, GNOME has had its own for longer.
        match settings
            .read::<u32>("org.freedesktop.appearance", "reduced-motion")
            .await
        {
            Ok(reduced) => Ok::<_, ashpd::Error>(reduced == 1),
            Err(_) => settings
                .read::<bool>("org.gnome.desktop.interface", "enable-animations")
                .await
                .map(|animations| !animations),
        }
    };
    // A desktop that has neither does not ask for anything.
    matches!(
        tokio::time::timeout(Duration::from_secs(5), read).await,
        Ok(Ok(true))
    )
}

/// Whether the system asks programs not to move things about.
#[cfg(windows)]
pub async fn reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut animations: windows_sys::core::BOOL = 1;
    // SAFETY: this action writes one BOOL to the given address.
    let known = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&raw mut animations).cast(),
            0,
        )
    };
    known != 0 && animations == 0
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

/// Ask for a folder with the system's own window. Nothing is returned if the user cancels.
#[cfg(windows)]
pub async fn pick_folder() -> Result<Option<std::path::PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    };
    use windows::core::{HRESULT, w};
    // A thread of its own, because the window needs COM set up in another way than Tokio's have it.
    let (send, answer) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let picked = || -> windows::core::Result<std::path::PathBuf> {
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let dialog: IFileOpenDialog =
                    CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                let options = dialog.GetOptions()?;
                dialog.SetOptions(
                    options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR,
                )?;
                dialog.SetTitle(w!("Clip folder"))?;
                dialog.Show(None)?;
                let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let path = std::ffi::OsString::from_wide(name.as_wide());
                CoTaskMemFree(Some(name.0.cast()));
                Ok(path.into())
            }
        };
        let _ = send.send(match picked() {
            Ok(path) => Ok(Some(path)),
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(None),
            Err(error) => Err(error.message()),
        });
    });
    answer
        .await
        .unwrap_or_else(|_| Err("Windows closed the folder window".into()))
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

/// Save the settings with the login entry to match. If they cannot be saved, the entry stays as it
/// was: it may belong to another copy of Lith, so it is only removed once they are.
pub fn save_with_login(
    change: Option<bool>,
    set: impl Fn(bool) -> Result<(), String>,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if change == Some(true) {
        set(true)?;
    }
    let saved = save();
    match (&saved, change) {
        (Ok(()), Some(false)) => set(false)?,
        (Err(_), Some(true)) => {
            if let Err(error) = set(false) {
                eprintln!("Lith: could not undo the login entry: {error}");
            }
        }
        _ => {}
    }
    saved
}

#[cfg(target_os = "linux")]
fn login_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|base| base.join("autostart/org.lith.Client.desktop"))
}

/// Add or remove Lith's entry in the desktop's login programs.
// shortcut: writes the file directly, use the Background portal when Lith ships as a Flatpak.
#[cfg(target_os = "linux")]
pub fn set_start_at_login(enabled: bool) -> Result<(), String> {
    let path = login_path().ok_or("no configuration directory")?;
    let result = if enabled {
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        // A replaced binary reads as "lith-client (deleted)" until Lith restarts.
        if !program.exists() {
            return Err("Lith was updated; restart it first".into());
        }
        write_login_entry(&path, &program)
    } else {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    };
    result.map_err(|error| error.to_string())
}

#[cfg(target_os = "linux")]
fn write_login_entry(path: &Path, program: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(path, login_entry(program)?)
}

/// Whether Lith really starts after login, or nothing if that cannot be told. An entry whose
/// program is gone is pointed at this one.
#[cfg(target_os = "linux")]
pub fn starts_at_login() -> Option<bool> {
    let program = std::env::current_exe().ok()?;
    login_state(&login_path()?, &program).ok()
}

#[cfg(target_os = "linux")]
fn login_state(path: &Path, program: &Path) -> std::io::Result<bool> {
    let entry = match std::fs::read_to_string(path) {
        Ok(entry) => entry,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    // How desktops switch an entry off without removing it.
    if entry.lines().any(|line| {
        matches!(
            line.trim(),
            "Hidden=true" | "X-GNOME-Autostart-enabled=false"
        )
    }) {
        return Ok(false);
    }
    // Only a program that is gone is replaced, so that a second copy does not take the entry over.
    if let Some(old) = entry_program(&entry)
        && old.is_absolute()
        && !old.exists()
        && program.exists()
        && let Err(error) = write_login_entry(path, program)
    {
        eprintln!("Lith: could not renew the login entry: {error}");
    }
    Ok(true)
}

/// The program that a login entry starts.
#[cfg(target_os = "linux")]
fn entry_program(entry: &str) -> Option<PathBuf> {
    let value = entry.lines().find_map(|line| line.strip_prefix("Exec="))?;
    // First the escapes of a string value, then those inside the quotes of the Exec key.
    let mut characters = value.chars();
    let mut value = String::new();
    while let Some(character) = characters.next() {
        value.push(match character {
            '\\' => characters.next()?,
            character => character,
        });
    }
    let program = if let Some(quoted) = value.strip_prefix('"') {
        let mut characters = quoted.chars();
        let mut program = String::new();
        loop {
            match characters.next()? {
                '"' => break program,
                '\\' => program.push(characters.next()?),
                character => program.push(character),
            }
        }
    } else {
        value.split_whitespace().next()?.to_owned()
    };
    Some(program.replace("%%", "%").into())
}

#[cfg(windows)]
const RUN: windows_sys::core::PCWSTR =
    windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// Where the Task Manager notes which of those programs were switched off.
#[cfg(windows)]
const APPROVED: windows_sys::core::PCWSTR =
    windows_sys::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");

/// An odd first byte stands for switched off.
#[cfg(any(windows, test))]
fn switched_off(approval: &[u8]) -> bool {
    approval.first().is_some_and(|state| state & 1 == 1)
}

/// Whether Lith really starts after login. An entry whose program is gone, as after moving the
/// unpacked folder, is pointed at this one.
#[cfg(windows)]
pub fn starts_at_login() -> Option<bool> {
    Some(login_program_starts("Lith"))
}

#[cfg(windows)]
fn login_program_starts(name: &str) -> bool {
    use windows_sys::Win32::System::Registry::RRF_RT_REG_BINARY;
    let Some(command) = registry_string(RUN, name) else {
        return false;
    };
    if registry_value(APPROVED, name, RRF_RT_REG_BINARY).is_some_and(|data| switched_off(&data)) {
        return false;
    }
    let program = command
        .strip_prefix('"')
        .and_then(|rest| rest.split('"').next());
    if program.is_some_and(|program| !std::path::Path::new(program).exists())
        && let Err(error) = set_login_program(name, true)
    {
        eprintln!("Lith: could not renew the login entry: {error}");
    }
    true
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
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let code = if enabled {
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        // Names of files cannot hold quotes on Windows.
        let mut command: Vec<u16> = vec![u16::from(b'"')];
        command.extend(std::os::windows::ffi::OsStrExt::encode_wide(
            program.as_os_str(),
        ));
        command.extend("\" --background\0".encode_utf16());
        // Asking for it here also takes back a "no" from the Task Manager.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, name.as_ptr()) };
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                name.as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, name.as_ptr()) }
    };
    match code {
        ERROR_SUCCESS => Ok(()),
        ERROR_FILE_NOT_FOUND if !enabled => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
    }
}

/// A program's path as it stands between quotes in the Exec line of a desktop entry.
#[cfg(target_os = "linux")]
pub fn quoted(program: &Path) -> std::io::Result<String> {
    let program = program
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or_else(|| std::io::Error::other("Lith's path cannot be written to a desktop entry"))?;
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
    Ok(quoted)
}

#[cfg(target_os = "linux")]
fn login_entry(program: &Path) -> std::io::Result<String> {
    let quoted = quoted(program)?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Lith\nComment=Save instant replay clips\nExec=\"{quoted}\" --background\nIcon=org.lith.Client\nTerminal=false\n"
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
        assert!(login_program_starts(&name));
        assert_eq!(
            registry_string(RUN, &name).as_deref(),
            Some(expected.as_str())
        );
        set_login_program(&name, false).unwrap();
        assert!(!login_program_starts(&name));
        assert_eq!(read(), None);
        // Turning it off twice is no problem.
        set_login_program(&name, false).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_login_switch_shows_what_really_happens() {
        let dir = std::env::temp_dir().join(format!("lith-login-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let entry = dir.join("autostart/org.lith.Client.desktop");
        let program = dir.join(r#"my "$apps" 100% a\b"#);
        let other = dir.join("other");
        std::fs::write(&program, "").unwrap();
        std::fs::write(&other, "").unwrap();
        assert!(!login_state(&entry, &program).unwrap(), "no entry");

        write_login_entry(&entry, &other).unwrap();
        let written = std::fs::read_to_string(&entry).unwrap();
        assert!(login_state(&entry, &program).unwrap());
        assert_eq!(
            std::fs::read_to_string(&entry).unwrap(),
            written,
            "another copy stays"
        );

        std::fs::remove_file(&other).unwrap();
        assert!(login_state(&entry, &program).unwrap());
        let renewed = std::fs::read_to_string(&entry).unwrap();
        assert_eq!(entry_program(&renewed), Some(program.clone()));

        let hidden = format!("{written}Hidden=true\n");
        std::fs::write(&entry, &hidden).unwrap();
        assert!(!login_state(&entry, &program).unwrap());
        assert_eq!(std::fs::read_to_string(&entry).unwrap(), hidden);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_login_entry_goes_back_if_the_settings_cannot_be_saved() {
        let calls = std::cell::RefCell::new(Vec::new());
        let set = |on| {
            calls.borrow_mut().push(on);
            Ok(())
        };
        assert!(save_with_login(Some(true), set, || Err("disk full".into())).is_err());
        assert!(save_with_login(Some(false), set, || Err("disk full".into())).is_err());
        assert_eq!(*calls.borrow(), [true, false], "nothing was removed");
        assert!(save_with_login(Some(false), set, || Ok(())).is_ok());
        assert!(save_with_login(None, set, || Err("disk full".into())).is_err());
        assert_eq!(*calls.borrow(), [true, false, false]);
        assert!(switched_off(&[3, 0, 0, 0]) && !switched_off(&[2, 0]) && !switched_off(&[]));
    }

    #[test]
    fn save_sound_is_quiet_and_does_not_click() {
        for ok in [true, false] {
            assert!((0..8640).all(|i| tone(i as f32 / 48_000.0, ok).abs() <= 0.15));
            assert!(tone(0.0, ok).abs() < 0.001 && tone(2.0 * NOTE - 0.00002, ok).abs() < 0.001);
        }
    }
}
