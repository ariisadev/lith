#[cfg(unix)]
pub(crate) mod app_audio;
#[cfg(any(windows, test))]
mod audio_timeline;
#[cfg(windows)]
pub(crate) mod windows_audio;
#[cfg(test)]
use shared::capture::packed_frame;
use shared::capture::{Format, FrameMessage};
#[cfg(unix)]
mod pipewire_capture;
use std::fs::{self, File};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SEGMENT_SECONDS: u32 = 2;
pub const BUFFER_BYTES: u64 = 512 * 1024 * 1024;
const SEGMENT_INDEX: &str = "segments.csv";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output: PathBuf,
    pub duration: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub encoder: String,
    pub shortcut: String,
    pub audio: bool,
    pub audio_source: String,
    pub microphone: MicrophoneSettings,
    pub audio_tracks: AudioTrackMode,
    pub filename_prefix: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioTrackMode {
    #[default]
    Mixed,
    Separate,
    MixedAndSeparate,
}

impl std::fmt::Display for AudioTrackMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Mixed => "Mixed",
            Self::Separate => "Separate",
            Self::MixedAndSeparate => "Mixed + separate",
        })
    }
}

#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSource {
    pub id: String,
    label: String,
}

#[cfg(unix)]
impl std::fmt::Display for AudioSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

#[cfg(unix)]
pub fn microphone_sources() -> Result<Vec<AudioSource>, String> {
    let output = Command::new("pactl")
        .args(["list", "sources"])
        .output()
        .map_err(|error| format!("Could not list PulseAudio sources: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(parse_pulse_sources(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

#[cfg(unix)]
fn parse_pulse_sources(text: &str) -> Vec<AudioSource> {
    let mut sources = vec![AudioSource {
        id: "@DEFAULT_SOURCE@".into(),
        label: "Default microphone".into(),
    }];
    for block in text.split("Source #").skip(1) {
        let value = |key: &str| {
            block
                .lines()
                .find_map(|line| line.trim().strip_prefix(key))
                .map(str::trim)
        };
        let Some(id) = value("Name:") else { continue };
        if id.ends_with(".monitor") {
            continue;
        }
        let label = value("Description:").unwrap_or(id);
        sources.push(AudioSource {
            id: id.into(),
            label: label.into(),
        });
    }
    sources
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MicrophoneSettings {
    pub enabled: bool,
    pub source: String,
    pub volume: u8,
    pub muted: bool,
}

impl Default for MicrophoneSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            source: "@DEFAULT_SOURCE@".into(),
            volume: 100,
            muted: false,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        #[cfg(unix)]
        let output = std::env::var_os("XDG_VIDEOS_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Videos")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Lith");
        #[cfg(windows)]
        let output = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Videos")
            .join("Lith");
        Self {
            output,
            duration: 30,
            fps: 30,
            bitrate: 6000,
            width: None,
            height: None,
            encoder: "Auto".into(),
            shortcut: "F9".into(),
            audio: true,
            audio_source: "@DEFAULT_MONITOR@".into(),
            microphone: MicrophoneSettings::default(),
            audio_tracks: AudioTrackMode::Mixed,
            filename_prefix: "lith".into(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> io::Result<()> {
        if self.filename_prefix.is_empty()
            || self.filename_prefix.len() > 64
            || !self
                .filename_prefix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Clip prefix must contain 1–64 letters, digits, underscores, or hyphens",
            ));
        }
        if !(2..=600).contains(&self.duration)
            || !(1..=120).contains(&self.fps)
            || !(500..=100_000).contains(&self.bitrate)
            || self.width.zip(self.height).is_some_and(|(w, h)| {
                w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 || w > 7680 || h > 4320
            })
            || self.width.is_some() != self.height.is_some()
            || self.output.as_os_str().is_empty()
            || (self.audio
                && (self.audio_source.trim().is_empty() || self.audio_source.contains('\0')))
            || (self.microphone.enabled
                && (self.microphone.source.trim().is_empty()
                    || self.microphone.source.contains('\0')))
            || self.microphone.volume > 100
            || !matches!(
                self.encoder.as_str(),
                "Auto" | "Software" | "VAAPI" | "NVENC"
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid recording settings",
            ));
        }
        Ok(())
    }
}

fn buffer_root() -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        let path = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("LOCALAPPDATA is unavailable"))?
            .join("Lith")
            .join("Replay");
        fs::create_dir_all(&path)?;
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(io::Error::other("Invalid Windows replay directory"));
        }
        Ok(path)
    }
    #[cfg(unix)]
    {
        let candidates = [
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")),
        ];
        for base in candidates.into_iter().flatten() {
            let root = base.join("lith");
            if private_dir(&root).is_ok() {
                return Ok(root);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no writable, user-owned XDG runtime or cache directory",
        ))
    }
}

#[cfg(unix)]
fn private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.uid() != unsafe { libc::geteuid() } || !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "buffer directory is not owned by this user",
        ));
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(unix)]
pub fn socket_path() -> io::Result<PathBuf> {
    Ok(buffer_root()?.join("lith.sock"))
}

#[cfg(unix)]
fn process_may_be_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(windows)]
use crate::platform::process_may_be_alive;

fn unique_buffer_dir() -> io::Result<PathBuf> {
    let root = buffer_root()?;
    for entry in fs::read_dir(&root)?.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(pid) = name
            .strip_prefix("buffer-")
            .and_then(|s| s.split('-').next())
            .and_then(|s| s.parse::<u32>().ok())
            && !process_may_be_alive(pid)
            && entry.file_type()?.is_dir()
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    create_buffer_dir(&root)
}

fn create_buffer_dir(root: &Path) -> io::Result<PathBuf> {
    for nonce in 0..1000 {
        let path = root.join(format!("buffer-{}-{nonce}", std::process::id()));
        match crate::platform::private_dir_builder().create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to create a unique buffer",
    ))
}

fn spawn_encoder(
    dir: &Path,
    format: Format,
    settings: &Settings,
    encoder_args: &[String],
    segment_start: u32,
    #[cfg(windows)] audio: Option<&windows_audio::AudioInput>,
    #[cfg(windows)] microphone: Option<&windows_audio::AudioInput>,
) -> io::Result<Child> {
    let mut command = Command::new("ffmpeg");
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pixel_format",
        format.pixel,
        "-video_size",
        &format!("{}x{}", format.width, format.height),
        "-framerate",
        &settings.fps.to_string(),
        "-i",
        "-",
    ]);
    let mut audio_indices = Vec::new();
    let mut microphone_index = None;
    #[cfg(windows)]
    let mut has_desktop_audio = false;
    #[cfg(unix)]
    if settings.audio {
        command.args([
            "-thread_queue_size",
            "64",
            "-f",
            "pulse",
            "-i",
            &settings.audio_source,
        ]);
        audio_indices.push(1);
    }
    #[cfg(unix)]
    if settings.microphone.enabled && !settings.microphone.muted {
        command.args([
            "-thread_queue_size",
            "64",
            "-f",
            "pulse",
            "-i",
            &settings.microphone.source,
        ]);
        let index = if settings.audio { 2 } else { 1 };
        audio_indices.push(index);
        microphone_index = Some(index);
    }
    #[cfg(windows)]
    if let Some(audio) = audio {
        command.args([
            "-thread_queue_size",
            "32",
            "-probesize",
            "32",
            "-analyzeduration",
            "1",
            "-f",
            audio.format,
            "-ar",
            &audio.rate.to_string(),
            "-ac",
            &audio.channels.to_string(),
            "-i",
            &audio.path,
        ]);
        audio_indices.push(1);
        has_desktop_audio = true;
    }
    #[cfg(windows)]
    if let Some(microphone) = microphone {
        command.args([
            "-thread_queue_size",
            "32",
            "-probesize",
            "32",
            "-analyzeduration",
            "1",
            "-f",
            microphone.format,
            "-ar",
            &microphone.rate.to_string(),
            "-ac",
            &microphone.channels.to_string(),
            "-i",
            &microphone.path,
        ]);
        let index = if has_desktop_audio { 2 } else { 1 };
        audio_indices.push(index);
        microphone_index = Some(index);
    }
    if !audio_indices.is_empty() {
        command.args(audio_output_args(
            &audio_indices,
            microphone_index,
            settings.microphone.volume,
            settings.audio_tracks,
        ));
    }
    let scale = if let (Some(w), Some(h)) = (settings.width, settings.height) {
        Some(format!("scale={w}:{h}"))
    } else if !format.width.is_multiple_of(2) || !format.height.is_multiple_of(2) {
        Some("scale=trunc(iw/2)*2:trunc(ih/2)*2".into())
    } else {
        None
    };
    command.args(crate::encoder::configure_video_args(
        encoder_args,
        scale.as_deref(),
    ));
    command
        .args([
            "-b:v",
            &format!("{}k", settings.bitrate),
            "-g",
            &(settings.fps * SEGMENT_SECONDS).to_string(),
            "-keyint_min",
            &(settings.fps * SEGMENT_SECONDS).to_string(),
            "-sc_threshold",
            "0",
            "-force_key_frames",
            &format!("expr:gte(t,n_forced*{SEGMENT_SECONDS})"),
            "-f",
            "segment",
            "-segment_time",
            &SEGMENT_SECONDS.to_string(),
            "-segment_time_delta",
            &segment_time_delta(settings.fps),
            "-segment_list_size",
            &(settings.duration.div_ceil(SEGMENT_SECONDS) + 3).to_string(),
            "-reset_timestamps",
            "1",
            "-segment_start_number",
            &segment_start.to_string(),
        ])
        .arg("-segment_list")
        .arg(dir.join(SEGMENT_INDEX))
        .arg(dir.join("seg_%09d.ts"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    command.spawn()
}

fn audio_output_args(
    inputs: &[u32],
    microphone_index: Option<u32>,
    microphone_volume: u8,
    mode: AudioTrackMode,
) -> Vec<String> {
    let mut filters = Vec::new();
    let mut track_labels = Vec::new();
    let mut mixed_labels = Vec::new();
    for (number, index) in inputs.iter().enumerate() {
        let is_mic = Some(*index) == microphone_index;
        let mut source = if is_mic {
            format!("[{index}:a:0]volume={}", microphone_volume as f64 / 100.0)
        } else {
            format!("[{index}:a:0]anull")
        };
        source.push_str(",aresample=async=1000:first_pts=0,apad");
        let track = format!("track{number}");
        let title = if is_mic {
            "Microphone"
        } else {
            "Desktop audio"
        };
        track_labels.push((track.clone(), title));
        if mode == AudioTrackMode::MixedAndSeparate {
            let mixed = format!("mix{number}");
            source.push_str(&format!(",asplit=2[{mixed}][{track}]"));
            mixed_labels.push(format!("[{mixed}]"));
        } else {
            source.push_str(&format!("[{track}]"));
            if mode == AudioTrackMode::Mixed {
                mixed_labels.push(format!("[{track}]"));
            }
        }
        filters.push(source);
    }
    let mut maps = Vec::new();
    if mode != AudioTrackMode::Separate {
        if mixed_labels.len() == 1 {
            maps.push(mixed_labels[0].clone());
        } else {
            filters.push(format!(
                "{}amix=inputs={}:duration=longest:dropout_transition=0,aresample=async=1000:first_pts=0,apad[mixed]",
                mixed_labels.concat(),
                mixed_labels.len()
            ));
            maps.push("[mixed]".into());
        }
    }
    if mode != AudioTrackMode::Mixed {
        maps.extend(track_labels.iter().map(|(label, _)| format!("[{label}]")));
    }
    let mut args = vec![
        "-map".into(),
        "0:v:0".into(),
        "-filter_complex".into(),
        filters.join(";"),
    ];
    for (index, map) in maps.iter().enumerate() {
        args.extend(["-map".into(), map.clone()]);
        let title = if mode == AudioTrackMode::Mixed && index == 0
            || mode == AudioTrackMode::MixedAndSeparate && index == 0
        {
            "Mixed"
        } else {
            let track_index = if mode == AudioTrackMode::MixedAndSeparate {
                index - 1
            } else {
                index
            };
            track_labels[track_index].1
        };
        args.extend([
            format!("-metadata:s:a:{index}"),
            format!("title={title}"),
            format!("-disposition:a:{index}"),
            if index == 0 {
                "default".into()
            } else {
                "0".into()
            },
        ]);
    }
    args.extend([
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "160k".into(),
        "-shortest".into(),
    ]);
    args
}

fn segment_time_delta(fps: u32) -> String {
    format!("{:.6}", 0.5 / f64::from(fps))
}

#[cfg(unix)]
fn audio_available(source: &str) -> bool {
    crate::encoder::ffmpeg_ok(&[
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "pulse",
        "-i",
        source,
        "-t",
        "0.1",
        "-c:a",
        "aac",
        "-f",
        "null",
        "-",
    ])
}

struct EncoderProcess(Child);

impl Drop for EncoderProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct RecordingProcess {
    child: EncoderProcess,
    #[cfg(windows)]
    input: Option<FrameInput>,
}

impl RecordingProcess {
    fn new(child: Child) -> Self {
        #[cfg(windows)]
        let (input, child) = {
            let mut child = child;
            (
                FrameInput::new(child.stdin.take().expect("encoder stdin is piped")),
                child,
            )
        };
        Self {
            child: EncoderProcess(child),
            #[cfg(windows)]
            input: Some(input),
        }
    }

    fn write(&mut self, frame: &Arc<Vec<u8>>, stop: &AtomicBool) -> io::Result<()> {
        #[cfg(unix)]
        {
            write_frame(&mut self.child.0, frame, stop)
        }
        #[cfg(windows)]
        {
            self.input.as_ref().expect("encoder input open").write(
                &mut self.child.0,
                frame.clone(),
                stop,
            )
        }
    }

    fn close_input(&mut self) {
        #[cfg(unix)]
        drop(self.child.0.stdin.take());
        #[cfg(windows)]
        if let Some(input) = self.input.take() {
            drop(input.sender);
            let _ = input.thread.join();
        }
    }
}

#[cfg(windows)]
impl Drop for RecordingProcess {
    fn drop(&mut self) {
        let _ = self.child.0.kill();
        self.close_input();
    }
}

#[cfg(any(windows, all(unix, test)))]
struct FrameInput {
    sender: mpsc::SyncSender<Arc<Vec<u8>>>,
    completion: mpsc::Receiver<io::Result<()>>,
    thread: JoinHandle<()>,
}

#[cfg(any(windows, all(unix, test)))]
impl FrameInput {
    fn new(mut stdin: std::process::ChildStdin) -> Self {
        let (sender, frames) = mpsc::sync_channel::<Arc<Vec<u8>>>(1);
        let (done, completion) = mpsc::sync_channel(1);
        let thread = std::thread::spawn(move || {
            while let Ok(frame) = frames.recv() {
                let result = stdin.write_all(&frame);
                let failed = result.is_err();
                if done.send(result).is_err() || failed {
                    break;
                }
            }
        });
        Self {
            sender,
            completion,
            thread,
        }
    }

    fn write(&self, child: &mut Child, frame: Arc<Vec<u8>>, stop: &AtomicBool) -> io::Result<()> {
        self.sender
            .try_send(frame)
            .map_err(|_| io::Error::other("FFmpeg input unavailable"))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stop_deadline = None;
        loop {
            match self.completion.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("FFmpeg input closed"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(status) = child.try_wait()? {
                return Err(io::Error::other(format!(
                    "FFmpeg exited while recording: {status}"
                )));
            }
            let now = Instant::now();
            let stopping = stop.load(Ordering::Relaxed);
            if stopping
                && now < *stop_deadline.get_or_insert(now + Duration::from_millis(500))
                && now < deadline
            {
                continue;
            }
            let error = if stopping {
                io::Error::new(io::ErrorKind::Interrupted, "recording stopped")
            } else if now >= deadline {
                io::Error::new(io::ErrorKind::TimedOut, "FFmpeg stopped accepting frames")
            } else {
                continue;
            };
            // Closing the child's read end unblocks the synchronous Windows pipe write.
            let _ = child.kill();
            return Err(error);
        }
    }
}

#[cfg(unix)]
fn write_frame(process: &mut Child, bytes: &[u8], stop: &AtomicBool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let stdin = process
        .stdin
        .as_mut()
        .ok_or_else(|| io::Error::other("FFmpeg stdin closed"))?;
    let fd = stdin.as_raw_fd();
    if unsafe {
        libc::fcntl(
            fd,
            libc::F_SETFL,
            libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut remaining = bytes;
    let mut progress = Instant::now();
    let mut stop_deadline = None;
    while !remaining.is_empty() {
        if stop.load(Ordering::Relaxed) {
            if remaining.len() == bytes.len() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "recording stopped",
                ));
            }
            let now = Instant::now();
            if now >= *stop_deadline.get_or_insert(now + Duration::from_millis(500)) {
                let _ = process.kill();
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "recording stopped during an FFmpeg write",
                ));
            }
        }
        match stdin.write(remaining) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "FFmpeg stopped accepting frames",
                ));
            }
            Ok(n) => {
                remaining = &remaining[n..];
                progress = Instant::now();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if progress.elapsed() > Duration::from_secs(5) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "FFmpeg stopped accepting frames",
                    ));
                }
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_recording_frame(
    process: &mut RecordingProcess,
    frame: &Arc<Vec<u8>>,
    stop: &AtomicBool,
    audio: bool,
) -> io::Result<()> {
    process.write(frame, stop).map_err(|error| {
        if stop.load(Ordering::Relaxed) {
            return error;
        }
        io::Error::new(
            error.kind(),
            format!(
                "FFmpeg stopped accepting frames: {error}. Restart the buffer{}",
                if audio {
                    ", or try disabling audio"
                } else {
                    ""
                }
            ),
        )
    })
}

fn completed_segments(dir: &Path, count: usize) -> io::Result<Vec<(PathBuf, f64)>> {
    let csv = match fs::read_to_string(dir.join(SEGMENT_INDEX)) {
        Ok(csv) => csv,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    // FFmpeg lists each segment after closing it. Ignore an in-progress CSV line.
    for line in csv
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
    {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid FFmpeg segment index");
        let mut fields = line.trim_end().split(',');
        let name = fields.next().ok_or_else(invalid)?;
        let start = fields
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(invalid)?;
        let end = fields
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(invalid)?;
        let duration = end - start;
        if !duration.is_finite()
            || duration <= 0.0
            || fields.next().is_some()
            || !name
                .strip_prefix("seg_")
                .and_then(|s| s.strip_suffix(".ts"))
                .is_some_and(|s| s.len() >= 9 && s.bytes().all(|c| c.is_ascii_digit()))
        {
            return Err(invalid());
        }
        let file = dir.join(name);
        match fs::metadata(&file) {
            Ok(metadata) if metadata.len() > 0 => files.push((file, duration)),
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue, // Pruned from the start of the ring.
            Err(e) => return Err(e),
        }
    }
    files.drain(..files.len().saturating_sub(count));
    Ok(files)
}

fn prune_segments(dir: &Path, max_completed: usize, byte_limit: u64) -> io::Result<u64> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "ts") {
            files.push((entry.path(), entry.metadata()?.len()));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut bytes = files
        .iter()
        .fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
    let completed = files.len().saturating_sub(1);
    for (index, (path, size)) in files.iter().take(completed).enumerate() {
        if completed - index <= max_completed && bytes <= byte_limit {
            break;
        }
        fs::remove_file(path)?;
        bytes = bytes.saturating_sub(*size);
    }
    if bytes > byte_limit {
        return Err(io::Error::other(
            "Active recording segment exceeded the replay buffer storage limit",
        ));
    }
    Ok(bytes)
}

fn check_backlog(target: u64, written: u64, fps: u32) -> io::Result<()> {
    if target.saturating_sub(written) > u64::from(fps) * 2 {
        return Err(io::Error::other(
            "Capture fell behind by over two seconds; reduce FPS or resolution",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn writer(
    receiver: mpsc::Receiver<FrameMessage>,
    dir: PathBuf,
    mut settings: Settings,
    gate: Arc<Mutex<()>>,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    warning: Arc<Mutex<Option<String>>>,
    queued: Arc<AtomicBool>,
    report: Arc<Mutex<BufferReport>>,
) -> io::Result<()> {
    let (selected, args) = crate::encoder::detect(&settings.encoder)?;
    #[cfg(unix)]
    if settings.audio && !audio_available(&settings.audio_source) {
        *warning.lock().unwrap() =
            Some("Audio source unavailable; recording without audio.".into());
        settings.audio = false;
    }
    #[cfg(unix)]
    if settings.microphone.enabled
        && !settings.microphone.muted
        && !audio_available(&settings.microphone.source)
    {
        *warning.lock().unwrap() = Some(
            "Microphone unavailable; recording without microphone audio. Check the selected input in Settings.".into(),
        );
        settings.microphone.enabled = false;
    }
    #[cfg(windows)]
    let mut windows_audio = if settings.audio {
        match windows_audio::AudioInput::open(&settings.audio_source, false) {
            Ok(input) => Some(input),
            Err(error) => {
                *warning.lock().unwrap() =
                    Some(format!("Recording without Windows audio: {error}"));
                settings.audio = false;
                None
            }
        }
    } else {
        None
    };
    #[cfg(windows)]
    let mut windows_microphone = if settings.microphone.enabled && !settings.microphone.muted {
        match windows_audio::AudioInput::open(&settings.microphone.source, true) {
            Ok(input) => Some(input),
            Err(error) => {
                *warning.lock().unwrap() =
                    Some(format!("Recording without Windows microphone: {error}"));
                settings.microphone.enabled = false;
                None
            }
        }
    } else {
        None
    };
    #[cfg(windows)]
    let audio = match (windows_audio.as_ref(), windows_microphone.as_ref()) {
        (Some(desktop), Some(mic)) => {
            format!("Desktop · {} + Microphone · {}", desktop.name, mic.name)
        }
        (Some(desktop), None) => format!("Desktop · {}", desktop.name),
        (None, Some(mic)) => format!("Microphone · {}", mic.name),
        (None, None) => "Off".into(),
    };
    #[cfg(unix)]
    let audio = match (
        settings.audio,
        settings.microphone.enabled && !settings.microphone.muted,
    ) {
        (true, true) => format!(
            "Desktop · {} + Microphone · {}",
            settings.audio_source, settings.microphone.source
        ),
        (true, false) => format!("Desktop · {}", settings.audio_source),
        (false, true) => format!("Microphone · {}", settings.microphone.source),
        (false, false) => "Off".into(),
    };
    let has_audio = settings.audio || (settings.microphone.enabled && !settings.microphone.muted);
    {
        let mut report = report.lock().unwrap();
        report.encoder = selected.clone();
        report.audio = audio;
    }
    let mut child: Option<RecordingProcess> = None;
    let mut format: Option<Format> = None;
    let mut start: Option<Instant> = None;
    let mut written = 0u64;
    let mut last_frame: Option<Arc<Vec<u8>>> = None;
    let segment_count = settings.duration.div_ceil(SEGMENT_SECONDS) as usize;
    let mut last_cleanup = Instant::now();
    let first_frame_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        #[cfg(windows)]
        if let Some(error) = windows_audio
            .as_ref()
            .and_then(windows_audio::AudioInput::error)
        {
            return Err(io::Error::other(format!(
                "{error}. Save any completed replay, then restart recording."
            )));
        }
        #[cfg(windows)]
        if let Some(error) = windows_microphone
            .as_ref()
            .and_then(windows_audio::AudioInput::error)
        {
            *warning.lock().unwrap() = Some(format!(
                "Windows microphone stopped: {error}. Recording continues with silence on the microphone input."
            ));
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(FrameMessage::Format(next)) => {
                if format.is_some_and(|old| old != next) {
                    return Err(io::Error::other(
                        "Capture format changed during recording; restart the buffer",
                    ));
                }
                if next.width < 2 || next.height < 2 || next.width > 7680 || next.height > 4320 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid capture size",
                    ));
                }
                format = Some(next);
                if child.is_none() {
                    child = Some(RecordingProcess::new(spawn_encoder(
                        &dir,
                        next,
                        &settings,
                        &args,
                        0,
                        #[cfg(windows)]
                        windows_audio.as_ref(),
                        #[cfg(windows)]
                        windows_microphone.as_ref(),
                    )?));
                    #[cfg(test)]
                    {
                        report.lock().unwrap().encoder_pid = child.as_ref().map(|p| p.child.0.id());
                    }
                }
            }
            Ok(FrameMessage::Frame(time, frame)) => {
                queued.store(false, Ordering::Relaxed);
                let Some(process) = child.as_mut() else {
                    continue;
                };
                #[cfg(windows)]
                if let Some(input) = windows_audio.as_mut() {
                    input.start(time);
                }
                #[cfg(windows)]
                if let Some(input) = windows_microphone.as_mut() {
                    input.start(time);
                }
                let began = *start.get_or_insert(time);
                let target = (time.saturating_duration_since(began).as_secs_f64()
                    * settings.fps as f64)
                    .floor() as u64;
                if target < written {
                    // The CFR clock may have already filled this slot. Keep fresh pixels for the next one.
                    last_frame = Some(Arc::new(frame));
                    continue;
                }
                check_backlog(target, written, settings.fps)?;
                while written < target {
                    if let Some(previous) = &last_frame {
                        if let Err(e) = write_recording_frame(process, previous, &stop, has_audio) {
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            return Err(e);
                        }
                        written += 1;
                    } else {
                        break;
                    }
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let frame = Arc::new(frame);
                if let Err(error) = write_recording_frame(process, &frame, &stop, has_audio) {
                    if stop.load(Ordering::Relaxed) && error.kind() == io::ErrorKind::Interrupted {
                        break;
                    }
                    return Err(error);
                }
                written += 1;
                last_frame = Some(frame);
                if !active.swap(true, Ordering::Relaxed) {
                    eprintln!("Lith: recording with {selected}");
                }
            }
            Ok(FrameMessage::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if start.is_none() {
                    if let Some(process) = child.as_mut()
                        && let Some(status) = process.child.0.try_wait()?
                    {
                        return Err(io::Error::other(format!(
                            "FFmpeg exited before the first frame: {status}{}",
                            if settings.audio {
                                "; try restarting without audio"
                            } else {
                                ""
                            }
                        )));
                    }
                    if Instant::now() >= first_frame_deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "No valid capture frame received within ten seconds",
                        ));
                    }
                }
                if let (Some(process), Some(began), Some(frame)) = (&mut child, start, &last_frame)
                {
                    let target =
                        (began.elapsed().as_secs_f64() * settings.fps as f64).floor() as u64;
                    check_backlog(target, written, settings.fps)?;
                    while written <= target {
                        if let Err(e) = write_recording_frame(process, frame, &stop, has_audio) {
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            return Err(e);
                        }
                        written += 1;
                    }
                }
            }
        }
        if last_cleanup.elapsed() >= Duration::from_secs(SEGMENT_SECONDS as u64) {
            let _lock = gate.lock().unwrap();
            let bytes = prune_segments(&dir, segment_count + 2, BUFFER_BYTES)?;
            let available_seconds = completed_segments(&dir, segment_count)?
                .iter()
                .map(|(_, duration)| duration)
                .sum();
            let mut report = report.lock().unwrap();
            report.bytes = bytes;
            report.available_seconds = available_seconds;
            last_cleanup = Instant::now();
        }
    }
    active.store(false, Ordering::Relaxed);
    if let Some(mut process) = child {
        process.close_input();
        let began = Instant::now();
        loop {
            if let Some(status) = process.child.0.try_wait()? {
                if !status.success() {
                    return Err(io::Error::other(format!("FFmpeg failed: {status}")));
                }
                break;
            }
            if began.elapsed() > Duration::from_secs(5) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "FFmpeg did not stop",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct BufferReport {
    #[cfg(test)]
    encoder_pid: Option<u32>,
    pub encoder: String,
    pub audio: String,
    pub bytes: u64,
    pub available_seconds: f64,
}

pub struct FfmpegRecorder {
    dir: PathBuf,
    settings: Settings,
    gate: Arc<Mutex<()>>,
    sender: mpsc::SyncSender<FrameMessage>,
    stop: Arc<AtomicBool>,
    capture: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    pub error: Arc<Mutex<Option<String>>>,
    pub warning: Arc<Mutex<Option<String>>>,
    pub active: Arc<AtomicBool>,
    report: Arc<Mutex<BufferReport>>,
}

impl FfmpegRecorder {
    #[cfg(unix)]
    pub fn start(fd: OwnedFd, node_id: u32, settings: Settings) -> io::Result<Self> {
        Self::start_with(settings, move |sender, stop, error, fps, queued| {
            pipewire_capture::capture(fd, node_id, sender, stop, error, fps, queued)
        })
    }

    #[cfg(windows)]
    pub fn start(settings: Settings) -> io::Result<Self> {
        Self::start_with(settings, |sender, stop, _, fps, queued| {
            shared::capture::windows::capture_primary(fps, sender, queued, stop)
        })
    }

    fn start_with(
        settings: Settings,
        capture: impl FnOnce(
            mpsc::SyncSender<FrameMessage>,
            Arc<AtomicBool>,
            Arc<Mutex<Option<String>>>,
            u32,
            Arc<AtomicBool>,
        ) -> io::Result<()>
        + Send
        + 'static,
    ) -> io::Result<Self> {
        settings.validate()?;
        fs::create_dir_all(&settings.output)?;
        let dir = unique_buffer_dir()?;
        Ok(Self::start_in(settings, dir, capture))
    }

    fn start_in(
        settings: Settings,
        dir: PathBuf,
        capture: impl FnOnce(
            mpsc::SyncSender<FrameMessage>,
            Arc<AtomicBool>,
            Arc<Mutex<Option<String>>>,
            u32,
            Arc<AtomicBool>,
        ) -> io::Result<()>
        + Send
        + 'static,
    ) -> Self {
        let gate = Arc::new(Mutex::new(()));
        let error = Arc::new(Mutex::new(None));
        let warning = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::sync_channel(2);
        let report = Arc::new(Mutex::new(BufferReport::default()));
        let writer = {
            let dir = dir.clone();
            let settings = settings.clone();
            let gate = gate.clone();
            let error = error.clone();
            let active = active.clone();
            let stop = stop.clone();
            let warning = warning.clone();
            let queued = queued.clone();
            let report = report.clone();
            std::thread::spawn(move || {
                if let Err(e) = writer(
                    receiver,
                    dir,
                    settings,
                    gate,
                    active.clone(),
                    stop.clone(),
                    warning,
                    queued,
                    report,
                ) {
                    if !stop.load(Ordering::Relaxed) {
                        error.lock().unwrap().get_or_insert_with(|| e.to_string());
                    }
                    active.store(false, Ordering::Relaxed);
                    stop.store(true, Ordering::Relaxed);
                }
            })
        };
        let capture = {
            let sender = sender.clone();
            let stop = stop.clone();
            let error = error.clone();
            let fps = settings.fps;
            let queued = queued.clone();
            std::thread::spawn(move || {
                let result = capture(sender, stop.clone(), error.clone(), fps, queued);
                if !stop.load(Ordering::Relaxed) {
                    error.lock().unwrap().get_or_insert_with(|| match result {
                        Ok(()) => "Screen capture ended unexpectedly".into(),
                        Err(error) => error.to_string(),
                    });
                    stop.store(true, Ordering::Relaxed);
                }
            })
        };
        Self {
            dir,
            settings,
            gate,
            sender,
            stop,
            capture: Some(capture),
            writer: Some(writer),
            error,
            warning,
            active,
            report,
        }
    }

    pub fn report(&self) -> BufferReport {
        self.report.lock().unwrap().clone()
    }

    fn segment_count(&self) -> usize {
        self.settings.duration.div_ceil(SEGMENT_SECONDS) as usize
    }

    pub fn snapshot(&self) -> io::Result<ClipSnapshot> {
        let _lock = self.gate.lock().unwrap();
        let files = completed_segments(&self.dir, self.segment_count())?;
        if files.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "buffer is warming up",
            ));
        }
        let mut snapshot = ClipSnapshot {
            dir: create_buffer_dir(
                self.dir
                    .parent()
                    .ok_or_else(|| io::Error::other("Missing replay directory parent"))?,
            )?,
            output: self.settings.output.clone(),
            prefix: self.settings.filename_prefix.clone(),
            segments: files.iter().map(|(_, duration)| *duration).collect(),
            copies: Vec::new(),
        };
        let mut bytes = 0u64;
        for (index, (file, _)) in files.iter().enumerate() {
            bytes = bytes.saturating_add(fs::metadata(file)?.len());
            if bytes > BUFFER_BYTES {
                return Err(io::Error::other(
                    "Replay snapshot exceeds the buffer storage budget",
                ));
            }
            let destination = snapshot.dir.join(format!("{index:09}.ts"));
            if let Some(input) = crate::platform::snapshot_file(file, &destination)? {
                snapshot.copies.push((input, destination));
            }
        }
        Ok(snapshot)
    }

    pub fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.sender.try_send(FrameMessage::Stop);
        if let Some(thread) = self.capture.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.writer.take() {
            let _ = thread.join();
            if let Ok(segments) = completed_segments(&self.dir, self.segment_count()) {
                self.report.lock().unwrap().available_seconds =
                    segments.iter().map(|(_, duration)| duration).sum();
            }
        }
    }

    pub fn stop(&mut self) {
        self.halt();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Drop for FfmpegRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct ClipSnapshot {
    dir: PathBuf,
    output: PathBuf,
    prefix: String,
    segments: Vec<f64>,
    copies: Vec<(File, PathBuf)>,
}

impl ClipSnapshot {
    pub fn save(mut self) -> io::Result<PathBuf> {
        for (mut input, destination) in self.copies.drain(..) {
            io::copy(&mut input, &mut File::create_new(destination)?)?;
        }
        export_snapshot(&self.dir, &self.output, &self.prefix, &self.segments)
    }
}

impl Drop for ClipSnapshot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn export_snapshot(
    snapshot: &Path,
    output_dir: &Path,
    prefix: &str,
    durations: &[f64],
) -> io::Result<PathBuf> {
    let mut list = File::create(snapshot.join("concat.txt"))?;
    let mut count = 0;
    let mut files: Vec<_> = fs::read_dir(snapshot)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "ts"))
        .collect();
    files.sort();
    if files.len() != durations.len() {
        return Err(io::Error::other(
            "Export snapshot and segment index disagree",
        ));
    }
    for (file, duration) in files.into_iter().zip(durations) {
        let name = file.file_name().unwrap().to_string_lossy();
        writeln!(list, "file '{name}'\nduration {duration:.6}")?;
        count += 1;
    }
    if count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "no completed segments",
        ));
    }
    drop(list);
    let temp_dir = output_dir.join(format!(
        ".lith-export-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    crate::platform::private_dir_builder().create(&temp_dir)?;
    let temp = temp_dir.join("clip.mp4");
    let result = (|| {
        let mut child = EncoderProcess(
            Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-nostdin",
                    "-xerror",
                    "-f",
                    "concat",
                    "-safe",
                    "1",
                    "-i",
                ])
                .arg(snapshot.join("concat.txt"))
                .args(["-c", "copy", "-n"])
                .arg(&temp)
                .spawn()?,
        );
        let began = Instant::now();
        let status = loop {
            if let Some(status) = child.0.try_wait()? {
                break status;
            }
            if began.elapsed() > Duration::from_secs(60) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "FFmpeg clip export timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if !status.success() || !fs::metadata(&temp).is_ok_and(|m| m.len() > 0) {
            return Err(io::Error::other("FFmpeg clip export failed"));
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        for suffix in 0..1000 {
            let path = output_dir.join(format!("{prefix}-{timestamp}-{suffix}.mp4"));
            match crate::platform::publish(&temp, &path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "clip filename collisions exhausted",
        ))
    })();
    let _ = fs::remove_dir_all(&temp_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn stalled_pipe_is_unblocked_on_stop() {
        let child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child = EncoderProcess(child);
        let input = FrameInput::new(child.0.stdin.take().unwrap());
        let stop = AtomicBool::new(true);
        let began = Instant::now();
        let error = input
            .write(&mut child.0, Arc::new(vec![0; 1024 * 1024]), &stop)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        child.0.wait().unwrap();
        drop(input.sender);
        input.thread.join().unwrap();
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn stop_finishes_an_inflight_raw_frame() {
        let path = std::env::temp_dir().join(format!(
            "lith-frame-stop-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let child = Command::new("sh")
            .args([
                "-c",
                r#"dd bs=1 count=1 of="$1" status=none; sleep 0.15; exec cat >> "$1""#,
                "sh",
            ])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child = EncoderProcess(child);
        let stop = AtomicBool::new(false);
        let frame = vec![7u8; 1024 * 1024];
        std::thread::scope(|scope| {
            let stop = &stop;
            let writer = scope.spawn(|| write_frame(&mut child.0, &frame, stop));
            let deadline = Instant::now() + Duration::from_secs(2);
            while fs::metadata(&path).map_or(true, |file| file.len() == 0) {
                assert!(
                    Instant::now() < deadline,
                    "test reader did not receive data"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.store(true, Ordering::Relaxed);
            writer.join().unwrap().unwrap();
        });
        drop(child.0.stdin.take());
        assert!(child.0.wait().unwrap().success());
        let data = fs::read(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(data, frame);
    }

    #[test]
    fn saves_live_replays_and_recovers_after_encoder_exit() {
        use std::sync::atomic::AtomicU32;

        fn wait_until(label: &str, recorder: &FfmpegRecorder, test: impl Fn() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(12);
            while !test() {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {label}: active={}, available={:.3}s, encoder_pid={:?}, error={:?}",
                    recorder.active.load(Ordering::Relaxed),
                    recorder.report().available_seconds,
                    recorder.report().encoder_pid,
                    recorder.error.lock().unwrap().clone(),
                );
                std::thread::sleep(Duration::from_millis(25));
            }
        }

        fn kill_encoder(pid: u32) {
            #[cfg(unix)]
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            #[cfg(windows)]
            {
                use windows_sys::Win32::Foundation::CloseHandle;
                use windows_sys::Win32::System::Threading::{
                    OpenProcess, PROCESS_TERMINATE, TerminateProcess,
                };
                let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
                assert!(!handle.is_null());
                let result = unsafe { TerminateProcess(handle, 42) };
                unsafe { CloseHandle(handle) };
                assert_ne!(result, 0);
            }
        }

        let root = std::env::temp_dir().join(format!(
            "lith-live-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let output = root.join("clips");
        let buffer = root.join("synthetic-buffer");
        fs::create_dir(&output).unwrap();
        fs::create_dir(&buffer).unwrap();

        let sent = Arc::new(AtomicU32::new(0));
        let dropped = Arc::new(AtomicU32::new(0));
        let start = |dir: PathBuf| {
            let settings = Settings {
                output: output.clone(),
                duration: 8,
                fps: 30,
                bitrate: 3000,
                encoder: "Software".into(),
                audio: false,
                ..Settings::default()
            };
            let sent = sent.clone();
            let dropped = dropped.clone();
            FfmpegRecorder::start_in(settings, dir, move |sender, stop, _, fps, queued| {
                sender
                    .try_send(FrameMessage::Format(Format {
                        width: 320,
                        height: 180,
                        pixel: "bgra",
                    }))
                    .map_err(io::Error::other)?;
                let origin = Instant::now();
                let mut index = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let time = origin + Duration::from_secs_f64(f64::from(index) / f64::from(fps));
                    std::thread::sleep(time.saturating_duration_since(Instant::now()));
                    if queued.swap(true, Ordering::Relaxed) {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    } else if sender
                        .try_send(FrameMessage::Frame(time, vec![index as u8; 320 * 180 * 4]))
                        .is_ok()
                    {
                        sent.fetch_add(1, Ordering::Relaxed);
                    } else {
                        queued.store(false, Ordering::Relaxed);
                    }
                    index += 1;
                }
                Ok(())
            })
        };

        let mut recorder = start(buffer.clone());
        wait_until("initial completed replay segment", &recorder, || {
            recorder.report().available_seconds >= 1.8
        });
        let first = recorder.snapshot().unwrap().save().unwrap();
        wait_until("second completed replay segment", &recorder, || {
            recorder.report().available_seconds >= 3.8
        });
        let second = recorder.snapshot().unwrap().save().unwrap();
        assert_ne!(first, second);
        assert!(recorder.active.load(Ordering::Relaxed));
        let report = recorder.report();
        assert!(report.bytes > 0 && report.bytes <= BUFFER_BYTES);
        kill_encoder(report.encoder_pid.unwrap());
        wait_until("encoder failure propagation", &recorder, || {
            recorder.error.lock().unwrap().is_some()
        });
        recorder.halt();
        let recovered = recorder.snapshot().unwrap().save().unwrap();
        for path in [first, second, recovered] {
            assert!(fs::metadata(&path).unwrap().len() > 0);
            assert!(
                Command::new("ffmpeg")
                    .args(["-v", "error", "-xerror", "-i"])
                    .arg(path)
                    .args(["-f", "null", "-"])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert_eq!(fs::read_dir(&output).unwrap().count(), 3);
        recorder.stop();
        assert!(!buffer.exists());

        fs::create_dir(&buffer).unwrap();
        let mut restarted = start(buffer.clone());
        wait_until("restarted recorder activation", &restarted, || {
            restarted.active.load(Ordering::Relaxed)
        });
        restarted.stop();
        assert!(!buffer.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        eprintln!(
            "synthetic 320x180/30 FPS: {} frames accepted, {} queue drops, {} buffer bytes after two completed segments",
            sent.load(Ordering::Relaxed),
            dropped.load(Ordering::Relaxed),
            report.bytes
        );
    }

    #[test]
    fn unexpected_capture_end_sets_recoverable_error() {
        let root = std::env::temp_dir().join(format!(
            "lith-capture-end-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let mut recorder =
            FfmpegRecorder::start_in(Settings::default(), root.clone(), |_, _, _, _, _| Ok(()));
        recorder.capture.take().unwrap().join().unwrap();
        assert_eq!(
            recorder.error.lock().unwrap().as_deref(),
            Some("Screen capture ended unexpectedly")
        );
        recorder.stop();
        assert!(!root.exists());
    }

    #[test]
    fn prunes_old_segments_by_count_and_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "lith-prune-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        for index in 0..4 {
            fs::write(dir.join(format!("seg_{index:09}.ts")), [0u8; 10]).unwrap();
        }
        prune_segments(&dir, 2, 20).unwrap();
        assert!(!dir.join("seg_000000000.ts").exists());
        assert!(!dir.join("seg_000000001.ts").exists());
        assert!(dir.join("seg_000000002.ts").exists());
        assert!(prune_segments(&dir, 2, 9).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn limits_capture_backlog() {
        assert!(check_backlog(90, 30, 30).is_ok());
        assert!(check_backlog(91, 30, 30).is_err());
        assert!(check_backlog(0, 1, 30).is_ok());
    }
    #[test]
    fn repacks_stride_and_offset() {
        let bytes = [99, 1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0];
        assert_eq!(
            packed_frame(&bytes, 1, 12, 6, 1, 2),
            Some(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );
        assert!(packed_frame(&bytes, 1, 9, 6, 1, 2).is_none());
        assert_eq!(
            packed_frame(&bytes, 7, 12, -6, 1, 2),
            Some(vec![5, 6, 7, 8, 1, 2, 3, 4])
        );
    }
    #[test]
    fn settings_bounds() {
        let mut settings = Settings::default();
        assert!(!settings.microphone.enabled);
        assert_eq!(settings.microphone.volume, 100);
        assert!(settings.validate().is_ok());
        settings.fps = 0;
        assert!(settings.validate().is_err());
        settings.fps = 30;
        settings.microphone.volume = 101;
        assert!(settings.validate().is_err());
    }

    #[test]
    fn older_settings_get_safe_microphone_defaults() {
        let settings: Settings = toml::from_str("audio = false\n").unwrap();
        assert!(!settings.audio);
        assert!(!settings.microphone.enabled);
        assert_eq!(settings.microphone.source, "@DEFAULT_SOURCE@");
        assert_eq!(settings.microphone.volume, 100);
        assert_eq!(settings.audio_tracks, AudioTrackMode::Mixed);
    }

    #[cfg(unix)]
    #[test]
    fn pulse_microphone_discovery_excludes_playback_monitors() {
        let sources = parse_pulse_sources(
            "Source #1\n\tName: alsa_input.usb\n\tDescription: USB microphone\nSource #2\n\tName: alsa_output.pci.monitor\n\tDescription: Speakers monitor\n",
        );
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[1].id, "alsa_input.usb");
        assert_eq!(sources[1].to_string(), "USB microphone");
    }

    #[cfg(unix)]
    #[test]
    fn mixes_synthetic_desktop_and_microphone_inputs() {
        let root = std::env::temp_dir().join(format!(
            "lith-audio-mix-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        for (mode, expected_audio) in [
            (AudioTrackMode::Mixed, 1),
            (AudioTrackMode::Separate, 2),
            (AudioTrackMode::MixedAndSeparate, 3),
        ] {
            let output = root.join(format!("{mode}.mp4"));
            let status = Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=64x64:r=10:d=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=0.2",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=880:sample_rate=48000:duration=0.2",
                ])
                .args(audio_output_args(&[1, 2], Some(2), 50, mode))
                .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-t", "1"])
                .arg(&output)
                .status()
                .unwrap();
            assert!(status.success(), "{mode}");
            let probe = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_type,duration",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&output)
                .output()
                .unwrap();
            assert!(probe.status.success());
            let streams = String::from_utf8_lossy(&probe.stdout);
            assert_eq!(streams.lines().count(), expected_audio + 1, "{mode}");
            assert!(streams
                .lines()
                .any(|line| line.starts_with("video,") && line.trim_end().ends_with("1.000000")));
            let checks: &[(usize, f64)] = match mode {
                AudioTrackMode::Mixed => &[(0, 440.0), (0, 880.0)],
                AudioTrackMode::Separate => &[(0, 440.0), (1, 880.0)],
                AudioTrackMode::MixedAndSeparate => {
                    &[(0, 440.0), (0, 880.0), (1, 440.0), (2, 880.0)]
                }
            };
            for (track, frequency) in checks {
                let track_map = format!("0:a:{track}");
                let decoded = Command::new("ffmpeg")
                    .args(["-v", "error", "-i"])
                    .arg(&output)
                    .args([
                        "-map",
                        track_map.as_str(),
                        "-ac",
                        "1",
                        "-ar",
                        "48000",
                        "-f",
                        "s16le",
                        "-",
                    ])
                    .output()
                    .unwrap();
                assert!(decoded.status.success());
                let (real, imaginary) = decoded
                    .stdout
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .take(24_000)
                    .enumerate()
                    .map(|(index, bytes)| {
                        let sample = f64::from(i16::from_le_bytes([bytes[0], bytes[1]]));
                        let phase = std::f64::consts::TAU * frequency * index as f64 / 48_000.0;
                        (sample * phase.cos(), sample * phase.sin())
                    })
                    .fold((0.0, 0.0), |(real, imaginary), (r, i)| {
                        (real + r, imaginary + i)
                    });
                assert!(
                    real.hypot(imaginary) > 1_000_000.0,
                    "missing {frequency} Hz source in track {track}"
                );
            }
            assert!(
                Command::new("ffmpeg")
                    .args(["-v", "error", "-xerror", "-i"])
                    .arg(&output)
                    .args(["-f", "null", "-"])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_export_keeps_order_and_no_clip() {
        let root = std::env::temp_dir().join(format!(
            "lith-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let snapshot = root.join("snapshot");
        let output = root.join("output");
        fs::create_dir_all(&snapshot).unwrap();
        fs::create_dir_all(&output).unwrap();
        fs::write(snapshot.join("000000002.ts"), b"invalid").unwrap();
        fs::write(snapshot.join("000000001.ts"), b"invalid").unwrap();
        assert!(export_snapshot(&snapshot, &output, "lith", &[2.0, 2.0]).is_err());
        assert_eq!(
            fs::read_to_string(snapshot.join("concat.txt")).unwrap(),
            "file '000000001.ts'\nduration 2.000000\nfile '000000002.ts'\nduration 2.000000\n"
        );
        assert_eq!(fs::read_dir(output).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exports_valid_completed_segments() {
        let root = std::env::temp_dir().join(format!(
            "lith-export-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let snapshot = root.join("snapshot");
        let output = root.join("output");
        fs::create_dir_all(&snapshot).unwrap();
        fs::create_dir_all(&output).unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x64:r=29",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "4",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-c:a",
                "aac",
                "-g",
                "58",
                "-sc_threshold",
                "0",
                "-force_key_frames",
                "expr:gte(t,n_forced*2)",
                "-f",
                "segment",
                "-segment_time",
                "2",
                "-segment_time_delta",
                &segment_time_delta(29),
                "-segment_list_size",
                "4",
                "-reset_timestamps",
                "1",
            ])
            .arg("-segment_list")
            .arg(snapshot.join(SEGMENT_INDEX))
            .arg(snapshot.join("seg_%09d.ts"))
            .status()
            .unwrap();
        assert!(status.success());
        let segments = completed_segments(&snapshot, 10).unwrap();
        assert_eq!(segments.len(), 2);
        let durations: Vec<f64> = segments.into_iter().map(|(_, duration)| duration).collect();
        assert_ne!(durations[0], 2.0);
        let path = export_snapshot(&snapshot, &output, "replay", &durations).unwrap();
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("replay-")
        );
        assert!(fs::metadata(&path).unwrap().len() > 0);
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,start_time,duration",
                "-of",
                "compact=p=0:nk=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(probe.status.success());
        let streams = String::from_utf8(probe.stdout).unwrap();
        let stream = |kind: &str| {
            let line = streams
                .lines()
                .find(|line| line.contains(&format!("codec_type={kind}")))
                .unwrap();
            let value = |key: &str| {
                line.split('|')
                    .find_map(|field| field.strip_prefix(key))
                    .unwrap()
                    .parse::<f64>()
                    .unwrap()
            };
            (value("start_time="), value("duration="))
        };
        let (video_start, video_duration) = stream("video");
        let (audio_start, audio_duration) = stream("audio");
        assert!((video_start - audio_start).abs() < 0.2, "{streams}");
        assert!((video_duration - audio_duration).abs() < 0.3, "{streams}");
        assert!((video_duration - 4.0).abs() < 0.3, "{streams}");
        let packets = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "packet=stream_index,dts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(packets.status.success());
        let mut last = std::collections::HashMap::new();
        for line in String::from_utf8(packets.stdout).unwrap().lines() {
            let mut fields = line.split(',');
            if let (Some(index), Some(time)) = (fields.next(), fields.next())
                && let Ok(time) = time.parse::<f64>()
                && let Some(previous) = last.insert(index.to_owned(), time)
            {
                assert!(time >= previous, "non-monotonic DTS in stream {index}");
                assert!(
                    time - previous < 0.075,
                    "DTS gap in stream {index}: {previous} to {time}"
                );
            }
        }
        assert_eq!(last.len(), 2);
        let second = export_snapshot(&snapshot, &output, "replay", &durations).unwrap();
        assert_ne!(path, second);
        fs::write(snapshot.join("seg_999999999.ts"), b"corrupt segment").unwrap();
        let mut corrupt = durations.clone();
        corrupt.push(2.0);
        assert!(export_snapshot(&snapshot, &output, "replay", &corrupt).is_err());
        assert_eq!(fs::read_dir(&output).unwrap().count(), 2);

        let copy_dir = root.join("copy-snapshot");
        fs::create_dir(&copy_dir).unwrap();
        let mut copies = Vec::new();
        for index in 0..durations.len() {
            let source = snapshot.join(format!("seg_{index:09}.ts"));
            let input = File::open(&source).unwrap();
            fs::remove_file(source).unwrap();
            copies.push((input, copy_dir.join(format!("{index:09}.ts"))));
        }
        let copied = ClipSnapshot {
            dir: copy_dir.clone(),
            output,
            prefix: "copied".into(),
            segments: durations,
            copies,
        }
        .save()
        .unwrap();
        assert_eq!(
            fs::metadata(copied).unwrap().len(),
            fs::metadata(path).unwrap().len()
        );
        assert!(!copy_dir.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
