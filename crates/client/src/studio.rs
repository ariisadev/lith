use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Project {
    pub version: u32,
    pub media: PathBuf,
    pub duration_ns: u64,
    pub clips: Vec<TimelineClip>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TimelineClip {
    pub position_ns: u64,
    pub source_in_ns: u64,
    pub source_out_ns: u64,
}

impl Project {
    pub fn open_or_create(media: PathBuf, duration_ns: u64) -> Result<Self, String> {
        let project_path = project_path(&media);
        match fs::read_to_string(&project_path) {
            Ok(data) => {
                let project: Self = toml::from_str(&data).map_err(|e| e.to_string())?;
                project.validate()?;
                if fs::canonicalize(&project.media).map_err(|e| e.to_string())?
                    != fs::canonicalize(&media).map_err(|e| e.to_string())?
                {
                    return Err("Project refers to different source media".into());
                }
                Ok(project)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let project = Self {
                    version: VERSION,
                    media,
                    duration_ns,
                    clips: vec![TimelineClip {
                        position_ns: 0,
                        source_in_ns: 0,
                        source_out_ns: duration_ns,
                    }],
                };
                project.validate()?;
                project.save()?;
                Ok(project)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let destination = project_path(&self.media);
        let parent = destination
            .parent()
            .ok_or("Project has no parent directory")?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let temp = parent.join(format!(".lith-project-{}-{nonce}.tmp", std::process::id()));
        let data = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let result = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp)?;
            file.write_all(data.as_bytes())?;
            file.sync_all()?;
            drop(file);
            replace(&temp, &destination)
        })();
        let _ = fs::remove_file(temp);
        result.map_err(|e: io::Error| e.to_string())
    }

    pub fn set_trim(&mut self, source_in_ns: u64, source_out_ns: u64) -> Result<(), String> {
        let clip = self
            .clips
            .first_mut()
            .ok_or("Project has no timeline clip")?;
        clip.source_in_ns = source_in_ns;
        clip.source_out_ns = source_out_ns;
        self.validate()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != VERSION {
            return Err(format!("Unsupported Lith project version {}", self.version));
        }
        if self.media.as_os_str().is_empty() || self.duration_ns == 0 || self.clips.is_empty() {
            return Err("Project needs media, a positive duration, and at least one clip".into());
        }
        for clip in &self.clips {
            if clip.source_in_ns >= clip.source_out_ns || clip.source_out_ns > self.duration_ns {
                return Err("Timeline clip has invalid source bounds".into());
            }
            clip.position_ns
                .checked_add(clip.source_out_ns - clip.source_in_ns)
                .ok_or("Timeline clip position overflows")?;
        }
        Ok(())
    }
}

fn project_path(media: &Path) -> PathBuf {
    media.with_extension("lithproj")
}

#[cfg(unix)]
fn replace(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace(source: &Path, destination: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source = crate::platform::wide_path(source)?;
    let destination = crate::platform::wide_path(destination)?;
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_save_is_versioned_atomic_and_non_destructive() {
        let root = std::env::temp_dir().join(format!(
            "lith-project-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("capture.mp4");
        fs::write(&media, b"original recording").unwrap();
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 10_000_000_000,
            clips: vec![TimelineClip {
                position_ns: 2_000_000_000,
                source_in_ns: 1_000_000_000,
                source_out_ns: 5_000_000_000,
            }],
        };
        project.save().unwrap();
        let loaded: Project =
            toml::from_str(&fs::read_to_string(project_path(&media)).unwrap()).unwrap();
        assert_eq!(loaded, project);
        assert_eq!(fs::read(media).unwrap(), b"original recording");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_invalid_timeline_ranges_and_versions() {
        let mut project = Project {
            version: VERSION,
            media: "clip.mp4".into(),
            duration_ns: 10,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 4,
                source_out_ns: 4,
            }],
        };
        assert!(project.validate().is_err());
        project.version = VERSION + 1;
        project.clips[0].source_out_ns = 5;
        assert!(project.validate().is_err());
    }

    #[test]
    fn opens_existing_project_without_replacing_source_or_timeline() {
        let root = std::env::temp_dir().join(format!(
            "lith-project-open-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("capture.mp4");
        fs::write(&media, b"original recording").unwrap();
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 8,
            clips: vec![TimelineClip {
                position_ns: 2,
                source_in_ns: 1,
                source_out_ns: 4,
            }],
        };
        project.save().unwrap();
        assert_eq!(Project::open_or_create(media.clone(), 20).unwrap(), project);
        assert_eq!(fs::read(media).unwrap(), b"original recording");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn saves_trim_bounds_without_changing_source_media() {
        let root = std::env::temp_dir().join(format!(
            "lith-project-trim-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("capture.mp4");
        fs::write(&media, b"original recording").unwrap();
        let mut project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 10_000_000_000,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 10_000_000_000,
            }],
        };
        project.set_trim(2_000_000_000, 7_000_000_000).unwrap();
        project.save().unwrap();
        assert_eq!(
            Project::open_or_create(media.clone(), project.duration_ns).unwrap(),
            project
        );
        assert!(project.set_trim(7_000_000_000, 2_000_000_000).is_err());
        assert_eq!(fs::read(media).unwrap(), b"original recording");
        let _ = fs::remove_dir_all(root);
    }
}
