use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) mod creative;
pub(crate) mod edit;
pub(crate) mod framing;
pub(crate) mod playback;

use framing::Export;

const VERSION: u32 = 1;
/// Projects with other videos in them, which older versions must not open as if they had none.
const VERSION_EXTRA: u32 = 2;
/// Projects with another shape, which older versions would export in the old one.
const VERSION_FRAMING: u32 = 3;
pub(crate) const WAVEFORM_WIDTH: u32 = 640;
pub(crate) const WAVEFORM_HEIGHT: u32 = 96;
const MAX_WAVEFORM_SECONDS: u64 = 10 * 60;
const MAX_WAVEFORM_TRACKS: usize = 8;
const MAX_TIMELINE_CLIPS: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Project {
    pub version: u32,
    pub media: PathBuf,
    pub duration_ns: u64,
    pub clips: Vec<TimelineClip>,
    /// Clips stick together: trimming and moving leave no gaps.
    #[serde(default = "on")]
    pub magnet: bool,
    /// Dragged edges snap to cuts, the playhead and other things.
    #[serde(default = "on")]
    pub snap: bool,
    #[serde(default = "default_master_volume")]
    pub master_volume: u8,
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrack>,
    #[serde(default)]
    pub creative: creative::Creative,
    /// Another shape for the finished video, or none for that of the clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<framing::Framing>,
    /// The last choice. It needs no newer version: an older Lith may forget it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub export: Export,
}

fn default_master_volume() -> u8 {
    100
}

fn is_default(export: &Export) -> bool {
    *export == Export::default()
}

fn on() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct AudioTrack {
    pub stream: u32,
    pub title: String,
    pub volume: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TimelineClip {
    pub position_ns: u64,
    pub source_in_ns: u64,
    pub source_out_ns: u64,
    /// The video this is a part of, if it is not the clip that was opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Extra>,
}

/// Another video that was added to the timeline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub(crate) struct Extra {
    pub path: PathBuf,
    pub duration_ns: u64,
    /// The stream that is heard, if it has sound.
    pub sound: Option<u32>,
}

impl Extra {
    pub fn open(path: PathBuf, duration_ns: u64) -> Result<Self, String> {
        let tracks = audio_tracks(&path, &AtomicBool::new(false))?;
        Ok(Self {
            // The first track is the mix, or the only one.
            sound: tracks.first().map(|track| track.stream),
            path,
            duration_ns,
        })
    }
}

impl TimelineClip {
    pub fn length_ns(&self) -> u64 {
        self.source_out_ns - self.source_in_ns
    }

    pub fn end_ns(&self) -> u64 {
        self.position_ns + self.length_ns()
    }
}

/// Why a project file was not opened.
enum Unreadable {
    Missing,
    Damaged,
    Newer,
    Other(io::Error),
}

/// Keep a project file that cannot be used, and say where.
fn put_away(path: &Path, why: &str) -> Result<String, String> {
    let kept = crate::platform::set_aside(path)
        .map_err(|error| format!("Its saved edits {why} and could not be set aside: {error}"))?;
    Ok(format!(
        "This clip's saved edits {why}, so it opens without them. They are kept in {}.",
        kept.file_name().unwrap_or_default().to_string_lossy()
    ))
}

impl Project {
    /// The project beside a clip, or a new one, and what the user should know about it.
    pub fn open_or_create(
        media: PathBuf,
        duration_ns: u64,
    ) -> Result<(Self, Option<String>), String> {
        let path = project_path(&media);
        let mut note = None;
        match Self::read(&path) {
            Ok(mut project) => {
                if project.belongs_to(&media, duration_ns) {
                    project.move_to(media);
                    return Ok((project.with_audio_tracks(&AtomicBool::new(false))?, None));
                }
                note = Some(put_away(&path, "belong to another video")?);
            }
            Err(Unreadable::Missing) => {}
            Err(Unreadable::Damaged) => note = Some(put_away(&path, "could not be read")?),
            // Its edits are fine, only not for this version.
            Err(Unreadable::Newer) => {
                return Err(
                    "Its edits were made with a newer version of Lith. Update Lith to open it."
                        .into(),
                );
            }
            Err(Unreadable::Other(error)) => return Err(error.to_string()),
        }
        let project = Self {
            version: VERSION,
            media,
            duration_ns,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: duration_ns,
                extra: None,
            }],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
        };
        let project = project.with_audio_tracks(&AtomicBool::new(false))?;
        project.validate()?;
        project.save()?;
        Ok((project, note))
    }

    fn read(path: &Path) -> Result<Self, Unreadable> {
        let data = fs::read_to_string(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Unreadable::Missing,
            io::ErrorKind::InvalidData => Unreadable::Damaged,
            _ => Unreadable::Other(error),
        })?;
        // A newer version may hold anything, so look at its number before the rest.
        let table: toml::Table = toml::from_str(&data).map_err(|_| Unreadable::Damaged)?;
        let version = table.get("version").and_then(toml::Value::as_integer);
        if version.is_some_and(|version| version > i64::from(VERSION_FRAMING)) {
            return Err(Unreadable::Newer);
        }
        let mut project: Self = table.try_into().map_err(|_| Unreadable::Damaged)?;
        project.validate().map_err(|_| Unreadable::Damaged)?;
        project.clips.sort_by_key(|clip| clip.position_ns);
        Ok(project)
    }

    /// A project lies beside its clip, so another folder is no reason to refuse it. A video of
    /// another length is not the one that was edited.
    fn belongs_to(&self, media: &Path, duration_ns: u64) -> bool {
        self.media == media
            || fs::canonicalize(&self.media)
                .is_ok_and(|old| fs::canonicalize(media).is_ok_and(|new| old == new))
            || self.duration_ns.abs_diff(duration_ns) < 100_000_000
    }

    /// Use the clip where it is now, and files that were moved along with it.
    fn move_to(&mut self, media: PathBuf) {
        let old = std::mem::replace(&mut self.media, media);
        let (Some(old), Some(new)) = (old.parent(), self.media.parent()) else {
            return;
        };
        let new = new.to_owned();
        let overlays = self.creative.overlays.iter_mut();
        let pictures = overlays.filter_map(|overlay| match overlay {
            creative::Overlay::Image(image) => Some(&mut image.path),
            creative::Overlay::Text(_) => None,
        });
        let videos = self.clips.iter_mut().filter_map(|clip| clip.extra.as_mut());
        let music = self.creative.background_audio.iter_mut();
        for path in pictures
            .chain(videos.map(|extra| &mut extra.path))
            .chain(music.map(|audio| &mut audio.path))
        {
            if !path.exists()
                && let Ok(inside) = path.strip_prefix(old)
                && new.join(inside).is_file()
            {
                *path = new.join(inside);
            }
        }
    }

    /// Use another file for every part of a video that was moved or renamed.
    pub fn replace_extra(&mut self, old: &Path, found: &Extra) -> Result<(), String> {
        let mut parts = self.clips.iter_mut().filter(|clip| {
            let extra = clip.extra.as_ref();
            extra.is_some_and(|extra| extra.path == old)
        });
        if parts.any(|clip| clip.source_out_ns > found.duration_ns) {
            return Err("That video is shorter than the part you use of it.".into());
        }
        for extra in self.clips.iter_mut().filter_map(|clip| clip.extra.as_mut()) {
            if extra.path == old {
                *extra = found.clone();
            }
        }
        self.validate()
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
        let mut project = self.clone();
        project.version = if project.framing.is_some() {
            VERSION_FRAMING
        } else if project.extras().is_empty() {
            VERSION
        } else {
            VERSION_EXTRA
        };
        let data = toml::to_string_pretty(&project).map_err(|e| e.to_string())?;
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

    /// A project that is only one sound track of a file.
    pub fn of_track(media: PathBuf, duration_ns: u64, stream: u32) -> Self {
        Self {
            version: VERSION,
            media,
            duration_ns,
            clips: Vec::new(),
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: vec![AudioTrack {
                stream,
                title: String::new(),
                volume: 100,
                muted: false,
            }],
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
        }
    }

    /// Every other video on the timeline, once.
    pub fn extras(&self) -> Vec<&Extra> {
        let mut extras: Vec<&Extra> = Vec::new();
        for extra in self.clips.iter().filter_map(|clip| clip.extra.as_ref()) {
            if !extras.contains(&extra) {
                extras.push(extra);
            }
        }
        extras
    }

    /// The video that a clip is a part of, and its length.
    pub fn source<'a>(&'a self, clip: &'a TimelineClip) -> (&'a Path, u64) {
        clip.extra
            .as_ref()
            .map_or((self.media.as_path(), self.duration_ns), |extra| {
                (extra.path.as_path(), extra.duration_ns)
            })
    }

    /// The sound track that other videos are heard on: the first that is not a mix of the others.
    pub fn extra_track(&self) -> Option<&AudioTrack> {
        let mix = |track: &&AudioTrack| track.title.eq_ignore_ascii_case("mixed");
        self.audio_tracks
            .iter()
            .find(|track| !mix(track))
            .or_else(|| self.audio_tracks.first())
    }

    fn set_trim(
        &mut self,
        index: usize,
        source_in_ns: u64,
        source_out_ns: u64,
    ) -> Result<(), String> {
        let length_ns = self.clips.get(index).map(|clip| self.source(clip).1);
        if source_in_ns >= source_out_ns || length_ns.is_some_and(|length| source_out_ns > length) {
            return Err("Trim bounds must be inside the source clip".into());
        }
        if source_out_ns - source_in_ns < edit::SHORTEST {
            return Err("A video part must be at least 0.1 seconds long".into());
        }
        let clip = self.clips.get_mut(index).ok_or("Select a timeline clip")?;
        clip.source_in_ns = source_in_ns;
        clip.source_out_ns = source_out_ns;
        Ok(())
    }

    pub fn split(&mut self, index: usize, timeline_ns: u64) -> Result<usize, String> {
        if self.clips.len() >= MAX_TIMELINE_CLIPS {
            return Err("Timeline is at the 256 clip limit".into());
        }
        let clip = self
            .clips
            .get(index)
            .ok_or("Select a timeline clip")?
            .clone();
        let end = clip.end_ns();
        if timeline_ns <= clip.position_ns || timeline_ns >= end {
            return Err("Split point must be inside the selected clip".into());
        }
        if (timeline_ns - clip.position_ns).min(end - timeline_ns) < edit::SHORTEST {
            return Err("Both parts of a split must be at least 0.1 seconds long".into());
        }
        let source_split = clip.source_in_ns + (timeline_ns - clip.position_ns);
        self.clips[index].source_out_ns = source_split;
        self.clips.insert(
            index + 1,
            TimelineClip {
                position_ns: timeline_ns,
                source_in_ns: source_split,
                source_out_ns: clip.source_out_ns,
                extra: clip.extra,
            },
        );
        Ok(index + 1)
    }

    pub fn remove(&mut self, index: usize) -> Result<(), String> {
        if index >= self.clips.len() {
            return Err("Select a timeline clip".into());
        }
        self.clips.remove(index);
        Ok(())
    }

    /// Swap a clip with the one before or after it.
    pub fn reorder(&mut self, index: usize, later: bool) -> Result<usize, String> {
        let first = if later {
            Some(index)
        } else {
            index.checked_sub(1)
        }
        .filter(|first| first + 1 < self.clips.len())
        .ok_or("Clip cannot move farther in that direction")?;
        let [one, two] = &mut self.clips[first..first + 2] else {
            unreachable!()
        };
        let (start, end) = (one.position_ns, two.end_ns());
        two.position_ns = start;
        one.position_ns = end - one.length_ns();
        self.clips.swap(first, first + 1);
        self.settle()?;
        Ok(if later { index + 1 } else { index - 1 })
    }

    /// Trim a clip. With the magnet later ones move up; without it others stay where they are,
    /// and the clip ends where they begin.
    pub fn trim(&mut self, index: usize, start_ns: u64, end_ns: u64) -> Result<(), String> {
        let (before, after) = self.room(index);
        let clip = self.clips.get(index).ok_or("Select a timeline clip")?;
        let (mut start_ns, mut end_ns) = (start_ns, end_ns);
        let mut position_ns = clip.position_ns;
        if !self.magnet {
            // Where the source begins on the timeline, which may be before zero.
            let first = clip.position_ns as i64 - clip.source_in_ns as i64;
            start_ns = start_ns.max((before - first).max(0) as u64);
            end_ns = end_ns.min(after.saturating_sub(first).max(0) as u64);
            position_ns = (first + start_ns as i64) as u64;
        }
        self.set_trim(index, start_ns, end_ns)?;
        self.clips[index].position_ns = position_ns;
        self.settle()
    }

    /// Times that a clip must stay between: nothing with the magnet, else its neighbours.
    fn room(&self, index: usize) -> (i64, i64) {
        if self.magnet {
            return (i64::MIN, i64::MAX);
        }
        let before = index
            .checked_sub(1)
            .and_then(|before| self.clips.get(before))
            .map_or(0, |clip| clip.end_ns() as i64);
        let after = self.clips.get(index + 1);
        (
            before,
            after.map_or(i64::MAX, |clip| clip.position_ns as i64),
        )
    }

    /// Delete a clip.
    pub fn cut(&mut self, index: usize) -> Result<(), String> {
        if self.clips.len() == 1 {
            return Err("A video needs at least one clip".into());
        }
        self.remove(index)?;
        self.settle()
    }

    pub fn set_magnet(&mut self, on: bool) -> Result<(), String> {
        self.magnet = on;
        self.settle()
    }

    /// Close gaps if the magnet is on, and fit overlays and music into the new length.
    fn settle(&mut self) -> Result<(), String> {
        if self.magnet {
            self.close_gaps();
        }
        self.creative.fit(self.timeline_duration_ns());
        self.validate()
    }

    fn close_gaps(&mut self) {
        let mut position_ns = 0;
        for clip in &mut self.clips {
            clip.position_ns = position_ns;
            position_ns += clip.length_ns();
        }
    }

    pub fn timeline_duration_ns(&self) -> u64 {
        self.clips
            .iter()
            .map(TimelineClip::end_ns)
            .max()
            .unwrap_or(0)
    }

    pub fn timeline_to_source(&self, timeline_ns: u64) -> Option<(&Path, u64)> {
        self.clips
            .iter()
            .filter_map(|clip| {
                let end = clip.end_ns();
                (timeline_ns >= clip.position_ns && timeline_ns < end).then(|| {
                    let source = clip.source_in_ns + timeline_ns - clip.position_ns;
                    (clip.position_ns, (self.source(clip).0, source))
                })
            })
            .min_by_key(|(position, _)| *position)
            .map(|(_, source)| source)
    }

    fn ordered_clips(&self) -> Vec<&TimelineClip> {
        let mut clips = self.clips.iter().collect::<Vec<_>>();
        clips.sort_by_key(|clip| clip.position_ns);
        clips
    }

    pub fn validate(&self) -> Result<(), String> {
        if ![VERSION, VERSION_EXTRA, VERSION_FRAMING].contains(&self.version) {
            return Err(format!("Unsupported Lith project version {}", self.version));
        }
        if self.media.as_os_str().is_empty() || self.duration_ns == 0 {
            return Err("Project needs media and a positive duration".into());
        }
        if self.clips.is_empty() {
            return Err("A video needs at least one clip".into());
        }
        if self.clips.len() > MAX_TIMELINE_CLIPS {
            return Err("Project timelines are limited to 256 clips".into());
        }
        for clip in &self.clips {
            if clip.source_in_ns >= clip.source_out_ns || clip.source_out_ns > self.source(clip).1 {
                return Err("Timeline clip has invalid source bounds".into());
            }
            clip.position_ns
                .checked_add(clip.source_out_ns - clip.source_in_ns)
                .ok_or("Timeline clip position overflows")?;
        }
        if self
            .ordered_clips()
            .windows(2)
            .any(|pair| pair[0].end_ns() > pair[1].position_ns)
        {
            return Err("Timeline clips overlap".into());
        }
        if self.master_volume > 200 || self.audio_tracks.iter().any(|track| track.volume > 200) {
            return Err("Audio volume must be between 0 and 200".into());
        }
        if self.framing.is_some_and(|framing| !framing.is_valid()) {
            return Err("The picture's zoom or position is out of range".into());
        }
        self.creative.validate(self.timeline_duration_ns())?;
        Ok(())
    }

    fn with_audio_tracks(mut self, cancel: &AtomicBool) -> Result<Self, String> {
        let streams = audio_tracks(&self.media, cancel)?;
        let saved = std::mem::take(&mut self.audio_tracks);
        let has_mix_and_sources = streams
            .iter()
            .any(|track| track.title.eq_ignore_ascii_case("mixed"))
            && streams.len() > 1;
        let ambiguous_multiple = streams.len() > 1
            && streams.iter().all(|track| {
                track.title.starts_with("Audio ")
                    || track.title.eq_ignore_ascii_case("soundhandler")
            });
        self.audio_tracks = streams
            .into_iter()
            .enumerate()
            .map(|(index, discovered)| {
                saved
                    .iter()
                    .find(|track| track.stream == discovered.stream)
                    .cloned()
                    .unwrap_or_else(|| AudioTrack {
                        muted: (has_mix_and_sources
                            && discovered.title.eq_ignore_ascii_case("mixed"))
                            || (ambiguous_multiple && index > 0),
                        ..discovered
                    })
            })
            .collect();
        Ok(self)
    }
}

fn audio_tracks(media: &Path, cancel: &AtomicBool) -> Result<Vec<AudioTrack>, String> {
    let media = fs::canonicalize(media).map_err(|e| e.to_string())?;
    let mut command = crate::platform::background_tool("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=index,codec_type:stream_tags=title,handler_name",
            "-of",
            "compact=p=0:nk=0",
        ])
        .arg(media);
    Ok(
        probe(&mut command, cancel, "Could not inspect clip audio tracks")?
            .lines()
            .filter_map(|line| {
                let fields = line
                    .split('|')
                    .filter_map(|field| field.split_once('='))
                    .collect::<std::collections::HashMap<_, _>>();
                if fields.get("codec_type") != Some(&"audio") {
                    return None;
                }
                let stream = fields.get("index")?.parse().ok()?;
                let title = fields
                    .get("tag:handler_name")
                    .or_else(|| fields.get("tag:title"))
                    .copied()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Audio {stream}"));
                Some(AudioTrack {
                    stream,
                    title,
                    volume: 100,
                    muted: false,
                })
            })
            .collect(),
    )
}

pub(crate) fn waveform(project: &Project) -> Result<Option<Vec<u8>>, String> {
    if project.duration_ns > MAX_WAVEFORM_SECONDS * 1_000_000_000 {
        return Err("Waveform generation is limited to clips up to ten minutes".into());
    }
    let source = fs::canonicalize(&project.media).map_err(|e| e.to_string())?;
    let tracks = project
        .audio_tracks
        .iter()
        .filter(|track| !track.muted && track.volume > 0 && project.master_volume > 0)
        .collect::<Vec<_>>();
    if tracks.is_empty() {
        return Ok(None);
    }
    if tracks.len() > MAX_WAVEFORM_TRACKS {
        return Err("Waveform generation supports up to eight active audio tracks".into());
    }
    let inputs = tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            format!(
                "[0:{}]volume={}[a{index}]",
                track.stream,
                f64::from(track.volume) / 100.0
            )
        })
        .collect::<Vec<_>>();
    let filters = format!(
        "{};{}amix=inputs={}:duration=longest:normalize=0,volume={},atrim=duration=600,aformat=channel_layouts=mono,aresample=8000,showwavespic=s={WAVEFORM_WIDTH}x{WAVEFORM_HEIGHT}:draw=scale:colors=0xC6B5ED,format=rgba",
        inputs.join(";"),
        (0..tracks.len())
            .map(|index| format!("[a{index}]"))
            .collect::<String>(),
        tracks.len(),
        f64::from(project.master_volume) / 100.0,
    );
    let mut command = crate::platform::background_tool("ffmpeg");
    command
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(source)
        .args([
            "-filter_complex",
            &filters,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-",
        ]);
    let output = crate::platform::media_output(&mut command, std::time::Duration::from_secs(20))
        .map_err(|e| e.to_string())?;
    if !output.status.success()
        || output.stdout.len() != (WAVEFORM_WIDTH * WAVEFORM_HEIGHT * 4) as usize
    {
        return Err("Could not generate audio waveform".into());
    }
    Ok(Some(output.stdout))
}

#[cfg(test)]
pub(crate) fn render_trim(project: &Project) -> Result<PathBuf, String> {
    render(project, Export::default(), &AtomicBool::new(false), &|_| {})
}

/// Render the timeline beside its source, reporting the percentage that is done. Setting
/// `cancel` stops it and leaves no file behind.
pub(crate) fn render(
    project: &Project,
    export: Export,
    cancel: &AtomicBool,
    progress: &dyn Fn(u32),
) -> Result<PathBuf, String> {
    render_project(project, None, export, cancel, progress)
}

pub(crate) fn render_preview(
    project: &Project,
    cache_dir: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    render_project(project, Some(cache_dir), Export::default(), cancel, &|_| {})
}

pub(crate) fn gif_picture(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
}

fn render_project(
    project: &Project,
    preview_dir: Option<&Path>,
    export: Export,
    cancel: &AtomicBool,
    progress: &dyn Fn(u32),
) -> Result<PathBuf, String> {
    let preview = preview_dir.is_some();
    project.validate()?;
    if !preview
        && project
            .clips
            .iter()
            .any(|clip| clip.length_ns() < edit::SHORTEST)
    {
        return Err(
            "Extend or remove video parts shorter than 0.1 seconds before exporting".into(),
        );
    }
    let project = project.clone().with_audio_tracks(cancel)?;
    let clips = project.ordered_clips();
    let source = fs::canonicalize(&project.media).map_err(|e| e.to_string())?;
    let folder = match preview_dir {
        Some(folder) => {
            fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            folder
        }
        None => source.parent().ok_or("Clip has no containing folder")?,
    };
    let stem = source.file_stem().ok_or("Clip has no filename")?;
    let expected_duration = project.timeline_duration_ns() as f64 / 1e9;
    if preview && expected_duration > MAX_WAVEFORM_SECONDS as f64 {
        return Err("Timeline previews are limited to ten minutes".into());
    }
    let mut source_probe = crate::platform::background_tool("ffprobe");
    source_probe
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(&source);
    let unreadable = "Source clip has no readable video stream";
    if !probe(&mut source_probe, cancel, unreadable)?
        .lines()
        .any(|line| line == "codec_type=video")
    {
        return Err(unreadable.into());
    }
    let active = project
        .audio_tracks
        .iter()
        .filter(|track| !track.muted && track.volume > 0)
        .collect::<Vec<_>>();
    project.creative.validate_assets()?;
    let extras = project.extras();
    let extra_paths = extras
        .iter()
        .map(|extra| {
            fs::canonicalize(&extra.path)
                .map_err(|error| format!("{} is missing: {error}", extra.path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Everything in one video has the shape and the frame rate of the clip that was opened.
    let video = if extras.is_empty() && project.framing.is_none() && export.size.is_none() {
        None
    } else {
        Some(probe_video(&source, cancel)?)
    };
    let shape = video
        .as_ref()
        .filter(|_| !extras.is_empty())
        .map(Video::shape);
    // Text keeps its size in the video, whatever size the video is exported in.
    let (layout, text_scale) = match &video {
        Some(video) => {
            let size = (video.width, video.height);
            let layout = framing::layout(size, project.framing, export.size);
            let short = |(width, height): (u32, u32)| f64::from(width.min(height));
            let changed = layout.size != size || project.framing.is_some();
            (changed.then_some(layout), short(layout.size) / short(size))
        }
        None => (None, 1.0),
    };
    let extra_volume = project
        .extra_track()
        .map_or(100, |track| if track.muted { 0 } else { track.volume });
    let image_paths = project.creative.image_paths()?;
    let background_path = project.creative.background_audio_path()?;
    if active.len() > MAX_WAVEFORM_TRACKS {
        return Err("Timeline rendering supports up to eight active audio tracks".into());
    }
    if let Some(path) = &background_path {
        let mut command = crate::platform::background_tool("ffprobe");
        command
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(path);
        let unreadable = "Could not inspect background audio duration";
        let duration = probe(&mut command, cancel, unreadable)?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value > 0.0)
            .ok_or(unreadable)?;
        let audio = project.creative.background_audio.as_ref().unwrap();
        if audio.source_out_ns as f64 / 1e9 > duration + 0.001 {
            return Err("Background audio trim exceeds the media duration".into());
        }
    }
    let heard = |extra: &Extra| extra.sound.filter(|_| extra_volume > 0);
    let sounding = !active.is_empty() || extras.iter().any(|extra| heard(extra).is_some());
    let expected_audio = usize::from(sounding || background_path.is_some());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let scratch = folder.join(format!(".lith-render-{}-{nonce}", std::process::id()));
    crate::platform::private_dir_builder()
        .create(&scratch)
        .map_err(|e| e.to_string())?;
    let temp = scratch.join("render.mp4");
    let result = (|| {
        project.creative.write_text_files(&scratch)?;
        let mut filters = Vec::new();
        let image_start = 1;
        let background_input = image_start + image_paths.len();
        let extra_input = background_input + usize::from(background_path.is_some());
        // The input of each clip's video: the opened clip, or one of the others.
        let input = |clip: &TimelineClip| match &clip.extra {
            None => 0,
            Some(extra) => {
                extra_input + extras.iter().position(|other| *other == extra).unwrap_or(0)
            }
        };
        let of = |number: usize, label: &str| {
            clips
                .iter()
                .enumerate()
                .filter(|(_, clip)| input(clip) == number)
                .map(|(index, _)| format!("[{label}{index}]"))
                .collect::<Vec<_>>()
        };
        let same = shape.as_deref().unwrap_or("null");
        for number in std::iter::once(0).chain(extra_input..extra_input + extras.len()) {
            let outputs = of(number, "vsrc");
            if !outputs.is_empty() {
                filters.push(format!(
                    "[{number}:v:0]{same},split={}{}",
                    outputs.len(),
                    outputs.concat()
                ));
            }
        }
        let outputs = of(0, "mix");
        if !active.is_empty() && !outputs.is_empty() {
            filters.extend(active.iter().enumerate().map(|(index, track)| {
                format!(
                    "[0:{}]volume={}[a{index}]",
                    track.stream,
                    f64::from(track.volume) / 100.0
                )
            }));
            filters.push(format!(
                "{}amix=inputs={}:duration=longest:normalize=0,asplit={}{}",
                (0..active.len())
                    .map(|index| format!("[a{index}]"))
                    .collect::<String>(),
                active.len(),
                outputs.len(),
                outputs.concat(),
            ));
        }
        for (index, extra) in extras.iter().enumerate() {
            let number = extra_input + index;
            let outputs = of(number, "mix");
            if let Some(stream) = heard(extra) {
                filters.push(format!(
                    "[{number}:{stream}]volume={},aresample=48000,aformat=channel_layouts=stereo,asplit={}{}",
                    f64::from(extra_volume) / 100.0,
                    outputs.len(),
                    outputs.concat(),
                ));
            }
        }
        let mut concat_inputs = Vec::new();
        let mut timeline_position_ns = 0;
        for (index, clip) in clips.iter().enumerate() {
            let gap_ns = clip.position_ns - timeline_position_ns;
            let gap = gap_ns as f64 / 1e9;
            filters.push(format!(
                "[vsrc{index}]trim=start={:.9}:end={:.9},setpts=PTS-STARTPTS{}[v{index}]",
                clip.source_in_ns as f64 / 1e9,
                clip.source_out_ns as f64 / 1e9,
                if gap_ns == 0 {
                    String::new()
                } else {
                    format!(",tpad=start_mode=add:start_duration={gap:.9}:color=black")
                },
            ));
            if sounding {
                let delay = if gap_ns == 0 {
                    String::new()
                } else {
                    format!(",adelay={}:all=1", gap_ns.div_ceil(1_000_000))
                };
                let silent = match &clip.extra {
                    None => active.is_empty(),
                    Some(extra) => heard(extra).is_none(),
                };
                filters.push(if silent {
                    format!(
                        "anullsrc=r=48000:cl=stereo,atrim=duration={:.9}{delay}[sound{index}]",
                        clip.length_ns() as f64 / 1e9
                    )
                } else {
                    format!(
                        "[mix{index}]atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS{delay}[sound{index}]",
                        clip.source_in_ns as f64 / 1e9,
                        clip.source_out_ns as f64 / 1e9,
                    )
                });
                concat_inputs.push(format!("[v{index}][sound{index}]"));
            } else {
                concat_inputs.push(format!("[v{index}]"));
            }
            timeline_position_ns = clip.position_ns + clip.source_out_ns - clip.source_in_ns;
        }
        if sounding {
            filters.push(format!(
                "{}concat=n={}:v=1:a=1[vout][aout]",
                concat_inputs.concat(),
                clips.len(),
            ));
        } else {
            filters.push(format!(
                "{}concat=n={}:v=1:a=0[vout]",
                concat_inputs.concat(),
                clips.len(),
            ));
        }
        let picture = match layout {
            Some(layout) => {
                filters.push(format!("[vout]{}[framed]", layout.filter()));
                "framed"
            }
            None => "vout",
        };
        let (creative_video_filters, creative_video) =
            project
                .creative
                .video_filters(picture, image_start, text_scale);
        filters.extend(creative_video_filters);
        let video_output = format!("[{creative_video}]");
        let audio_source = if expected_audio == 1 {
            if sounding { "aout" } else { "creativebg" }
        } else {
            ""
        };
        if let Some(background_filter) = project.creative.background_audio_filter(background_input)
        {
            filters.push(background_filter);
            if sounding {
                filters.push(
                    "[aout][creativebg]amix=inputs=2:duration=longest:normalize=0[creativea]"
                        .into(),
                );
            }
        }
        if expected_audio == 1 {
            let source = if background_path.is_some() && sounding {
                "creativea"
            } else {
                audio_source
            };
            // Pad to the full timeline: the preview clock follows audio and would stop early.
            filters.push(format!(
                "[{source}]apad,atrim=duration={expected_duration:.9},volume={},alimiter=limit=1:level=0:latency=1[mastera]",
                f64::from(project.master_volume) / 100.0
            ));
        }
        let video_map = if preview {
            // The video's own shape without borders, so that the window can place things on
            // it. The player takes at most 640 either way.
            filters.push(format!(
                "{video_output}fps=30,scale=640:'if(gte(a,1),360,640)':force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1[previewv]"
            ));
            "[previewv]"
        } else {
            &video_output
        };
        let audio_map = if expected_audio == 1 {
            if preview {
                filters.push(
                    "[mastera]aformat=channel_layouts=stereo,aresample=48000[previewa]".into(),
                );
                "[previewa]"
            } else {
                "[mastera]"
            }
        } else {
            ""
        };
        let mut command = crate::platform::background_tool("ffmpeg");
        command
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&source);
        for path in &image_paths {
            if gif_picture(path) {
                command.args(["-ignore_loop", "1"]);
            } else {
                command.args([
                    "-f",
                    "image2",
                    "-pattern_type",
                    "none",
                    "-loop",
                    "1",
                    "-framerate",
                    "30",
                ]);
            }
            command.arg("-i").arg(path);
        }
        if let Some(path) = &background_path {
            command.arg("-i").arg(path);
        }
        for path in &extra_paths {
            command.arg("-i").arg(path);
        }
        command
            .current_dir(&scratch)
            .args(["-filter_complex", &filters.join(";")])
            .args(["-map", video_map]);
        if expected_audio == 1 {
            command.args(["-map", audio_map, "-metadata:s:a:0", "handler_name=Mixed"]);
        }
        command.args(["-c:v", "libx264"]);
        if !image_paths.is_empty() {
            command.args(["-t", &format!("{expected_duration:.9}")]);
        }
        if preview {
            command.args(["-preset", "ultrafast", "-crf", "32"]);
        } else {
            command.args(["-preset", "veryfast", "-crf", export.quality.crf()]);
        }
        command.args(["-c:a", "aac", "-b:a", if preview { "96k" } else { "160k" }]);
        command
            .args(["-progress", "pipe:1", "-nostats"])
            .args(["-movflags", "+faststart", "-f", "mp4", "-y"])
            .arg(&temp);
        let log = scratch.join("ffmpeg.log");
        run_media(
            &mut command,
            Some(&log),
            Duration::from_secs(30 * 60),
            cancel,
            |line| {
                if let Some(us) = line
                    .strip_prefix("out_time_us=")
                    .and_then(|value| value.parse::<f64>().ok())
                {
                    // The rest of the bar is checking the finished file.
                    progress((us / 1e4 / expected_duration).clamp(0.0, 95.0) as u32);
                }
            },
        )?;
        if !fs::metadata(&temp).is_ok_and(|metadata| metadata.len() > 0) {
            return Err("FFmpeg made no video".into());
        }
        let mut command = crate::platform::background_tool("ffprobe");
        command
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:stream=codec_type",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&temp);
        let details = probe(&mut command, cancel, "Rendered clip has no valid duration")?;
        let duration = details
            .lines()
            .find_map(|line| line.strip_prefix("duration=")?.parse::<f64>().ok())
            .filter(|duration| duration.is_finite() && *duration > 0.0)
            .ok_or("Rendered clip has no valid duration")?;
        if !details.lines().any(|line| line == "codec_type=video")
            || details
                .lines()
                .filter(|line| *line == "codec_type=audio")
                .count()
                != expected_audio
            || (duration - expected_duration).abs() > 0.25
        {
            return Err("Rendered clip failed stream or duration verification".into());
        }
        let mut verify = crate::platform::background_tool("ffmpeg");
        verify
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&temp)
            .args(["-progress", "pipe:1", "-nostats", "-f", "null", "-"]);
        run_media(
            &mut verify,
            Some(&log),
            Duration::from_secs(120),
            cancel,
            |_| {},
        )
        .map_err(|error| format!("The finished video could not be read back. {error}"))?;
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        for suffix in 0..1000 {
            let destination = if preview {
                folder.join(format!("lith-preview-{nonce}-{suffix}.mp4"))
            } else {
                let mut name = stem.to_os_string();
                if suffix == 0 {
                    name.push("-edited.mp4");
                } else {
                    name.push(format!("-edited-{suffix}.mp4"));
                }
                folder.join(name)
            };
            match crate::platform::publish(&temp, &destination) {
                Ok(()) => return Ok(destination),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        Err("Could not find an unused edited clip filename".into())
    })();
    let _ = fs::remove_dir_all(scratch);
    result
}

const CANCELLED: &str = "Cancelled";

/// Run FFmpeg or ffprobe until it is done, takes too long or is cancelled, and say why it failed.
fn run_media(
    command: &mut tokio::process::Command,
    log: Option<&Path>,
    limit: Duration,
    cancel: &AtomicBool,
    mut on_line: impl FnMut(&str),
) -> Result<(), String> {
    use tokio::io::AsyncBufReadExt;
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_owned());
    }
    let errors = match log {
        Some(log) => fs::File::create(log).map_err(|e| e.to_string())?.into(),
        None => Stdio::null(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let status = runtime.block_on(async {
        let mut child = command
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(errors)
            .spawn()
            .map_err(|error| format!("Could not start FFmpeg: {error}"))?;
        // Lines as bytes: a title in a file need not be text.
        let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).split(b'\n');
        let started = Instant::now();
        loop {
            // Killed and waited for, so that its file can be removed on Windows too.
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill().await;
                return Err(CANCELLED.to_owned());
            }
            if started.elapsed() > limit {
                let _ = child.kill().await;
                return Err("FFmpeg took too long and was stopped".to_owned());
            }
            match tokio::time::timeout(Duration::from_millis(100), lines.next_segment()).await {
                Ok(Ok(Some(line))) => on_line(String::from_utf8_lossy(&line).trim_end()),
                Ok(Ok(None)) => break,
                Ok(Err(error)) => return Err(error.to_string()),
                Err(_) => {}
            }
        }
        child.wait().await.map_err(|e| e.to_string())
    })?;
    if status.success() {
        return Ok(());
    }
    // The first complaint names the cause, the later ones what followed from it.
    let errors = log.and_then(|log| fs::read(log).ok()).unwrap_or_default();
    let errors = String::from_utf8_lossy(&errors);
    let cause: Vec<_> = errors
        .lines()
        // Without the name and address of the part of FFmpeg that speaks.
        .map(|line| {
            line.rsplit_once("] ")
                .map_or(line, |(_, words)| words)
                .trim()
        })
        .filter(|line| !line.is_empty())
        .take(2)
        .collect();
    Err(if cause.is_empty() {
        format!("FFmpeg stopped with {status}")
    } else {
        cause.join(" ").chars().take(200).collect()
    })
}

/// What ffprobe says about a file, unless it is cancelled first.
fn probe(
    command: &mut tokio::process::Command,
    cancel: &AtomicBool,
    failure: &str,
) -> Result<String, String> {
    let mut said = String::new();
    let limit = Duration::from_secs(10);
    let result = run_media(command, None, limit, cancel, |line| {
        said.push_str(line);
        said.push('\n');
    });
    match result {
        Ok(()) => Ok(said),
        Err(error) if error == CANCELLED => Err(error),
        Err(_) => Err(failure.to_owned()),
    }
}

/// What a video measures, and its frame rate.
struct Video {
    width: u32,
    height: u32,
    rate: String,
}

impl Video {
    /// A filter that gives any video this size and frame rate, with black borders.
    fn shape(&self) -> String {
        let Self {
            width,
            height,
            rate,
        } = self;
        format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={rate},format=yuv420p"
        )
    }
}

fn probe_video(media: &Path, cancel: &AtomicBool) -> Result<Video, String> {
    let mut command = crate::platform::background_tool("ffprobe");
    command
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .args(["stream=width,height,avg_frame_rate:stream_side_data=rotation"])
        .args(["-of", "default=noprint_wrappers=1"])
        .arg(media);
    let details = probe(&mut command, cancel, "Could not read the size of the clip")?;
    let value = |key: &str| {
        let mut lines = details.lines().filter_map(|line| line.split_once('='));
        lines.find(|(name, _)| *name == key).map(|(_, value)| value)
    };
    let size = |key| value(key)?.parse::<u32>().ok().filter(|size| *size > 0);
    let (Some(mut width), Some(mut height)) = (size("width"), size("height")) else {
        return Err("Could not read the size of the clip".into());
    };
    if value("rotation")
        .and_then(|turn| turn.parse().ok())
        .is_some_and(framing::turned)
    {
        std::mem::swap(&mut width, &mut height);
    }
    let rate = value("avg_frame_rate")
        .filter(|rate| {
            rate.split_once('/').is_some_and(|(frames, seconds)| {
                [frames, seconds]
                    .iter()
                    .all(|part| part.parse::<u32>().is_ok_and(|part| part > 0))
            })
        })
        .unwrap_or("30/1");
    Ok(Video {
        width,
        height,
        rate: rate.to_owned(),
    })
}

pub(crate) fn project_path(media: &Path) -> PathBuf {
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
    use tokio::process::Command;

    fn model_project(clips: Vec<TimelineClip>) -> Project {
        Project {
            version: VERSION,
            media: "clip.mp4".into(),
            duration_ns: 20,
            clips,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
        }
    }

    const UNIT: u64 = edit::SHORTEST;

    #[test]
    fn typed_trim_of_last_part_with_magnet_off_has_no_right_bound() {
        let mut project = model_project(vec![TimelineClip {
            position_ns: 0,
            source_in_ns: 4 * UNIT,
            source_out_ns: 12 * UNIT,
            extra: None,
        }]);
        project.duration_ns *= UNIT;
        project.magnet = false;
        project.trim(0, 4 * UNIT, 18 * UNIT).unwrap();
        assert_eq!(project.clips[0].source_out_ns, 18 * UNIT);
    }

    #[test]
    fn split_trim_remove_reorder_and_seek_preserve_timeline_mapping() {
        let mut project = model_project(vec![TimelineClip {
            position_ns: 2 * UNIT,
            source_in_ns: 4 * UNIT,
            source_out_ns: 12 * UNIT,
            extra: None,
        }]);
        project.duration_ns *= UNIT;
        assert_eq!(
            project.timeline_to_source(3 * UNIT).map(|at| at.1),
            Some(5 * UNIT)
        );
        assert_eq!(project.timeline_to_source(UNIT), None);
        let right = project.split(0, 5 * UNIT).unwrap();
        assert_eq!(right, 1);
        assert_eq!(project.clips[0].source_out_ns, 7 * UNIT);
        assert_eq!(project.clips[1].source_in_ns, 7 * UNIT);
        assert_eq!(
            project.timeline_to_source(6 * UNIT).map(|at| at.1),
            Some(8 * UNIT)
        );
        project.set_trim(1, 8 * UNIT, 11 * UNIT).unwrap();
        assert_eq!(project.timeline_duration_ns(), 8 * UNIT);
        project.remove(0).unwrap();
        assert_eq!(project.clips.len(), 1);
        assert_eq!(
            project.timeline_to_source(5 * UNIT).map(|at| at.1),
            Some(8 * UNIT)
        );
    }

    #[test]
    fn short_parts_can_be_opened_but_not_created_or_exported() {
        let mut project = model_project(vec![TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: 3 * UNIT,
            extra: None,
        }]);
        project.duration_ns = 3 * UNIT;
        let original = project.clone();
        assert!(project.split(0, UNIT - 1).is_err());
        assert!(project.split(0, 2 * UNIT + 1).is_err());
        assert!(project.trim(0, 0, UNIT - 1).is_err());
        assert_eq!(project, original);
        let short = Extra {
            path: "short.mp4".into(),
            duration_ns: UNIT - 1,
            sound: None,
        };
        assert!(edit::insert(&mut project, Some(short), 0).is_err());
        assert_eq!(project, original);
        project.split(0, UNIT).unwrap();

        // A legacy cut is still valid for opening, and export can flag it before probing.
        project.clips[0].source_out_ns = UNIT - 1;
        project.validate().unwrap();
        assert!(render_trim(&project).unwrap_err().contains("0.1 seconds"));
    }

    #[test]
    fn reorder_packs_clips_and_legacy_positions_round_trip() {
        let first = TimelineClip {
            position_ns: 4,
            source_in_ns: 0,
            source_out_ns: 3,
            extra: None,
        };
        let second = TimelineClip {
            position_ns: 10,
            source_in_ns: 6,
            source_out_ns: 10,
            extra: None,
        };
        let mut project = model_project(vec![first.clone(), second.clone()]);
        let encoded = toml::to_string(&project).unwrap();
        let decoded: Project = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.clips, vec![first, second]);
        assert_eq!(project.reorder(1, false).unwrap(), 0);
        assert_eq!(project.clips[0].position_ns, 0);
        assert_eq!(project.clips[1].position_ns, 4);

        // Without the magnet the gap between them stays.
        project.magnet = false;
        project.clips[1].position_ns = 9;
        assert_eq!(project.reorder(0, true).unwrap(), 1);
        let positions: Vec<_> = project.clips.iter().map(|clip| clip.position_ns).collect();
        assert_eq!(positions, [0, 8]);
        assert!(project.reorder(1, true).is_err());
        project.set_magnet(true).unwrap();
        assert_eq!(project.clips[1].position_ns, 3);
    }

    #[test]
    fn clip_count_is_bounded() {
        let clip = TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: 1,
            extra: None,
        };
        let mut project = model_project(vec![clip.clone(); MAX_TIMELINE_CLIPS]);
        assert!(project.split(0, 0).is_err());
        project.clips.push(clip);
        assert!(project.validate().is_err());
    }

    fn write_test_video(path: &Path) {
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
            .arg(path);
        assert!(
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
    }

    fn write_test_color_timeline(path: &Path) {
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=64x64:r=10:d=1",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=64x64:r=10:d=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=1",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0[v];[2:a][3:a]concat=n=2:v=0:a=1[a]",
                "-map",
                "[v]",
                "-map",
                "[a]",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-y",
            ])
            .arg(path);
        assert!(
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
    }

    fn pixel_at(path: &Path, seconds: f64) -> [u8; 3] {
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "error", "-i"]).arg(path).args([
            "-ss",
            &format!("{seconds:.3}"),
            "-frames:v",
            "1",
            "-vf",
            "crop=2:2:(iw-2)/2:(ih-2)/2,scale=1:1,format=rgb24",
            "-f",
            "rawvideo",
            "-",
        ]);
        let output =
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout.as_slice().try_into().unwrap()
    }

    fn frame_at(path: &Path, seconds: f64) -> Vec<u8> {
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "error", "-i"]).arg(path).args([
            "-ss",
            &format!("{seconds:.3}"),
            "-frames:v",
            "1",
            "-vf",
            "format=rgb24",
            "-f",
            "rawvideo",
            "-",
        ]);
        crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
            .unwrap()
            .stdout
    }

    fn write_test_multitrack(path: &Path, tracks: &[(&str, u32)]) {
        let mut command = Command::new("ffmpeg");
        command.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=64x64:r=10:d=2",
        ]);
        for (_, frequency) in tracks {
            command.args([
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency={frequency}:sample_rate=48000:duration=2"),
            ]);
        }
        command.args(["-map", "0:v:0"]);
        for (index, (title, _)) in tracks.iter().enumerate() {
            command.args(["-map", &format!("{}:a:0", index + 1)]);
            command.args([
                &format!("-metadata:s:a:{index}"),
                &format!("handler_name={title}"),
            ]);
        }
        command
            .args([
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-y",
            ])
            .arg(path);
        assert!(
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
    }

    fn write_test_silence(path: &Path) {
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=64x64:r=10:d=2",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo:d=2",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-metadata:s:a:0",
                "handler_name=Mixed",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-y",
            ])
            .arg(path);
        assert!(
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
    }

    fn mean_volume(path: &Path) -> f64 {
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "info", "-i"]).arg(path).args([
            "-af",
            "volumedetect",
            "-f",
            "null",
            "-",
        ]);
        let output =
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap();
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .find_map(|line| {
                line.split_once("mean_volume: ")?
                    .1
                    .split_once(" dB")?
                    .0
                    .parse()
                    .ok()
            })
            .unwrap()
    }

    fn mean_volume_between(path: &Path, start: f64, end: f64) -> f64 {
        let mut command = Command::new("ffmpeg");
        command.args(["-v", "info", "-i"]).arg(path).args([
            "-af",
            &format!("atrim=start={start:.3}:end={end:.3},asetpts=PTS-STARTPTS,volumedetect"),
            "-f",
            "null",
            "-",
        ]);
        let output =
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap();
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .find_map(|line| {
                line.split_once("mean_volume: ")?
                    .1
                    .split_once(" dB")?
                    .0
                    .parse()
                    .ok()
            })
            .unwrap()
    }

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
        write_test_video(&media);
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 10_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 75,
            audio_tracks: vec![AudioTrack {
                stream: 2,
                title: "Microphone".into(),
                volume: 35,
                muted: true,
            }],
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 2_000_000_000,
                source_in_ns: 1_000_000_000,
                source_out_ns: 5_000_000_000,
                extra: None,
            }],
        };
        project.save().unwrap();
        let loaded: Project =
            toml::from_str(&fs::read_to_string(project_path(&media)).unwrap()).unwrap();
        assert_eq!(loaded, project);
        assert!(!fs::read(media).unwrap().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_invalid_timeline_ranges_and_versions() {
        let mut project = Project {
            version: VERSION,
            media: "clip.mp4".into(),
            duration_ns: 10,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 4,
                source_out_ns: 4,
                extra: None,
            }],
        };
        assert!(project.validate().is_err());
        project.version = VERSION_FRAMING + 1;
        project.clips[0].source_out_ns = 5;
        assert!(project.validate().is_err());
    }

    #[test]
    fn older_projects_default_audio_controls_safely() {
        let project: Project = toml::from_str(
            "version = 1\nmedia = 'clip.mp4'\nduration_ns = 10\n\n[[clips]]\nposition_ns = 0\nsource_in_ns = 0\nsource_out_ns = 10\n",
        )
        .unwrap();
        assert_eq!(project.master_volume, 100);
        assert!(project.audio_tracks.is_empty());
        assert_eq!(project.creative, creative::Creative::default());
    }

    #[test]
    fn creative_project_data_round_trips() {
        let mut project = model_project(vec![TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: 10,
            extra: None,
        }]);
        project.creative = creative::Creative {
            overlays: vec![creative::Overlay::Text(creative::TextOverlay {
                text: "caption".into(),
                start_ns: 1,
                end_ns: 9,
                x: 120,
                y: 240,
                font_size: 24,
            })],
            background_audio: Some(creative::BackgroundAudio {
                path: "music.wav".into(),
                position_ns: 1,
                source_in_ns: 2,
                source_out_ns: 8,
                fade_in_ns: 1,
                fade_out_ns: 2,
            }),
        };
        let decoded: Project = toml::from_str(&toml::to_string(&project).unwrap()).unwrap();
        assert_eq!(decoded.creative, project.creative);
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
        write_test_video(&media);
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 8,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 2,
                source_in_ns: 1,
                source_out_ns: 4,
                extra: None,
            }],
        };
        project.save().unwrap();
        let opened = Project::open_or_create(media.clone(), 20).unwrap().0;
        assert_eq!(opened.clips, project.clips);
        assert_eq!(opened.audio_tracks, project.audio_tracks);
        assert!(!fs::read(media).unwrap().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn skips_redundant_mix_but_keeps_mixed_only_audio_active() {
        let root = std::env::temp_dir().join(format!(
            "lith-project-audio-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("mixed-and-separate.mp4");
        write_test_multitrack(
            &media,
            &[("Mixed", 440), ("Desktop audio", 660), ("Microphone", 880)],
        );
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 2_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 2_000_000_000,
                extra: None,
            }],
        }
        .with_audio_tracks(&AtomicBool::new(false))
        .unwrap();
        assert_eq!(project.audio_tracks.len(), 3);
        assert!(project.audio_tracks[0].muted);
        assert!(project.audio_tracks[1..].iter().all(|track| !track.muted));
        let visible = waveform(&project).unwrap().unwrap();
        assert_eq!(
            visible.len(),
            (WAVEFORM_WIDTH * WAVEFORM_HEIGHT * 4) as usize
        );
        assert!(visible.iter().any(|pixel| *pixel != 0));

        let silence = root.join("silence.mp4");
        write_test_silence(&silence);
        let silence_project = Project {
            version: VERSION,
            media: silence,
            duration_ns: 2_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 2_000_000_000,
                extra: None,
            }],
        }
        .with_audio_tracks(&AtomicBool::new(false))
        .unwrap();
        assert_ne!(visible, waveform(&silence_project).unwrap().unwrap());

        let mixed = root.join("mixed-only.mp4");
        write_test_multitrack(&mixed, &[("Mixed", 440)]);
        let project = Project {
            version: VERSION,
            media: mixed,
            duration_ns: 2_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 2_000_000_000,
                extra: None,
            }],
        }
        .with_audio_tracks(&AtomicBool::new(false))
        .unwrap();
        assert_eq!(project.audio_tracks.len(), 1);
        assert!(!project.audio_tracks[0].muted);

        let ambiguous = root.join("unlabeled-multitrack.mp4");
        write_test_multitrack(&ambiguous, &[("SoundHandler", 440), ("SoundHandler", 880)]);
        let project = Project {
            version: VERSION,
            media: ambiguous,
            duration_ns: 2_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 2_000_000_000,
                extra: None,
            }],
        }
        .with_audio_tracks(&AtomicBool::new(false))
        .unwrap();
        assert_eq!(project.audio_tracks.len(), 2);
        assert!(!project.audio_tracks[0].muted);
        assert!(project.audio_tracks[1].muted);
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
        write_test_video(&media);
        let mut project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 10_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 10_000_000_000,
                extra: None,
            }],
        };
        project.set_trim(0, 2_000_000_000, 7_000_000_000).unwrap();
        project.save().unwrap();
        assert_eq!(
            Project::open_or_create(media.clone(), project.duration_ns)
                .unwrap()
                .0,
            project
        );
        assert!(project.set_trim(0, 7_000_000_000, 2_000_000_000).is_err());
        assert!(!fs::read(media).unwrap().is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn renders_trimmed_audio_video_without_overwriting_source_or_outputs() {
        let root = std::env::temp_dir().join(format!(
            "lith-render-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("capture.mp4");
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=64x64:r=10:d=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=3",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-y",
            ])
            .arg(&media);
        assert!(
            crate::platform::media_output(&mut command, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
        let original = fs::read(&media).unwrap();
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 3_000_000_000,
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 500_000_000,
                source_out_ns: 1_500_000_000,
                extra: None,
            }],
        };
        let project = project.with_audio_tracks(&AtomicBool::new(false)).unwrap();
        let first = render_trim(&project).unwrap();
        let second = render_trim(&project).unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&media).unwrap(), original);
        let mut probe = Command::new("ffprobe");
        probe
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=nw=1:nk=1",
            ])
            .arg(&first);
        let output =
            crate::platform::media_output(&mut probe, std::time::Duration::from_secs(10)).unwrap();
        let duration = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<f64>()
            .unwrap();
        assert!((duration - 1.0).abs() < 0.25);

        assert_eq!(
            waveform(&project).unwrap().unwrap().len(),
            (WAVEFORM_WIDTH * WAVEFORM_HEIGHT * 4) as usize
        );
        let mut quiet = project.clone();
        quiet.audio_tracks[0].volume = 50;
        assert_ne!(waveform(&quiet).unwrap(), waveform(&project).unwrap());
        let quiet_path = render_trim(&quiet).unwrap();
        assert!((mean_volume(&quiet_path) - mean_volume(&first) + 6.0).abs() < 1.0);
        let mut master_quiet = project.clone();
        master_quiet.master_volume = 50;
        assert_ne!(
            waveform(&master_quiet).unwrap(),
            waveform(&project).unwrap()
        );
        let master_quiet_path = render_trim(&master_quiet).unwrap();
        assert!((mean_volume(&master_quiet_path) - mean_volume(&first) + 6.0).abs() < 1.0);
        let mut muted = project;
        muted.audio_tracks[0].muted = true;
        let muted_path = render_trim(&muted).unwrap();
        let mut probe = Command::new("ffprobe");
        probe
            .args([
                "-v",
                "error",
                "-select_streams",
                "a",
                "-show_entries",
                "stream=index",
                "-of",
                "csv=p=0",
            ])
            .arg(muted_path);
        let output =
            crate::platform::media_output(&mut probe, std::time::Duration::from_secs(10)).unwrap();
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(fs::read(&media).unwrap(), original);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn other_videos_take_the_shape_of_the_clip_and_keep_their_sound() {
        let root = std::env::temp_dir().join(format!("lith-extras-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let make = |name: &str, args: &str| {
            let path = root.join(name);
            let mut command = Command::new("ffmpeg");
            command
                .args(["-v", "error"])
                .args(args.split(' '))
                .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
                .arg(&path);
            let limit = std::time::Duration::from_secs(20);
            let output = crate::platform::media_output(&mut command, limit).unwrap();
            assert!(output.status.success(), "{output:?}");
            path
        };
        let red = "-f lavfi -i color=red:s=320x180:r=30:d=2";
        let media = make("clip.mp4", red);
        let loud = make(
            "loud.mp4",
            "-f lavfi -i color=blue:s=200x200:r=25:d=2 -f lavfi -i sine=f=440:r=44100:d=2 -shortest",
        );
        let quiet = make("quiet.mkv", "-f lavfi -i color=lime:s=640x360:r=60:d=1");
        let (two, one) = (2_000_000_000, 1_000_000_000);
        let mut project = Project::open_or_create(media, two).unwrap().0;
        let loud = Extra::open(loud, two).unwrap();
        let quiet = Extra::open(quiet, one).unwrap();
        assert!(loud.sound.is_some() && quiet.sound.is_none());
        edit::insert(&mut project, Some(loud.clone()), 9 * one).unwrap();
        edit::insert(&mut project, Some(quiet), 9 * one).unwrap();
        // The same video twice, once in part.
        edit::insert(&mut project, Some(loud), 9 * one).unwrap();
        project.trim(3, one, two).unwrap();
        assert_eq!(project.timeline_to_source(5 * one + 1).unwrap().1, one + 1);
        // It is all still there after closing and opening the clip.
        project.save().unwrap();
        let mut saved = Project::open_or_create(project.media.clone(), two)
            .unwrap()
            .0;
        assert_eq!(saved.version, VERSION_EXTRA);
        saved.version = VERSION;
        assert_eq!(saved, project);

        let rendered = render_trim(&project).unwrap();
        let seen = [1.0, 3.0, 4.5, 5.5].map(|at| pixel_at(&rendered, at));
        for (pixel, channel) in seen.iter().zip([0, 2, 1, 2]) {
            assert!(pixel[channel] > 150, "{seen:?}");
        }
        assert!(mean_volume_between(&rendered, 0.2, 1.8) < -60.0);
        assert!(mean_volume_between(&rendered, 2.2, 3.8) > -30.0);
        assert!(mean_volume_between(&rendered, 4.2, 4.8) < -60.0);
        assert!(mean_volume_between(&rendered, 5.2, 5.8) > -30.0);
        // A square video has black borders in a wide one.
        let frame = frame_at(&rendered, 3.0);
        assert_eq!(frame.len(), 320 * 180 * 3);
        assert!(
            frame[90 * 320 * 3..][..3]
                .iter()
                .all(|channel| *channel < 20)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn edits_survive_a_moved_folder_and_a_damaged_file_is_kept() {
        const S: u64 = 1_000_000_000;
        let root = std::env::temp_dir().join(format!("lith-moved-{}", std::process::id()));
        let (old, new) = (root.join("old"), root.join("new"));
        fs::create_dir_all(&old).unwrap();
        for name in ["one.mp4", "two.mp4"] {
            write_test_video(&old.join(name));
        }
        let (mut project, note) = Project::open_or_create(old.join("one.mp4"), S).unwrap();
        assert_eq!(note, None);
        let extra = Extra::open(old.join("two.mp4"), S).unwrap();
        edit::insert(&mut project, Some(extra), 0).unwrap();
        project.save().unwrap();

        // The other video moved along with the clip.
        fs::rename(&old, &new).unwrap();
        let media = new.join("one.mp4");
        let (moved, note) = Project::open_or_create(media.clone(), S).unwrap();
        assert_eq!((moved.clips.len(), note), (2, None));
        assert_eq!(moved.media, media);
        assert_eq!(moved.extras()[0].path, new.join("two.mp4"));

        // Renamed on its own it is missing, until the user points to it.
        moved.save().unwrap();
        fs::rename(new.join("two.mp4"), new.join("renamed.mp4")).unwrap();
        let (mut lost, _) = Project::open_or_create(media.clone(), S).unwrap();
        let found = Extra::open(new.join("renamed.mp4"), S).unwrap();
        let short = Extra {
            duration_ns: S / 2,
            ..found.clone()
        };
        assert!(lost.replace_extra(&new.join("two.mp4"), &short).is_err());
        lost.replace_extra(&new.join("two.mp4"), &found).unwrap();
        assert_eq!(lost.extras(), [&found]);

        // Nothing is thrown away, not even twice.
        let file = project_path(&media);
        let kept = [".damaged", ".damaged-1"].map(|end| {
            fs::write(&file, format!("broken {end}")).unwrap();
            let (fresh, note) = Project::open_or_create(media.clone(), S).unwrap();
            assert_eq!(fresh.clips.len(), 1);
            assert!(note.unwrap().contains(end));
            fs::read_to_string(new.join(format!("one.lithproj{end}"))).unwrap()
        });
        assert_eq!(kept, ["broken .damaged", "broken .damaged-1"]);

        // Invalid timelines go through the same recovery as damaged TOML.
        let [empty, overlap] = [Vec::new(), vec![moved.clips[0].clone(); 2]];
        for (clips, suffix) in [(empty, ".damaged-2"), (overlap, ".damaged-3")] {
            let invalid = Project {
                clips,
                ..moved.clone()
            };
            let data = toml::to_string(&invalid).unwrap();
            fs::write(&file, &data).unwrap();
            let (fresh, note) = Project::open_or_create(media.clone(), S).unwrap();
            assert_eq!(fresh.clips.len(), 1);
            assert!(note.unwrap().contains(suffix));
            assert_eq!(
                fs::read_to_string(new.join(format!("one.lithproj{suffix}"))).unwrap(),
                data,
            );
        }

        // Edits of a newer version stay where they are.
        fs::write(&file, "version = 99\nnew_things = true\n").unwrap();
        let error = Project::open_or_create(media.clone(), S).unwrap_err();
        assert!(error.contains("newer version"), "{error}");
        assert!(fs::read_to_string(&file).unwrap().contains("99"));

        // So do edits that were made on a video of another length.
        lost.media = root.join("gone.mp4");
        lost.duration_ns = 9 * S;
        fs::write(&file, toml::to_string(&lost).unwrap()).unwrap();
        let (_, note) = Project::open_or_create(media, S).unwrap();
        assert!(note.unwrap().contains("another video"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renders_repeated_ranges_in_timeline_order_with_black_gaps() {
        let root = std::env::temp_dir().join(format!(
            "lith-timeline-render-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("timeline.mp4");
        write_test_color_timeline(&media);
        let original = fs::read(&media).unwrap();
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 2_000_000_000,
            clips: vec![
                TimelineClip {
                    position_ns: 0,
                    source_in_ns: 1_000_000_000,
                    source_out_ns: 2_000_000_000,
                    extra: None,
                },
                TimelineClip {
                    position_ns: 2_000_000_000,
                    source_in_ns: 0,
                    source_out_ns: 1_000_000_000,
                    extra: None,
                },
                TimelineClip {
                    position_ns: 3_000_000_000,
                    source_in_ns: 1_000_000_000,
                    source_out_ns: 2_000_000_000,
                    extra: None,
                },
            ],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative::default(),
            framing: None,
            export: Default::default(),
        };
        let rendered = render_trim(&project).unwrap();
        let black = pixel_at(&rendered, 1.5);
        let red = pixel_at(&rendered, 2.5);
        let blue = pixel_at(&rendered, 3.5);
        assert!(black.iter().all(|channel| *channel < 20), "{black:?}");
        assert!(red[0] > red[2].saturating_mul(2), "{red:?}");
        assert!(blue[2] > blue[0].saturating_mul(2), "{blue:?}");
        assert_eq!(fs::read(&media).unwrap(), original);
        let mut probe = Command::new("ffprobe");
        probe
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:stream=codec_type",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&rendered);
        let output =
            crate::platform::media_output(&mut probe, std::time::Duration::from_secs(10)).unwrap();
        let details = String::from_utf8_lossy(&output.stdout);
        let duration = details
            .lines()
            .find_map(|line| line.strip_prefix("duration=")?.parse::<f64>().ok())
            .unwrap();
        assert!((duration - 4.0).abs() < 0.25, "{duration}");
        assert!(details.lines().any(|line| line == "codec_type=audio"));
        let preview_dir = root.join("preview-cache");
        let preview = render_preview(&project, &preview_dir, &AtomicBool::new(false)).unwrap();
        let mut preview_probe = Command::new("ffprobe");
        preview_probe
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=width,height,codec_type:format=duration",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&preview);
        let preview_output =
            crate::platform::media_output(&mut preview_probe, std::time::Duration::from_secs(10))
                .unwrap();
        let preview_details = String::from_utf8_lossy(&preview_output.stdout);
        assert!(preview_details.lines().any(|line| line == "width=360"));
        assert!(preview_details.lines().any(|line| line == "height=360"));
        assert!(
            preview_details
                .lines()
                .any(|line| line == "codec_type=audio")
        );
        assert!(
            (preview_details
                .lines()
                .find_map(|line| line.strip_prefix("duration=")?.parse::<f64>().ok())
                .unwrap()
                - 4.0)
                .abs()
                < 0.25
        );
        fs::remove_file(preview).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn creative_image_overlay_and_background_audio_render_non_destructively() {
        let root = std::env::temp_dir().join(format!(
            "lith-creative-render-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("source.mp4");
        write_test_multitrack(&media, &[("Source", 440)]);
        let original = fs::read(&media).unwrap();
        let image = root.join("shot%03d.bmp");
        let gif = root.join("overlay.GIF");
        let numbered = root.join("shot001.bmp");
        for (path, frames) in [(&numbered, "1"), (&gif, "2")] {
            let mut image_command = Command::new("ffmpeg");
            image_command
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=blue:s=64x64:d=1",
                    "-frames:v",
                    frames,
                    "-y",
                ])
                .arg(path);
            assert!(
                crate::platform::media_output(
                    &mut image_command,
                    std::time::Duration::from_secs(10)
                )
                .unwrap()
                .status
                .success()
            );
        }
        fs::rename(numbered, &image).unwrap();
        let audio = root.join("music.wav");
        let mut audio_command = Command::new("ffmpeg");
        audio_command
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=2",
                "-y",
            ])
            .arg(&audio);
        assert!(
            crate::platform::media_output(&mut audio_command, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
        let mut project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 2_000_000_000,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 2_000_000_000,
                extra: None,
            }],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative {
                overlays: vec![
                    creative::Overlay::Image(creative::ImageOverlay {
                        path: image,
                        start_ns: 0,
                        end_ns: 1_000_000_000,
                        x: 0,
                        y: 0,
                        width: 10_000,
                        opacity: 50,
                    }),
                    creative::Overlay::Image(creative::ImageOverlay {
                        path: gif,
                        start_ns: 1_000_000_000,
                        end_ns: 1_300_000_000,
                        x: 0,
                        y: 0,
                        width: 10_000,
                        opacity: 50,
                    }),
                ],
                background_audio: Some(creative::BackgroundAudio {
                    path: audio,
                    position_ns: 500_000_000,
                    source_in_ns: 0,
                    source_out_ns: 1_000_000_000,
                    fade_in_ns: 250_000_000,
                    fade_out_ns: 250_000_000,
                }),
            },
            framing: None,
            export: Default::default(),
        };
        let rendered = render_trim(&project).unwrap();
        let mixed_pixel = pixel_at(&rendered, 0.5);
        let original_pixel = pixel_at(&rendered, 1.5);
        assert!(
            (80..=180).contains(&mixed_pixel[0]) && (80..=180).contains(&mixed_pixel[2]),
            "{mixed_pixel:?}"
        );
        assert!(
            original_pixel[0] > original_pixel[2].saturating_mul(2),
            "{original_pixel:?}"
        );
        assert!(mean_volume(&rendered).is_finite());
        let before_audio = mean_volume_between(&rendered, 0.1, 0.4);
        let mixed_audio = mean_volume_between(&rendered, 0.9, 1.2);
        assert!(
            mixed_audio > before_audio + 1.5,
            "{before_audio} dB -> {mixed_audio} dB"
        );
        let mut probe = Command::new("ffprobe");
        probe
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&rendered);
        let output =
            crate::platform::media_output(&mut probe, std::time::Duration::from_secs(10)).unwrap();
        let streams = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            streams
                .lines()
                .filter(|line| *line == "codec_type=audio")
                .count(),
            1
        );
        project.master_volume = 50;
        let quieter = render_trim(&project).unwrap();
        assert!((mean_volume(&quieter) - mean_volume(&rendered) + 6.0).abs() < 1.0);
        let preview =
            render_preview(&project, &root.join("preview"), &AtomicBool::new(false)).unwrap();
        for at in [0.5, 1.15] {
            let preview_pixel = pixel_at(&preview, at);
            let export_pixel = pixel_at(&quieter, at);
            assert!((80..=180).contains(&export_pixel[2]), "{export_pixel:?}");
            assert!(
                preview_pixel
                    .iter()
                    .zip(export_pixel)
                    .all(|(a, b)| a.abs_diff(b) <= 16),
                "{preview_pixel:?} vs {export_pixel:?}"
            );
        }
        assert_eq!(fs::read(&media).unwrap(), original);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn literal_text_overlay_is_timed_and_does_not_expand_ffmpeg_tokens() {
        let root = std::env::temp_dir().join(format!(
            "lith-text-render-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let media = root.join("black.mp4");
        let mut source = Command::new("ffmpeg");
        source
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=128x72:r=10:d=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-y",
            ])
            .arg(&media);
        assert!(
            crate::platform::media_output(&mut source, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
        let project = Project {
            version: VERSION,
            media: media.clone(),
            duration_ns: 2_000_000_000,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 2_000_000_000,
                extra: None,
            }],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: creative::Creative {
                overlays: vec![creative::Overlay::Text(creative::TextOverlay {
                    text: "%{pts}".into(),
                    start_ns: 500_000_000,
                    end_ns: 1_000_000_000,
                    x: 1_500,
                    y: 1_500,
                    font_size: 24,
                })],
                background_audio: None,
            },
            framing: None,
            export: Default::default(),
        };
        let rendered = render_trim(&project).unwrap();
        let before = frame_at(&rendered, 0.2);
        let first = frame_at(&rendered, 0.6);
        let later = frame_at(&rendered, 0.8);
        let after = frame_at(&rendered, 1.2);
        assert!(before.iter().all(|channel| *channel < 8));
        assert!(after.iter().all(|channel| *channel < 8));
        assert!(first.iter().any(|channel| *channel > 80));
        let changed_pixels = first
            .as_chunks::<3>()
            .0
            .iter()
            .zip(later.as_chunks::<3>().0.iter())
            .filter(|(left, right)| left != right)
            .count();
        assert!(
            changed_pixels < 10,
            "literal %{{pts}} should not change across frames: {changed_pixels}"
        );
        let preview =
            render_preview(&project, &root.join("preview"), &AtomicBool::new(false)).unwrap();
        assert!(frame_at(&preview, 0.8).iter().any(|channel| *channel > 80));
        assert!(frame_at(&preview, 1.2).iter().all(|channel| *channel < 8));
        let music = root.join("music.wav");
        let mut audio = Command::new("ffmpeg");
        audio
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=1.5",
                "-y",
            ])
            .arg(&music);
        assert!(
            crate::platform::media_output(&mut audio, std::time::Duration::from_secs(10))
                .unwrap()
                .status
                .success()
        );
        let mut audio_only = project;
        audio_only.creative.background_audio = Some(creative::BackgroundAudio {
            path: music,
            position_ns: 250_000_000,
            source_in_ns: 0,
            source_out_ns: 1_500_000_000,
            fade_in_ns: 100_000_000,
            fade_out_ns: 100_000_000,
        });
        let with_audio = render_trim(&audio_only).unwrap();
        assert!(mean_volume(&with_audio).is_finite());
        let _ = fs::remove_dir_all(root);
    }

    fn run_tool(args: &str, path: &Path) {
        let mut command = Command::new("ffmpeg");
        command
            .args(["-v", "error"])
            .args(args.split(' '))
            .arg(path);
        let limit = std::time::Duration::from_secs(60);
        let output = crate::platform::media_output(&mut command, limit).unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn test_folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("lith-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        root
    }

    /// A wide video that is red on the left, green in the middle and blue on the right.
    fn striped_project(root: &Path) -> Project {
        fs::create_dir_all(root).unwrap();
        let media = root.join("clip.mp4");
        run_tool(
            "-f lavfi -i color=red:s=100x180:r=30:d=1 -f lavfi -i color=lime:s=120x180:r=30:d=1 -f lavfi -i color=blue:s=100x180:r=30:d=1 -filter_complex hstack=inputs=3 -c:v libx264 -pix_fmt yuv420p",
            &media,
        );
        Project::open_or_create(media, 1_000_000_000).unwrap().0
    }

    /// The finished video's size, and the colour of some of its points.
    fn seen(path: &Path, (width, height): (usize, usize), points: &[(usize, usize)]) -> Vec<char> {
        let frame = frame_at(path, 0.5);
        assert_eq!(frame.len(), width * height * 3, "{width}x{height}");
        points
            .iter()
            .map(|(x, y)| match frame[(y * width + x) * 3..][..3] {
                [r, g, b] if r > 180 && g > 180 && b > 180 => 'w',
                [r, _, _] if r > 180 => 'r',
                [_, g, _] if g > 180 => 'g',
                [_, _, b] if b > 180 => 'b',
                [r, g, b] if r < 40 && g < 40 && b < 40 => '-',
                _ => '?',
            })
            .collect()
    }

    #[test]
    fn each_shape_exports_its_size_and_the_chosen_part_of_the_picture() {
        use framing::{Aspect, Framing, Quality};
        let root = test_folder("shapes");
        let mut project = striped_project(&root);
        let original = fs::read(&project.media).unwrap();
        let mut check =
            |framing: Option<Framing>, size, points: &[(usize, usize)], colors: &str| {
                project.framing = framing;
                let video = render_trim(&project).unwrap();
                let found: String = seen(&video, size, points).into_iter().collect();
                assert_eq!(found, colors, "{framing:?}");
            };
        let across = |width: usize, y| [(4, y), (width / 2, y), (width - 5, y)];
        check(None, (320, 180), &across(320, 90), "rgb");
        let tall = Framing::new(Aspect::Tall);
        check(Some(tall), (180, 320), &across(180, 160), "ggg");
        let left = Framing { x: 0, ..tall };
        check(Some(left), (180, 320), &across(180, 160), "rrr");
        let right = Framing { x: 10_000, ..tall };
        check(Some(right), (180, 320), &across(180, 160), "bbb");
        let fit = Framing { fit: true, ..tall };
        check(Some(fit), (180, 320), &across(180, 160), "rgb");
        check(Some(fit), (180, 320), &[(90, 40), (90, 280)], "--");
        let square = Framing::new(Aspect::Square);
        check(Some(square), (180, 180), &across(180, 90), "rgb");
        let square_left = Framing { x: 0, ..square };
        check(Some(square_left), (180, 180), &across(180, 90), "rrg");
        let wide = Framing {
            zoom: 200,
            x: 10_000,
            ..Framing::new(Aspect::Wide)
        };
        check(Some(wide), (320, 180), &across(320, 90), "gbb");

        // A smaller and rougher export of the tall shape.
        project.framing = Some(tall);
        let export = Export {
            size: Some(90),
            quality: Quality::Small,
        };
        let small = render(&project, export, &AtomicBool::new(false), &|_| {}).unwrap();
        assert_eq!(seen(&small, (90, 160), &[(45, 80)]), ['g']);
        // A picture is placed on the finished video, over the black bars too.
        let white = root.join("white.png");
        run_tool("-f lavfi -i color=white:s=64x64 -frames:v 1", &white);
        project.framing = Some(fit);
        project.creative.overlays = vec![creative::Overlay::Image(creative::ImageOverlay {
            path: white,
            start_ns: 0,
            end_ns: 1_000_000_000,
            x: 0,
            y: 0,
            width: 5_000,
            opacity: 100,
        })];
        let video = render_trim(&project).unwrap();
        // Half as wide as the video, and still square.
        let points = [(45, 45), (85, 85), (45, 95), (135, 45)];
        assert_eq!(seen(&video, (180, 320), &points), ['w', 'w', '-', '-']);
        let preview =
            render_preview(&project, &root.join("cache"), &AtomicBool::new(false)).unwrap();
        assert_eq!(frame_at(&preview, 0.5).len(), 360 * 640 * 3);
        assert_eq!(fs::read(&project.media).unwrap(), original);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_cancelled_export_leaves_nothing_behind() {
        let root = test_folder("cancel");
        let media = root.join("clip.mp4");
        run_tool(
            "-f lavfi -i testsrc2=s=640x360:r=30:d=60 -c:v libx264 -preset ultrafast -pix_fmt yuv420p",
            &media,
        );
        let project = Project::open_or_create(media, 60_000_000_000).unwrap().0;
        let files = || {
            let entries = fs::read_dir(&root).unwrap();
            let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            names
        };
        let before = files();
        let cancel = AtomicBool::new(false);
        let most = std::cell::Cell::new(0);
        let result = render(&project, Export::default(), &cancel, &|percent| {
            most.set(percent);
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(result, Err(CANCELLED.into()));
        assert!(most.get() < 95, "it ran to the end");
        assert_eq!(files(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_ffmpeg_run_says_why() {
        let root = test_folder("failure");
        let mut command = crate::platform::background_tool("ffmpeg");
        command.args(["-v", "error", "-i", "nowhere.mp4", "-f", "null", "-"]);
        let limit = Duration::from_secs(20);
        let never = AtomicBool::new(false);
        let error = run_media(&mut command, Some(&root.join("log")), limit, &never, |_| {});
        let error = error.unwrap_err();
        assert!(error.contains("nowhere.mp4"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_project_with_another_shape_gets_the_newer_version() {
        use framing::{Aspect, Framing};
        let root = test_folder("version");
        let mut project = striped_project(&root);
        let path = project_path(&project.media);
        let saved = || fs::read_to_string(&path).unwrap();
        assert!(saved().starts_with("version = 1\n") && !saved().contains("framing"));
        project.framing = Some(Framing {
            x: 1234,
            ..Framing::new(Aspect::Tall)
        });
        project.save().unwrap();
        assert!(saved().starts_with("version = 3\n"), "{}", saved());
        let opened = Project::open_or_create(project.media.clone(), project.duration_ns)
            .unwrap()
            .0;
        assert_eq!(opened.framing, project.framing);
        project.framing = None;
        project.save().unwrap();
        assert!(saved().starts_with("version = 1\n"));
        project.framing = Some(Framing {
            zoom: 50,
            ..Framing::new(Aspect::Tall)
        });
        assert!(project.save().is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_video_that_its_file_turns_is_used_as_it_is_shown() {
        use framing::{Aspect, Framing};
        let root = test_folder("turned");
        let flat = root.join("flat.mp4");
        // Stored wide with red on the left; shown tall with it at the bottom.
        run_tool(
            "-f lavfi -i color=red:s=160x180:r=30:d=1 -f lavfi -i color=blue:s=160x180:r=30:d=1 -filter_complex hstack -c:v libx264 -pix_fmt yuv420p",
            &flat,
        );
        let media = root.join("clip.mp4");
        // FFmpeg 5.1 cannot turn a file, so write the turn into the MP4's track header.
        let mut bytes = fs::read(&flat).unwrap();
        let header = bytes.windows(4).position(|name| name == b"tkhd").unwrap();
        let turn = [0, -0x10000, 0, 0x10000, 0, 0, 0, 0, 0x4000_0000_i32];
        bytes[header + 44..][..36].copy_from_slice(&turn.map(i32::to_be_bytes).concat());
        fs::write(&media, bytes).unwrap();
        let video = probe_video(&media, &AtomicBool::new(false)).unwrap();
        assert_eq!((video.width, video.height), (180, 320));

        let mut project = Project::open_or_create(media.clone(), 1_000_000_000)
            .unwrap()
            .0;
        let column = [(90, 10), (90, 310)];
        let exported = render_trim(&project).unwrap();
        assert_eq!(seen(&exported, (180, 320), &column), ['b', 'r']);
        let preview =
            render_preview(&project, &root.join("cache"), &AtomicBool::new(false)).unwrap();
        assert_eq!(
            seen(&preview, (360, 640), &[(180, 20), (180, 620)]),
            ['b', 'r']
        );
        project.framing = Some(Framing {
            fit: true,
            ..Framing::new(Aspect::Square)
        });
        let fitted = render_trim(&project).unwrap();
        assert_eq!(
            seen(&fitted, (180, 180), &[(90, 10), (90, 170), (5, 90)]),
            ['b', 'r', '-']
        );
        // A turned video that was added to a wide one stands upright in it.
        let mut wide = striped_project(&root.join("wide"));
        let extra = Extra::open(media, 1_000_000_000).unwrap();
        edit::insert(&mut wide, Some(extra), 9_000_000_000).unwrap();
        wide.framing = Some(Framing::new(Aspect::Wide));
        let both = render_trim(&wide).unwrap();
        let frame = frame_at(&both, 1.5);
        assert_eq!(frame.len(), 320 * 180 * 3);
        let pixel = |x: usize, y: usize| &frame[(y * 320 + x) * 3..][..3];
        assert!(pixel(160, 10)[2] > 180 && pixel(160, 170)[0] > 180);
        assert!(pixel(20, 90).iter().all(|channel| *channel < 40));
        fs::remove_dir_all(root).unwrap();
    }

    /// A source that never answers, as a file on a lost network drive would not.
    #[cfg(unix)]
    #[test]
    fn a_cancel_does_not_wait_for_ffprobe() {
        let root = test_folder("stuck");
        let mut project = striped_project(&root);
        project.media = root.join("stuck.mp4");
        let pipe = std::ffi::CString::new(project.media.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::Relaxed);
            });
            let result = render(&project, Export::default(), &cancel, &|_| {});
            assert_eq!(result, Err(CANCELLED.into()));
        });
        assert!(started.elapsed() < Duration::from_secs(3));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_export_choice_is_remembered_without_a_newer_version() {
        use framing::Quality;
        let root = test_folder("choice");
        let mut project = striped_project(&root);
        let path = project_path(&project.media);
        assert!(!fs::read_to_string(&path).unwrap().contains("export"));
        project.export = Export {
            size: Some(720),
            quality: Quality::Small,
        };
        project.save().unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with("version = 1\n"), "{saved}");
        let opened = Project::open_or_create(project.media.clone(), project.duration_ns)
            .unwrap()
            .0;
        assert_eq!(opened.export, project.export);
        // Going back over edits keeps the choice.
        let mut history = edit::History::<()>::default();
        history.remember(Project {
            export: Export::default(),
            ..opened.clone()
        });
        assert_eq!(history.undo(&opened).unwrap().export, project.export);
        fs::remove_dir_all(root).unwrap();
    }
}
