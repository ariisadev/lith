use iced::widget::image::Handle;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct Clip {
    pub path: PathBuf,
    pub size: u64,
    pub date: u64,
    identity: (u64, u64),
    modified_ns: u128,
    pub category: Option<String>,
    pub favorite: bool,
}

impl Clip {
    pub fn same_file(&self, other: &Self) -> bool {
        self.path == other.path
            && self.identity == other.identity
            && self.size == other.size
            && self.modified_ns == other.modified_ns
    }
}

#[derive(Debug, Clone)]
pub struct Preview {
    pub image: Handle,
    pub info: String,
    pub seconds: Option<f64>,
    /// Width and height of the video itself.
    pub size: Option<(u32, u32)>,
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
        let (category, favorite) = crate::game_detection::category(&entry.path());
        clips.push(Clip {
            path: entry.path(),
            size: metadata.len(),
            date: date.map_or(0, |d| d.as_secs()),
            identity: file_identity(&entry.path(), &metadata).map_err(|e| e.to_string())?,
            modified_ns: metadata
                .modified()
                .map_err(|e| e.to_string())?
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos(),
            category,
            favorite,
        });
    }
    clips.sort_by_key(|clip| std::cmp::Reverse(clip.date));
    Ok(clips)
}

pub fn preview(path: &Path) -> Result<Preview, String> {
    preview_frame(path, 0, 480, 270)
}

pub fn duration_ns(path: &Path) -> Result<u64, String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut command = crate::platform::background_tool("ffprobe");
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

/// Inspect the first audio stream used by the renderer, not just its container;
/// check that its encoded samples reach the saved trim rather than trusting its header alone.
pub(super) fn music_ns(path: &Path, trim_end: u64) -> Result<u64, String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut probe = crate::platform::background_tool("ffprobe");
    probe
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-read_intervals",
            "%+#1",
            "-show_entries",
            "stream=codec_type,codec_name,duration:format=format_name:packet=pts_time",
            "-of",
            "default=nw=1",
        ])
        .arg(&path);
    let output = crate::platform::media_output(&mut probe, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    let info = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !info.lines().any(|line| line == "codec_type=audio") {
        return Err("This file has no readable audio stream.".into());
    }
    let duration = info
        .lines()
        .find_map(|line| line.strip_prefix("duration=")?.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0 && *s < u64::MAX as f64 / 1e9)
        .map(|s| (s * 1e9).round() as u64);
    let length = match duration {
        Some(length) => length,
        None => duration_ns(&path)?,
    };
    if length < trim_end {
        return Err("That music is too short for the saved trim.".into());
    }
    let window = trim_end.min(50_000_000);
    let mut start = (trim_end - window) as f64 / 1e9;
    let mut decode = crate::platform::background_tool("ffmpeg");
    decode.args(["-v", "error", "-xerror"]);
    // Raw MP3 and Ogg Opus durations count encoder delay/padding. For the probe
    // only, count the same samples against the same packet clock as the saved
    // trim. Otherwise a renamed, byte-identical file fails precisely at its end.
    // Playback and export still use the decoder’s normal gapless trimming.
    let packet_clock = info.lines().any(|l| l == "format_name=mp3")
        || (info.lines().any(|l| l == "format_name=ogg")
            && info.lines().any(|l| l == "codec_name=opus"));
    if packet_clock
        && let Some(origin) = info
            .lines()
            .find_map(|l| l.strip_prefix("pts_time=")?.parse::<f64>().ok())
            .filter(|v| v.is_finite())
    {
        start += origin;
        decode.args(["-flags2", "+skip_manual", "-seek_timestamp", "1"]);
    }
    decode
        .args(["-ss", &format!("{start:.9}"), "-i"])
        .arg(path)
        .args([
            "-map", "0:a:0", "-t", "0.05", "-ac", "1", "-ar", "8000", "-f", "s16le", "-",
        ]);
    let output = crate::platform::media_output(&mut decode, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    // Allow one sample of resampling/rounding at the boundary, but never accept empty output.
    let samples = output.stdout.len() as u64 / 2;
    if !output.status.success() || samples == 0 || samples + 1 < window * 8000 / 1_000_000_000 {
        return Err("Could not decode the music through the saved trim.".into());
    }
    Ok(length)
}

pub fn preview_at(path: &Path, time_ns: u64) -> Result<Preview, String> {
    preview_frame(path, time_ns, 1280, 720)
}

/// Frames spread evenly over a clip, for its strip of film.
pub fn filmstrip(path: &Path, duration_ns: u64) -> Result<Vec<Handle>, String> {
    const COUNT: usize = 40;
    const SIZE: (u32, u32) = (160, 90);
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let seconds = (duration_ns as f64 / 1e9).max(0.1);
    let (width, height) = SIZE;
    let mut command = crate::platform::background_tool("ffmpeg");
    command
        // Decoding only key frames keeps this fast for long clips.
        .args(["-v", "error", "-skip_frame", "nokey", "-i"])
        .arg(&path)
        .args(["-an", "-vf"])
        .arg(format!(
            "fps={}:round=up,scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height}",
            COUNT as f64 / seconds
        ))
        .args(["-frames:v", &COUNT.to_string(), "-pix_fmt", "rgba", "-f", "rawvideo", "-"]);
    let output = crate::platform::media_output(&mut command, Duration::from_secs(30))
        .map_err(|e| e.to_string())?;
    let frames: Vec<_> = output
        .stdout
        .chunks_exact((width * height * 4) as usize)
        .map(|frame| Handle::from_rgba(width, height, frame.to_vec()))
        .collect();
    if frames.is_empty() {
        return Err("Could not read pictures from this clip".into());
    }
    Ok(frames)
}

/// A picture file that is laid over a video, no wider than 640 pixels, and its original size.
pub fn picture(path: &Path) -> Result<(Handle, u32, u32), String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let literal = ["-f", "image2", "-pattern_type", "none"];
    let still = !crate::studio::gif_picture(&path);
    let mut probe = crate::platform::background_tool("ffprobe");
    probe
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .args(["stream=width,height", "-of", "csv=p=0:s=x"]);
    if still {
        probe.args(literal);
    } else {
        probe.args(["-f", "gif"]);
    }
    probe.arg(&path);
    let output = crate::platform::media_output(&mut probe, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    let (width, height) = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .and_then(|line| {
            let (width, height) = line.trim().trim_end_matches('x').split_once('x')?;
            Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
        })
        .filter(|(width, height)| *width > 0 && *height > 0)
        .ok_or("This is not a picture that Lith can read")?;
    let shown = width.min(640);
    let tall = (u64::from(height) * u64::from(shown) / u64::from(width)).clamp(1, 4096) as u32;
    let mut command = crate::platform::background_tool("ffmpeg");
    command.args(["-v", "error"]);
    if still {
        command.args(literal);
    } else {
        command.args(["-f", "gif"]);
    }
    command
        .arg("-i")
        .arg(&path)
        .args(["-frames:v", "1", "-vf", &format!("scale={shown}:{tall}")])
        .args(["-pix_fmt", "rgba", "-f", "rawvideo", "-"]);
    let output = crate::platform::media_output(&mut command, Duration::from_secs(8))
        .map_err(|e| e.to_string())?;
    if !output.status.success() || output.stdout.len() != shown as usize * tall as usize * 4 {
        return Err("Could not read this picture".into());
    }
    Ok((Handle::from_rgba(shown, tall, output.stdout), width, height))
}

fn preview_frame(path: &Path, time_ns: u64, width: u32, height: u32) -> Result<Preview, String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut command = crate::platform::background_tool("ffprobe");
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
    let mut command = crate::platform::background_tool("ffmpeg");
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
    let seconds = value("duration").parse::<f64>().ok();
    Ok(Preview {
        image: Handle::from_rgba(width, height, raw.stdout),
        info: format!(
            "{}, {}×{}, {}{}",
            super::style::clock(seconds.unwrap_or(0.0)),
            value("width"),
            value("height"),
            value("codec_name").to_uppercase(),
            if info.iter().any(|(k, v)| k == "codec_type" && v == "audio") {
                ""
            } else {
                ", no sound"
            }
        ),
        seconds,
        size: value("width")
            .parse()
            .ok()
            .zip(value("height").parse().ok()),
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
    let modified_ns = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    if path.parent() != Some(dir)
        || !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        || !metadata.file_type().is_file()
        || file_identity(path, &metadata)? != clip.identity
        || metadata.len() != clip.size
        || modified_ns != clip.modified_ns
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
    crate::platform::rename_new(path, &target).map_err(|e| e.to_string())?;
    if let Err(error) = move_project(path, &target) {
        return match crate::platform::rename_new(&target, path) {
            Ok(()) => Err(format!(
                "Clip rename canceled because its Studio edits could not move: {error}"
            )),
            Err(rollback) => Err(format!(
                "Studio edits stayed at {}: {error}. The clip could not be moved back from {}: {rollback}",
                path.display(),
                target.display()
            )),
        };
    }
    Ok(())
}

/// Keep Studio edits with a renamed clip. Studio rebases their paths on open.
fn move_project(from: &Path, to: &Path) -> io::Result<()> {
    use crate::studio::project_path;
    let (old, new) = (project_path(from), project_path(to));
    match fs::symlink_metadata(&old) {
        Ok(_) => crate::platform::rename_new(&old, &new),
        Err(error) if error.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(&new) {
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Studio edits already exist at the destination",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    }
}

pub fn set_manual_category(dir: &Path, clip: &Clip, category: Option<&str>) -> Result<(), String> {
    check_file(dir, clip).map_err(|e| e.to_string())?;
    crate::game_detection::set_manual_category(&clip.path, category)
}

pub fn set_favorite(dir: &Path, clip: &Clip, favorite: bool) -> Result<(), String> {
    check_file(dir, clip).map_err(|e| e.to_string())?;
    crate::game_detection::set_favorite(&clip.path, favorite)
}

/// Trash a clip with its Studio edits. Its game and favorite mark stay, so restoring the file
/// brings them back.
pub fn trash(
    dir: &Path,
    clip: &Clip,
    remove: impl Fn(&Path) -> io::Result<()>,
) -> Result<(), String> {
    check_file(dir, clip).map_err(|e| e.to_string())?;
    remove(&clip.path)
        .map_err(|e| format!("The clip was kept, moving it to the trash failed: {e}"))?;
    let project = crate::studio::project_path(&clip.path);
    if project.exists() {
        // Left behind, the edits would apply to a later clip with the same name.
        remove(&project).map_err(|e| format!("Clip trashed, but not its Studio edits: {e}"))?;
    }
    Ok(())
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
    use tokio::process::Command;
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
        assert!(trash(&dir, &clip, |path| fs::remove_file(path)).is_err());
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
        assert_eq!(
            preview_at(&path, 1_000_000_000).unwrap().size,
            Some((64, 64))
        );
        let film = filmstrip(&path, 2_000_000_000).unwrap();
        assert!((1..=40).contains(&film.len()));
        let numbered = dir.join("shot001.bmp");
        let mut command = Command::new("ffmpeg");
        command
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-frames:v", "1"])
            .arg(&numbered);
        let output = crate::platform::media_output(&mut command, Duration::from_secs(8)).unwrap();
        assert!(output.status.success());
        let literal = dir.join("shot%03d.bmp");
        fs::rename(numbered, &literal).unwrap();
        let (_, width, height) = picture(&literal).unwrap();
        assert_eq!((width, height), (64, 64));

        assert!(picture(Path::new("/nonexistent.png")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn categories_survive_rename_and_reject_replacement_files() {
        let dir = std::env::temp_dir().join(format!(
            "lith-category-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("clip.mp4");
        fs::write(&path, b"original clip").unwrap();
        let clip = scan(&dir).unwrap().remove(0);
        crate::game_detection::store_auto_category(
            &path,
            &crate::game_detection::Game {
                app_id: "570".into(),
                name: "Dota 2".into(),
                install_dir: PathBuf::new(),
            },
        )
        .unwrap();
        set_manual_category(&dir, &clip, Some("Favorite")).unwrap();
        crate::game_detection::store_auto_category(
            &path,
            &crate::game_detection::Game {
                app_id: "730".into(),
                name: "Different game".into(),
                install_dir: PathBuf::new(),
            },
        )
        .unwrap();
        assert_eq!(scan(&dir).unwrap()[0].category.as_deref(), Some("Favorite"));

        rename(&dir, &clip, "renamed").unwrap();
        let renamed = scan(&dir).unwrap().remove(0);
        assert_eq!(renamed.category.as_deref(), Some("Favorite"));
        set_manual_category(&dir, &renamed, None).unwrap();
        assert_eq!(scan(&dir).unwrap()[0].category.as_deref(), Some("Dota 2"));

        let metadata_file = fs::read_dir(dir.join(".lith-categories"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(&metadata_file, "not valid metadata").unwrap();
        assert_eq!(scan(&dir).unwrap()[0].category, None);
        crate::game_detection::store_auto_category(
            &renamed.path,
            &crate::game_detection::Game {
                app_id: "570".into(),
                name: "Dota 2".into(),
                install_dir: PathBuf::new(),
            },
        )
        .unwrap();

        let current = scan(&dir).unwrap().remove(0);
        trash(&dir, &current, |path| fs::remove_file(path)).unwrap();
        let replacement_path = dir.join("renamed.mp4");
        fs::write(&replacement_path, b"replacement is longer").unwrap();
        assert_eq!(scan(&dir).unwrap()[0].category, None);
        trash(&dir, &scan(&dir).unwrap().remove(0), |path| {
            fs::remove_file(path)
        })
        .unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn studio_edits_follow_a_renamed_clip_into_the_trash() {
        let dir = std::env::temp_dir().join(format!(
            "lith-project-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("clip.mp4"), b"clip").unwrap();
        let edits = b"version = 1\nmedia = \"/old/clip.mp4\"\n";
        fs::write(dir.join("clip.lithproj"), edits).unwrap();
        fs::write(dir.join("ace.lithproj"), b"existing edits").unwrap();
        let clip = scan(&dir).unwrap().remove(0);
        assert!(rename(&dir, &clip, "ace").is_err());
        assert_eq!(fs::read(dir.join("clip.mp4")).unwrap(), b"clip");
        assert!(!dir.join("ace.mp4").exists());
        assert_eq!(fs::read(dir.join("clip.lithproj")).unwrap(), edits);
        assert_eq!(
            fs::read(dir.join("ace.lithproj")).unwrap(),
            b"existing edits"
        );
        fs::remove_file(dir.join("ace.lithproj")).unwrap();

        rename(&dir, &clip, "ace").unwrap();
        assert!(!dir.join("clip.lithproj").exists());
        assert_eq!(fs::read(dir.join("ace.lithproj")).unwrap(), edits);

        // A failed trash keeps both files.
        let clip = scan(&dir).unwrap().remove(0);
        assert!(trash(&dir, &clip, |_| Err(io::Error::other("no trash"))).is_err());
        assert!(dir.join("ace.mp4").exists() && dir.join("ace.lithproj").exists());
        trash(&dir, &clip, |path| fs::remove_file(path)).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn favorites_outlive_category_changes_and_leave_no_empty_sidecar() {
        let dir = std::env::temp_dir().join(format!(
            "lith-favorite-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("clip.mp4"), b"clip").unwrap();
        let clip = scan(&dir).unwrap().remove(0);
        assert!(!clip.favorite);

        set_favorite(&dir, &clip, true).unwrap();
        set_manual_category(&dir, &clip, Some("Dota 2")).unwrap();
        set_manual_category(&dir, &clip, None).unwrap();
        assert!(scan(&dir).unwrap()[0].favorite);

        crate::game_detection::store_auto_category(
            &clip.path,
            &crate::game_detection::Game {
                app_id: "570".into(),
                name: "Dota 2".into(),
                install_dir: PathBuf::new(),
            },
        )
        .unwrap();
        let detected = scan(&dir).unwrap().remove(0);
        assert!(detected.favorite);
        set_favorite(&dir, &clip, false).unwrap();
        assert_eq!(scan(&dir).unwrap()[0].category.as_deref(), Some("Dota 2"));

        let other = dir.join("other.mp4");
        fs::write(&other, b"other clip").unwrap();
        let other = scan(&dir)
            .unwrap()
            .into_iter()
            .find(|clip| clip.path == other)
            .unwrap();
        set_favorite(&dir, &other, true).unwrap();
        assert_eq!(
            fs::read_dir(dir.join(".lith-categories")).unwrap().count(),
            2
        );
        set_favorite(&dir, &other, false).unwrap();
        assert_eq!(
            fs::read_dir(dir.join(".lith-categories")).unwrap().count(),
            1
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
