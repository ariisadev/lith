use iced::widget::image::Handle;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone)]
pub struct Clip {
    pub path: PathBuf,
    pub size: u64,
    pub date: u64,
    pub created: bool,
    dev: u64,
    ino: u64,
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
            dev: metadata.dev(),
            ino: metadata.ino(),
        });
    }
    clips.sort_by_key(|clip| std::cmp::Reverse(clip.date));
    Ok(clips)
}

pub fn preview(path: &Path) -> Result<Preview, String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let probe = Command::new("timeout")
        .args([
            "-k",
            "1",
            "8",
            "ffprobe",
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name,width,height",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(&path)
        .output()
        .map_err(|e| e.to_string())?;
    if !probe.status.success() {
        return Err("Could not inspect clip".into());
    }
    let raw = Command::new("timeout")
        .args(["-k", "1", "8", "ffmpeg", "-v", "error", "-i"])
        .arg(&path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=160:90:force_original_aspect_ratio=decrease,pad=160:90:(ow-iw)/2:(oh-ih)/2",
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !raw.status.success() || raw.stdout.len() != 160 * 90 * 4 {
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
        image: Handle::from_rgba(160, 90, raw.stdout),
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

fn check_file(dir: &Path, clip: &Clip) -> io::Result<()> {
    let path = &clip.path;
    let metadata = fs::symlink_metadata(path)?;
    if path.parent() != Some(dir)
        || !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        || !metadata.file_type().is_file()
        || metadata.dev() != clip.dev
        || metadata.ino() != clip.ino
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
    let source = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let target = CString::new(target.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error().to_string())
    }
}

pub fn delete(dir: &Path, clip: &Clip) -> Result<(), String> {
    check_file(dir, clip)
        .and_then(|_| fs::remove_file(&clip.path))
        .map_err(|e| e.to_string())
}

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
}
