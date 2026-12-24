use iced::widget::image::Handle;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use tokio::process::Command;

#[derive(Debug, Clone)]
pub struct Clip {
    pub path: PathBuf,
    pub size: u64,
    pub date: u64,
    pub created: bool,
    identity: (u64, u64),
}

#[derive(Debug, Clone)]
pub struct Preview {
    pub image: Handle,
    pub info: String,
}

pub fn scan(dir: &Path) -> Result<Vec<Clip>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut clips = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file()
            || !entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let metadata = entry.metadata().map_err(|e| e.to_string())?;
        let created = metadata
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let date = created.or_else(|| {
            metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        });
        clips.push(Clip {
            path: entry.path(),
            size: metadata.len(),
            date: date.map_or(0, |d| d.as_secs()),
            created: created.is_some(),
            identity: file_identity(&entry.path(), &metadata).map_err(|e| e.to_string())?,
        });
    }
    clips.sort_by_key(|clip| std::cmp::Reverse(clip.date));
    Ok(clips)
}

pub fn preview(path: &Path) -> Result<Preview, String> {
    preview_frame(path, 0, 160, 90)
}

pub fn duration_ns(path: &Path) -> Result<u64, String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut command = Command::new("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path);
    let output = crate::platform::media_output(&mut command, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Could not read clip duration".into());
    }
    let seconds = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f64>()
        .map_err(|_| "Could not read clip duration")?;
    if !seconds.is_finite() || seconds <= 0.0 || seconds >= u64::MAX as f64 / 1_000_000_000.0 {
        return Err("Clip duration is outside the supported range".into());
    }
    Ok((seconds * 1_000_000_000.0).round() as u64)
}

pub fn preview_at(path: &Path, time_ns: u64) -> Result<Preview, String> {
    preview_frame(path, time_ns, 640, 360)
}

fn preview_frame(path: &Path, time_ns: u64, width: u32, height: u32) -> Result<Preview, String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut command = Command::new("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name,width,height",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(&path);
    let probe = crate::platform::media_output(&mut command, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    if !probe.status.success() {
        return Err("Could not inspect clip".into());
    }
    let mut command = Command::new("ffmpeg");
    let seek = format!("{:.9}", time_ns as f64 / 1_000_000_000.0);
    command
        .args(["-v", "error", "-ss", &seek, "-i"])
        .arg(&path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2"),
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
            "-",
        ]);
    let raw = crate::platform::media_output(&mut command, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    if !raw.status.success() || raw.stdout.len() != width as usize * height as usize * 4 {
        return Err("Could not generate thumbnail".into());
    }
    let info = String::from_utf8_lossy(&probe.stdout)
        .lines()
        .filter_map(|line| {
            line.split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
        })
        .collect::<Vec<_>>();
    let value = |key: &str| {
        info.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or("?")
    };
    let duration = value("duration").parse::<f64>().unwrap_or(0.0);
    Ok(Preview {
        image: Handle::from_rgba(width, height, raw.stdout),
        info: format!(
            "{duration:.1}s  ·  {}×{}  ·  {}{}",
            value("width"),
            value("height"),
            value("codec_name"),
            if info.iter().any(|(k, v)| k == "codec_type" && v == "audio") {
                " + audio"
            } else {
                ""
            }
        ),
    })
}

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(unix)]
fn file_identity(_path: &Path, metadata: &fs::Metadata) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn file_identity(path: &Path, _metadata: &fs::Metadata) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let file = fs::File::open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

pub(super) fn check_file(dir: &Path, clip: &Clip) -> io::Result<()> {
    let path = &clip.path;
    let metadata = fs::symlink_metadata(path)?;
    if path.parent() != Some(dir)
        || !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        || !metadata.file_type().is_file()
        || file_identity(path, &metadata)? != clip.identity
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Clip changed or path is invalid. Refresh the library.",
        ));
    }
    Ok(())
}

pub fn rename(dir: &Path, clip: &Clip, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("Use 1–64 letters, numbers, underscores or hyphens".into());
    }
    check_file(dir, clip).map_err(|e| e.to_string())?;
    let path = &clip.path;
    let target = dir.join(format!("{name}.mp4"));
    if *path == target {
        return Ok(());
    }
    crate::platform::rename_new(path, &target).map_err(|e| e.to_string())
}

pub fn delete(dir: &Path, clip: &Clip) -> Result<(), String> {
    check_file(dir, clip)
        .and_then(|_| fs::remove_file(&clip.path))
        .map_err(|e| e.to_string())
}

#[cfg(unix)]
pub async fn open(path: PathBuf) -> Result<(), String> {
    let path = tokio::fs::canonicalize(path)
        .await
        .map_err(|e| e.to_string())?;
    // Some handlers wait until the player closes. The async waiter can be dropped on exit.
    let status = tokio::process::Command::new("xdg-open")
        .arg(path)
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Could not open location ({status})"))
    }
}

#[cfg(windows)]
pub async fn open(path: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let path = crate::platform::wide_path(&std::path::absolute(path)?)?;
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                null(),
                path.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result <= 32 {
            Err(io::Error::other(format!(
                "Could not open location (ShellExecuteW {result})"
            )))
        } else {
            Ok(())
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_replaced_clips_and_existing_targets() {
        let dir = std::env::temp_dir().join(format!(
            "lith-library-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("clip.mp4");
        fs::write(&path, b"original").unwrap();
        fs::write(dir.join("taken.mp4"), b"keep").unwrap();
        let clip = scan(&dir)
            .unwrap()
            .into_iter()
            .find(|c| c.path == path)
            .unwrap();
        assert!(rename(&dir, &clip, "taken").is_err());
        fs::rename(&path, dir.join("old.mp4")).unwrap();
        fs::write(&path, b"replacement").unwrap();
        assert!(rename(&dir, &clip, "new").is_err());
        assert!(delete(&dir, &clip).is_err());
        assert_eq!(fs::read(path).unwrap(), b"replacement");
        assert_eq!(fs::read(dir.join("taken.mp4")).unwrap(), b"keep");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn names_reject_paths_and_extensions() {
        assert!(valid_name("clip_01-test"));
        for name in ["", "../clip", "clip.mp4", "a/b", "é"] {
            assert!(!valid_name(name));
        }
        assert!(!valid_name(&"a".repeat(65)));
    }

    #[test]
    fn probes_duration_and_generates_seek_preview() {
        let dir = std::env::temp_dir().join(format!(
            "lith-preview-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("clip.mp4");
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=64x64:r=10:d=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-y",
            ])
            .arg(&path);
        let output = crate::platform::media_output(&mut command, Duration::from_secs(8)).unwrap();
        assert!(output.status.success());
        assert!(duration_ns(&path).unwrap() >= 1_900_000_000);
        preview_at(&path, 1_000_000_000).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
