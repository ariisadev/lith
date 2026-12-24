use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::{Choice, ChoiceEnum, SpaTypes};
use std::fs::{self, File};
use std::io::{self, Write};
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
    pub filename_prefix: String,
}

impl Default for Settings {
    fn default() -> Self {
        let output = std::env::var_os("XDG_VIDEOS_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Videos")))
            .unwrap_or_else(|| PathBuf::from("."))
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
            audio: false,
            audio_source: "@DEFAULT_MONITOR@".into(),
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

pub fn socket_path() -> io::Result<PathBuf> {
    Ok(buffer_root()?.join("lith.sock"))
}

fn unique_buffer_dir() -> io::Result<PathBuf> {
    let root = buffer_root()?;
    for entry in fs::read_dir(&root)?.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(pid) = name
            .strip_prefix("buffer-")
            .and_then(|s| s.split('-').next())
            .and_then(|s| s.parse::<u32>().ok())
            && !Path::new("/proc").join(pid.to_string()).exists()
            && entry.file_type()?.is_dir()
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    for nonce in 0..1000 {
        let path = root.join(format!("buffer-{}-{nonce}", std::process::id()));
        #[cfg(unix)]
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.create(&path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "unable to create a unique buffer",
    ))
}

fn ffmpeg_ok(args: &[&str]) -> bool {
    let Ok(mut child) = Command::new("ffmpeg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            Ok(None) if start.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn encoder(settings: &Settings) -> io::Result<(String, Vec<String>)> {
    let software = || {
        ffmpeg_ok(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=128x128:r=1",
            "-frames:v",
            "1",
            "-c:v",
            "libx264",
            "-f",
            "null",
            "-",
        ])
    };
    if settings.encoder == "Software" {
        return software()
            .then_some((
                "Software".into(),
                vec![
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "veryfast".into(),
                ],
            ))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "libx264 encoder is unavailable")
            });
    }
    let vaapi = fs::read_dir("/dev/dri")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|s| s.to_string_lossy().starts_with("renderD"))
                && ffmpeg_ok(&[
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-vaapi_device",
                    &path.to_string_lossy(),
                    "-f",
                    "lavfi",
                    "-i",
                    "color=s=128x128:r=1",
                    "-frames:v",
                    "1",
                    "-vf",
                    "format=nv12,hwupload",
                    "-c:v",
                    "h264_vaapi",
                    "-f",
                    "null",
                    "-",
                ])
        });
    let nvenc = || {
        ffmpeg_ok(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=128x128:r=1",
            "-frames:v",
            "1",
            "-c:v",
            "h264_nvenc",
            "-f",
            "null",
            "-",
        ])
    };
    match settings.encoder.as_str() {
        "Auto" | "VAAPI" if vaapi.is_some() => Ok((
            "VAAPI".into(),
            vec![
                "-vaapi_device".into(),
                vaapi.unwrap().to_string_lossy().into_owned(),
                "-vf".into(),
                "format=nv12,hwupload".into(),
                "-c:v".into(),
                "h264_vaapi".into(),
            ],
        )),
        "Auto" | "NVENC" if nvenc() => {
            Ok(("NVENC".into(), vec!["-c:v".into(), "h264_nvenc".into()]))
        }
        "Auto" if software() => Ok((
            "Software".into(),
            vec![
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "veryfast".into(),
            ],
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            if settings.encoder == "Auto" {
                "no usable H.264 encoder found"
            } else {
                "selected hardware encoder is unavailable"
            },
        )),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    width: u32,
    height: u32,
    pixel: &'static str,
}

enum FrameMessage {
    Format(Format),
    Frame(Instant, Vec<u8>),
    Stop,
}

fn packed_frame(
    bytes: &[u8],
    offset: usize,
    size: usize,
    stride: i32,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    let row = (width as usize).checked_mul(4)?;
    let pitch = if stride == 0 {
        row
    } else {
        stride.unsigned_abs() as usize
    };
    if pitch < row
        || height == 0
        || (height as usize - 1).checked_mul(pitch)?.checked_add(row)? > size
    {
        return None;
    }
    let distance = (height as usize - 1).checked_mul(pitch)?;
    let last = if stride < 0 {
        offset.checked_sub(distance)?
    } else {
        offset.checked_add(distance)?
    };
    if offset.max(last).checked_add(row)? > bytes.len() {
        return None;
    }
    let mut out = vec![0; row.checked_mul(height as usize)?];
    for y in 0..height as usize {
        let start = if stride < 0 {
            offset.checked_sub(y.checked_mul(pitch)?)?
        } else {
            offset.checked_add(y.checked_mul(pitch)?)?
        };
        if start.checked_add(row)? > bytes.len() {
            return None;
        }
        out[y * row..(y + 1) * row].copy_from_slice(&bytes[start..start + row]);
    }
    Some(out)
}

fn capture(
    fd: OwnedFd,
    node_id: u32,
    sender: mpsc::SyncSender<FrameMessage>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    fps: u32,
    queued: Arc<AtomicBool>,
) -> io::Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopBox::new(None).map_err(pw_error)?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None).map_err(pw_error)?;
    let core = context.connect_fd(fd, None).map_err(pw_error)?;
    let stream = pw::stream::StreamBox::new(&core, "lith-capture", pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen",
    }).map_err(pw_error)?;
    let mut next_frame: Option<Instant> = None;
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let listener = stream
        .add_local_listener_with_user_data(None::<Format>)
        .state_changed({
            let error = error.clone();
            let stop = stop.clone();
            move |_, _, old, new| {
                let message = match new {
                    pw::stream::StreamState::Error(message) => Some(message),
                    pw::stream::StreamState::Unconnected
                        if old != pw::stream::StreamState::Unconnected =>
                    {
                        Some("PipeWire capture disconnected".into())
                    }
                    _ => None,
                };
                if let Some(message) = message {
                    *error.lock().unwrap() = Some(message);
                    stop.store(true, Ordering::Relaxed);
                }
            }
        })
        .param_changed({
            let sender = sender.clone();
            let error = error.clone();
            let stop = stop.clone();
            move |_, format, id, pod| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let Some(pod) = pod else {
                    return;
                };
                let mut info = VideoInfoRaw::new();
                if info.parse(pod).is_err() {
                    *error.lock().unwrap() = Some("unsupported PipeWire format".into());
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
                let pixel = match info.format() {
                    VideoFormat::BGRx => "bgr0",
                    VideoFormat::BGRA => "bgra",
                    _ => {
                        *error.lock().unwrap() = Some("unsupported PipeWire pixel format".into());
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                };
                let size = info.size();
                if size.width < 2 || size.height < 2 || size.width > 7680 || size.height > 4320 {
                    *error.lock().unwrap() = Some("invalid capture size".into());
                    stop.store(true, Ordering::Relaxed);
                    return;
                }
                let next = Format {
                    width: size.width,
                    height: size.height,
                    pixel,
                };
                if *format == Some(next) {
                    return;
                }
                *format = Some(next);
                if sender.try_send(FrameMessage::Format(next)).is_err() {
                    *error.lock().unwrap() = Some("capture format update was lost".into());
                    stop.store(true, Ordering::Relaxed);
                }
            }
        })
        .process(move |stream, format| {
            if let Some(mut buffer) = stream.dequeue_buffer() {
                let Some(format) = *format else {
                    return;
                };
                let now = Instant::now();
                if next_frame.is_some_and(|due| now < due) {
                    return;
                }
                if queued.swap(true, Ordering::Relaxed) {
                    return;
                }
                let mut sent = false;
                if let Some(data) = buffer.datas_mut().first_mut() {
                    let chunk = data.chunk();
                    let (offset, size, stride) = (
                        chunk.offset() as usize,
                        chunk.size() as usize,
                        chunk.stride(),
                    );
                    if let Some(bytes) = data.data()
                        && let Some(frame) =
                            packed_frame(bytes, offset, size, stride, format.width, format.height)
                        && sender.try_send(FrameMessage::Frame(now, frame)).is_ok()
                    {
                        sent = true;
                        let due = next_frame.unwrap_or(now);
                        next_frame = Some(if now.duration_since(due) >= interval {
                            now + interval
                        } else {
                            due + interval
                        });
                    }
                }
                if !sent {
                    queued.store(false, Ordering::Relaxed);
                }
            }
        })
        .register()
        .map_err(pw_error)?;
    let obj = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            Property {
                key: FormatProperties::MediaType.as_raw(),
                flags: PropertyFlags::empty(),
                value: Value::Id(pw::spa::utils::Id(MediaType::Video.as_raw())),
            },
            Property {
                key: FormatProperties::MediaSubtype.as_raw(),
                flags: PropertyFlags::empty(),
                value: Value::Id(pw::spa::utils::Id(MediaSubtype::Raw.as_raw())),
            },
            Property {
                key: FormatProperties::VideoFormat.as_raw(),
                flags: PropertyFlags::empty(),
                value: Value::Choice(ChoiceValue::Id(Choice(
                    pw::spa::utils::ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: pw::spa::utils::Id(VideoFormat::BGRx.as_raw()),
                        alternatives: vec![
                            pw::spa::utils::Id(VideoFormat::BGRx.as_raw()),
                            pw::spa::utils::Id(VideoFormat::BGRA.as_raw()),
                        ],
                    },
                ))),
            },
        ],
    };
    let bytes = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
        .map_err(pw_error)?
        .0
        .into_inner();
    let pod = Pod::from_bytes(&bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid PipeWire format pod"))?;
    stream
        .connect(
            pw::spa::utils::Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [pod],
        )
        .map_err(pw_error)?;
    while !stop.load(Ordering::Relaxed) {
        mainloop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)));
    }
    drop(listener);
    Ok(())
}

fn pw_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

fn spawn_encoder(
    dir: &Path,
    format: Format,
    settings: &Settings,
    encoder_args: &[String],
    segment_start: u32,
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
    if settings.audio {
        command.args([
            "-thread_queue_size",
            "64",
            "-f",
            "pulse",
            "-i",
            &settings.audio_source,
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            "-af",
            "aresample=async=1000:first_pts=0",
            "-shortest",
        ]);
    }
    let mut args = encoder_args.to_vec();
    let scale = if let (Some(w), Some(h)) = (settings.width, settings.height) {
        Some(format!("scale={w}:{h}"))
    } else if !format.width.is_multiple_of(2) || !format.height.is_multiple_of(2) {
        Some("scale=trunc(iw/2)*2:trunc(ih/2)*2".into())
    } else {
        None
    };
    if let Some(scale) = scale {
        if let Some(index) = args.iter().position(|arg| arg == "-vf") {
            args[index + 1] = format!("{scale},{}", args[index + 1]);
        } else {
            command.args(["-vf", &scale]);
        }
    }
    if !args.iter().any(|arg| arg == "h264_vaapi") {
        command.args(["-pix_fmt", "yuv420p"]);
    }
    command
        .args(&args)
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

fn segment_time_delta(fps: u32) -> String {
    format!("{:.6}", 0.5 / f64::from(fps))
}

fn audio_available(source: &str) -> bool {
    ffmpeg_ok(&[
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
    while !remaining.is_empty() {
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "recording stopped",
            ));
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
    process: &mut EncoderProcess,
    frame: &[u8],
    stop: &AtomicBool,
    audio: bool,
) -> io::Result<()> {
    write_frame(&mut process.0, frame, stop).map_err(|error| {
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
    let (selected, args) = encoder(&settings)?;
    if settings.audio && !audio_available(&settings.audio_source) {
        *warning.lock().unwrap() =
            Some("Audio source unavailable; recording without audio.".into());
        settings.audio = false;
    }
    let audio = if settings.audio {
        settings.audio_source.clone()
    } else {
        "Off".into()
    };
    {
        let mut report = report.lock().unwrap();
        report.encoder = selected.clone();
        report.audio = audio;
    }
    let mut child: Option<EncoderProcess> = None;
    let mut format: Option<Format> = None;
    let mut start: Option<Instant> = None;
    let mut written = 0u64;
    let mut last_frame: Option<Vec<u8>> = None;
    let segment_count = settings.duration.div_ceil(SEGMENT_SECONDS) as usize;
    let mut last_cleanup = Instant::now();
    let first_frame_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(FrameMessage::Format(next)) => {
                if format.is_some_and(|old| old != next) {
                    return Err(io::Error::other(
                        "PipeWire format changed during recording; restart the buffer",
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
                    child = Some(EncoderProcess(spawn_encoder(
                        &dir, next, &settings, &args, 0,
                    )?));
                }
            }
            Ok(FrameMessage::Frame(time, frame)) => {
                queued.store(false, Ordering::Relaxed);
                let Some(process) = child.as_mut() else {
                    continue;
                };
                let began = *start.get_or_insert_with(Instant::now);
                let target = (time.saturating_duration_since(began).as_secs_f64()
                    * settings.fps as f64)
                    .floor() as u64;
                if target < written {
                    continue;
                }
                check_backlog(target, written, settings.fps)?;
                while written < target {
                    if let Some(previous) = &last_frame {
                        if let Err(e) =
                            write_recording_frame(process, previous, &stop, settings.audio)
                        {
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
                write_recording_frame(process, &frame, &stop, settings.audio)?;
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
                        && let Some(status) = process.0.try_wait()?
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
                            "No valid PipeWire frame received within ten seconds",
                        ));
                    }
                }
                if let (Some(process), Some(began), Some(frame)) = (&mut child, start, &last_frame)
                {
                    let target =
                        (began.elapsed().as_secs_f64() * settings.fps as f64).floor() as u64;
                    check_backlog(target, written, settings.fps)?;
                    while written <= target {
                        if let Err(e) = write_recording_frame(process, frame, &stop, settings.audio)
                        {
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
        drop(process.0.stdin.take());
        let began = Instant::now();
        loop {
            if let Some(status) = process.0.try_wait()? {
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
    pub fn start(fd: OwnedFd, node_id: u32, settings: Settings) -> io::Result<Self> {
        settings.validate()?;
        fs::create_dir_all(&settings.output)?;
        let dir = unique_buffer_dir()?;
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
                        *error.lock().unwrap() = Some(e.to_string());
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
                if let Err(e) = capture(
                    fd,
                    node_id,
                    sender,
                    stop.clone(),
                    error.clone(),
                    fps,
                    queued,
                ) {
                    *error.lock().unwrap() = Some(e.to_string());
                    stop.store(true, Ordering::Relaxed);
                }
            })
        };
        Ok(Self {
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
        })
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
        let snapshot = ClipSnapshot {
            dir: unique_buffer_dir()?,
            output: self.settings.output.clone(),
            prefix: self.settings.filename_prefix.clone(),
            segments: files.iter().map(|(_, duration)| *duration).collect(),
        };
        for (index, (file, _)) in files.iter().enumerate() {
            fs::hard_link(file, snapshot.dir.join(format!("{index:09}.ts")))?;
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
}

impl ClipSnapshot {
    pub fn save(self) -> io::Result<PathBuf> {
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
    #[cfg(unix)]
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(&temp_dir)?;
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
            match fs::hard_link(&temp, &path) {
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
        assert!(settings.validate().is_ok());
        settings.fps = 0;
        assert!(settings.validate().is_err());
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
        let mut corrupt = durations;
        corrupt.push(2.0);
        assert!(export_snapshot(&snapshot, &output, "replay", &corrupt).is_err());
        assert_eq!(fs::read_dir(&output).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }
}
