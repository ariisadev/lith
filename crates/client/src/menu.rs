//! Puts Lith into the desktop's application menu by itself, for copies that were only unpacked.
//! It does so once: whoever removes the entry does not get it back.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Called while Lith starts. A failure costs nothing but the entry.
pub fn add() {
    // Tests and half-finished builds do not belong there.
    if cfg!(debug_assertions) {
        return;
    }
    if let Err(error) = try_add() {
        eprintln!("Lith: could not add itself to the application menu: {error}");
    }
}

fn try_add() -> io::Result<()> {
    let program = std::env::current_exe()?;
    let (Some(place), Some(note)) = (place(), note()) else {
        return Ok(());
    };
    let added = fs::read_to_string(&note).ok().map(PathBuf::from);
    if !wanted(added.as_deref(), listed(&place)) {
        return Ok(());
    }
    write(&place, &program)?;
    if let Some(folder) = note.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(note, program.to_string_lossy().as_bytes())
}

/// `added` is the program that Lith made an entry for before, `listed` whether there is one now.
fn wanted(added: Option<&Path>, listed: bool) -> bool {
    match added {
        None => !listed,
        // Its folder was moved, so the entry starts nothing any more.
        Some(program) => listed && !program.exists(),
    }
}

#[cfg(target_os = "linux")]
const ENTRY: &str = "applications/org.lith.Client.desktop";

#[cfg(target_os = "linux")]
fn folder(variable: &str, usual: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(usual)))
}

/// Where this person's menu entries and icons are.
#[cfg(target_os = "linux")]
pub fn place() -> Option<PathBuf> {
    folder("XDG_DATA_HOME", ".local/share")
}

#[cfg(target_os = "linux")]
fn note() -> Option<PathBuf> {
    folder("XDG_STATE_HOME", ".local/state").map(|state| state.join("lith/in-menu"))
}

/// Also true for a Lith that was installed for everyone.
#[cfg(target_os = "linux")]
fn listed(place: &Path) -> bool {
    let shared = std::env::var_os("XDG_DATA_DIRS")
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::env::split_paths(&shared)
        .chain([place.to_owned()])
        .any(|folder| folder.join(ENTRY).exists())
}

#[cfg(target_os = "linux")]
fn write(place: &Path, program: &Path) -> io::Result<()> {
    let icons = place.join("icons/hicolor");
    let symbol = "org.lith.Client";
    for (name, picture) in [
        (
            format!("scalable/apps/{symbol}.svg"),
            include_str!("../assets/brand/lith-mark.svg"),
        ),
        (
            format!("symbolic/apps/{symbol}-symbolic.svg"),
            include_str!("../assets/brand/tray.svg"),
        ),
        (
            format!("symbolic/apps/{symbol}-live-symbolic.svg"),
            include_str!("../assets/brand/tray-live.svg"),
        ),
        (
            format!("symbolic/apps/{symbol}-problem-symbolic.svg"),
            include_str!("../assets/brand/tray-problem.svg"),
        ),
    ] {
        let path = icons.join(name);
        fs::create_dir_all(path.parent().unwrap_or(&icons))?;
        fs::write(path, picture)?;
    }
    // Desktops look for new icons when this folder is newer than what they remember.
    let _ =
        fs::File::open(&icons).and_then(|folder| folder.set_modified(std::time::SystemTime::now()));
    let start = crate::desktop::quoted(program)?;
    // Desktops hide the entry while this program is gone.
    let needs = program.to_string_lossy().replace('\\', r"\\");
    let entry = place.join(ENTRY);
    fs::create_dir_all(place.join("applications"))?;
    fs::write(
        entry,
        format!(
            "[Desktop Entry]\nType=Application\nName=Lith\nComment=Save instant replay clips\nExec=\"{start}\"\nTryExec={needs}\nIcon={symbol}\nStartupWMClass={symbol}\nTerminal=false\nCategories=AudioVideo;Audio;Video;\n"
        ),
    )
}

/// This person's Start menu. The variable and not Windows' own answer, so that Lith's demo, which
/// has folders of its own, leaves the real one alone.
#[cfg(windows)]
fn place() -> Option<PathBuf> {
    let programs =
        PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Start Menu\Programs");
    programs.is_dir().then(|| programs.join("Lith.lnk"))
}

#[cfg(windows)]
fn note() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Lith\in-menu"))
}

#[cfg(windows)]
fn listed(place: &Path) -> bool {
    place.exists()
}

#[cfg(windows)]
fn write(place: &Path, program: &Path) -> io::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    let (place, program) = (place.to_owned(), program.to_owned());
    // A thread of its own, because the window needs COM set up in another way.
    let made = std::thread::spawn(move || -> windows::core::Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(program.as_os_str()))?;
            if let Some(folder) = program.parent() {
                link.SetWorkingDirectory(&HSTRING::from(folder.as_os_str()))?;
            }
            link.SetDescription(&HSTRING::from("Save instant replay clips"))?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(place.as_os_str()), true)
        }
    });
    made.join()
        .map_err(|_| io::Error::other("the shortcut could not be made"))?
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_made_once_and_follows_a_moved_program() {
        let here = std::env::current_exe().unwrap();
        let gone = Path::new("/nowhere/lith-client");
        assert!(wanted(None, false), "the first start");
        assert!(!wanted(None, true), "installed already");
        assert!(!wanted(Some(&here), true));
        assert!(
            !wanted(Some(&here), false) && !wanted(Some(gone), false),
            "removed on purpose"
        );
        assert!(wanted(Some(gone), true), "moved");
    }

    #[test]
    fn the_entry_starts_the_program_it_was_made_for() {
        let folder = std::env::temp_dir().join(format!("lith-menu-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        #[cfg(target_os = "linux")]
        {
            write(&folder, Path::new("/opt/my $apps/lith-client")).unwrap();
            let entry = fs::read_to_string(folder.join(ENTRY)).unwrap();
            assert!(
                entry.contains("Exec=\"/opt/my \\\\$apps/lith-client\"\n"),
                "{entry}"
            );
            assert!(
                entry.contains("TryExec=/opt/my $apps/lith-client\n"),
                "{entry}"
            );
            let icons = folder.join("icons/hicolor");
            assert!(icons.join("scalable/apps/org.lith.Client.svg").exists());
            assert!(
                icons
                    .join("symbolic/apps/org.lith.Client-live-symbolic.svg")
                    .exists()
            );
            assert!(listed(&folder));
        }
        #[cfg(windows)]
        {
            let link = folder.join("Lith.lnk");
            write(&link, &std::env::current_exe().unwrap()).unwrap();
            assert!(fs::metadata(&link).unwrap().len() > 100);
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
