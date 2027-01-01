use std::fs;
use std::io;
use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::process::Command;

pub fn private_dir_builder() -> fs::DirBuilder {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder
}

/// Make a folder for clips if it is not there, and find out whether clips can be written to it.
pub fn usable_folder(folder: &Path) -> Result<(), String> {
    let failed = |error| format!("Lith cannot save clips in {}: {error}", folder.display());
    fs::create_dir_all(folder).map_err(failed)?;
    // Only writing tells: permissions, read-only disks and Windows' folder protection all count.
    let probe = folder.join(format!(".lith-check-{}", std::process::id()));
    let written = fs::write(&probe, b"Lith");
    let _ = fs::remove_file(&probe);
    written.map_err(failed)
}

/// Where Lith's own copy of an FFmpeg program lies beside the program in `folder`, if it has one.
fn bundled(folder: &Path, name: &str) -> Option<std::path::PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    [folder.join("ffmpeg").join(&file), folder.join(&file)]
        .into_iter()
        .find(|path| path.is_file())
}

/// An FFmpeg program: the copy that came with Lith on Windows, or the one that is installed.
/// It does not depend on the folder that Lith was started in.
pub fn tool_path(name: &str) -> std::path::PathBuf {
    let program = cfg!(windows)
        .then(std::env::current_exe)
        .and_then(Result::ok);
    program
        .and_then(|program| bundled(program.parent()?, name))
        .unwrap_or_else(|| name.into())
}

/// Start an FFmpeg program that takes part in recording or playback.
pub fn tool(name: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut command = std::process::Command::new(tool_path(name));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Start an FFmpeg program for work that can wait, such as an export. Windows gives it less
/// processor time than the game and the recording.
pub fn background_tool(name: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = tool(name);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW,
        };
        command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    command.into()
}

#[cfg(any(windows, test))]
fn append_log(path: &Path) -> io::Result<fs::File> {
    if fs::metadata(path).is_ok_and(|metadata| metadata.len() > 1_000_000) {
        let _ = fs::OpenOptions::new().write(true).truncate(true).open(path);
    }
    fs::OpenOptions::new().create(true).append(true).open(path)
}

#[cfg(windows)]
pub fn install_panic_log() {
    use std::io::Write;
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(folder) = std::env::var_os("LOCALAPPDATA") {
            let folder = Path::new(&folder).join("Lith");
            if fs::create_dir_all(&folder).is_ok()
                && let Ok(mut file) = append_log(&folder.join("crash.log"))
            {
                let time = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let thread = std::thread::current();
                let _ = writeln!(
                    file,
                    "{time} Lith {} thread {:?}: {info}",
                    env!("CARGO_PKG_VERSION"),
                    thread.name()
                );
            }
        }
        previous(info);
    }));
}

/// Where the encoder's messages go. A Windows program without a console has nowhere to print.
pub fn encoder_messages() -> Stdio {
    #[cfg(windows)]
    if let Some(folder) = std::env::var_os("LOCALAPPDATA")
        && let folder = Path::new(&folder).join("Lith")
        && fs::create_dir_all(&folder).is_ok()
        && let Ok(file) = append_log(&folder.join("ffmpeg.log"))
    {
        return file.into();
    }
    Stdio::inherit()
}

/// Whether both FFmpeg programs run and can write clips. Returns what was found.
pub fn check_tools() -> Result<String, String> {
    let limit = Duration::from_secs(20);
    let mut found = String::new();
    for name in ["ffmpeg", "ffprobe"] {
        let output = media_output(background_tool(name).arg("-version"), limit)
            .map_err(|error| error.to_string())?;
        let version = String::from_utf8_lossy(&output.stdout);
        if name == "ffmpeg" && too_old(&version) {
            return Err(
                "This FFmpeg is too old, so Lith cannot save clips with it. Install version 5.1 or newer."
                    .into(),
            );
        }
        let version = version.lines().next().unwrap_or("unknown version");
        found += &format!("{}: {version}\n", tool_path(name).display());
    }
    let mut encoders = background_tool("ffmpeg");
    let output = media_output(encoders.args(["-hide_banner", "-encoders"]), limit)
        .map_err(|error| error.to_string())?;
    let encoders = String::from_utf8_lossy(&output.stdout);
    for needed in ["libx264", "aac"] {
        if !encoders
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some(needed))
        {
            return Err(format!(
                "This FFmpeg cannot encode {needed}, which Lith needs."
            ));
        }
    }
    Ok(found)
}

/// Whether this is FFmpeg before 5.1. The version of its library tells, because builds from Git
/// have no version number of their own. An unknown answer is no reason to complain.
fn too_old(version: &str) -> bool {
    let library = version
        .lines()
        .find_map(|line| line.strip_prefix("libavutil"))
        .and_then(|numbers| {
            let mut numbers = numbers.split('.').map(|part| part.trim().parse::<u32>());
            Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
        });
    library.is_some_and(|library| library < (57, 28))
}

pub fn media_spawn_error(executable: &str, error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            error.kind(),
            if cfg!(windows) {
                format!(
                    "Could not find {executable}. FFmpeg comes with Lith, so extract the whole ZIP file or install Lith again, or install FFmpeg and add it to PATH."
                )
            } else {
                format!("Could not find {executable}. Install FFmpeg and add its binaries to PATH.")
            },
        )
    } else {
        error
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Media command timed out")
}

pub fn media_output(command: &mut Command, limit: Duration) -> io::Result<Output> {
    let executable = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(limit, command.kill_on_drop(true).output())
                .await
                .map_err(|_| timed_out())?
                .map_err(|error| media_spawn_error(&executable, error))
        })
}

pub fn media_progress(
    command: &mut Command,
    limit: Duration,
    mut progress: impl FnMut(&str),
) -> io::Result<std::process::ExitStatus> {
    use tokio::io::AsyncBufReadExt;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut child = command.kill_on_drop(true).stdout(Stdio::piped()).spawn()?;
            let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
            match tokio::time::timeout(limit, async {
                while let Some(line) = lines.next_line().await? {
                    progress(&line);
                }
                child.wait().await
            })
            .await
            {
                Ok(result) => result,
                Err(_) => {
                    let _ = child.kill().await;
                    Err(timed_out())
                }
            }
        })
}

pub fn rename_new(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let source = CString::new(source.as_os_str().as_bytes())?;
        let destination = CString::new(destination.as_os_str().as_bytes())?;
        if unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                source.as_ptr(),
                libc::AT_FDCWD,
                destination.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } == 0
        {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let source = wide_path(source)?;
        let destination = wide_path(destination)?;
        // No replace or cross-volume copy flags. Staging and publication share a volume.
        if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// Move a file that cannot be read out of the way, so that nothing overwrites it.
pub fn set_aside(path: &Path) -> io::Result<std::path::PathBuf> {
    for number in 0..100 {
        let mut name = path.as_os_str().to_owned();
        name.push(".damaged");
        if number > 0 {
            name.push(format!("-{number}"));
        }
        match rename_new(path, Path::new(&name)) {
            Ok(()) => return Ok(name.into()),
            // Windows reports a taken name as an existing file as well.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

/// Give a window the icon of the program, which Windows does not do by itself.
#[cfg(windows)]
pub fn set_window_icon(window: &dyn iced::window::Window) {
    use iced::window::raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWLP_HINSTANCE, GetSystemMetrics, GetWindowLongPtrW, ICON_BIG, ICON_SMALL, IMAGE_ICON,
        LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
    };
    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|handle| handle.as_raw())
    else {
        return;
    };
    let window = handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    for (kind, size) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
        unsafe {
            let program = GetWindowLongPtrW(window, GWLP_HINSTANCE) as _;
            let size = GetSystemMetrics(size);
            // The build script gives the icon the number 1.
            let icon = LoadImageW(program, 1 as _, IMAGE_ICON, size, size, LR_SHARED);
            if !icon.is_null() {
                SendMessageW(window, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

#[cfg(windows)]
pub fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a null character",
        ));
    }
    path.push(0);
    Ok(path)
}

/// Move a file to the desktop's trash, where it can be restored.
pub fn trash(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        // The portal takes the open file itself, so a swapped path cannot redirect it.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        tokio::runtime::Handle::try_current()
            .map_err(io::Error::other)?
            .block_on(ashpd::desktop::trash::trash_file(&file))
            .map_err(io::Error::other)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
        };
        // The list of paths ends with a second null character.
        let mut from = wide_path(path)?;
        from.push(0);
        let mut operation = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            fFlags: (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING) as u16,
            ..unsafe { std::mem::zeroed() }
        };
        let code = unsafe { SHFileOperationW(&mut operation) };
        if code != 0 || operation.fAnyOperationsAborted != 0 {
            return Err(io::Error::other(format!(
                "the Recycle Bin refused it ({code})"
            )));
        }
        Ok(())
    }
}

/// Free bytes for this user on the filesystem that holds `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
        (unsafe { libc::statvfs(path.as_ptr(), &mut stats) } == 0)
            .then(|| stats.f_bavail as u64 * stats.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let path = wide_path(path).ok()?;
        let mut free = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free)
    }
}

pub fn publish(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => rename_new(source, destination),
    }
}

pub fn snapshot_file(source: &Path, destination: &Path) -> io::Result<Option<fs::File>> {
    match fs::hard_link(source, destination) {
        Ok(()) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        // Keep the segment alive through pruning and copy it later, outside the recorder lock.
        Err(_) => fs::File::open(source).map(Some),
    }
}

#[cfg(windows)]
pub fn process_may_be_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
    };
    let handle = unsafe { OpenProcess(SYNCHRONIZATION_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return io::Error::last_os_error().raw_os_error() != Some(ERROR_INVALID_PARAMETER as i32);
    }
    let dead = unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0;
    unsafe { CloseHandle(handle) };
    !dead
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn a_clip_folder_is_made_and_has_to_take_files() {
        let dir = std::env::temp_dir().join(format!("lith-folder-{}", std::process::id()));
        let clips = dir.join("new").join("Clips");
        usable_folder(&clips).unwrap();
        assert_eq!(fs::read_dir(&clips).unwrap().count(), 0, "nothing is left");
        let file = dir.join("file");
        fs::write(&file, b"kept").unwrap();
        for wrong in [file.clone(), file.join("Clips")] {
            assert!(usable_folder(&wrong).unwrap_err().contains("cannot save"));
        }
        assert_eq!(fs::read(&file).unwrap(), b"kept");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let set = |mode| fs::set_permissions(&clips, fs::Permissions::from_mode(mode));
            set(0o500).unwrap();
            // Nothing is closed to root.
            if fs::write(clips.join("test"), b"").is_err() {
                assert!(usable_folder(&clips).is_err());
            }
            set(0o700).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn logs_append_until_the_size_limit() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("lith-log-test-{}", std::process::id()));
        fs::write(&path, b"old").unwrap();
        write!(append_log(&path).unwrap(), "new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"oldnew");
        fs::write(&path, vec![0; 1_000_001]).unwrap();
        write!(append_log(&path).unwrap(), "fresh").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"fresh");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_media_executable_points_to_path() {
        let mut command = Command::new("lith-nonexistent-ffprobe-test");
        let error = media_output(&mut command, Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("FFmpeg"));
        assert!(error.to_string().contains("PATH"));
    }

    #[test]
    fn a_bundled_program_is_found_beside_lith_only() {
        let dir = std::env::temp_dir().join(format!("lith bundled {}", std::process::id()));
        let file = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
        fs::create_dir_all(dir.join("ffmpeg")).unwrap();
        assert_eq!(bundled(&dir, "ffmpeg"), None, "a folder is no program");
        fs::write(dir.join("ffmpeg").join(&file), "").unwrap();
        assert_eq!(
            bundled(&dir, "ffmpeg"),
            Some(dir.join("ffmpeg").join(&file))
        );
        assert_eq!(bundled(&dir, "ffprobe"), None);
        fs::remove_dir_all(dir).unwrap();
        // Linux always uses what the system has.
        if !cfg!(windows) {
            assert_eq!(tool_path("ffmpeg"), Path::new("ffmpeg"));
        }
        let found = check_tools().unwrap();
        assert!(found.contains("ffprobe version"), "{found}");
    }

    #[test]
    fn an_ffmpeg_that_cannot_save_clips_is_noticed() {
        for (library, old) in [
            ("libavutil      56. 70.100 / 56. 70.100", true),
            ("libavutil      57. 17.100 / 57. 17.100", true),
            ("libavutil      57. 28.100 / 57. 28.100", false),
            ("libavutil      61.  1.100 / 61.  1.100", false),
            ("something else", false),
        ] {
            let version = format!("ffmpeg version N-1-gabc\nbuilt with gcc\n{library}\n");
            assert_eq!(too_old(&version), old, "{library}");
        }
    }

    #[test]
    fn publication_and_rename_never_clobber() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lith-publish-{}-{nonce}", std::process::id()));
        private_dir_builder().create(&dir).unwrap();
        let staged = dir.join("staged.mp4");
        let taken = dir.join("taken.mp4");
        let output = dir.join("output.mp4");
        fs::write(&staged, b"verified").unwrap();
        fs::write(&taken, b"keep").unwrap();
        assert_eq!(
            publish(&staged, &taken).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(rename_new(&staged, &taken).is_err());
        assert!(snapshot_file(&staged, &taken).is_err());
        assert_eq!(fs::read(taken).unwrap(), b"keep");
        rename_new(&staged, &output).unwrap();
        assert_eq!(fs::read(output).unwrap(), b"verified");
        fs::remove_dir_all(dir).unwrap();
    }
}
