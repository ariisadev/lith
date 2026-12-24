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

pub fn media_spawn_error(executable: &str, error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(
            error.kind(),
            format!("Could not find {executable}. Install FFmpeg and add its binaries to PATH."),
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
    fn missing_media_executable_points_to_path() {
        let mut command = Command::new("lith-nonexistent-ffprobe-test");
        let error = media_output(&mut command, Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("FFmpeg"));
        assert!(error.to_string().contains("PATH"));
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
