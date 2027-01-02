#[cfg(unix)]
pub(crate) mod app_audio;
#[cfg(target_os = "linux")]
pub(crate) mod app_capture;
mod audio_timeline;
#[cfg(unix)]
pub(crate) mod linux_audio;
pub(crate) mod session;
#[cfg(windows)]
pub(crate) mod windows_audio;
use crate::encoder::{Codec, Plan};
pub use audio_timeline::SoundReport;
use audio_timeline::{MicrophoneMute, SoundHealth};
use shared::capture::{Format, Frame, FrameGate, FrameMessage};
#[cfg(unix)]
mod pipewire_capture;
#[cfg(unix)]
use linux_audio::AudioInput;
use std::fs::{self, File};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
#[cfg(any(unix, test))]
use std::process::Command;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use windows_audio::AudioInput;

const SEGMENT_SECONDS: u32 = 2;
pub const BUFFER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BACKLOG_SECONDS: u64 = 2;
/// How long a picture has to keep a new size before it gets an encoder.
const SETTLE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output: PathBuf,
    pub duration: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Ask Windows to leave out the yellow border around what is recorded.
    pub hide_border: bool,
    /// On Windows, the program whose window is recorded instead of the screen.
    pub app: Option<String>,
    pub encoder: String,
    pub codec: String,
    pub shortcut: String,
    pub toggle_shortcut: String,
    pub audio: bool,
    pub audio_source: String,
    #[cfg(target_os = "linux")]
    pub linux_audio_mode: LinuxAudioMode,
    #[cfg(target_os = "linux")]
    pub selected_audio_applications: Vec<String>,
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

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxAudioMode {
    #[default]
    Monitor,
    SelectedApplications,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MicrophoneMuteStatus {
    #[default]
    Unavailable,
    Pending(bool),
    Confirmed(bool),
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

#[cfg(all(test, unix))]
impl AudioSource {
    pub fn of(id: &str) -> Self {
        Self {
            id: id.into(),
            label: id.into(),
        }
    }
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

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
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
            hide_border: false,
            app: None,
            encoder: "Auto".into(),
            codec: "Auto".into(),
            shortcut: "F9".into(),
            toggle_shortcut: "Alt+F9".into(),
            audio: true,
            audio_source: "@DEFAULT_MONITOR@".into(),
            #[cfg(target_os = "linux")]
            linux_audio_mode: LinuxAudioMode::Monitor,
            #[cfg(target_os = "linux")]
            selected_audio_applications: Vec::new(),
            microphone: MicrophoneSettings::default(),
            audio_tracks: AudioTrackMode::Mixed,
            filename_prefix: "lith".into(),
        }
    }
}

impl Settings {
    /// Whether a running recorder would have to start again to use other settings.
    pub fn recording_changed(&self, other: &Self) -> bool {
        let other = Self {
            output: self.output.clone(),
            shortcut: self.shortcut.clone(),
            toggle_shortcut: self.toggle_shortcut.clone(),
            filename_prefix: self.filename_prefix.clone(),
            ..other.clone()
        };
        *self != other
    }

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
            || self.app.as_deref().is_some_and(str::is_empty)
            || (self.audio
                && monitor_audio_mode(self)
                && (self.audio_source.trim().is_empty() || self.audio_source.contains('\0')))
            || (self.microphone.enabled
                && (self.microphone.source.trim().is_empty()
                    || self.microphone.source.contains('\0')))
            || self.microphone.volume > 100
            || !matches!(
                self.encoder.as_str(),
                "Auto" | "Software" | "VAAPI" | "NVENC" | "AMF" | "QSV"
            )
            || !matches!(self.codec.as_str(), "Auto" | "H264" | "HEVC")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid recording settings",
            ));
        }
        Ok(())
    }
}

fn monitor_audio_mode(settings: &Settings) -> bool {
    #[cfg(target_os = "linux")]
    {
        settings.linux_audio_mode == LinuxAudioMode::Monitor
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = settings;
        true
    }
}

/// Usable replay directories, preferred first.
#[cfg(windows)]
fn buffer_roots() -> Vec<PathBuf> {
    windows_buffer_root().into_iter().collect()
}

#[cfg(windows)]
fn windows_buffer_root() -> io::Result<PathBuf> {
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
fn buffer_roots() -> Vec<PathBuf> {
    [
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")),
    ]
    .into_iter()
    .flatten()
    .map(|base| base.join("lith"))
    .filter(|root| private_dir(root).is_ok())
    .collect()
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
    buffer_roots()
        .first()
        .map(|root| root.join("lith.sock"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "no writable, user-owned XDG runtime or cache directory",
            )
        })
}

#[cfg(unix)]
fn process_may_be_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(windows)]
use crate::platform::process_may_be_alive;

/// Upper estimate of the replay size, capped by the buffer budget.
fn expected_bytes(settings: &Settings) -> u64 {
    let seconds = u64::from(settings.duration + 3 * SEGMENT_SECONDS);
    // Audio tracks add at most 3 x 160 kbit/s; a fifth covers rate-control overshoot.
    let bits = (u64::from(settings.bitrate) + 480) * 1000 * seconds;
    (bits / 8 * 6 / 5).min(BUFFER_BYTES)
}

/// Delete footage that a Lith process left behind when it died.
pub fn remove_stale_buffers() {
    for entry in buffer_roots()
        .iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flatten()
        .filter_map(Result::ok)
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(pid) = name
            .strip_prefix("buffer-")
            .and_then(|s| s.split('-').next())
            .and_then(|s| s.parse::<u32>().ok())
            && !process_may_be_alive(pid)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn unique_buffer_dir(expected: u64) -> io::Result<PathBuf> {
    remove_stale_buffers();
    let roots = buffer_roots();
    // Runtime storage is RAM shared with session sockets, so leave at least half of it free.
    let roomy =
        |root: &PathBuf| crate::platform::free_space(root).is_none_or(|free| free / 2 >= expected);
    let root = roots.iter().find(|root| roomy(root)).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::StorageFull,
            format!(
                "Not enough free space for the replay buffer; it needs {} MiB",
                expected * 2 / (1024 * 1024)
            ),
        )
    })?;
    create_buffer_dir(root)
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

#[allow(clippy::too_many_arguments)]
fn spawn_encoder(
    dir: &Path,
    format: Format,
    settings: &Settings,
    video_args: &[String],
    index: &str,
    segment_start: u32,
    desktop: Option<&AudioInput>,
    microphone: Option<&AudioInput>,
) -> io::Result<Child> {
    let mut command = crate::platform::tool("ffmpeg");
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
    for input in [desktop, microphone].into_iter().flatten() {
        command
            .args([
                "-probesize",
                "32",
                "-analyzeduration",
                "1",
                "-f",
                input.format,
                "-ar",
                &input.rate.to_string(),
            ])
            .args(channel_args(input.channels))
            .arg("-i")
            .arg(&input.path);
        audio_indices.push(audio_indices.len() as u32 + 1);
    }
    let microphone_index = microphone.and(audio_indices.last().copied());
    if !audio_indices.is_empty() {
        command.args(audio_output_args(
            &audio_indices,
            microphone_index,
            settings.microphone.volume,
            settings.audio_tracks,
        ));
    }
    command.args(video_args);
    command
        .args([
            "-b:v",
            &format!("{}k", settings.bitrate),
            // Reordered frames would give each run's first segment a wrong length, which leaves a
            // gap of two frames when segments are joined.
            "-bf",
            "0",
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
        .arg(dir.join(index))
        .arg(dir.join("seg_%09d.ts"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(crate::platform::encoder_messages());
    let child = command
        .spawn()
        .map_err(|error| crate::platform::media_spawn_error("ffmpeg", error))?;
    // A 4K picture takes 500 turns through a pipe of the usual 64 KiB. This is as large as the
    // system allows by default. If it refuses, the pipe stays as it is.
    #[cfg(target_os = "linux")]
    if let Some(stdin) = &child.stdin {
        use std::os::fd::AsRawFd;
        unsafe { libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, 1024 * 1024) };
    }
    Ok(child)
}

/// FFmpeg takes four channels for a centre and one rear speaker. Windows means two rear ones, which
/// would otherwise end up in the middle of the clip.
fn channel_args(channels: u16) -> [String; 2] {
    match channels {
        4 => ["-ch_layout".into(), "quad".into()],
        _ => ["-ac".into(), channels.to_string()],
    }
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
        // No apad or -shortest: together they make FFmpeg stop reading live audio. The timeline
        // writer already sends continuous samples, padded with silence.
        source.push_str(",aresample=async=1000:first_pts=0");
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
                "{}amix=inputs={}:duration=longest:normalize=0,alimiter=limit=0.95:level=0:latency=1[mixed]",
                mixed_labels.concat(),
                mixed_labels.len()
            ));
            maps.push("[mixed]".into());
        }
    }
    if mode != AudioTrackMode::Mixed {
        maps.extend(track_labels.iter().map(|(label, _)| format!("[{label}]")));
    }
    let output_titles = audio_output_titles(
        &track_labels
            .iter()
            .map(|(_, title)| *title)
            .collect::<Vec<_>>(),
        mode,
    );
    let mut args = vec![
        "-map".into(),
        "0:v:0".into(),
        "-filter_complex".into(),
        filters.join(";"),
    ];
    for (index, (map, title)) in maps.iter().zip(output_titles).enumerate() {
        args.extend(["-map".into(), map.clone()]);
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
        // Runs in one series are joined without re-encoding, whatever device each one used.
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
    ]);
    args
}

fn audio_output_titles(inputs: &[&'static str], mode: AudioTrackMode) -> Vec<&'static str> {
    let mut titles = Vec::new();
    if mode != AudioTrackMode::Separate && !inputs.is_empty() {
        titles.push("Mixed");
    }
    if mode != AudioTrackMode::Mixed {
        titles.extend_from_slice(inputs);
    }
    titles
}

fn segment_time_delta(fps: u32) -> String {
    format!("{:.6}", 0.5 / f64::from(fps))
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
    /// The last picture. FFmpeg may still read its memory through the pipe, so it is kept until
    /// the next one has pushed it out, or until FFmpeg is gone.
    #[cfg(unix)]
    lent: Option<Arc<Frame>>,
    /// The one before a picture that could not be written completely.
    #[cfg(unix)]
    failed: Option<Arc<Frame>>,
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
            #[cfg(unix)]
            lent: None,
            #[cfg(unix)]
            failed: None,
            #[cfg(windows)]
            input: Some(input),
        }
    }

    fn write(&mut self, frame: &Arc<Frame>, stop: &AtomicBool) -> io::Result<()> {
        #[cfg(unix)]
        {
            // Kept from its first byte on: a write that fails can leave a part of it in the pipe.
            let before = self.lent.replace(frame.clone());
            let result = write_frame(&mut self.child.0, frame, stop);
            if result.is_err() {
                self.failed = before;
            }
            result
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
    sender: mpsc::SyncSender<Arc<Frame>>,
    completion: mpsc::Receiver<io::Result<()>>,
    thread: JoinHandle<()>,
}

#[cfg(any(windows, all(unix, test)))]
impl FrameInput {
    fn new(mut stdin: std::process::ChildStdin) -> Self {
        let (sender, frames) = mpsc::sync_channel::<Arc<Frame>>(1);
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

    fn write(&self, child: &mut Child, frame: Arc<Frame>, stop: &AtomicBool) -> io::Result<()> {
        self.sender
            .try_send(frame)
            .map_err(|_| io::Error::other("FFmpeg input unavailable"))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stop_deadline = None;
        loop {
            if let Some(status) = child.try_wait()? {
                return Err(io::Error::other(format!(
                    "FFmpeg exited while recording: {status}"
                )));
            }
            match self.completion.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("FFmpeg input closed"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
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

/// Put as much of a picture into the encoder's pipe as fits.
#[cfg(unix)]
fn fill_pipe(fd: std::os::fd::RawFd, bytes: &[u8], lend: bool) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    if lend {
        let pages = libc::iovec {
            iov_base: bytes.as_ptr().cast_mut().cast(),
            iov_len: bytes.len(),
        };
        // The pipe gets the memory itself. Copying 4K at 60 FPS takes most of a core here, and
        // slows FFmpeg down as well.
        let lent = unsafe { libc::vmsplice(fd, &pages, 1, libc::SPLICE_F_NONBLOCK) };
        return usize::try_from(lent).map_err(|_| io::Error::last_os_error());
    }
    #[cfg(not(target_os = "linux"))]
    let _ = lend;
    let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
    usize::try_from(written).map_err(|_| io::Error::last_os_error())
}

/// Whether the memory of pictures this large can be lent to the pipe. The one before has to be out
/// of it once a picture is written, because then its memory is used again. Twice the pipe's size
/// leaves room for a reader that passes pages on instead of copying them, as `cat` does.
#[cfg(target_os = "linux")]
fn can_lend(fd: std::os::fd::RawFd, size: usize) -> bool {
    let holds = unsafe { libc::fcntl(fd, libc::F_GETPIPE_SZ) };
    usize::try_from(holds).is_ok_and(|holds| holds > 0 && size / 2 >= holds)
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
    #[cfg(target_os = "linux")]
    let lend = can_lend(fd, bytes.len());
    #[cfg(not(target_os = "linux"))]
    let lend = false;
    let mut remaining = bytes;
    let mut progress = Instant::now();
    let mut stop_deadline = None;
    while !remaining.is_empty() {
        let now = Instant::now();
        if stop.load(Ordering::Relaxed) {
            if remaining.len() == bytes.len() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "recording stopped",
                ));
            }
            if now >= *stop_deadline.get_or_insert(now + Duration::from_millis(500)) {
                let _ = process.kill();
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "recording stopped during an FFmpeg write",
                ));
            }
        }
        let progress_deadline = progress + Duration::from_secs(5);
        if now >= progress_deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "FFmpeg stopped accepting frames",
            ));
        }
        match fill_pipe(fd, remaining, lend) {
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
                let deadline =
                    stop_deadline.map_or(progress_deadline, |stop| stop.min(progress_deadline));
                let timeout = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 5) as libc::c_int;
                let mut pipe = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                if unsafe { libc::poll(&mut pipe, 1, timeout) } < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error);
                }
                if pipe.revents & libc::POLLNVAL != 0 {
                    return Err(io::Error::from_raw_os_error(libc::EBADF));
                }
                if pipe.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                    return Err(io::Error::from_raw_os_error(libc::EPIPE));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_recording_frame(
    process: &mut RecordingProcess,
    frame: &Arc<Frame>,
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
                "FFmpeg stopped accepting frames: {error}. Turn instant replay off and on again{}",
                if audio {
                    ", or try disabling audio"
                } else {
                    ""
                }
            ),
        )
    })
}

fn segment_index(series: u32, run: u32) -> String {
    format!("segments-{series:06}-{run:06}.csv")
}

/// Index files as (series, path), in recording order.
fn segment_indexes(dir: &Path) -> io::Result<Vec<(u32, PathBuf)>> {
    let mut indexes = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if let Some(series) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("segments-")?.strip_suffix(".csv"))
            .and_then(|name| name.split_once('-')?.0.parse().ok())
        {
            indexes.push((series, path));
        }
    }
    indexes.sort();
    Ok(indexes)
}

fn segment_number(name: &str) -> Option<u32> {
    name.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok()
}

/// The number after the newest one. It does not wait for a save that is listing segments.
fn next_segment(dir: &Path) -> io::Result<u32> {
    let mut latest = None;
    for entry in fs::read_dir(dir)? {
        latest = latest.max(entry?.file_name().to_str().and_then(segment_number));
    }
    let mut known = Known::new();
    learn(dir, &mut known)?;
    for (name, _) in known.values().flatten() {
        latest = latest.max(segment_number(name));
    }
    latest.map_or(Ok(0), |number| {
        number.checked_add(1).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Replay segment numbering exhausted",
            )
        })
    })
}

/// Remove segments that a stopped encoder never finished. Nothing goes while an index is damaged,
/// because it may be about a segment that is fine.
fn remove_unlisted_segments(dir: &Path, known: &mut Known, before: u32) -> io::Result<()> {
    if !learn(dir, known)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "A segment index was cut short",
        ));
    }
    let listed: std::collections::HashSet<_> = known
        .values()
        .flatten()
        .map(|(name, _)| dir.join(name))
        .collect();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let number = path
            .file_name()
            .and_then(|name| segment_number(name.to_str()?));
        if number.is_some_and(|number| number < before)
            && !listed.contains(&path)
            && let Err(error) = fs::remove_file(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            // Windows can hold a crashed encoder's file for a moment. Housekeeping retries.
            return Err(error);
        }
    }
    Ok(())
}

/// The finished segments of each index: name and seconds.
type Known = std::collections::BTreeMap<PathBuf, Vec<(String, f64)>>;

/// Read what is new in the indexes. FFmpeg writes one anew for each segment, and on a full disk
/// that leaves an empty one or a part of it, although the segments are all there. So what it said
/// before stays known. Returns whether every index is whole.
fn learn(dir: &Path, known: &mut Known) -> io::Result<bool> {
    let indexes = segment_indexes(dir)?;
    known.retain(|index, _| indexes.iter().any(|(_, path)| path == index));
    let mut whole = true;
    for (_, index) in indexes {
        let (rows, complete) = index_rows(&index)?;
        let newest =
            |rows: &[(String, f64)]| rows.last().and_then(|(name, _)| segment_number(name));
        let before = known.entry(index).or_default();
        let current = newest(&rows) >= newest(before);
        whole &= complete && current;
        if current {
            *before = rows;
        }
    }
    Ok(whole)
}

/// The newest `count` finished segments of the newest series that has any.
fn completed_segments(
    dir: &Path,
    known: &mut Known,
    count: usize,
) -> io::Result<(u32, Vec<(PathBuf, f64)>)> {
    learn(dir, known)?;
    let indexes = segment_indexes(dir)?;
    for group in indexes.chunk_by(|a, b| a.0 == b.0).rev() {
        let mut files = Vec::new();
        for (_, index) in group {
            files.extend(existing_segments(
                dir,
                known.get(index).into_iter().flatten(),
            )?);
        }
        if !files.is_empty() {
            files.drain(..files.len().saturating_sub(count));
            return Ok((group[0].0, files));
        }
    }
    Ok((0, Vec::new()))
}

/// Every listed segment with its series and run, including files that were already pruned.
fn all_segments(dir: &Path, known: &mut Known) -> io::Result<Vec<(u32, PathBuf, String, f64)>> {
    learn(dir, known)?;
    let mut segments = Vec::new();
    for (series, index) in segment_indexes(dir)? {
        for (name, duration) in known.get(&index).into_iter().flatten() {
            segments.push((series, index.clone(), name.clone(), *duration));
        }
    }
    Ok(segments)
}

fn is_segment_name(name: &str) -> bool {
    name.strip_prefix("seg_")
        .and_then(|name| name.strip_suffix(".ts"))
        .is_some_and(|number| number.len() >= 9 && number.bytes().all(|c| c.is_ascii_digit()))
}

/// The complete rows of an index, and whether it ends with one.
fn index_rows(index: &Path) -> io::Result<(Vec<(String, f64)>, bool)> {
    let csv = match fs::read_to_string(index) {
        Ok(csv) => csv,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    // FFmpeg lists each segment after closing it. Ignore an in-progress CSV line.
    for line in csv
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
    {
        let invalid = || {
            let entry = line.trim_end();
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid FFmpeg segment index: {entry}"),
            )
        };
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
            || duration < 0.0
            || fields.next().is_some()
            || !is_segment_name(name)
        {
            return Err(invalid());
        }
        // FFmpeg lists an empty segment if it ends before its first picture.
        if duration == 0.0 {
            continue;
        }
        files.push((name.to_owned(), duration));
    }
    Ok((files, csv.is_empty() || csv.ends_with('\n')))
}

fn existing_segments<'a>(
    dir: &Path,
    rows: impl Iterator<Item = &'a (String, f64)>,
) -> io::Result<Vec<(PathBuf, f64)>> {
    let mut files = Vec::new();
    for (name, duration) in rows {
        let file = dir.join(name);
        match fs::metadata(&file) {
            Ok(metadata) if metadata.len() > 0 => files.push((file, *duration)),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Empty FFmpeg segment: {name}"),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue, // Pruned from the start of the ring.
            Err(e) => return Err(e),
        }
    }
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
        // A file that cannot go yet still counts towards the limit below.
        if fs::remove_file(path).is_ok() {
            bytes = bytes.saturating_sub(*size);
        }
    }
    if bytes > byte_limit {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "Active recording segment exceeded the replay buffer storage limit",
        ));
    }
    Ok(bytes)
}

/// Repeats of the previous frame needed before a frame captured at `slot`, or `None` to hold it.
/// The window is wider than one slot so capture jitter around a boundary cannot cause judder.
fn repeats_before(slot: f64, written: u64) -> Option<u64> {
    let ahead = slot - written as f64;
    (ahead >= -0.5).then(|| (ahead - 1.0).ceil().max(0.0) as u64)
}

/// Audio sources for one encoder run.
struct AudioInputs {
    #[cfg(target_os = "linux")]
    applications: Option<(
        app_capture::Capture,
        mpsc::Receiver<app_capture::SourceStatus>,
    )>,
    desktop: Option<AudioInput>,
    microphone: Option<AudioInput>,
}

impl AudioInputs {
    /// Open the configured sources. A source that fails is reported and left out.
    fn open(dir: &Path, settings: &Settings, shared: &Shared) -> Self {
        let warn = |message: String| *shared.warning.lock().unwrap() = Some(message);
        #[cfg(target_os = "linux")]
        let mut applications = None;
        let desktop = settings.audio.then(|| {
            #[cfg(target_os = "linux")]
            if settings.linux_audio_mode == LinuxAudioMode::SelectedApplications {
                let (capture, chunks, status) =
                    app_capture::Capture::start(settings.selected_audio_applications.clone())?;
                let input = AudioInput::from_app_chunks(dir, chunks, shared.sound.clone())?;
                applications = Some((capture, status));
                return Ok(input);
            }
            #[cfg(unix)]
            return AudioInput::open(
                &settings.audio_source,
                dir,
                MicrophoneMute::new(false),
                shared.sound.clone(),
            );
            #[cfg(windows)]
            return AudioInput::open(&settings.audio_source, false, None, shared.sound.clone());
        });
        let desktop = desktop.and_then(|input: io::Result<AudioInput>| {
            input
                .map_err(|error| warn(format!("Recording without desktop audio: {error}")))
                .ok()
        });
        let microphone = settings.microphone.enabled.then(|| {
            #[cfg(unix)]
            return AudioInput::open(
                &settings.microphone.source,
                dir,
                shared.microphone_mute.clone(),
                shared.sound.clone(),
            );
            #[cfg(windows)]
            return AudioInput::open(
                &settings.microphone.source,
                true,
                Some(shared.microphone_mute.clone()),
                shared.sound.clone(),
            );
        });
        let microphone = microphone.and_then(|input| {
            input
                .map_err(|error| warn(format!("Recording without microphone: {error}")))
                .ok()
        });
        shared.microphone_mute.set_available(microphone.is_some());
        #[cfg(windows)]
        let _ = dir;
        Self {
            #[cfg(target_os = "linux")]
            applications,
            desktop,
            microphone,
        }
    }

    fn titles(&self, mode: AudioTrackMode) -> Vec<String> {
        let inputs = [
            self.desktop.as_ref().map(|_| "Desktop audio"),
            self.microphone.as_ref().map(|_| "Microphone"),
        ];
        audio_output_titles(&inputs.into_iter().flatten().collect::<Vec<_>>(), mode)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn describe(&self, settings: &Settings) -> String {
        let desktop = self.desktop.as_ref().map(|input| {
            #[cfg(target_os = "linux")]
            if self.applications.is_some() {
                let selected = &settings.selected_audio_applications;
                return format!(
                    "Desktop · Selected applications ({})",
                    if selected.is_empty() {
                        "none".into()
                    } else {
                        selected.join(", ")
                    }
                );
            }
            // Surround and headphone effects show in the number of channels.
            #[cfg(not(target_os = "linux"))]
            {
                let _ = settings;
                format!(
                    "Desktop · {} ({} channels, {} Hz)",
                    input.name, input.channels, input.rate
                )
            }
            #[cfg(target_os = "linux")]
            format!("Desktop · {}", input.name)
        });
        let microphone = self
            .microphone
            .as_ref()
            .map(|input| format!("Microphone · {}", input.name));
        let names = desktop.into_iter().chain(microphone).collect::<Vec<_>>();
        if names.is_empty() {
            "Off".into()
        } else {
            names.join(" + ")
        }
    }

    fn start(&mut self, began: Instant) {
        for input in [&mut self.desktop, &mut self.microphone]
            .into_iter()
            .flatten()
        {
            input.start(began);
        }
    }

    /// Report source changes. Returns why the inputs must be reopened, if they must.
    fn poll(&mut self, shared: &Shared) -> Option<End> {
        for (input, name) in [
            (&self.desktop, "Desktop audio"),
            (&self.microphone, "Microphone"),
        ] {
            if let Some(error) = input.as_ref().and_then(AudioInput::error) {
                *shared.warning.lock().unwrap() = Some(format!(
                    "{name} stopped: {error}. Recording continues with silence until it returns."
                ));
            }
        }
        if let Some(input) = &self.microphone {
            shared.microphone_mute.set_available(input.connected());
        }
        #[cfg(target_os = "linux")]
        if let Some((_, statuses)) = &self.applications {
            for status in statuses.try_iter() {
                let mut current = shared.warning.lock().unwrap();
                if let Some(message) = status.warning {
                    *current = Some(message);
                } else if current.as_deref().is_some_and(|message| {
                    message.starts_with("Selected application")
                        || message.starts_with("PipeWire application discovery is stale")
                }) {
                    *current = None;
                }
            }
        }
        #[cfg(windows)]
        for input in [&self.desktop, &self.microphone].into_iter().flatten() {
            if let Some(failure) = input.failure() {
                return Some(End::Interrupted(failure));
            }
            if input.needs_reopening() {
                return Some(End::SoundChanged("another sound device is used now".into()));
            }
        }
        None
    }
}

/// Recorder state shared with the capture thread and the interface.
#[derive(Clone)]
struct Shared {
    fps: u32,
    /// Held while segments are listed, copied or deleted.
    gate: Arc<Mutex<Known>>,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    /// Set once the last encoder has exited and its segments are final.
    done: Arc<AtomicBool>,
    /// All lower segment numbers belong to runs whose encoder has exited.
    run_start: Arc<AtomicU32>,
    warning: Arc<Mutex<Option<String>>>,
    queued: Arc<FrameGate>,
    report: Arc<Mutex<BufferReport>>,
    microphone_mute: Arc<MicrophoneMute>,
    sound: Arc<SoundHealth>,
    byte_limit: u64,
}

impl Shared {
    /// Whether the finished segments in `dir` reach `moment`.
    fn covers(&self, dir: &Path, moment: Instant) -> bool {
        let timeline = self.report.lock().unwrap().timeline.clone();
        let Some((index, origin)) = timeline else {
            return false;
        };
        // The moment fell between two runs, so what is finished now is the closest footage.
        if origin > moment {
            return true;
        }
        // FFmpeg's index can end up to two frames after the segment's last picture.
        let moment = moment + Duration::from_secs_f64(3.0 / f64::from(self.fps));
        fs::read_to_string(dir.join(index))
            .ok()
            .and_then(|csv| csv.lines().last()?.rsplit(',').next()?.parse::<f64>().ok())
            .is_some_and(|end| {
                Duration::try_from_secs_f64(end).is_ok_and(|end| origin + end >= moment)
            })
    }
}

/// Where footage that was turned off continues.
struct Resumed {
    series: u32,
    run: u32,
    plan: Option<Plan>,
    format: Option<Format>,
    titles: Option<Vec<String>>,
}

/// A stopped replay's files on their way to the recorder that continues them. They are deleted
/// if none does.
pub struct Buffer {
    dir: PathBuf,
    settings: Settings,
    report: BufferReport,
    gate: Arc<Mutex<Known>>,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if !self.dir.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// Video state that outlives one encoder run.
#[derive(Default)]
struct Video {
    format: Option<Format>,
    last_frame: Option<Arc<Frame>>,
    /// Origin and slot count of the previous run, for counting slots lost in a restart.
    previous: Option<(Instant, u64)>,
}

enum End {
    Stopped,
    FormatChanged,
    /// The encoder may be healthy, but its timeline cannot continue.
    Interrupted(String),
    /// Sound goes on with other settings. This is no fault of the encoder, however often it is.
    // Linux converts every source to one format, so only Windows needs this.
    #[cfg_attr(unix, allow(dead_code))]
    SoundChanged(String),
    EncoderFailed(io::Error),
}

const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS: usize = 3;

/// Encode captured frames into replay segments, restarting the encoder when it cannot continue.
/// Segments with equal format and tracks share a series and can be joined in one clip.
fn writer(
    receiver: mpsc::Receiver<FrameMessage>,
    dir: PathBuf,
    settings: Settings,
    shared: &Shared,
    resumed: Option<Resumed>,
    detect: crate::encoder::session::Detect,
) -> io::Result<()> {
    let size = settings.width.zip(settings.height);
    let mut encoder = crate::encoder::session::Selection::start(&settings.encoder, detect)?;
    let mut announce_fallback = encoder.fallback.is_some();
    // Who chooses the processor gets the full size. Automatic must not hand it more than it can do.
    let fit = settings.encoder != "Software";
    let mut previous: Option<Plan> = None;
    let mut video = Video::default();
    let mut restarts = std::collections::VecDeque::new();
    let mut series = 0;
    let mut first_run = 0;
    let mut titles: Option<Vec<String>> = None;
    if let Some(resumed) = resumed {
        // The same steps as after an encoder failure: a new run that continues the old files.
        series = resumed.series;
        first_run = resumed.run;
        video.format = resumed.format;
        titles = resumed.titles;
        previous = resumed.plan;
    }
    if video.format.is_none() {
        let Some(format) = first_format(&receiver, shared)? else {
            return Ok(());
        };
        video.format = Some(format);
    }
    for run in first_run.. {
        let inputs = AudioInputs::open(&dir, &settings, shared);
        let current = inputs.titles(settings.audio_tracks);
        let picture = size.or(video.format.map(|format| (format.width, format.height)));
        let plan = Plan::new(
            &encoder.args,
            picture.unwrap_or_default(),
            fit,
            &settings.codec,
        );
        if settings.codec == "HEVC" && plan.codec != Codec::Hevc {
            let mut warning = shared.warning.lock().unwrap();
            warning.get_or_insert_with(|| {
                format!(
                    "{} cannot record in HEVC here, so H.264 is used",
                    encoder.name
                )
            });
        }
        // Pieces of two codecs, sizes or sets of tracks cannot be joined.
        if titles.as_ref().is_some_and(|previous| *previous != current)
            || previous
                .as_ref()
                .is_some_and(|previous| !previous.joins(&plan))
        {
            series += 1;
        }
        let mut description = describe_encoder(&encoder.name, &plan, picture);
        if let Some(reason) = &encoder.fallback {
            description.push_str(&format!(
                " ({}×{}, {} FPS, target {} kbit/s; fallback: {reason})",
                plan.width, plan.height, settings.fps, settings.bitrate
            ));
            if std::mem::take(&mut announce_fallback) {
                // Warn once; Diagnostics retains the reason even after the toast is dismissed.
                let mut warning = shared.warning.lock().unwrap();
                let mut switched = format!("Switching to {description}");
                if let Some(other) = warning.take() {
                    switched.push_str(&format!(". {other}"));
                }
                *warning = Some(switched);
            }
        }
        {
            let mut report = shared.report.lock().unwrap();
            report.encoder = description;
            report.plan = Some(plan.clone());
            report.series = series;
            report.audio = inputs.describe(&settings);
            report.audio_tracks.insert(series, current.clone());
        }
        titles = Some(current);
        let end = record(
            &receiver,
            &dir,
            &settings,
            &plan.args,
            &segment_index(series, run),
            inputs,
            &mut video,
            shared,
        )?;
        previous = Some(plan);
        let reason = match end {
            End::Stopped => return Ok(()),
            End::FormatChanged => {
                series += 1;
                // Counted already, whatever the next run looks like.
                (previous, titles) = (None, None);
                *shared.warning.lock().unwrap() =
                    Some("Capture size changed; new replays start from here.".into());
                settle(&receiver, &mut video, shared)?;
                None
            }
            End::SoundChanged(reason) => {
                eprintln!("Lith: restarting encoder: {reason}");
                *shared.warning.lock().unwrap() =
                    Some(format!("Recording resumed after an interruption: {reason}"));
                None
            }
            End::Interrupted(reason) => Some(reason),
            End::EncoderFailed(error) => {
                let why = if video.previous.is_none_or(|(_, written)| written == 0) {
                    "FFmpeg failed before accepting frames"
                } else if error.kind() == io::ErrorKind::TimedOut {
                    "FFmpeg stopped accepting frames (timeout)"
                } else {
                    "FFmpeg stopped accepting frames"
                };
                announce_fallback = encoder.after_failure(why, detect)?;
                Some(error.to_string())
            }
        };
        if let Some(reason) = reason {
            let now = Instant::now();
            restarts.push_back(now);
            while restarts
                .front()
                .is_some_and(|at| now.duration_since(*at) > RESTART_WINDOW)
            {
                restarts.pop_front();
            }
            if restarts.len() > MAX_RESTARTS {
                return Err(io::Error::other(format!(
                    "{reason}. The encoder kept failing; lower the resolution or FPS, or choose another encoder"
                )));
            }
            eprintln!("Lith: restarting encoder: {reason}");
            // The new software plan will say exactly which codec and size it will record.
            if !announce_fallback {
                *shared.warning.lock().unwrap() = Some(format!(
                    "Recording resumed with {} after an interruption: {reason}",
                    encoder.name
                ));
            }
        }
    }
    unreachable!("the run counter is unbounded")
}

/// Wait for the capture to say what it delivers. None if it ends before that.
fn first_format(
    receiver: &mpsc::Receiver<FrameMessage>,
    shared: &Shared,
) -> io::Result<Option<Format>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !shared.stop.load(Ordering::Relaxed) {
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(FrameMessage::Format(format)) => {
                note_format(format, shared)?;
                return Ok(Some(format));
            }
            Ok(FrameMessage::Frame(..)) => shared.queued.release(),
            Ok(FrameMessage::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "No valid capture frame received within ten seconds",
                ));
            }
        }
    }
    Ok(None)
}

/// Wait until the picture keeps its size. A window that is dragged larger changes it with every
/// picture, and each size needs an encoder of its own.
fn settle(
    receiver: &mpsc::Receiver<FrameMessage>,
    video: &mut Video,
    shared: &Shared,
) -> io::Result<()> {
    let mut until = Instant::now() + SETTLE;
    while !shared.stop.load(Ordering::Relaxed) {
        match receiver.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(FrameMessage::Format(next)) => {
                note_format(next, shared)?;
                video.format = Some(next);
                video.last_frame = None;
                until = Instant::now() + SETTLE;
            }
            Ok(FrameMessage::Frame(_, frame)) => {
                shared.queued.release();
                video.last_frame = Some(Arc::new(frame));
            }
            // The encoder loop notices the end by itself.
            Ok(FrameMessage::Stop) | Err(_) => break,
        }
    }
    Ok(())
}

fn note_format(format: Format, shared: &Shared) -> io::Result<()> {
    if format.width < 2 || format.height < 2 || format.width > 7680 || format.height > 4320 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid capture size",
        ));
    }
    let mut report = shared.report.lock().unwrap();
    report.source = format!("{}×{} {}", format.width, format.height, format.pixel);
    if shared.queued.halved() {
        report.source += ", half the size of the screen";
    }
    report.format = Some(format);
    Ok(())
}

/// The encoder as Diagnostics shows it, with anything that is not as usual.
fn describe_encoder(name: &str, plan: &Plan, picture: Option<(u32, u32)>) -> String {
    let mut words = name.to_owned();
    words += match plan.codec {
        Codec::H264 => ", H.264",
        Codec::Hevc => ", HEVC",
    };
    if picture.is_some_and(|(width, height)| width > plan.width + 1 || height > plan.height + 1) {
        words += &format!(", fitted to {}×{}", plan.width, plan.height);
    }
    words
}

/// Run one encoder until recording stops or its timeline cannot continue.
#[allow(clippy::too_many_arguments)]
fn record(
    receiver: &mpsc::Receiver<FrameMessage>,
    dir: &Path,
    settings: &Settings,
    args: &[String],
    index: &str,
    mut inputs: AudioInputs,
    video: &mut Video,
    shared: &Shared,
) -> io::Result<End> {
    let stop = &shared.stop;
    let has_audio = inputs.desktop.is_some() || inputs.microphone.is_some();
    let segment_start = next_segment(dir)?.max(shared.run_start.load(Ordering::Relaxed));
    shared.run_start.store(segment_start, Ordering::Release);
    let spawn = |format, inputs: &AudioInputs| {
        spawn_encoder(
            dir,
            format,
            settings,
            args,
            index,
            segment_start,
            inputs.desktop.as_ref(),
            inputs.microphone.as_ref(),
        )
        .map(RecordingProcess::new)
    };
    let mut child = None;
    let mut start: Option<Instant> = None;
    let mut encoder_ready = Instant::now();
    if let Some(format) = video.format {
        let process = spawn(format, &inputs)?;
        encoder_ready = Instant::now();
        #[cfg(test)]
        {
            shared.report.lock().unwrap().encoder_pid = Some(process.child.0.id());
        }
        child = Some(process);
        // A static screen may send no further frames, so resume from the last one.
        if video.last_frame.is_some() {
            start = Some(encoder_ready);
        }
    }
    let mut written = 0u64;
    let mut last_report = Instant::now();
    let first_frame_deadline = Instant::now() + Duration::from_secs(10);
    let fps = f64::from(settings.fps);
    let end = loop {
        if stop.load(Ordering::Relaxed) {
            break End::Stopped;
        }
        if let Some(end) = inputs.poll(shared) {
            break end;
        }
        // Slots to fill with the previous frame, then the new frame if there is one.
        let (repeats, frame) = match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(FrameMessage::Format(next)) => {
                if video.format == Some(next) {
                    continue;
                }
                note_format(next, shared)?;
                let changed = video.format.replace(next).is_some();
                video.last_frame = None;
                if changed {
                    break End::FormatChanged;
                }
                let process = spawn(next, &inputs)?;
                encoder_ready = Instant::now();
                #[cfg(test)]
                {
                    shared.report.lock().unwrap().encoder_pid = Some(process.child.0.id());
                }
                child = Some(process);
                continue;
            }
            Ok(FrameMessage::Frame(time, frame)) => {
                shared.queued.release();
                if child.is_none() {
                    continue;
                }
                let began = *start.get_or_insert_with(|| time.max(encoder_ready));
                let slot = time.saturating_duration_since(began).as_secs_f64() * fps;
                let frame = Arc::new(frame);
                let Some(repeats) = repeats_before(slot, written) else {
                    // The CFR clock already filled this slot. Keep fresh pixels for the next one.
                    video.last_frame = Some(frame);
                    continue;
                };
                (repeats, Some(frame))
            }
            Ok(FrameMessage::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                break End::Stopped;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => match start {
                Some(began) => {
                    let target = (began.elapsed().as_secs_f64() * fps).floor() as u64;
                    ((target + 1).saturating_sub(written), None)
                }
                None => {
                    if let Some(process) = child.as_mut()
                        && let Some(status) = process.child.0.try_wait()?
                    {
                        break End::EncoderFailed(io::Error::other(format!(
                            "FFmpeg exited before the first frame: {status}"
                        )));
                    }
                    if Instant::now() >= first_frame_deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "No valid capture frame received within ten seconds",
                        ));
                    }
                    (0, None)
                }
            },
        };
        if let (Some(process), Some(began)) = (child.as_mut(), start) {
            if let Some((origin, slots)) = video.previous.take() {
                let elapsed = (began.saturating_duration_since(origin).as_secs_f64() * fps) as u64;
                shared.report.lock().unwrap().skipped += elapsed.saturating_sub(slots);
            }
            inputs.start(began);
            if written == 0 {
                shared.report.lock().unwrap().timeline = Some((index.to_owned(), began));
            }
            if repeats > u64::from(settings.fps) * MAX_BACKLOG_SECONDS {
                video.last_frame = frame.or(video.last_frame.take());
                break End::Interrupted("The encoder fell more than two seconds behind".into());
            }
            let previous = video.last_frame.clone();
            let slots = previous
                .iter()
                .cycle()
                .take(repeats as usize)
                .chain(frame.iter());
            let mut result = Ok(());
            for pixels in slots {
                result = write_recording_frame(process, pixels, stop, has_audio);
                if result.is_err() {
                    break;
                }
                written += 1;
            }
            if frame.is_some() {
                video.last_frame = frame;
            }
            match result {
                Err(_) if stop.load(Ordering::Relaxed) => break End::Stopped,
                Err(error) => break End::EncoderFailed(error),
                Ok(()) => {}
            }
            if written > 0 && !shared.active.swap(true, Ordering::Relaxed) {
                // Frames ignored while the first encoder warmed up are not lost recording.
                shared.report.lock().unwrap().ignored = shared.queued.dropped();
            }
        }
        // Files are looked after elsewhere: waiting for a disk or for a save here would hold up
        // the picture, and FFmpeg then stops taking sound as well.
        if last_report.elapsed() >= Duration::from_millis(250) {
            let mut report = shared.report.lock().unwrap();
            report.written += written - report.run_written;
            report.run_written = written;
            last_report = Instant::now();
        }
    };
    {
        let mut report = shared.report.lock().unwrap();
        report.written += written - report.run_written;
        report.run_written = 0;
    }
    video.previous = start.map(|began| (began, written));
    let length = Duration::from_secs_f64(written as f64 / fps);
    match (&end, child) {
        // Dropping the process kills it; its unfinished segment is not in the index.
        (End::EncoderFailed(_), _) | (_, None) => {}
        (End::Stopped, Some(process)) => {
            shared.active.store(false, Ordering::Relaxed);
            finish_encoder(process, inputs, length)?;
        }
        (_, Some(process)) => {
            let _ = finish_encoder(process, inputs, length);
        }
    }
    Ok(end)
}

/// Less than a few seconds of footage need.
const NEARLY_FULL: u64 = 16 * 1024 * 1024;

/// Delete old footage and say what is ready, on a thread that recording never waits for.
fn keep_house(dir: &Path, segment_count: usize, shared: &Shared) -> io::Result<()> {
    let mut failures = 0;
    let mut cleaned_before = 0;
    let mut told = false;
    loop {
        // Often enough that finished footage shows up soon after FFmpeg lists it.
        std::thread::sleep(Duration::from_millis(250));
        let mut known = shared.gate.lock().unwrap();
        let done = shared.done.load(Ordering::Acquire);
        let before = if done {
            u32::MAX
        } else {
            shared.run_start.load(Ordering::Acquire)
        };
        // FFmpeg only fails now and then on a full disk, and nothing new arrives meanwhile.
        let full = crate::platform::free_space(dir).is_some_and(|free| free < NEARLY_FULL);
        if full && !std::mem::replace(&mut told, full) {
            *shared.warning.lock().unwrap() = Some(format!(
                "The disk with the replay buffer is full, so new footage may be missing. Free some space on {}",
                dir.parent().unwrap_or(dir).display()
            ));
        }
        told &= full;
        if before > cleaned_before && remove_unlisted_segments(dir, &mut known, before).is_ok() {
            cleaned_before = before;
        }
        if done {
            return Ok(());
        }
        match prune_segments(dir, segment_count + 2, shared.byte_limit) {
            Ok(bytes) => {
                failures = 0;
                shared.report.lock().unwrap().bytes = bytes;
            }
            Err(error) if error.kind() == io::ErrorKind::StorageFull => return Err(error),
            // A file can be out of reach for a moment, for example while it is scanned.
            Err(error) => {
                failures += 1;
                if failures > 40 {
                    return Err(error);
                }
            }
        }
        // An index that cannot be read now is no reason to stop recording either.
        if let Ok((_, segments)) = completed_segments(dir, &mut known, segment_count) {
            let seconds = segments.iter().map(|(_, duration)| duration).sum();
            shared.report.lock().unwrap().available_seconds = seconds;
        }
    }
}

fn finish_encoder(
    mut process: RecordingProcess,
    mut inputs: AudioInputs,
    length: Duration,
) -> io::Result<()> {
    process.close_input();
    // Audio runs slightly behind video, so let it catch up to the last frame.
    for input in [&mut inputs.desktop, &mut inputs.microphone]
        .into_iter()
        .flatten()
    {
        input.finish(length);
    }
    // FFmpeg exits once every input has ended.
    drop(inputs);
    let began = Instant::now();
    loop {
        if let Some(status) = process.child.0.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("FFmpeg failed: {status}")))
            };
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

#[derive(Clone, Default)]
pub struct BufferReport {
    #[cfg(test)]
    encoder_pid: Option<u32>,
    pub encoder: String,
    pub audio: String,
    /// Track titles per segment series.
    audio_tracks: std::collections::BTreeMap<u32, Vec<String>>,
    pub microphone_mute: MicrophoneMuteStatus,
    pub bytes: u64,
    pub available_seconds: f64,
    /// Negotiated capture size and pixel format.
    pub source: String,
    format: Option<Format>,
    /// How the last encoder run was encoded, and its series. There may be no index for it yet.
    plan: Option<Plan>,
    series: u32,
    pub written: u64,
    run_written: u64,
    pub dropped: u64,
    ignored: u64,
    pub skipped: u64,
    /// Index file of the current encoder run and the time its first frame was captured.
    timeline: Option<(String, Instant)>,
    pub storage_free: Option<u64>,
    pub sound: SoundReport,
}

pub struct FfmpegRecorder {
    dir: PathBuf,
    settings: Settings,
    sender: mpsc::SyncSender<FrameMessage>,
    capture: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    keeper: Option<JoinHandle<()>>,
    pub error: Arc<Mutex<Option<String>>>,
    shared: Shared,
    /// Another recorder continues these files, so they are not deleted here.
    handed_over: bool,
}

impl FfmpegRecorder {
    #[cfg(unix)]
    pub fn start(
        fd: OwnedFd,
        node_id: u32,
        settings: Settings,
        buffer: Option<Buffer>,
    ) -> io::Result<Self> {
        Self::start_with(settings, buffer, move |sender, stop, error, fps, queued| {
            pipewire_capture::capture(fd, node_id, sender, stop, error, fps, queued)
        })
    }

    #[cfg(windows)]
    pub fn start(settings: Settings, buffer: Option<Buffer>) -> io::Result<Self> {
        use shared::capture::windows;
        let refused = settings
            .hide_border
            .then(|| windows::allow_borderless().err())
            .flatten();
        let border = !settings.hide_border || refused.is_some();
        let app = settings.app.clone();
        let warn = |shared: &Shared, reason: String| {
            *shared.warning.lock().unwrap() = Some(format!(
                "Recording with the yellow border, because {reason}"
            ));
        };
        // Windows can still refuse when the capture starts, on its own thread.
        let (hand_over, shared) = mpsc::sync_channel::<Shared>(1);
        let recorder = Self::start_with(settings, buffer, move |sender, stop, _, fps, queued| {
            let kept = |reason| {
                if let Ok(shared) = shared.recv() {
                    warn(&shared, reason);
                }
            };
            windows::capture(fps, app.as_deref(), border, kept, sender, queued, stop)
        })?;
        if let Some(reason) = refused {
            warn(&recorder.shared, reason);
        }
        let _ = hand_over.send(recorder.shared.clone());
        Ok(recorder)
    }

    fn start_with(
        settings: Settings,
        buffer: Option<Buffer>,
        capture: impl FnOnce(
            mpsc::SyncSender<FrameMessage>,
            Arc<AtomicBool>,
            Arc<Mutex<Option<String>>>,
            u32,
            Arc<FrameGate>,
        ) -> io::Result<()>
        + Send
        + 'static,
    ) -> io::Result<Self> {
        // Whoever has footage checks first: it would be lost if anything failed from here on.
        if let Some(buffer) = buffer {
            return Ok(Self::resume(settings, buffer, capture));
        }
        settings.validate()?;
        fs::create_dir_all(&settings.output)?;
        let dir = unique_buffer_dir(expected_bytes(&settings))?;
        Ok(Self::start_in(settings, dir, capture))
    }

    /// Continue the files of a stopped replay. Where nothing about the video changed, a clip can
    /// hold footage from before and after the pause.
    fn resume(
        settings: Settings,
        mut buffer: Buffer,
        capture: impl FnOnce(
            mpsc::SyncSender<FrameMessage>,
            Arc<AtomicBool>,
            Arc<Mutex<Option<String>>>,
            u32,
            Arc<FrameGate>,
        ) -> io::Result<()>
        + Send
        + 'static,
    ) -> Self {
        let dir = std::mem::take(&mut buffer.dir);
        let last = segment_indexes(&dir)
            .ok()
            .and_then(|indexes| indexes.last().cloned());
        let (series, run) = last.map_or((0, 0), |(series, path)| {
            let run = path
                .file_stem()
                .and_then(|name| name.to_str()?.rsplit('-').next()?.parse::<u32>().ok());
            (series, run.map_or(0, |run| run + 1))
        });
        let same = |settings: &Settings| {
            (
                settings.fps,
                settings.width,
                settings.height,
                settings.encoder.clone(),
                settings.codec.clone(),
                settings.app.clone(),
            )
        };
        let old = buffer.report.clone();
        // A run that ended before its first picture left no index, but its settings are known.
        let series = series.max(old.series);
        let resumed = if same(&settings) == same(&buffer.settings) {
            Resumed {
                series,
                run,
                plan: old.plan,
                format: old.format,
                titles: old.audio_tracks.get(&series).cloned(),
            }
        } else {
            Resumed {
                series: series + 1,
                run,
                plan: None,
                format: None,
                titles: None,
            }
        };
        let report = BufferReport {
            audio_tracks: old.audio_tracks,
            available_seconds: old.available_seconds,
            bytes: old.bytes,
            source: old.source,
            format: old.format,
            series: resumed.series,
            plan: resumed.plan.clone(),
            ..BufferReport::default()
        };
        let gate = buffer.gate.clone();
        Self::launch(
            settings,
            dir,
            capture,
            Some(resumed),
            report,
            gate,
            crate::encoder::detect,
        )
    }

    fn start_in(
        settings: Settings,
        dir: PathBuf,
        capture: impl FnOnce(
            mpsc::SyncSender<FrameMessage>,
            Arc<AtomicBool>,
            Arc<Mutex<Option<String>>>,
            u32,
            Arc<FrameGate>,
        ) -> io::Result<()>
        + Send
        + 'static,
    ) -> Self {
        let report = BufferReport::default();
        Self::launch(
            settings,
            dir,
            capture,
            None,
            report,
            Arc::default(),
            crate::encoder::detect,
        )
    }

    fn launch(
        settings: Settings,
        dir: PathBuf,
        capture: impl FnOnce(
            mpsc::SyncSender<FrameMessage>,
            Arc<AtomicBool>,
            Arc<Mutex<Option<String>>>,
            u32,
            Arc<FrameGate>,
        ) -> io::Result<()>
        + Send
        + 'static,
        resumed: Option<Resumed>,
        report: BufferReport,
        gate: Arc<Mutex<Known>>,
        detect: crate::encoder::session::Detect,
    ) -> Self {
        // Footage that is continued already uses some of what was free before.
        let free = crate::platform::free_space(&dir).map(|free| free + report.bytes);
        // Somebody who chooses the processor or a size gets that, however slow it is.
        let in_full =
            settings.encoder == "Software" || settings.width.is_some_and(|width| width > 4096);
        let shared = Shared {
            fps: settings.fps,
            gate,
            active: Arc::default(),
            stop: Arc::default(),
            done: Arc::default(),
            run_start: Arc::default(),
            warning: Arc::default(),
            queued: Arc::new(FrameGate::new(settings.fps).in_full(in_full)),
            report: Arc::new(Mutex::new(report)),
            microphone_mute: MicrophoneMute::new(settings.microphone.muted),
            sound: Arc::default(),
            // Leave room for a snapshot, which keeps pruned segments alive during an export.
            byte_limit: free.map_or(BUFFER_BYTES, |free| BUFFER_BYTES.min(free / 2)),
        };
        let error = Arc::new(Mutex::new(None));
        let (sender, receiver) = shared.queued.channel();
        let writer = {
            let dir = dir.clone();
            let settings = settings.clone();
            let error = error.clone();
            let shared = shared.clone();
            std::thread::spawn(move || {
                if let Err(e) = writer(receiver, dir, settings, &shared, resumed, detect) {
                    shared.microphone_mute.set_available(false);
                    if !shared.stop.load(Ordering::Relaxed) {
                        error.lock().unwrap().get_or_insert_with(|| e.to_string());
                    }
                    shared.active.store(false, Ordering::Relaxed);
                    shared.stop.store(true, Ordering::Relaxed);
                }
                shared.done.store(true, Ordering::Release);
            })
        };
        let keeper = {
            let (dir, shared, error) = (dir.clone(), shared.clone(), error.clone());
            let count = settings.duration.div_ceil(SEGMENT_SECONDS) as usize;
            std::thread::spawn(move || {
                if let Err(problem) = keep_house(&dir, count, &shared) {
                    if !shared.stop.load(Ordering::Relaxed) {
                        let mut error = error.lock().unwrap();
                        error.get_or_insert_with(|| problem.to_string());
                    }
                    shared.stop.store(true, Ordering::Relaxed);
                }
            })
        };
        let capture = {
            let sender = sender.clone();
            let stop = shared.stop.clone();
            let error = error.clone();
            let fps = settings.fps;
            let queued = shared.queued.clone();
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
            sender,
            capture: Some(capture),
            writer: Some(writer),
            keeper: Some(keeper),
            error,
            shared,
            handed_over: false,
        }
    }

    pub fn is_active(&self) -> bool {
        self.shared.active.load(Ordering::Relaxed)
    }

    pub fn take_warning(&self) -> Option<String> {
        self.shared.warning.lock().unwrap().take()
    }

    pub fn report(&self) -> BufferReport {
        let mut report = self.shared.report.lock().unwrap().clone();
        report.microphone_mute = self.shared.microphone_mute.status();
        report.dropped = if self.is_active() || report.ignored > 0 {
            self.shared.queued.dropped().saturating_sub(report.ignored)
        } else {
            0
        };
        report.storage_free = crate::platform::free_space(&self.dir);
        report.sound = self.shared.sound.report();
        report
    }

    pub fn request_microphone_mute(&self, muted: bool) -> Result<(), String> {
        if !self.settings.microphone.enabled {
            return Err("Microphone recording is disabled".into());
        }
        self.shared
            .microphone_mute
            .request(muted)
            .map_err(str::to_owned)
    }

    fn segment_count(&self) -> usize {
        self.settings.duration.div_ceil(SEGMENT_SECONDS) as usize
    }

    /// Whether finished segments already include everything shown at `moment`.
    fn covers(&self, moment: Instant) -> bool {
        self.shared.covers(&self.dir, moment)
    }

    /// Where clips go from now on, also those of footage that exists already.
    pub fn set_output(&mut self, settings: &Settings) {
        self.settings.output = settings.output.clone();
        self.settings.filename_prefix = settings.filename_prefix.clone();
    }

    /// Snapshot the replay once it includes `moment`, so a clip shows what prompted the save.
    pub fn snapshot_at(recorder: &Mutex<Self>, moment: Instant) -> io::Result<ClipSnapshot> {
        // One segment plus the encoder's own delay; save what exists if it takes longer.
        let deadline = moment + Duration::from_secs(5);
        loop {
            let recorder = recorder.lock().unwrap();
            if !recorder.is_active() || recorder.covers(moment) || Instant::now() >= deadline {
                return recorder.snapshot();
            }
            drop(recorder);
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn snapshot(&self) -> io::Result<ClipSnapshot> {
        let mut known = self.shared.gate.lock().unwrap();
        let (series, mut files) = completed_segments(&self.dir, &mut known, self.segment_count())?;
        // Housekeeping may not have removed the oldest ones yet.
        let mut bytes = 0u64;
        let mut sizes = Vec::new();
        for (file, _) in &files {
            sizes.push(fs::metadata(file)?.len());
            bytes += sizes[sizes.len() - 1];
        }
        let mut surplus = 0;
        while bytes > BUFFER_BYTES && surplus + 1 < files.len() {
            bytes -= sizes[surplus];
            surplus += 1;
        }
        files.drain(..surplus);
        if files.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "nothing has been recorded yet, try again in a few seconds",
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
            audio_tracks: self
                .shared
                .report
                .lock()
                .unwrap()
                .audio_tracks
                .get(&series)
                .cloned()
                .unwrap_or_default(),
            copies: Vec::new(),
        };
        for (index, (file, _)) in files.iter().enumerate() {
            let destination = snapshot.dir.join(format!("{index:09}.ts"));
            if let Some(input) = crate::platform::snapshot_file(file, &destination)? {
                snapshot.copies.push((input, destination));
            }
        }
        Ok(snapshot)
    }

    /// Keep everything from now on as a clip, independent of the replay length.
    pub fn start_recording(&self) -> io::Result<session::Recording> {
        session::Recording::start(
            self.dir.clone(),
            self.settings.output.clone(),
            self.settings.filename_prefix.clone(),
            self.shared.clone(),
        )
    }

    pub fn halt(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.microphone_mute.set_available(false);
        let _ = self.sender.try_send(FrameMessage::Stop);
        if let Some(thread) = self.capture.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.writer.take() {
            let _ = thread.join();
            if let Some(thread) = self.keeper.take() {
                let _ = thread.join();
            }
            // It stays for a while with its footage, but takes no more pictures.
            self.shared.queued.free_spares();
            let mut known = self.shared.gate.lock().unwrap();
            if let Ok((_, segments)) =
                completed_segments(&self.dir, &mut known, self.segment_count())
            {
                self.shared.report.lock().unwrap().available_seconds =
                    segments.iter().map(|(_, duration)| duration).sum();
            }
        }
    }

    pub fn stop(&mut self) {
        self.halt();
        if !self.handed_over {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Hand the files of a halted replay to the recorder that continues them.
    pub fn hand_over(&mut self) -> Option<Buffer> {
        self.halt();
        if std::mem::replace(&mut self.handed_over, true) {
            return None;
        }
        Some(Buffer {
            dir: self.dir.clone(),
            settings: self.settings.clone(),
            report: self.shared.report.lock().unwrap().clone(),
            gate: self.shared.gate.clone(),
        })
    }

    /// Take the footage back from a recorder that was to continue it and is not needed after all.
    pub fn take_back(&mut self, mut buffer: Buffer) {
        self.dir = std::mem::take(&mut buffer.dir);
        *self.shared.report.lock().unwrap() = buffer.report.clone();
        self.handed_over = false;
    }

    /// Seconds of the replay that fit the storage at this quality.
    pub fn capacity(&self) -> u32 {
        let fits = self.shared.byte_limit / (u64::from(self.settings.bitrate) * 125).max(1);
        self.settings
            .duration
            .min(fits.min(u64::from(u32::MAX)) as u32)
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
    audio_tracks: Vec<String>,
    copies: Vec<(File, PathBuf)>,
}

impl ClipSnapshot {
    pub fn save(mut self) -> io::Result<PathBuf> {
        for (mut input, destination) in self.copies.drain(..) {
            io::copy(&mut input, &mut File::create_new(destination)?)?;
        }
        export_snapshot(
            &self.dir,
            &self.output,
            &self.prefix,
            &self.segments,
            &self.audio_tracks,
        )
    }
}

impl Drop for ClipSnapshot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const TS_PACKET: usize = 188;

fn run_export_tool(command: &mut tokio::process::Command, limit: Duration) -> io::Result<String> {
    let output = crate::platform::media_output(command, limit)?;
    // Concat can log an unreadable segment at error level and still exit successfully.
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(io::Error::other("FFmpeg clip export failed"));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

fn probe_duration(segment: &Path) -> Option<f64> {
    let mut command = crate::platform::background_tool("ffprobe");
    command
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(segment);
    let seconds = run_export_tool(&mut command, Duration::from_secs(10)).ok()?;
    seconds.trim().parse().ok().filter(|seconds| *seconds > 0.0)
}

/// Codec type and packet count per stream.
fn stream_packets(
    command: &mut tokio::process::Command,
    input: impl AsRef<std::ffi::OsStr>,
    limit: Duration,
) -> io::Result<Vec<(String, u64)>> {
    let output = run_export_tool(
        command
            .args([
                "-v",
                "error",
                "-count_packets",
                "-show_entries",
                "stream=codec_type,nb_read_packets",
                "-of",
                "flat",
            ])
            .arg(input),
        limit,
    )?;
    // Only top-level streams; ffprobe repeats them inside each MPEG-TS program.
    let values = |key: &str| {
        output
            .lines()
            .filter(|line| line.starts_with("streams.stream."))
            .filter_map(|line| line.split_once(key))
            .map(|(_, value)| value.trim_matches('"').to_owned())
            .collect::<Vec<_>>()
    };
    values(".codec_type=")
        .into_iter()
        .zip(values(".nb_read_packets="))
        .map(|(kind, count)| Ok((kind, count.parse().map_err(io::Error::other)?)))
        .collect()
}

fn export_snapshot(
    snapshot: &Path,
    output_dir: &Path,
    prefix: &str,
    durations: &[f64],
    audio_tracks: &[String],
) -> io::Result<PathBuf> {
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
    let segments = files
        .into_iter()
        .zip(durations.iter().copied())
        .collect::<Vec<_>>();
    export_segments(snapshot, &segments, output_dir, prefix, audio_tracks)
}

/// Export intermediates, removed on every way out.
struct Intermediates(Vec<PathBuf>);

impl Drop for Intermediates {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Join segments that sit directly in `snapshot` into one verified, newly named clip.
/// Whether a segment's table of streams names HEVC, which is stream type 0x24.
fn holds_hevc(segment: &Path) -> io::Result<bool> {
    let mut head = Vec::new();
    File::open(segment)?
        .take(TS_PACKET as u64 * 20)
        .read_to_end(&mut head)?;
    Ok(head.as_chunks::<TS_PACKET>().0.iter().any(|packet| {
        // The table begins right after the header and a zero, with number 2.
        packet[0] == 0x47
            && packet[1] & 0x40 != 0
            && packet[3] & 0x30 == 0x10
            && packet[4] == 0
            && packet[5] == 2
            && {
                let information = usize::from(packet[15] & 0x0f) << 8 | usize::from(packet[16]);
                packet.get(17 + information) == Some(&0x24)
            }
    }))
}

/// How long FFmpeg may take to join this many bytes. A slow external disk that is read and written
/// at once manages less than 10 MB/s, and a recording that times out would do so on every retry.
fn export_limit(bytes: u64) -> Duration {
    Duration::from_secs(60 + bytes / 5_000_000)
}

fn export_segments(
    snapshot: &Path,
    segments: &[(PathBuf, f64)],
    output_dir: &Path,
    prefix: &str,
    audio_tracks: &[String],
) -> io::Result<PathBuf> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    // New files only: a recovered folder may hold anything under a fixed name.
    let list_path = snapshot.join(format!("concat-{nonce}.txt"));
    let mut list = File::create_new(&list_path)?;
    let mut intermediates = Intermediates(vec![list_path.clone()]);
    let mut count = 0;
    let mut intact = true;
    let mut sources = Vec::new();
    let mut total = 0;
    let hevc = segments
        .first()
        .is_some_and(|(file, _)| holds_hevc(file).unwrap_or(false));
    for (file, duration) in segments {
        let mut name = file.file_name().unwrap().to_string_lossy().into_owned();
        sources.push(name.clone());
        let size = fs::metadata(file)?.len();
        total += size;
        let mut valid = size > 0 && size.is_multiple_of(TS_PACKET as u64);
        if valid {
            // Segments start with a table. FFmpeg 6 skips one that starts with filler (packet ID
            // 0x1fff) without an error, and the clip would lack that piece.
            let mut head = [0; 3];
            File::open(file)?.read_exact(&mut head)?;
            valid = head[0] == 0x47 && (head[1] & 0x1f, head[2]) != (0x1f, 0xff);
        }
        if valid && size < (TS_PACKET * 100) as u64 {
            let mut bytes = fs::read(file)?;
            valid = bytes.chunks(TS_PACKET).all(|p| p[0] == 0x47);
            // FFmpeg misprobes very short TS as MPEG-PS and concat then ends early with exit 0.
            // Null packets on a private copy fix the probe; the segment may be a hard link.
            if valid {
                let mut null = [0xff; TS_PACKET];
                null[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
                bytes.extend(null.repeat(100));
                name = format!("{nonce}-{name}.pad");
                let mut padded = File::create_new(snapshot.join(&name))?;
                intermediates.0.push(snapshot.join(&name));
                padded.write_all(&bytes)?;
            }
        }
        intact &= valid;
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
    if !intact {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Corrupt replay segment",
        ));
    }
    // It may have been removed since recording began.
    fs::create_dir_all(output_dir)?;
    let temp_dir = output_dir.join(format!(".lith-export-{}-{nonce}", std::process::id()));
    crate::platform::private_dir_builder().create(&temp_dir)?;
    let temp = temp_dir.join("clip.mp4");
    let result = (|| {
        let mut command = crate::platform::background_tool("ffmpeg");
        command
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
            .arg(&list_path)
            .args(["-map", "0:v:0", "-map", "0:a?", "-c", "copy", "-n"])
            // Apple's players know HEVC only by this name.
            .args(if hevc { &["-tag:v", "hvc1"][..] } else { &[] })
            // Short segments can overlap their neighbour. Clamp DTS only: setts defaults PTS
            // to DTS, so video PTS is passed explicitly. Audio PTS equals DTS and moves with it.
            .args(["-bsf:v", "setts=pts=PTS:dts=max(DTS\\,PREV_OUTDTS+1)"])
            .args(["-bsf:a", "setts=ts=max(TS\\,PREV_OUTDTS+1)"]);
        for (index, title) in audio_tracks.iter().enumerate() {
            command.args([
                format!("-metadata:s:a:{index}"),
                format!("handler_name={title}"),
                format!("-disposition:a:{index}"),
                if index == 0 { "default" } else { "0" }.into(),
            ]);
        }
        let limit = export_limit(total);
        run_export_tool(command.arg(&temp), limit)?;
        // Concat can stop early and still succeed, so count packets independently of it.
        // The concat protocol opens every file at once, so stay well below the descriptor limit.
        let mut expected: Vec<(String, u64)> = Vec::new();
        for batch in sources.chunks(200) {
            let streams = stream_packets(
                crate::platform::background_tool("ffprobe")
                    .current_dir(snapshot)
                    .args(["-f", "mpegts"]),
                format!("concat:{}", batch.join("|")),
                limit,
            )?;
            if expected.is_empty() {
                expected = streams;
                continue;
            }
            if expected.len() != streams.len() {
                return Err(io::Error::other("Replay segments have different tracks"));
            }
            for (sum, (_, count)) in expected.iter_mut().zip(streams) {
                sum.1 += count;
            }
        }
        let staged = stream_packets(
            &mut crate::platform::background_tool("ffprobe"),
            &temp,
            limit,
        )?;
        let audio = staged.iter().filter(|(kind, _)| kind == "audio").count();
        let video = staged
            .first()
            .is_some_and(|(kind, count)| kind == "video" && *count > 0);
        if !video || staged != expected || audio != audio_tracks.len() {
            return Err(io::Error::other(
                "Exported clip is incomplete; nothing was saved",
            ));
        }
        // The pieces it was made of are deleted next, so it has to be on the disk by then.
        fs::OpenOptions::new().write(true).open(&temp)?.sync_all()?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        for suffix in 0..1000 {
            let path = output_dir.join(format!("{prefix}-{timestamp}-{suffix}.mp4"));
            match crate::platform::publish(&temp, &path) {
                Ok(()) => {
                    #[cfg(unix)]
                    let _ = File::open(output_dir).and_then(|folder| folder.sync_all());
                    return Ok(path);
                }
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
pub(crate) mod tests {
    use super::*;

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch_dir(label: &str) -> Cleanup {
        let dir = std::env::temp_dir().join(format!(
            "lith-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        Cleanup(dir)
    }

    /// Whether a finished clip can be read to its end.
    fn assert_plays(clip: &Path) {
        let mut command = crate::platform::tool("ffmpeg");
        command.args(["-v", "error", "-xerror", "-i"]).arg(clip);
        assert!(
            command
                .args(["-f", "null", "-"])
                .status()
                .unwrap()
                .success()
        );
    }

    fn assert_decodes(path: &Path) {
        assert!(
            Command::new("ffmpeg")
                .args(["-v", "error", "-xerror", "-f", "mpegts", "-i"])
                .arg(path)
                .args(["-f", "null", "-"])
                .status()
                .unwrap()
                .success()
        );
    }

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
            .write(&mut child.0, Arc::new(vec![0; 1024 * 1024].into()), &stop)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        child.0.wait().unwrap();
        drop(input.sender);
        input.thread.join().unwrap();
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn write_frame_reports_closed_encoder_pipe() {
        let mut child = Command::new("true").stdin(Stdio::piped()).spawn().unwrap();
        // `wait` closes a piped stdin, so hold it aside to reach the broken pipe itself.
        let stdin = child.stdin.take();
        assert!(child.wait().unwrap().success());
        child.stdin = stdin;
        let stop = AtomicBool::new(false);
        let error = write_frame(&mut child, &[1; 1024 * 1024], &stop).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[cfg(unix)]
    fn stalled_encoder() -> EncoderProcess {
        EncoderProcess(
            Command::new("sleep")
                .arg("30")
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    /// The memory of pictures is lent to FFmpeg and used again. A slow reader must still get
    /// every picture as it was written.
    #[test]
    #[cfg(target_os = "linux")]
    fn lent_pictures_arrive_unchanged_at_a_slow_reader() {
        use std::os::fd::AsRawFd;
        // Lent, just large enough for that, and two that are copied.
        for size in [3 << 20, 2 << 20, 1 << 20, 300_000] {
            let mut child = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let fd = child.stdin.as_ref().unwrap().as_raw_fd();
            unsafe { libc::fcntl(fd, libc::F_SETPIPE_SZ, 1 << 20) };
            assert_eq!(can_lend(fd, size), size >= 2 << 20);
            let mut output = child.stdout.take().unwrap();
            let gate = FrameGate::new(30).in_full(true);
            let reader = std::thread::spawn(move || {
                let mut picture = vec![0; size];
                for number in 1..=40u8 {
                    // Held up in the middle of a picture, too.
                    let (first, second) = picture.split_at_mut(size / 3);
                    output.read_exact(first).unwrap();
                    std::thread::sleep(Duration::from_millis(3));
                    output.read_exact(second).unwrap();
                    let wrong = picture.iter().filter(|byte| **byte != number).count();
                    assert_eq!(wrong, 0, "picture {number} of {size} bytes");
                }
                assert_eq!(output.read(&mut [0]).unwrap(), 0);
            });
            let mut process = RecordingProcess::new(child);
            let stop = AtomicBool::new(false);
            for number in 1..=40u8 {
                let source = vec![number; size];
                let frame =
                    shared::capture::packed_frame(&gate, &source, 0, size, 0, size as u32 / 4, 1);
                process.write(&Arc::new(frame.unwrap()), &stop).unwrap();
            }
            process.close_input();
            reader.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn write_frame_skips_a_frame_when_already_stopped() {
        let mut child = stalled_encoder();
        let stop = AtomicBool::new(true);
        let error = write_frame(&mut child.0, &[1; 1024 * 1024], &stop).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(child.0.try_wait().unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn write_frame_cancels_a_blocked_write() {
        let mut child = stalled_encoder();
        let stop = AtomicBool::new(false);
        let began = Instant::now();
        let error = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                stop.store(true, Ordering::Relaxed);
            });
            write_frame(&mut child.0, &[1; 1024 * 1024], &stop).unwrap_err()
        });
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!child.0.wait().unwrap().success());
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn write_frame_reports_encoder_exit_during_a_blocked_write() {
        let mut child = EncoderProcess(
            Command::new("sleep")
                .arg("0.2")
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stop = AtomicBool::new(false);
        let began = Instant::now();
        let error = write_frame(&mut child.0, &[1; 1024 * 1024], &stop).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn write_frame_times_out_without_progress() {
        let mut child = stalled_encoder();
        let stop = AtomicBool::new(false);
        let began = Instant::now();
        let error = write_frame(&mut child.0, &[1; 1024 * 1024], &stop).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() >= Duration::from_secs(5));
        assert!(began.elapsed() < Duration::from_secs(7));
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

    fn wait_until(label: &str, recorder: &FfmpegRecorder, test: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !test() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {label}: active={}, available={:.3}s, encoder_pid={:?}, error={:?}",
                recorder.is_active(),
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

    fn simulated_card(mode: &str) -> io::Result<(String, Vec<String>)> {
        // Both children really encode; only the hardware identity is simulated.
        let (_, args) = crate::encoder::detect("Software")?;
        Ok((mode.to_owned(), args))
    }

    #[test]
    fn saves_live_replays_and_recovers_after_encoder_exit() {
        use std::sync::atomic::AtomicU32;

        let root = std::env::temp_dir().join(format!(
            "lith-live-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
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
                encoder: "NVENC".into(),
                audio: false,
                ..Settings::default()
            };
            let sent = sent.clone();
            let dropped = dropped.clone();
            FfmpegRecorder::launch(
                settings,
                dir,
                move |sender, stop, _, fps, queued| {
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
                        let time =
                            origin + Duration::from_secs_f64(f64::from(index) / f64::from(fps));
                        std::thread::sleep(time.saturating_duration_since(Instant::now()));
                        if !queued.claim(1000) {
                            dropped.fetch_add(1, Ordering::Relaxed);
                        } else if sender
                            .try_send(FrameMessage::Frame(
                                time,
                                vec![index as u8; 320 * 180 * 4].into(),
                            ))
                            .is_ok()
                        {
                            sent.fetch_add(1, Ordering::Relaxed);
                        } else {
                            queued.release();
                        }
                        index += 1;
                    }
                    Ok(())
                },
                None,
                BufferReport::default(),
                Arc::default(),
                simulated_card,
            )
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
        assert!(recorder.is_active());
        let report = recorder.report();
        assert!(report.bytes > 0 && report.bytes <= BUFFER_BYTES);
        assert!(report.encoder.starts_with("NVENC"));
        // One crash resumes in a new encoder and keeps the finished segments.
        let gate = recorder.shared.gate.clone();
        let lock = gate.lock().unwrap();
        kill_encoder(report.encoder_pid.unwrap());
        wait_until(
            "frames written after a crash during a snapshot",
            &recorder,
            || {
                let after = recorder.report();
                after.encoder_pid != report.encoder_pid && after.written >= report.written + 30
            },
        );
        drop(lock);
        wait_until("recording after an encoder crash", &recorder, || {
            recorder.report().encoder_pid != report.encoder_pid
                && recorder.report().available_seconds >= 5.8
        });
        assert_eq!(recorder.error.lock().unwrap().clone(), None);
        assert!(
            recorder
                .take_warning()
                .unwrap()
                .contains("Switching to Software")
        );
        let selected = recorder.report().encoder;
        assert!(selected.starts_with("Software, H.264"));
        assert!(selected.contains("fallback: NVENC FFmpeg stopped accepting frames"));
        assert!(selected.contains("320×180, 30 FPS, target 3000 kbit/s"));
        let joined = recorder.snapshot().unwrap().save().unwrap();
        // Repeated crashes stop the recorder with the replay still recoverable.
        let last = std::cell::Cell::new(None);
        wait_until("encoder failure propagation", &recorder, || {
            let pid = recorder.report().encoder_pid;
            if recorder.error.lock().unwrap().is_none() && pid != last.replace(pid) {
                kill_encoder(pid.unwrap());
            }
            recorder.error.lock().unwrap().is_some()
        });
        recorder.halt();
        let recovered = recorder.snapshot().unwrap().save().unwrap();
        for path in [first, second, joined, recovered] {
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
        assert_eq!(fs::read_dir(&output).unwrap().count(), 4);
        recorder.stop();
        assert!(!buffer.exists());

        fs::create_dir(&buffer).unwrap();
        let mut restarted = start(buffer.clone());
        wait_until("restarted recorder activation", &restarted, || {
            restarted.is_active()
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
    fn stale_static_first_frame_completes_a_segment_without_backlog() {
        let buffer = scratch_dir("stale-frame");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 8,
            fps: 30,
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        let mut recorder =
            FfmpegRecorder::start_in(settings, buffer.0.clone(), |sender, stop, _, _, _| {
                sender
                    .try_send(FrameMessage::Format(Format {
                        width: 320,
                        height: 180,
                        pixel: "bgra",
                    }))
                    .map_err(io::Error::other)?;
                let stale = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
                sender
                    .try_send(FrameMessage::Frame(stale, vec![7; 320 * 180 * 4].into()))
                    .map_err(io::Error::other)?;
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            });
        let deadline = Instant::now() + Duration::from_secs(12);
        while recorder.report().available_seconds < 1.8 {
            assert_eq!(recorder.error.lock().unwrap().clone(), None);
            assert!(Instant::now() < deadline, "no completed segment");
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(recorder.is_active());
        recorder.halt();
        assert_eq!(recorder.error.lock().unwrap().clone(), None);
        let (_, segments) =
            completed_segments(&buffer.0, &mut Known::new(), recorder.segment_count()).unwrap();
        assert_decodes(&segments.last().unwrap().0);
    }

    #[test]
    fn saved_replay_includes_the_moment_of_the_save() {
        let buffer = scratch_dir("moment");
        let output = scratch_dir("moment-clips");
        let settings = Settings {
            output: output.0.clone(),
            duration: 4,
            fps: 30,
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        let white = Arc::new(AtomicBool::new(false));
        let flash = white.clone();
        let recorder = Mutex::new(FfmpegRecorder::start_in(
            settings,
            buffer.0.clone(),
            move |sender, stop, _, _, queued| {
                sender
                    .try_send(FrameMessage::Format(Format {
                        width: 320,
                        height: 180,
                        pixel: "bgra",
                    }))
                    .map_err(io::Error::other)?;
                while !stop.load(Ordering::Relaxed) {
                    if queued.claim(1000) {
                        let level = u8::from(flash.load(Ordering::Relaxed)) * 255;
                        let frame = vec![level; 320 * 180 * 4];
                        sender
                            .try_send(FrameMessage::Frame(Instant::now(), frame.into()))
                            .map_err(io::Error::other)?;
                    }
                    std::thread::sleep(Duration::from_millis(33));
                }
                Ok(())
            },
        ));
        let deadline = Instant::now() + Duration::from_secs(15);
        while recorder.lock().unwrap().report().available_seconds < 1.8 {
            assert!(Instant::now() < deadline, "no replay");
            std::thread::sleep(Duration::from_millis(20));
        }
        white.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        let clip = FfmpegRecorder::snapshot_at(&recorder, Instant::now())
            .unwrap()
            .save()
            .unwrap();
        recorder.lock().unwrap().stop();
        let last = Command::new("ffmpeg")
            .args(["-v", "error", "-sseof", "-0.2", "-i"])
            .arg(&clip)
            .args(["-vf", "crop=2:2", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
            .output()
            .unwrap();
        assert!(last.stdout.last().is_some_and(|&level| level > 230));
    }

    #[test]
    fn continuous_recording_outlives_the_replay_and_recovers() {
        let buffer = scratch_dir("session");
        let output = scratch_dir("session-clips");
        let settings = Settings {
            output: output.0.clone(),
            duration: 2,
            fps: 30,
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        let mut recorder =
            FfmpegRecorder::start_in(settings, buffer.0.clone(), |sender, stop, _, _, queued| {
                sender
                    .try_send(FrameMessage::Format(Format {
                        width: 320,
                        height: 180,
                        pixel: "bgra",
                    }))
                    .map_err(io::Error::other)?;
                while !stop.load(Ordering::Relaxed) {
                    if queued.claim(1000) {
                        sender
                            .try_send(FrameMessage::Frame(
                                Instant::now(),
                                vec![9; 320 * 180 * 4].into(),
                            ))
                            .map_err(io::Error::other)?;
                    }
                    std::thread::sleep(Duration::from_millis(33));
                }
                Ok(())
            });
        let encoder_index = buffer.0.join(segment_index(0, 0));
        let listed = || index_rows(&encoder_index).unwrap().0;
        wait_until("a finished segment", &recorder, || !listed().is_empty());
        // A segment that finishes after the press belongs to the recording, even if the recording
        // has to wait for a save before it can look.
        let gate = recorder.shared.gate.clone();
        let lock = gate.lock().unwrap();
        let before = listed().len();
        let recording = recorder.start_recording().unwrap();
        wait_until("the next segment", &recorder, || listed().len() > before);
        let first = listed()[before].0.clone();
        drop(lock);
        let staged_index = || {
            let folder = fs::read_dir(&output.0).ok()?.next()?.ok()?.path();
            fs::read_to_string(folder.join("index.csv")).ok()
        };
        wait_until("first staged segment", &recorder, || {
            staged_index().is_some_and(|index| !index.is_empty())
        });
        assert!(staged_index().unwrap().starts_with(&first));
        let bad_index = buffer.0.join(segment_index(0, 99));
        fs::write(&bad_index, "temporarily unreadable\n").unwrap();
        std::thread::sleep(Duration::from_millis(750));
        assert!(!recording.is_finished());

        let lock = gate.lock().unwrap();
        let staged = staged_index().unwrap();
        wait_until(
            "a finished segment the collector has not seen",
            &recorder,
            || {
                let Some((name, _)) = index_rows(&encoder_index).unwrap().0.pop() else {
                    return false;
                };
                !staged.contains(&name) && fs::remove_file(buffer.0.join(name)).is_ok()
            },
        );
        fs::remove_file(bad_index).unwrap();
        drop(lock);
        wait_until("warning about the pruned segment", &recorder, || {
            recorder
                .take_warning()
                .is_some_and(|warning| warning.contains("missing"))
        });
        wait_until(
            "collection after a transient index error and a gap",
            &recorder,
            || staged_index().is_some_and(|index| index.lines().count() >= 3),
        );

        // Copied segments of a process that died are joined on the next start.
        let live = fs::read_dir(&output.0).unwrap().next().unwrap().unwrap();
        assert!(
            session::recover(&output.0, "lith").is_empty(),
            "took a live recording"
        );
        let orphan = output.0.join(".lith-recording-1-0");
        crate::platform::private_dir_builder()
            .create(&orphan)
            .unwrap();
        for entry in fs::read_dir(live.path()).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), orphan.join(entry.file_name())).unwrap();
        }
        fs::write(orphan.join("concat.txt"), b"keep").unwrap();
        fs::write(orphan.join("seg_000009999.ts.part"), b"half").unwrap();
        // The same recording after a power cut that left its last segment incomplete.
        let damaged = output.0.join(".lith-recording-3-0");
        let staged = scratch_dir("damaged");
        for entry in fs::read_dir(&orphan).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), staged.0.join(entry.file_name())).unwrap();
        }
        let last = fs::read_dir(&staged.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "ts"))
            .max()
            .unwrap();
        let whole = fs::read(&last).unwrap();
        fs::write(&last, b"cut short").unwrap();
        let clips = recording.finish().unwrap();
        recorder.stop();
        assert_eq!(clips.len(), 1);
        let recovered = session::recover(&output.0, "lith");
        assert_eq!(recovered.len(), 1);
        for clip in [&clips[0], &recovered[0].as_ref().unwrap().0] {
            let streams = stream_packets(
                &mut tokio::process::Command::new("ffprobe"),
                clip,
                Duration::from_secs(10),
            )
            .unwrap();
            // Four seconds or more, although the replay holds two.
            assert!(streams[0].1 >= 120, "{streams:?}");
        }
        // A cleanup that a crash cut short is finished without another clip.
        let half = output.0.join(".lith-recording-2-0");
        fs::create_dir(&half).unwrap();
        fs::write(half.join("lock"), b"").unwrap();
        fs::write(half.join("done.csv"), "seg_000000000.ts,2.0\n").unwrap();
        fs::write(half.join("seg_000000000.ts"), b"left").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&half, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(session::recover(&output.0, "lith").is_empty());
        assert!(!half.exists());
        crate::platform::private_dir_builder()
            .create(&damaged)
            .unwrap();
        for entry in fs::read_dir(&staged.0).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), damaged.join(entry.file_name())).unwrap();
        }
        let rescued = session::recover(&output.0, "lith").remove(0).unwrap();
        assert!(rescued.0.exists());
        assert_eq!(rescued.1, Some(damaged.clone()));
        // Files that have their full length, but whose end never reached the disk.
        for (folder, kept) in [(4, whole.len() / 376 * 188), (5, 0)] {
            let mut bytes = whole.clone();
            bytes[kept..].fill(0);
            fs::write(&last, bytes).unwrap();
            let folder = output.0.join(format!(".lith-recording-{folder}-0"));
            crate::platform::private_dir_builder()
                .create(&folder)
                .unwrap();
            for entry in fs::read_dir(&staged.0).unwrap() {
                let entry = entry.unwrap();
                fs::copy(entry.path(), folder.join(entry.file_name())).unwrap();
            }
            let rescued = session::recover(&output.0, "lith").remove(0).unwrap();
            assert!(rescued.0.exists());
            assert_eq!(rescued.1, Some(folder));
        }
        // The segments are whole, but the index is empty, short or gone.
        fs::write(&last, &whole).unwrap();
        let index = fs::read_to_string(staged.0.join("index.csv")).unwrap();
        for text in [
            Some(""),
            index.find('\n').map(|end| &index[..end + 9]),
            None,
        ] {
            let folder = output.0.join(".lith-recording-6-0");
            crate::platform::private_dir_builder()
                .create(&folder)
                .unwrap();
            for entry in fs::read_dir(&staged.0).unwrap() {
                let entry = entry.unwrap();
                if entry.file_name() != "concat.txt" {
                    fs::copy(entry.path(), folder.join(entry.file_name())).unwrap();
                }
            }
            match text {
                Some(text) => fs::write(folder.join("index.csv"), text).unwrap(),
                None => fs::remove_file(folder.join("index.csv")).unwrap(),
            }
            let (clip, damaged) = session::recover(&output.0, "lith").remove(0).unwrap();
            let streams = stream_packets(
                &mut tokio::process::Command::new("ffprobe"),
                &clip,
                Duration::from_secs(10),
            )
            .unwrap();
            assert!(streams[0].1 >= 120, "{streams:?}");
            assert_eq!(damaged, None);
            assert!(!folder.exists());
            fs::remove_file(clip).unwrap();
        }
        assert!(session::recover(&output.0, "lith").is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&damaged, fs::Permissions::from_mode(0o777)).unwrap();
            assert!(session::recover(&output.0, "lith")[0].is_err());
        }
        fs::remove_dir_all(&damaged).unwrap();
        fs::remove_file(rescued.0).unwrap();
        // Working folders are gone, except where someone else's file or damaged footage was kept.
        assert_eq!(fs::read_dir(&output.0).unwrap().count(), 7);
        let kept = fs::read_dir(&orphan).unwrap().collect::<Vec<_>>();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(orphan.join("concat.txt")).unwrap(), b"keep");
    }

    #[allow(clippy::type_complexity)]
    /// Frames whose shade counts up, so that repeated, missing and black ones can be told apart.
    /// `late` keeps the most milliseconds that a frame came too late.
    fn counting_capture(
        from: u32,
        late: Arc<AtomicU32>,
    ) -> impl FnOnce(
        mpsc::SyncSender<FrameMessage>,
        Arc<AtomicBool>,
        Arc<Mutex<Option<String>>>,
        u32,
        Arc<FrameGate>,
    ) -> io::Result<()>
    + Send
    + 'static {
        move |sender, stop, _, fps, queued| {
            sender
                .try_send(FrameMessage::Format(Format {
                    width: 320,
                    height: 180,
                    pixel: "bgr0",
                }))
                .map_err(io::Error::other)?;
            let origin = Instant::now();
            for frame in 0.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let time = origin + Duration::from_secs_f64(f64::from(frame) / f64::from(fps));
                std::thread::sleep(time.saturating_duration_since(Instant::now()));
                late.fetch_max(time.elapsed().as_millis() as u32, Ordering::Relaxed);
                if queued.claim(1000) {
                    let shade = 40 + ((from + frame) * 9 % 180) as u8;
                    sender
                        .try_send(FrameMessage::Frame(time, vec![shade; 320 * 180 * 4].into()))
                        .map_err(io::Error::other)?;
                }
            }
            Ok(())
        }
    }

    /// A recorder of made-up pictures that keeps its footage in `dir/replay`.
    pub(crate) fn synthetic(dir: &Path) -> FfmpegRecorder {
        let replay = dir.join("replay");
        fs::create_dir(&replay).unwrap();
        let settings = Settings {
            output: dir.join("clips"),
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        FfmpegRecorder::start_in(settings, replay, counting_capture(0, Arc::default()))
    }

    #[test]
    fn a_cancelled_resume_gives_the_footage_back() {
        let root = scratch_dir("cancelled");
        let mut kept = synthetic(&root.0);
        let deadline = Instant::now() + Duration::from_secs(12);
        while kept.report().available_seconds < 4.0 {
            assert!(Instant::now() < deadline, "no footage");
            std::thread::sleep(Duration::from_millis(50));
        }
        let buffer = kept.hand_over().unwrap();
        let settings = kept.settings.clone();
        let mut resumed =
            FfmpegRecorder::resume(settings, buffer, counting_capture(0, Arc::default()));
        kept.take_back(resumed.hand_over().unwrap());
        drop(resumed);
        assert!(kept.report().available_seconds >= 4.0);
        assert!(kept.snapshot().unwrap().save().unwrap().exists());
        // It is deleted with its owner again, and can be continued again.
        assert!(kept.hand_over().is_some());
    }

    #[test]
    fn a_run_without_a_picture_does_not_spoil_the_footage_before_it() {
        let dir = scratch_dir("no-picture");
        fs::write(dir.0.join("seg_000000000.ts"), b"footage").unwrap();
        fs::write(dir.0.join("seg_000000001.ts"), b"").unwrap();
        fs::write(
            dir.0.join(segment_index(0, 0)),
            "seg_000000000.ts,0.000000,2.000000\n",
        )
        .unwrap();
        // What FFmpeg 9.1 writes if its input is closed before the first picture.
        fs::write(
            dir.0.join(segment_index(0, 1)),
            "seg_000000001.ts,0.000000,0.000000\n",
        )
        .unwrap();
        assert_eq!(
            completed_segments(&dir.0, &mut Known::new(), 9)
                .unwrap()
                .1
                .len(),
            1
        );
        assert_eq!(next_segment(&dir.0).unwrap(), 2);
    }

    #[test]
    fn an_index_that_a_full_disk_emptied_does_not_cost_the_footage() {
        let dir = scratch_dir("emptied");
        let index = dir.0.join(segment_index(0, 0));
        let rows = ["seg_000000000.ts,0,2\n", "seg_000000001.ts,2,4\n"];
        for row in rows {
            fs::write(dir.0.join(row.split(',').next().unwrap()), b"footage").unwrap();
        }
        fs::write(&index, rows.concat()).unwrap();
        let mut known = Known::new();
        assert!(learn(&dir.0, &mut known).unwrap());
        // A run that has written nothing yet has an empty index, too.
        let next = dir.0.join(segment_index(0, 1));
        fs::write(&next, b"").unwrap();
        // Empty, cut short at the end of a row, and in the middle of one.
        for damaged in [String::new(), rows[0].into(), rows.concat() + "seg_00"] {
            fs::write(&index, damaged).unwrap();
            assert!(!learn(&dir.0, &mut known).unwrap());
            assert!(remove_unlisted_segments(&dir.0, &mut known, u32::MAX).is_err());
            let (_, segments) = completed_segments(&dir.0, &mut known, 9).unwrap();
            assert_eq!(segments.len(), 2);
        }
        // Nor is anything deleted if the first thing ever read is half of it.
        assert!(remove_unlisted_segments(&dir.0, &mut Known::new(), u32::MAX).is_err());
        // FFmpeg goes on. What it really left out is not footage.
        fs::write(&index, rows.concat() + "seg_000000002.ts,4,6\n").unwrap();
        for name in ["seg_000000002.ts", "seg_000000003.ts"] {
            fs::write(dir.0.join(name), b"footage").unwrap();
        }
        remove_unlisted_segments(&dir.0, &mut known, u32::MAX).unwrap();
        let (_, segments) = completed_segments(&dir.0, &mut known, 9).unwrap();
        assert_eq!(segments.len(), 3);
        assert!(!dir.0.join("seg_000000003.ts").exists());
        fs::remove_file(&index).unwrap();
        learn(&dir.0, &mut known).unwrap();
        assert!(!known.contains_key(&index), "a removed one is forgotten");
    }

    /// `unshare -rm sh -c 'mount -t tmpfs -o size=24m none /mnt && LITH_SMALL_DISK=/mnt cargo test
    /// full_disk -- --ignored'`
    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "fills the disk that LITH_SMALL_DISK names"]
    fn a_full_disk_does_not_cost_the_replay() {
        let root = PathBuf::from(std::env::var_os("LITH_SMALL_DISK").unwrap());
        let mut recorder = synthetic(&root);
        let deadline = Instant::now() + Duration::from_secs(20);
        while recorder.report().available_seconds < 6.0 {
            assert!(Instant::now() < deadline, "no footage");
            std::thread::sleep(Duration::from_millis(50));
        }
        let filler = root.join("filler");
        let mut file = File::create(&filler).unwrap();
        while file.write_all(&[7; 4096]).is_ok() {}
        // It may go on with what housekeeping frees, or give up. The footage must be there.
        let filled = Instant::now();
        let mut least = f64::MAX;
        while filled.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(500));
            least = least.min(recorder.report().available_seconds);
        }
        let warning = recorder.take_warning().unwrap();
        assert!(warning.contains("full"), "{warning}");
        recorder.halt();
        drop(file);
        fs::remove_file(&filler).unwrap();
        let seconds = recorder.report().available_seconds;
        eprintln!("{:?}, {seconds} s left", recorder.error.lock().unwrap());
        assert!(seconds >= 4.0, "{seconds}");
        assert!(recorder.snapshot().unwrap().save().unwrap().exists());
    }

    #[test]
    fn joining_gets_time_for_slow_disks() {
        // Three hours at 15 Mbit/s on a disk that copies 6 MB per second.
        assert!(export_limit(20_000_000_000) > Duration::from_secs(20_000 / 6));
        assert!(export_limit(0) >= Duration::from_secs(60));
    }

    #[test]
    fn clips_follow_a_new_folder_and_a_large_replay_can_be_saved() {
        let root = scratch_dir("follow");
        let mut recorder = synthetic(&root.0);
        let deadline = Instant::now() + Duration::from_secs(12);
        while recorder.report().available_seconds < 4.0 {
            assert!(Instant::now() < deadline, "no footage");
            std::thread::sleep(Duration::from_millis(50));
        }
        recorder.halt();
        // The settings changed, and that folder was even removed again.
        let settings = Settings {
            output: root.0.join("new/clips"),
            filename_prefix: "moved".into(),
            ..Settings::default()
        };
        recorder.set_output(&settings);
        let clip = recorder.snapshot().unwrap().save().unwrap();
        assert!(clip.starts_with(&settings.output));
        assert!(
            clip.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("moved-")
        );
        // More than the limit, because housekeeping comes a moment later than the save.
        let (_, segments) = completed_segments(&recorder.dir, &mut Known::new(), 99).unwrap();
        let count = segments.len();
        let first = fs::OpenOptions::new()
            .write(true)
            .open(&segments[0].0)
            .unwrap();
        first.set_len(BUFFER_BYTES).unwrap();
        let snapshot = recorder.snapshot().unwrap();
        assert_eq!(snapshot.segments.len(), count - 1);
        assert!(snapshot.save().unwrap().exists());
    }

    #[test]
    fn a_recording_reaches_the_moment_it_was_stopped() {
        let root = scratch_dir("reach");
        let mut recorder = synthetic(&root.0);
        let ready = |more: f64| {
            let deadline = Instant::now() + Duration::from_secs(12);
            let before = recorder.report().available_seconds;
            while recorder.report().available_seconds < before + more {
                assert!(Instant::now() < deadline, "no footage");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        ready(2.0);
        let recording = recorder.start_recording().unwrap();
        ready(2.0);
        // Shortly after a boundary the piece that is listed next ended before this.
        let pressed = Instant::now() + Duration::from_millis(100);
        std::thread::sleep(Duration::from_millis(100));
        recording.finish().unwrap();
        assert!(
            recorder.covers(pressed),
            "it ended without its last moments"
        );
        recorder.stop();
    }

    #[test]
    fn turning_replay_back_on_continues_the_same_footage() {
        let buffer = scratch_dir("resume");
        let output = buffer.0.join("clips");
        let dir = buffer.0.join("replay");
        fs::create_dir(&output).unwrap();
        fs::create_dir(&dir).unwrap();
        let settings = Settings {
            output,
            duration: 30,
            fps: 30,
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        let wait = |recorder: &FfmpegRecorder, seconds: f64| {
            let deadline = Instant::now() + Duration::from_secs(12);
            while recorder.report().available_seconds < seconds {
                assert_eq!(recorder.error.lock().unwrap().clone(), None);
                assert!(Instant::now() < deadline, "no footage");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let late = Arc::new(AtomicU32::new(0));
        let mut first = FfmpegRecorder::start_in(
            settings.clone(),
            dir.clone(),
            counting_capture(0, late.clone()),
        );
        wait(&first, 2.0);
        first.halt();
        let before = first.report().available_seconds;
        // Off: the footage can still be saved.
        assert!(first.snapshot().unwrap().save().unwrap().exists());

        // Other settings than those of the picture may change in between.
        let mut again = settings.clone();
        again.shortcut = "F8".into();
        let kept = first.hand_over().unwrap();
        assert!(first.hand_over().is_none());
        let mut second = FfmpegRecorder::resume(again, kept, counting_capture(5000, late.clone()));
        // The first recorder no longer owns the files.
        drop(first);
        assert!(dir.exists());
        assert_eq!(second.report().available_seconds, before);
        wait(&second, before + 2.0);
        second.halt();
        let total = second.report().available_seconds;
        let clip = second.snapshot().unwrap().save().unwrap();

        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v", "-show_entries"])
            .args(["frame=pts_time", "-of", "csv=p=0"])
            .arg(&clip)
            .output()
            .unwrap();
        let times: Vec<f64> = String::from_utf8_lossy(&probe.stdout)
            .lines()
            .filter_map(|line| line.trim_end_matches(',').parse().ok())
            .collect();
        assert!(
            (times.len() as f64 / 30.0 - total).abs() < 0.1,
            "{} frames",
            times.len()
        );
        for pair in times.windows(2) {
            let step = pair[1] - pair[0];
            assert!(
                (step - 1.0 / 30.0).abs() < 0.002,
                "a step of {step} s at {}",
                pair[0]
            );
        }
        let pixels = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&clip)
            .args([
                "-vf",
                "scale=1:1",
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .unwrap()
            .stdout;
        assert_eq!(pixels.len(), times.len());
        assert!(pixels.iter().all(|shade| *shade > 25), "a black frame");
        // The recorder repeats a picture until the next one comes, so a capture that this busy
        // machine held up explains a freeze of that length. Anything longer is the recorder's fault.
        let late = late.load(Ordering::Relaxed);
        let dropped = second.report().dropped;
        let excused = u64::from(late * 30).div_ceil(1000) + dropped;
        let mut frozen = 1;
        for pair in pixels.windows(2) {
            frozen = if pair[0].abs_diff(pair[1]) < 4 {
                frozen + 1
            } else {
                1
            };
            // One repeat can happen when the machine is busy.
            assert!(
                frozen <= 3 + excused,
                "the picture froze: the capture was at most {late} ms late, {dropped} dropped"
            );
        }

        // A different frame rate cannot be joined, so it starts again next to the old footage.
        let kept = second.hand_over().unwrap();
        let other = Settings {
            fps: 15,
            ..settings
        };
        let mut third = FfmpegRecorder::resume(other, kept, counting_capture(0, Arc::default()));
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
            if third.is_active() && third.report().available_seconds < before {
                break;
            }
        }
        assert!(third.snapshot().unwrap().save().is_ok());
        third.stop();
        assert!(!dir.exists(), "expired footage stays behind");

        // Footage that nobody continues is deleted.
        fs::create_dir(&dir).unwrap();
        drop(Buffer {
            dir: dir.clone(),
            settings: Settings::default(),
            report: BufferReport::default(),
            gate: Arc::default(),
        });
        assert!(!dir.exists());
    }

    #[test]
    fn a_wish_for_hevc_is_met_or_answered() {
        let card = crate::encoder::detect("Auto").unwrap().0;
        let able = crate::encoder::able().contains(&(card.as_str(), true));
        for (encoder, codec) in [
            ("Software", "h264"),
            ("Auto", if able { "hevc" } else { "h264" }),
        ] {
            let buffer = scratch_dir(&format!("codec-{encoder}"));
            let settings = Settings {
                output: buffer.0.join("clips"),
                duration: 8,
                fps: 30,
                encoder: encoder.into(),
                width: Some(1280),
                height: Some(720),
                codec: "HEVC".into(),
                audio: false,
                ..Settings::default()
            };
            let mut recorder = FfmpegRecorder::start_in(
                settings,
                buffer.0.clone(),
                counting_capture(0, Arc::default()),
            );
            wait_until("a finished piece", &recorder, || {
                recorder.report().available_seconds > 0.0
            });
            let clip = recorder.snapshot().unwrap().save().unwrap();
            assert_plays(&clip);
            let probe = Command::new("ffprobe")
                .args(["-v", "error", "-show_entries", "stream=codec_name"])
                .args(["-of", "csv=p=0"])
                .arg(&clip)
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), codec);
            let (shown, warning) = (recorder.report().encoder, recorder.take_warning());
            if codec == "hevc" {
                assert!(shown.contains("HEVC") && warning.is_none(), "{shown}");
            } else {
                assert!(shown.contains("H.264"), "{shown}");
                assert!(warning.unwrap().contains("cannot record in HEVC"));
            }
            recorder.stop();
        }
    }

    #[test]
    fn capture_size_change_continues_in_a_separate_series() {
        let buffer = scratch_dir("resize");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 8,
            fps: 30,
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        fs::create_dir(&settings.output).unwrap();
        let resize = Arc::new(AtomicBool::new(false));
        let resized = resize.clone();
        let mut recorder = FfmpegRecorder::start_in(
            settings,
            buffer.0.clone(),
            move |sender, stop, _, fps, queued| {
                let mut size = (0, 0);
                while !stop.load(Ordering::Relaxed) {
                    let next = if resized.load(Ordering::Relaxed) {
                        (480, 270)
                    } else {
                        (320, 180)
                    };
                    if size != next {
                        size = next;
                        sender
                            .try_send(FrameMessage::Format(Format {
                                width: size.0,
                                height: size.1,
                                pixel: "bgr0",
                            }))
                            .map_err(io::Error::other)?;
                    }
                    if queued.claim(1000) {
                        // Pure green shows whether the colour matrix and tags agree.
                        let frame = [0, 255, 0, 0].repeat((size.0 * size.1) as usize);
                        sender
                            .try_send(FrameMessage::Frame(Instant::now(), frame.into()))
                            .map_err(io::Error::other)?;
                    }
                    std::thread::sleep(Duration::from_secs_f64(1.0 / f64::from(fps)));
                }
                Ok(())
            },
        );
        let wait_width = |width: &str| {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                assert_eq!(recorder.error.lock().unwrap().clone(), None);
                assert!(Instant::now() < deadline, "no {width} px replay");
                std::thread::sleep(Duration::from_millis(100));
                if recorder.report().available_seconds == 0.0 {
                    continue;
                }
                let clip = recorder.snapshot().unwrap().save().unwrap();
                let probe = Command::new("ffprobe")
                    .args(["-v", "error", "-show_entries"])
                    .args(["stream=width,color_space,color_range", "-of", "csv=p=0"])
                    .arg(&clip)
                    .output()
                    .unwrap();
                let probe = String::from_utf8_lossy(&probe.stdout).trim().to_owned();
                if probe.starts_with(width) {
                    assert_eq!(probe, format!("{width},tv,bt709"));
                    return clip;
                }
            }
        };
        let before = wait_width("320");
        let pixel = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&before)
            .args(["-frames:v", "1", "-vf", "crop=2:2", "-f", "rawvideo"])
            .args(["-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        assert!(
            pixel.stdout[0] < 6 && pixel.stdout[1] > 249 && pixel.stdout[2] < 6,
            "green decoded as {:?}",
            &pixel.stdout[..3]
        );
        resize.store(true, Ordering::Relaxed);
        // Until the new size has a finished segment, saving still returns the old replay.
        wait_width("480");
        recorder.stop();
    }

    #[test]
    fn a_window_that_is_being_resized_gets_one_encoder_at_the_end() {
        let buffer = scratch_dir("drag");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 8,
            fps: 30,
            encoder: "Software".into(),
            audio: false,
            ..Settings::default()
        };
        fs::create_dir(&settings.output).unwrap();
        let mut recorder = FfmpegRecorder::start_in(
            settings,
            buffer.0.clone(),
            |sender, stop, _, fps, queued| {
                let began = Instant::now();
                let mut sent = 0;
                while !stop.load(Ordering::Relaxed) {
                    // Three seconds of one size, then two seconds of dragging, odd sizes too.
                    let dragged = began.elapsed().as_secs_f64().clamp(3.0, 5.0) - 3.0;
                    let width = 320 + (dragged * 50.0) as u32;
                    let format = Format {
                        width,
                        height: 180,
                        pixel: "bgr0",
                    };
                    // As both systems do it: a size that finds no room is sent again.
                    if width != sent && sender.try_send(FrameMessage::Format(format)).is_ok() {
                        sent = width;
                    }
                    if width == sent && queued.claim(format.size()) {
                        let frame = vec![90; format.size()];
                        let _ = sender.try_send(FrameMessage::Frame(Instant::now(), frame.into()));
                    }
                    std::thread::sleep(Duration::from_secs_f64(1.0 / f64::from(fps)));
                }
                Ok(())
            },
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        let clip = loop {
            assert_eq!(recorder.error.lock().unwrap().clone(), None);
            assert!(Instant::now() < deadline, "no clip in the last size");
            std::thread::sleep(Duration::from_millis(100));
            let report = recorder.report();
            if report.series > 0 && report.format.is_some_and(|format| format.width == 420) {
                let clip = recorder.snapshot().unwrap().save().unwrap();
                let size = Command::new("ffprobe")
                    .args(["-v", "error", "-show_entries", "stream=width", "-of"])
                    .args(["csv=p=0"])
                    .arg(&clip)
                    .output()
                    .unwrap();
                if String::from_utf8_lossy(&size.stdout).trim() == "420" {
                    break clip;
                }
            }
        };
        assert_plays(&clip);
        assert_eq!(recorder.report().series, 1, "one new encoder for the drag");
        recorder.stop();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private PipeWire graph with pipewire-pulse"]
    fn isolated_desktop_audio_stays_in_sync_with_video() {
        isolated_desktop_sync(false);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private Pulse-compatible server"]
    fn isolated_desktop_audio_stays_in_sync_after_hardware_fallback() {
        isolated_desktop_sync(true);
    }

    #[cfg(target_os = "linux")]
    fn isolated_desktop_sync(fail_card: bool) {
        assert_eq!(std::env::var("LITH_ISOLATED_PIPEWIRE").as_deref(), Ok("1"));
        let sink = if fail_card {
            "lith-fallback"
        } else {
            "lith-sync"
        };
        assert!(
            Command::new("pactl")
                .args([
                    "load-module",
                    "module-null-sink",
                    &format!("sink_name={sink}")
                ])
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        let mut player = EncoderProcess(
            Command::new("ffmpeg")
                .args(["-v", "quiet", "-nostdin", "-re", "-f", "lavfi", "-i"])
                .args(["sine=f=440:r=48000", "-af", "volume=4", "-ac", "2"])
                .args(["-f", "pulse", "-device", sink, "tone"])
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_secs(1));
        let buffer = scratch_dir("sync");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 20,
            fps: 30,
            encoder: if fail_card { "NVENC" } else { "Software" }.into(),
            audio_source: format!("{sink}.monitor"),
            ..Settings::default()
        };
        fs::create_dir(&settings.output).unwrap();
        let white = Arc::new(AtomicBool::new(false));
        let flash = white.clone();
        let capture = |flash: Arc<AtomicBool>| {
            move |sender: mpsc::SyncSender<FrameMessage>,
                  stop: Arc<AtomicBool>,
                  _: Arc<Mutex<Option<String>>>,
                  fps: u32,
                  queued: Arc<FrameGate>| {
                sender
                    .try_send(FrameMessage::Format(Format {
                        width: 320,
                        height: 180,
                        pixel: "bgr0",
                    }))
                    .map_err(io::Error::other)?;
                while !stop.load(Ordering::Relaxed) {
                    if queued.claim(1000) {
                        let level = u8::from(flash.load(Ordering::Relaxed)) * 255;
                        sender
                            .try_send(FrameMessage::Frame(
                                Instant::now(),
                                vec![level; 320 * 180 * 4].into(),
                            ))
                            .map_err(io::Error::other)?;
                    }
                    std::thread::sleep(Duration::from_secs_f64(1.0 / f64::from(fps)));
                }
                Ok(())
            }
        };
        let mut recorder = if fail_card {
            FfmpegRecorder::launch(
                settings.clone(),
                buffer.0.clone(),
                capture(flash.clone()),
                None,
                BufferReport::default(),
                Arc::default(),
                simulated_card,
            )
        } else {
            FfmpegRecorder::start_in(settings.clone(), buffer.0.clone(), capture(flash.clone()))
        };
        let wait = |recorder: &FfmpegRecorder, seconds: f64| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while recorder.report().available_seconds < seconds {
                assert_eq!(recorder.error.lock().unwrap().clone(), None);
                assert!(Instant::now() < deadline, "no replay");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        wait(&recorder, 3.8);
        let before = recorder.report().available_seconds;
        if fail_card {
            let committed = recorder.snapshot().unwrap().save().unwrap();
            let original = fs::read(&committed).unwrap();
            kill_encoder(recorder.report().encoder_pid.unwrap());
            wait(&recorder, before + 3.8);
            assert!(recorder.report().encoder.starts_with("Software, H.264"));
            assert!(
                recorder
                    .take_warning()
                    .unwrap()
                    .contains("Switching to Software")
            );
            assert_eq!(fs::read(committed).unwrap(), original);
        } else {
            // Turned off for a moment while the sound goes on, then on again.
            recorder.halt();
            std::thread::sleep(Duration::from_millis(1300));
            let kept = recorder.hand_over().unwrap();
            recorder = FfmpegRecorder::resume(settings, kept, capture(flash));
            wait(&recorder, before + 3.8);
        }
        // Stop the tone and turn the screen white at the same moment.
        player.0.kill().unwrap();
        white.store(true, Ordering::Relaxed);
        wait(&recorder, before + 9.8);
        assert_eq!(recorder.take_warning(), None);
        let clip = recorder.snapshot().unwrap().save().unwrap();
        let detect = Command::new("ffmpeg")
            .args(["-hide_banner", "-nostats", "-i"])
            .arg(&clip)
            .args(["-vf", "blackdetect=d=1", "-af"])
            .args(["silencedetect=n=-40dB:d=1", "-f", "null", "-"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&detect.stderr);
        let value = |key: &str| {
            log.split(key)
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_else(|| panic!("no {key} in {log}"))
        };
        let (video, audio) = (value("black_end:"), value("silence_start: "));
        recorder.halt();
        let (_, segments) = completed_segments(&buffer.0, &mut Known::new(), 100).unwrap();
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=duration"])
            .args(["-of", "csv=p=0"])
            .arg(&segments.last().unwrap().0)
            .output()
            .unwrap();
        let ends = String::from_utf8_lossy(&probe.stdout)
            .split_whitespace()
            .filter_map(|value| value.trim_matches(',').parse::<f64>().ok())
            .collect::<Vec<_>>();
        eprintln!("final segment stream durations {ends:?}");
        assert!((ends[0] - ends[1]).abs() < 0.06, "tail cut: {ends:?}");
        recorder.stop();
        eprintln!("video cue {video:.3}s, audio cue {audio:.3}s");
        assert!((video - audio).abs() < 0.1, "video {video}, audio {audio}");
    }

    #[test]
    fn every_speaker_stays_on_its_side_of_the_clip() {
        // In the order Windows delivers them, with the side each one belongs to.
        for sides in ["LR", "LRLR", "LRC-LR", "LRC-LRLR"] {
            for (speaker, side) in sides.chars().enumerate() {
                let sound: Vec<u8> = (0..4800)
                    .flat_map(|time| {
                        (0..sides.len()).map(move |channel| match channel == speaker {
                            true => (time as f32 * 0.06).sin() / 2.0,
                            false => 0.0,
                        })
                    })
                    .flat_map(f32::to_le_bytes)
                    .collect();
                let mut child = Command::new("ffmpeg")
                    .args(["-v", "error", "-f", "f32le", "-ar", "48000"])
                    .args(channel_args(sides.len() as u16))
                    .args(["-i", "-", "-ac", "2", "-f", "f32le", "-"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut stdin = child.stdin.take().unwrap();
                let writer = std::thread::spawn(move || stdin.write_all(&sound).unwrap());
                let output = child.wait_with_output().unwrap();
                writer.join().unwrap();
                assert!(output.status.success());
                let mut loudest = [0.0_f32; 2];
                for (index, sample) in output.stdout.as_chunks::<4>().0.iter().enumerate() {
                    let loud = &mut loudest[index % 2];
                    *loud = loud.max(f32::from_le_bytes(*sample).abs());
                }
                let heard = loudest.map(|loud| loud > 0.1);
                let expected = [matches!(side, 'L' | 'C'), matches!(side, 'R' | 'C')];
                assert_eq!(heard, expected, "speaker {speaker} of {sides}");
            }
        }
    }

    #[test]
    fn replay_size_estimate_is_capped_by_the_budget() {
        let mut settings = Settings::default();
        assert!(expected_bytes(&settings) < 40 * 1024 * 1024);
        settings.duration = 600;
        settings.bitrate = 100_000;
        assert_eq!(expected_bytes(&settings), BUFFER_BYTES);
        assert!(crate::platform::free_space(&std::env::temp_dir()).unwrap() > 0);
    }

    #[test]
    #[ignore = "60 s real-time qualification; LITH_TEST_ENCODER selects the encoder"]
    fn sustains_1080p60_recording_for_60_seconds() {
        use std::sync::atomic::AtomicU32;

        const WIDTH: usize = 1920;
        const HEIGHT: usize = 1080;
        const SCROLL: usize = 120;

        let buffer = scratch_dir("1080p60");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 70,
            fps: 60,
            bitrate: 8000,
            encoder: std::env::var("LITH_TEST_ENCODER").unwrap_or("Software".into()),
            audio: false,
            ..Settings::default()
        };
        let sent = Arc::new(AtomicU32::new(0));
        let dropped = Arc::new(AtomicU32::new(0));
        let mut recorder = {
            let sent = sent.clone();
            let dropped = dropped.clone();
            FfmpegRecorder::start_in(
                settings,
                buffer.0.clone(),
                move |sender, stop, _, fps, queued| {
                    sender
                        .try_send(FrameMessage::Format(Format {
                            width: WIDTH as u32,
                            height: HEIGHT as u32,
                            pixel: "bgra",
                        }))
                        .map_err(io::Error::other)?;
                    // A scrolling window over one texture moves every pixel without per-frame drawing.
                    let texture: Vec<u8> = (0..WIDTH * (HEIGHT + SCROLL) * 4)
                        .map(|i| {
                            let (x, y) = (i / 4 % WIDTH, i / 4 / WIDTH);
                            ((x ^ y) + i % 4 * 64) as u8
                        })
                        .collect();
                    let origin = Instant::now();
                    let mut index = 0u32;
                    while !stop.load(Ordering::Relaxed) {
                        let time =
                            origin + Duration::from_secs_f64(f64::from(index) / f64::from(fps));
                        std::thread::sleep(time.saturating_duration_since(Instant::now()));
                        if !queued.claim(1000) {
                            dropped.fetch_add(1, Ordering::Relaxed);
                        } else {
                            let offset = index as usize % SCROLL * WIDTH * 4;
                            let frame = texture[offset..offset + WIDTH * HEIGHT * 4].to_vec();
                            if sender
                                .try_send(FrameMessage::Frame(time, frame.into()))
                                .is_ok()
                            {
                                sent.fetch_add(1, Ordering::Relaxed);
                            } else {
                                queued.release();
                                dropped.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        index += 1;
                    }
                    Ok(())
                },
            )
        };

        let deadline = Instant::now() + Duration::from_secs(15);
        while !recorder.is_active() {
            assert_eq!(recorder.error.lock().unwrap().clone(), None);
            assert!(Instant::now() < deadline, "recorder never became active");
            std::thread::sleep(Duration::from_millis(5));
        }
        let began = Instant::now();
        let sent_before = sent.load(Ordering::Relaxed);
        let dropped_before = dropped.load(Ordering::Relaxed);
        let mut previous = 0.0;
        for checkpoint in 1..=6 {
            let until = began + Duration::from_secs(checkpoint * 10);
            std::thread::sleep(until.saturating_duration_since(Instant::now()));
            let available = recorder.report().available_seconds;
            eprintln!(
                "{}s: {available:.3}s recorded, {} frames accepted, {} dropped",
                checkpoint * 10,
                sent.load(Ordering::Relaxed),
                dropped.load(Ordering::Relaxed)
            );
            assert_eq!(recorder.error.lock().unwrap().clone(), None);
            assert!(recorder.is_active());
            // Completed two-second segments lag the live clock.
            assert!(available - previous >= 6.0, "recording clock stalled");
            previous = available;
        }
        let accepted = sent.load(Ordering::Relaxed) - sent_before;
        let drops = dropped.load(Ordering::Relaxed) - dropped_before;
        recorder.halt();
        assert_eq!(recorder.error.lock().unwrap().clone(), None);
        assert_eq!(recorder.take_warning(), None);
        let available = recorder.report().available_seconds;
        eprintln!(
            "synthetic 1920x1080/60 FPS {}: {available:.3}s recorded, {accepted} frames accepted, {drops} dropped while active",
            recorder.report().encoder
        );
        assert!(available >= 58.0, "recording clock fell behind");
        assert!(accepted >= 3564, "too few frames accepted");
        assert!(drops * 100 <= accepted + drops, "over 1% queue drops");
        let (_, segments) =
            completed_segments(&buffer.0, &mut Known::new(), recorder.segment_count()).unwrap();
        assert_decodes(&segments.last().unwrap().0);
    }

    #[test]
    fn hevc_pieces_are_noticed_and_joined_under_the_name_players_know() {
        let dir = scratch_dir("hevc");
        for (encoder, tag) in [("libx265", "hvc1"), ("libx264", "avc1")] {
            let made = Command::new(crate::platform::tool_path("ffmpeg"))
                .args(["-v", "error", "-f", "lavfi", "-i"])
                .arg("testsrc=s=320x180:r=30:d=4")
                .args([
                    "-c:v",
                    encoder,
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .args([
                    "-bf",
                    "0",
                    "-g",
                    "60",
                    "-f",
                    "segment",
                    "-segment_time",
                    "2",
                ])
                .args(["-reset_timestamps", "1"])
                .arg(dir.0.join(format!("{encoder}_%d.ts")))
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            let pieces = [0, 1].map(|n| (dir.0.join(format!("{encoder}_{n}.ts")), 2.0));
            assert_eq!(holds_hevc(&pieces[0].0).unwrap(), encoder == "libx265");
            let clip = export_segments(&dir.0, &pieces, &dir.0, encoder, &[]).unwrap();
            let named = Command::new(crate::platform::tool_path("ffprobe"))
                .args(["-v", "error", "-show_entries", "stream=codec_tag_string"])
                .args(["-of", "csv=p=0"])
                .arg(&clip)
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&named.stdout).trim(), tag);
            assert_plays(&clip);
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "needs a graphics card with VAAPI"]
    fn an_ultrawide_screen_is_saved_in_full_size() {
        let buffer = scratch_dir("ultrawide");
        let replay = buffer.0.join("replay");
        fs::create_dir(&replay).unwrap();
        let settings = Settings {
            output: buffer.0.join("clips"),
            fps: 30,
            audio: false,
            ..Settings::default()
        };
        fs::create_dir(&settings.output).unwrap();
        let mut recorder = FfmpegRecorder::start_in(
            settings,
            replay,
            |sender, stop, _, fps, queued: Arc<FrameGate>| {
                let format = Format {
                    width: 5120,
                    height: 1440,
                    pixel: "bgr0",
                };
                sender
                    .try_send(FrameMessage::Format(format))
                    .map_err(io::Error::other)?;
                let mut shade = 0u8;
                while !stop.load(Ordering::Relaxed) {
                    shade = shade.wrapping_add(3);
                    if queued.claim(format.size()) {
                        let frame = vec![shade; format.size()].into();
                        let _ = sender.try_send(FrameMessage::Frame(Instant::now(), frame));
                    }
                    std::thread::sleep(Duration::from_secs_f64(1.0 / f64::from(fps)));
                }
                Ok(())
            },
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while recorder.report().available_seconds < 4.0 {
            assert_eq!(recorder.error.lock().unwrap().clone(), None);
            assert!(Instant::now() < deadline, "no footage");
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("{}", recorder.report().encoder);
        let clip = recorder.snapshot().unwrap().save().unwrap();
        recorder.halt();
        let size = Command::new(crate::platform::tool_path("ffprobe"))
            .args(["-v", "error", "-select_streams", "v", "-show_entries"])
            .args(["stream=codec_name,width,height", "-of", "csv=p=0"])
            .arg(&clip)
            .output()
            .unwrap();
        eprintln!("{}", String::from_utf8_lossy(&size.stdout));
        assert_eq!(
            String::from_utf8_lossy(&size.stdout).trim(),
            "hevc,5120,1440"
        );
        assert_plays(&clip);
    }

    /// What recording costs, for comparing before and after a change:
    /// `LITH_PROFILE="1920x1080@60 VAAPI" cargo test --release profile -- --ignored --nocapture`.
    /// Add `sound` for a private sound server.
    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "measures for ten seconds; LITH_PROFILE selects size, rate and encoder"]
    fn profile() {
        use shared::capture::packed_frame;
        let wanted = std::env::var("LITH_PROFILE").unwrap_or("1920x1080@60 VAAPI".into());
        let mut words = wanted.split(' ');
        let (size, fps) = words.next().unwrap().split_once('@').unwrap();
        let (width, height) = size.split_once('x').unwrap();
        let (width, height): (u32, u32) = (width.parse().unwrap(), height.parse().unwrap());
        let encoder = words.next().unwrap_or("VAAPI").to_owned();
        let sound = words.next() == Some("sound");
        let buffer = scratch_dir("profile");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 30,
            fps: fps.parse().unwrap(),
            bitrate: 12_000,
            encoder,
            audio: sound,
            ..Settings::default()
        };
        // Compositors pad their rows, so frames are copied row by row.
        let stride = (width as usize * 4).next_multiple_of(256) + 256;
        let texture: Vec<u8> = (0..stride * (height as usize + 120))
            .map(|i| ((i / 4 % stride) ^ (i / stride)) as u8)
            .collect();
        let (copies, gate) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(None)));
        let (timed, seen) = (copies.clone(), gate.clone());
        let mut recorder = FfmpegRecorder::start_in(
            settings,
            buffer.0.clone(),
            move |sender, stop, _, fps, queued: Arc<FrameGate>| {
                *seen.lock().unwrap() = Some(queued.clone());
                let format = queued.delivered(Format {
                    width,
                    height,
                    pixel: "bgra",
                });
                sender
                    .try_send(FrameMessage::Format(format))
                    .map_err(io::Error::other)?;
                let origin = Instant::now();
                let mut index = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let time = origin + Duration::from_secs_f64(f64::from(index) / f64::from(fps));
                    std::thread::sleep(time.saturating_duration_since(Instant::now()));
                    let offset = index as usize % 120 * stride;
                    let bytes = stride * height as usize;
                    let began = Instant::now();
                    if queued.claim(format.size()) {
                        let frame = packed_frame(
                            &queued,
                            &texture,
                            offset,
                            bytes,
                            stride as i32,
                            width,
                            height,
                        )
                        .unwrap();
                        timed.lock().unwrap().push(began.elapsed());
                        if sender.try_send(FrameMessage::Frame(time, frame)).is_err() {
                            queued.release();
                        }
                    }
                    index += 1;
                }
                Ok(())
            },
        );
        // Processor seconds, page faults and resident megabytes of a process.
        let usage = |pid: u32| {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let fields: Vec<f64> = stat
                .rsplit(')')
                .next()
                .unwrap()
                .split_whitespace()
                .map(|field| field.parse().unwrap_or(0.0))
                .collect();
            let field = |number: usize| fields.get(number).copied().unwrap_or(0.0);
            (
                (field(11) + field(12)) / 100.0,
                field(7),
                field(21) * 4096.0 / 1e6,
            )
        };
        let encoder_pid = || recorder.shared.report.lock().unwrap().encoder_pid;
        std::thread::sleep(Duration::from_secs(3));
        copies.lock().unwrap().clear();
        let gate = gate.lock().unwrap().clone().unwrap();
        let (own, dropped) = (std::process::id(), gate.dropped());
        let (before, encoder_before) = (usage(own), usage(encoder_pid().unwrap_or(0)));
        let began = Instant::now();
        let (mut waiting, mut most) = (Vec::new(), (0.0f64, 0.0f64));
        while began.elapsed() < Duration::from_secs(7) {
            std::thread::sleep(Duration::from_millis(5));
            waiting.push(gate.waiting());
            let memory = (usage(own).2, usage(encoder_pid().unwrap_or(0)).2);
            most = (most.0.max(memory.0), most.1.max(memory.1));
        }
        let seconds = began.elapsed().as_secs_f64();
        let (after, encoder_after) = (usage(own), usage(encoder_pid().unwrap_or(0)));
        waiting.sort();
        let mut copies = copies.lock().unwrap().clone();
        copies.sort();
        let at = |part: usize| (copies.len() - 1) * part / 100;
        let millis = |time: Duration| time.as_secs_f64() * 1000.0;
        eprintln!(
            "PROFILE {wanted} | {} | {:.1} fps taken, {} dropped | copy {:.2} ms, 99% {:.2} ms | \
             waiting {} most {} | Lith {:.0}% of a core, {:.0} MB, {:.0} faults/s | FFmpeg {:.0}%, {:.0} MB",
            recorder.report().encoder,
            copies.len() as f64 / seconds,
            gate.dropped() - dropped,
            millis(copies[at(50)]),
            millis(copies[at(99)]),
            waiting[waiting.len() / 2],
            waiting.last().unwrap(),
            (after.0 - before.0) / seconds * 100.0,
            most.0 - texture_megabytes(stride, height),
            (after.1 - before.1) / seconds,
            (encoder_after.0 - encoder_before.0) / seconds * 100.0,
            most.1,
        );
        assert_eq!(recorder.error.lock().unwrap().clone(), None);
        recorder.halt();
    }

    #[cfg(target_os = "linux")]
    fn texture_megabytes(stride: usize, height: u32) -> f64 {
        (stride * (height as usize + 120)) as f64 / 1e6
    }

    #[test]
    fn a_slow_save_never_holds_up_the_recording() {
        let buffer = scratch_dir("slow-save");
        fs::create_dir(buffer.0.join("clips")).unwrap();
        let mut recorder = synthetic(&buffer.0);
        let deadline = Instant::now() + Duration::from_secs(12);
        while recorder.report().available_seconds == 0.0 {
            assert!(Instant::now() < deadline, "no footage");
            std::thread::sleep(Duration::from_millis(25));
        }
        // A save holds this while it links the footage, which a virus scanner can slow down.
        let held = recorder.shared.gate.clone();
        let lock = held.lock().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let before = recorder.report();
        std::thread::sleep(Duration::from_millis(1500));
        let after = recorder.report();
        drop(lock);
        let written = after.written - before.written;
        assert!(written >= 36, "only {written} frames in 1.5 seconds");
        // A recording that waits for the lock loses all but the few frames that can queue. A busy
        // machine can cost some as well, so what was lost before does not count.
        let lost = |from: &BufferReport, to: &BufferReport| {
            (to.dropped - from.dropped, to.skipped - from.skipped)
        };
        let (dropped, skipped) = lost(&before, &after);
        assert!(
            dropped <= 9 && skipped == 0,
            "{dropped} dropped, {skipped} skipped of 45"
        );
        // Several saves in a row do not hold it up either.
        let began = Instant::now();
        for _ in 0..3 {
            recorder.snapshot().unwrap().save().unwrap();
        }
        let due = (began.elapsed().as_secs_f64() * 30.0) as u64;
        let (dropped, skipped) = lost(&after, &recorder.report());
        assert!(
            dropped <= 3 + due / 5 && skipped == 0,
            "{dropped} dropped, {skipped} skipped of {due} during saves"
        );
        assert_eq!(recorder.error.lock().unwrap().clone(), None);
        recorder.stop();
    }

    #[test]
    fn an_unreadable_index_does_not_end_the_recording() {
        let buffer = scratch_dir("unreadable-index");
        let mut recorder = synthetic(&buffer.0);
        let deadline = Instant::now() + Duration::from_secs(12);
        while !recorder.is_active() {
            assert!(Instant::now() < deadline, "never active");
            std::thread::sleep(Duration::from_millis(25));
        }
        let index = recorder.dir.join("segments-000000-000009.csv");
        fs::write(&index, "seg_000000000.ts,2.0,1.0\n").unwrap();
        let error = completed_segments(&recorder.dir, &mut Known::new(), 10).unwrap_err();
        assert!(error.to_string().ends_with("seg_000000000.ts,2.0,1.0"));
        std::thread::sleep(Duration::from_millis(700));
        assert!(recorder.is_active());
        assert_eq!(recorder.error.lock().unwrap().clone(), None);
        fs::remove_file(index).unwrap();
        while recorder.report().available_seconds == 0.0 {
            assert!(Instant::now() < deadline, "footage is never seen again");
            std::thread::sleep(Duration::from_millis(25));
        }
        recorder.stop();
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
    fn restart_skips_numbers_still_listed_after_all_files_are_pruned() {
        let dir = scratch_dir("segment-number");
        let index = dir.0.join(segment_index(0, 0));
        fs::write(&index, "seg_000000000.ts,0.0,2.0\n").unwrap();
        fs::write(dir.0.join("seg_000000000.ts"), [0; 10]).unwrap();
        fs::write(dir.0.join("seg_000000001.ts"), [0; 10]).unwrap();
        assert_eq!(next_segment(&dir.0).unwrap(), 2);

        prune_segments(&dir.0, 2, 10).unwrap();
        remove_unlisted_segments(&dir.0, &mut Known::new(), 1).unwrap();
        assert!(dir.0.join("seg_000000001.ts").exists());
        remove_unlisted_segments(&dir.0, &mut Known::new(), 2).unwrap();
        assert_eq!(next_segment(&dir.0).unwrap(), 1);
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
    fn matching_rates_never_repeat_or_hold_frames_at_any_phase() {
        for phase in 0..10 {
            let mut written = 0;
            let (mut repeated, mut held) = (0, 0);
            for i in 0..600u32 {
                let jitter = f64::from(i.wrapping_mul(2_654_435_761) >> 16) / 65_536.0 * 0.12;
                let slot = f64::from(i) + f64::from(phase) / 10.0 + jitter;
                match repeats_before(slot, written) {
                    Some(repeats) => {
                        repeated += repeats;
                        written += repeats + 1;
                    }
                    None => held += 1,
                }
            }
            // One correction may settle the phase; after that every frame gets its own slot.
            assert!(repeated + held <= 1, "phase {phase}: {repeated} {held}");
        }
        assert_eq!(repeats_before(10.0, 2), Some(7));
        assert_eq!(repeats_before(1.0, 2), None);
    }
    #[test]
    fn settings_bounds() {
        let mut settings = Settings::default();
        assert!(!settings.microphone.enabled);
        assert_eq!(settings.microphone.volume, 100);
        #[cfg(target_os = "linux")]
        assert_eq!(settings.linux_audio_mode, LinuxAudioMode::Monitor);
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
        #[cfg(target_os = "linux")]
        {
            assert_eq!(settings.linux_audio_mode, LinuxAudioMode::Monitor);
            assert!(settings.selected_audio_applications.is_empty());
        }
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
    fn failed_export_leaves_inputs_and_no_clip() {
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
        assert!(export_snapshot(&snapshot, &output, "lith", &[2.0, 2.0], &[]).is_err());
        // The inputs stay and the intermediates are gone.
        assert_eq!(fs::read_dir(&snapshot).unwrap().count(), 2);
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
            .arg(snapshot.join(segment_index(0, 0)))
            .arg(snapshot.join("seg_%09d.ts"))
            .status()
            .unwrap();
        assert!(status.success());
        let (_, segments) = completed_segments(&snapshot, &mut Known::new(), 10).unwrap();
        assert_eq!(segments.len(), 2);
        let durations: Vec<f64> = segments.into_iter().map(|(_, duration)| duration).collect();
        assert_ne!(durations[0], 2.0);
        let tracks = vec!["Desktop audio".to_owned()];
        let path = export_snapshot(&snapshot, &output, "replay", &durations, &tracks).unwrap();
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
        let second = export_snapshot(&snapshot, &output, "replay", &durations, &tracks).unwrap();
        assert_ne!(path, second);
        fs::write(snapshot.join("seg_999999999.ts"), b"corrupt segment").unwrap();
        let mut corrupt = durations.clone();
        corrupt.push(2.0);
        assert!(export_snapshot(&snapshot, &output, "replay", &corrupt, &tracks).is_err());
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
            audio_tracks: tracks,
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

    #[test]
    fn exports_two_frame_segments_without_truncating() {
        let root = std::env::temp_dir().join(format!(
            "lith-export-tail-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let output = root.join("output");
        fs::create_dir_all(&output).unwrap();
        for (name, frames, total, audio) in [
            ("tail", &[120, 2][..], 122, true),
            ("middle", &[120, 2, 120], 242, true),
            ("tail-silent", &[120, 2], 122, false),
            ("middle-silent", &[120, 2, 120], 242, false),
        ] {
            let tracks = vec!["Desktop audio".to_owned(); usize::from(audio)];
            let wrong = vec!["Desktop audio".to_owned(); usize::from(!audio)];
            let snapshot = root.join(name);
            fs::create_dir(&snapshot).unwrap();
            let mut durations = Vec::new();
            for (index, count) in frames.iter().enumerate() {
                let duration = f64::from(*count) / 60.0;
                durations.push(duration);
                let mut command = Command::new("ffmpeg");
                command.args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    if audio {
                        "testsrc2=s=320x180:r=60"
                    } else {
                        "color=s=16x16:r=60"
                    },
                ]);
                if audio {
                    command.args(["-f", "lavfi", "-i", "sine=sample_rate=48000", "-c:a", "aac"]);
                }
                let status = command
                    .args(["-frames:v", &count.to_string(), "-t", &duration.to_string()])
                    .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
                    .arg(snapshot.join(format!("{index:09}.ts")))
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            let path = export_snapshot(&snapshot, &output, name, &durations, &tracks).unwrap();
            let decoded = run_export_tool(
                tokio::process::Command::new("ffprobe")
                    .args(["-v", "error", "-count_frames", "-select_streams", "v:0"])
                    .args(["-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"])
                    .arg(&path),
                Duration::from_secs(10),
            )
            .unwrap();
            assert_eq!(decoded.trim(), total.to_string(), "{name}");
            assert!(export_snapshot(&snapshot, &output, "bad", &durations, &wrong).is_err());
        }
        let snapshot = root.join("tail-silent");
        let mut null = [0xff; TS_PACKET];
        null[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
        fs::write(snapshot.join("000000001.ts"), null.repeat(100)).unwrap();
        let error = export_snapshot(&snapshot, &output, "null-tail", &[2.0, 2.0 / 60.0], &[]);
        // Found by Lith itself, because not every FFmpeg version objects.
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_dir(&output).unwrap().count(), 4);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exports_mixed_audio_with_matching_handler_names() {
        let root = std::env::temp_dir().join(format!(
            "lith-export-tracks-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        for (mode, expected_audio) in [
            (AudioTrackMode::Mixed, vec!["Mixed"]),
            (
                AudioTrackMode::MixedAndSeparate,
                vec!["Mixed", "Desktop audio"],
            ),
        ] {
            let snapshot = root.join(mode.to_string());
            let output = snapshot.join("output");
            fs::create_dir_all(&snapshot).unwrap();
            fs::create_dir(&output).unwrap();
            let segment = snapshot.join("seg_000000000.ts");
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
                    "sine=frequency=440:sample_rate=48000:duration=1",
                ])
                .args(audio_output_args(&[1], None, 100, mode))
                .args([
                    "-c:v", "libx264", "-pix_fmt", "yuv420p", "-t", "1", "-f", "mpegts",
                ])
                .arg(&segment)
                .status()
                .unwrap();
            assert!(status.success(), "{mode}");
            let tracks = audio_output_titles(&["Desktop audio"], mode)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let rendered = export_snapshot(&snapshot, &output, "replay", &[1.0], &tracks).unwrap();
            let probe = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_type:stream_tags=handler_name",
                    "-of",
                    "compact=p=0:nk=0",
                ])
                .arg(rendered)
                .output()
                .unwrap();
            assert!(probe.status.success());
            let streams = String::from_utf8(probe.stdout).unwrap();
            let audio = streams
                .lines()
                .filter(|line| line.starts_with("codec_type=audio"))
                .collect::<Vec<_>>();
            assert_eq!(audio.len(), expected_audio.len(), "{streams}");
            for (stream, title) in audio.iter().zip(expected_audio) {
                assert!(
                    stream.contains(&format!("tag:handler_name={title}")),
                    "{streams}"
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private PipeWire graph with pipewire-pulse"]
    fn isolated_saves_do_not_tear_the_sound() {
        assert_eq!(std::env::var("LITH_ISOLATED_PIPEWIRE").as_deref(), Ok("1"));
        assert!(
            Command::new("pactl")
                .args(["load-module", "module-null-sink", "sink_name=lith-saves"])
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        let player = EncoderProcess(
            Command::new("ffmpeg")
                .args(["-v", "quiet", "-nostdin", "-re", "-f", "lavfi", "-i"])
                .args(["sine=f=440:r=48000", "-af", "volume=4", "-ac", "2"])
                .args(["-f", "pulse", "-device", "lith-saves", "tone"])
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_secs(1));
        let buffer = scratch_dir("saves");
        let settings = Settings {
            output: buffer.0.join("clips"),
            duration: 20,
            encoder: "Software".into(),
            audio_source: "lith-saves.monitor".into(),
            ..Settings::default()
        };
        fs::create_dir(&settings.output).unwrap();
        let mut recorder = FfmpegRecorder::start_in(
            settings,
            buffer.0.clone(),
            counting_capture(0, Arc::default()),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut last = None;
        for ready in [4.0, 6.0, 8.0, 10.0, 12.0, 14.0] {
            while recorder.report().available_seconds < ready {
                assert_eq!(recorder.error.lock().unwrap().clone(), None);
                assert!(Instant::now() < deadline, "no replay");
                std::thread::sleep(Duration::from_millis(20));
            }
            last = Some(recorder.snapshot().unwrap().save().unwrap());
        }
        let report = recorder.report();
        recorder.halt();
        drop(player);
        let decoded = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(last.unwrap())
            .args(["-map", "0:a:0", "-ac", "1", "-ar", "48000"])
            .args(["-f", "f32le", "-"])
            .output()
            .unwrap();
        let problem = String::from_utf8_lossy(&decoded.stderr);
        assert!(
            decoded.status.success(),
            "{:?}: {problem}",
            recorder.take_warning()
        );
        let sound = decoded.stdout;
        recorder.stop();
        let samples: Vec<f64> = sound
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f64::from(f32::from_le_bytes(*bytes)))
            .collect();
        // A pure tone follows from its last two samples. Holes and jumps do not.
        let step = 2.0 * (std::f64::consts::TAU * 440.0 / 48_000.0).cos();
        let edge = 4800;
        let loudest = samples
            .iter()
            .fold(0.0_f64, |most, sample| most.max(sample.abs()));
        let torn = samples[edge..samples.len() - edge]
            .windows(3)
            .filter(|three| (step * three[1] - three[0] - three[2]).abs() > loudest * 0.02)
            .count();
        eprintln!(
            "{:.1} s saved, {torn} torn samples, {:?}, {} frames dropped",
            samples.len() as f64 / 48_000.0,
            report.sound,
            report.dropped
        );
        assert!(samples.len() > 13 * 48_000 && loudest > 0.1);
        assert_eq!(torn, 0);
        assert_eq!(
            (report.sound.gaps, report.sound.lost, report.dropped),
            (0, 0, 0)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a private PipeWire graph with pipewire-pulse"]
    fn isolated_audio_does_not_cost_frames() {
        assert_eq!(std::env::var("LITH_ISOLATED_PIPEWIRE").as_deref(), Ok("1"));
        assert!(
            Command::new("pactl")
                .args(["load-module", "module-null-sink", "sink_name=lith-load"])
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        let run = |fps: u32| {
            let buffer = scratch_dir(&format!("load-{fps}"));
            let settings = Settings {
                output: buffer.0.join("clips"),
                duration: 30,
                fps,
                audio_source: "lith-load.monitor".into(),
                ..Settings::default()
            };
            let mut recorder = FfmpegRecorder::start_in(
                settings,
                buffer.0.clone(),
                |sender, stop, _, fps, queued| {
                    let format = Format {
                        width: 1920,
                        height: 1200,
                        pixel: "bgr0",
                    };
                    sender
                        .try_send(FrameMessage::Format(format))
                        .map_err(io::Error::other)?;
                    let picture = vec![90; 1920 * 1200 * 4];
                    let origin = Instant::now();
                    for index in 0u32.. {
                        let due =
                            origin + Duration::from_secs_f64(f64::from(index) / f64::from(fps));
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if queued.claim(1000) {
                            sender
                                .try_send(FrameMessage::Frame(
                                    Instant::now(),
                                    picture.clone().into(),
                                ))
                                .map_err(io::Error::other)?;
                        }
                    }
                    Ok(())
                },
            );
            let deadline = Instant::now() + Duration::from_secs(20);
            while recorder.report().available_seconds < 10.0 {
                assert_eq!(recorder.error.lock().unwrap().clone(), None);
                assert!(Instant::now() < deadline, "no replay");
                std::thread::sleep(Duration::from_millis(50));
            }
            let report = recorder.report();
            recorder.stop();
            eprintln!(
                "{fps} FPS: {} written, {} dropped",
                report.written, report.dropped
            );
            report.dropped
        };
        // Each run is real time, so they share it.
        let drops = std::thread::scope(|scope| {
            [30, 60]
                .map(|fps| scope.spawn(move || run(fps)))
                .map(|thread| thread.join().unwrap())
        });
        assert_eq!(drops, [0, 0]);
    }
}
