use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const FPS: u64 = 30;
const DEFAULT_RATE: u32 = 48_000;
const QUEUE: usize = 6;

#[derive(Clone, Debug)]
pub(crate) struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub pts: Duration,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreviewState {
    Opening,
    Paused,
    Playing,
    Ended,
    Failed(String),
    Stopped,
}

#[derive(Clone, Debug)]
pub(crate) struct PreviewStatus {
    pub frame: Option<Arc<PreviewFrame>>,
    pub position: Duration,
    pub state: PreviewState,
    pub audio_warning: Option<String>,
}

enum Request {
    Play,
    Pause,
    Seek(Duration),
    Stop,
}

struct Snapshot {
    frame: Option<Arc<PreviewFrame>>,
    position: Duration,
    state: PreviewState,
    audio_warning: Option<String>,
}

pub(crate) struct PreviewPlayer {
    requests: SyncSender<Request>,
    stop: Arc<AtomicBool>,
    snapshot: Arc<Mutex<Snapshot>>,
}

impl PreviewPlayer {
    // The returned handle is cheap to create; probing, device setup and decoder startup stay off the UI thread.
    pub(crate) fn open(file: PathBuf) -> Self {
        let (requests, receiver) = mpsc::sync_channel(8);
        let snapshot = Arc::new(Mutex::new(Snapshot {
            frame: None,
            position: Duration::ZERO,
            state: PreviewState::Opening,
            audio_warning: None,
        }));
        let worker_snapshot = snapshot.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_file = file.clone();
        thread::spawn(move || worker(worker_file, receiver, worker_snapshot, worker_stop));
        Self {
            requests,
            stop,
            snapshot,
        }
    }

    pub(crate) fn play(&self) {
        let _ = self.requests.try_send(Request::Play);
    }

    pub(crate) fn pause(&self) {
        let _ = self.requests.try_send(Request::Pause);
    }

    pub(crate) fn seek(&self, position: Duration) {
        let _ = self.requests.try_send(Request::Seek(position));
    }

    pub(crate) fn poll(&self) -> PreviewStatus {
        let snapshot = self.snapshot.lock().unwrap();
        PreviewStatus {
            frame: snapshot.frame.clone(),
            position: snapshot.position,
            state: snapshot.state.clone(),
            audio_warning: snapshot.audio_warning.clone(),
        }
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.requests.try_send(Request::Stop);
    }
}

impl Drop for PreviewPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.requests.try_send(Request::Stop);
    }
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        // Windows refuses while a decoder that was just stopped still has the file open.
        for _ in 0..250 {
            match std::fs::remove_file(&self.0) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => return,
            }
        }
    }
}

struct AudioClock {
    generation: AtomicUsize,
    samples: AtomicU64,
    playing: AtomicBool,
    rate: AtomicU64,
}

struct AudioPacket(usize, Vec<f32>);

enum VideoMessage {
    Frame(usize, u64, Vec<u8>),
    End(usize),
    Error(usize, String),
}

enum VideoPoll {
    Frame(u64, Vec<u8>),
    End,
    Empty,
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn worker(
    file: PathBuf,
    requests: Receiver<Request>,
    snapshot: Arc<Mutex<Snapshot>>,
    stop: Arc<AtomicBool>,
) {
    let _remove_preview = RemoveOnDrop(file.clone());
    let result = run(&file, requests, &snapshot, &stop);
    if let Err(error) = result {
        snapshot.lock().unwrap().state = PreviewState::Failed(error);
    }
}

fn run(
    file: &Path,
    requests: Receiver<Request>,
    snapshot: &Arc<Mutex<Snapshot>>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let (width, height, has_audio, duration) = probe(file)?;
    let (audio_tx, audio_rx) = mpsc::sync_channel::<AudioPacket>(QUEUE);
    let audio_error = Arc::new(Mutex::new(None));
    let clock = Arc::new(AudioClock {
        generation: AtomicUsize::new(0),
        samples: AtomicU64::new(0),
        playing: AtomicBool::new(false),
        rate: AtomicU64::new(u64::from(DEFAULT_RATE)),
    });
    let (stream, audio_warning, rate) = if has_audio {
        match output_stream(audio_rx, clock.clone()) {
            Ok((stream, rate)) => (Some(stream), None, rate),
            Err(error) => (None, Some(error), DEFAULT_RATE),
        }
    } else {
        (None, None, DEFAULT_RATE)
    };
    let audio_enabled = stream.is_some();
    if let Some(stream) = &stream {
        stream.play().map_err(|error| error.to_string())?;
    }
    let (video_tx, video_rx) = mpsc::sync_channel::<VideoMessage>(3);
    let mut generation = 0;
    let mut base = Duration::ZERO;
    let mut origin = Duration::ZERO;
    let mut playing = false;
    let mut started = Instant::now();
    let mut children: Vec<KillOnDrop> = Vec::new();
    let mut video_worker = None;
    let mut audio_worker = None;
    let mut pending = None;
    let mut ended = false;
    snapshot.lock().unwrap().audio_warning = audio_warning.clone();
    let launch = |at: Duration,
                  generation: usize,
                  children: &mut Vec<KillOnDrop>,
                  video_worker: &mut Option<thread::JoinHandle<()>>,
                  audio_worker: &mut Option<thread::JoinHandle<()>>|
     -> Result<(), String> {
        for child in children.iter_mut() {
            let _ = child.0.kill();
            let _ = child.0.wait();
        }
        children.clear();
        if let Some(worker) = video_worker.take() {
            let _ = worker.join();
        }
        if let Some(worker) = audio_worker.take() {
            let _ = worker.join();
        }
        clock.generation.store(generation, Ordering::Release);
        clock.samples.store(0, Ordering::Release);
        let mut video = crate::platform::tool("ffmpeg");
        video
            .args(["-hide_banner", "-loglevel", "error", "-ss"])
            .arg(format!("{:.9}", at.as_secs_f64()))
            .args(["-i"])
            .arg(file)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-vf",
                "scale=in_range=auto:out_range=full",
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = video.spawn().map_err(|error| error.to_string())?;
        let stdout = child.stdout.take().ok_or("FFmpeg video pipe unavailable")?;
        children.push(KillOnDrop(child));
        let tx = video_tx.clone();
        let frame_clock = clock.clone();
        *video_worker = Some(thread::spawn(move || {
            let mut stdout = stdout;
            let frame_len = width as usize * height as usize * 4;
            let mut index = 0;
            loop {
                let mut rgba = vec![0; frame_len];
                let message = match stdout.read_exact(&mut rgba) {
                    Ok(()) => VideoMessage::Frame(generation, index, rgba),
                    Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                        if !send_video(&tx, &frame_clock, generation, VideoMessage::End(generation))
                        {
                            return;
                        }
                        return;
                    }
                    Err(error) => {
                        let _ = send_video(
                            &tx,
                            &frame_clock,
                            generation,
                            VideoMessage::Error(generation, error.to_string()),
                        );
                        return;
                    }
                };
                if !send_video(&tx, &frame_clock, generation, message) {
                    return;
                }
                index += 1;
            }
        }));
        if audio_enabled {
            let mut audio = crate::platform::tool("ffmpeg");
            audio
                .args(["-hide_banner", "-loglevel", "error", "-ss"])
                .arg(format!("{:.9}", at.as_secs_f64()))
                .args(["-i"])
                .arg(file)
                .args(["-map", "0:a:0", "-vn", "-sn", "-ac", "2", "-ar"])
                .arg(rate.to_string())
                .args(["-f", "f32le", "pipe:1"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut child = audio.spawn().map_err(|error| error.to_string())?;
            let stdout = child.stdout.take().ok_or("FFmpeg audio pipe unavailable")?;
            children.push(KillOnDrop(child));
            let tx = audio_tx.clone();
            let audio_clock = clock.clone();
            let worker_error = audio_error.clone();
            *audio_worker = Some(thread::spawn(move || {
                let mut stdout = stdout;
                let mut bytes = vec![0; 4096 * 4];
                loop {
                    let mut read = 0;
                    while read < bytes.len() {
                        match stdout.read(&mut bytes[read..]) {
                            Ok(0) => {
                                let complete = read / 4 * 4;
                                if complete > 0 {
                                    let _ = send_audio(
                                        &tx,
                                        &audio_clock,
                                        generation,
                                        &bytes[..complete],
                                    );
                                }
                                return;
                            }
                            Err(error) => {
                                *worker_error.lock().unwrap() = Some(error.to_string());
                                return;
                            }
                            Ok(size) => read += size,
                        }
                    }
                    if !send_audio(&tx, &audio_clock, generation, &bytes) {
                        return;
                    }
                }
            }));
        }
        Ok(())
    };
    launch(
        base,
        generation,
        &mut children,
        &mut video_worker,
        &mut audio_worker,
    )?;
    let mut current_frame = None;
    loop {
        match requests.recv_timeout(Duration::from_millis(4)) {
            Ok(Request::Stop) => break,
            Ok(Request::Play) => {
                if !playing && audio_enabled {
                    clock.samples.store(0, Ordering::Release);
                }
                if !playing {
                    playing = true;
                    started = Instant::now();
                    clock.playing.store(true, Ordering::Release);
                }
            }
            Ok(Request::Pause) => {
                if playing {
                    if audio_enabled {
                        clock.playing.store(false, Ordering::Release);
                    }
                    base = position(base, started, &clock, audio_enabled);
                }
                playing = false;
                clock.samples.store(0, Ordering::Release);
                clock.playing.store(false, Ordering::Release);
            }
            Ok(Request::Seek(at)) => {
                base = at.min(duration);
                origin = base;
                generation += 1;
                clock.generation.store(generation, Ordering::Release);
                current_frame = None;
                pending = None;
                ended = false;
                launch(
                    base,
                    generation,
                    &mut children,
                    &mut video_worker,
                    &mut audio_worker,
                )?;
                started = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Some(error) = audio_error.lock().unwrap().take() {
            return Err(format!("FFmpeg preview audio decode failed: {error}"));
        }
        let now = position(base, started, &clock, audio_enabled).min(duration);
        if audio_enabled {
            clock.playing.store(playing, Ordering::Release);
        }
        if pending.is_none() {
            match receive_video(&video_rx, generation)? {
                VideoPoll::Frame(index, rgba) => pending = Some((generation, index, rgba)),
                VideoPoll::End => ended = true,
                VideoPoll::Empty => {}
            }
        }
        // Keep the first future frame; replacing it on every poll would skip ahead while paused.
        while let Some((frame_generation, index, rgba)) = pending.take() {
            if frame_generation != generation {
                match receive_video(&video_rx, generation)? {
                    VideoPoll::Frame(index, rgba) => pending = Some((generation, index, rgba)),
                    VideoPoll::End => {
                        ended = true;
                        break;
                    }
                    VideoPoll::Empty => break,
                }
                continue;
            }
            let pts = origin + Duration::from_secs_f64(index as f64 / FPS as f64);
            if pts > now + Duration::from_millis(8) {
                pending = Some((frame_generation, index, rgba));
                break;
            }
            current_frame = Some(Arc::new(PreviewFrame {
                width,
                height,
                pts,
                rgba,
            }));
            match receive_video(&video_rx, generation)? {
                VideoPoll::Frame(index, rgba) => pending = Some((generation, index, rgba)),
                VideoPoll::End => {
                    ended = true;
                    break;
                }
                VideoPoll::Empty => break,
            }
        }
        let state = if ended || now >= duration {
            PreviewState::Ended
        } else if playing {
            PreviewState::Playing
        } else {
            PreviewState::Paused
        };
        let mut state_snapshot = snapshot.lock().unwrap();
        state_snapshot.frame = current_frame.clone();
        state_snapshot.position = now;
        state_snapshot.state = state;
    }
    clock.playing.store(false, Ordering::Release);
    clock.generation.fetch_add(1, Ordering::AcqRel);
    drop(stream);
    for child in children.iter_mut() {
        let _ = child.0.kill();
        let _ = child.0.wait();
    }
    if let Some(worker) = video_worker {
        let _ = worker.join();
    }
    if let Some(worker) = audio_worker {
        let _ = worker.join();
    }
    snapshot.lock().unwrap().state = PreviewState::Stopped;
    Ok(())
}

fn send_audio(
    tx: &SyncSender<AudioPacket>,
    clock: &AudioClock,
    generation: usize,
    bytes: &[u8],
) -> bool {
    let samples = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes(*sample))
        .collect();
    let mut packet = AudioPacket(generation, samples);
    loop {
        if clock.generation.load(Ordering::Acquire) != generation {
            return false;
        }
        match tx.try_send(packet) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(value)) => {
                packet = value;
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn send_video(
    tx: &SyncSender<VideoMessage>,
    clock: &AudioClock,
    generation: usize,
    mut packet: VideoMessage,
) -> bool {
    loop {
        if clock.generation.load(Ordering::Acquire) != generation {
            return false;
        }
        match tx.try_send(packet) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(value)) => {
                packet = value;
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn receive_video(rx: &Receiver<VideoMessage>, generation: usize) -> Result<VideoPoll, String> {
    loop {
        match rx.try_recv() {
            Ok(VideoMessage::Frame(frame_generation, index, rgba))
                if frame_generation == generation =>
            {
                return Ok(VideoPoll::Frame(index, rgba));
            }
            Ok(VideoMessage::End(frame_generation)) if frame_generation == generation => {
                return Ok(VideoPoll::End);
            }
            Ok(VideoMessage::Error(frame_generation, error)) if frame_generation == generation => {
                return Err(format!("FFmpeg preview video decode failed: {error}"));
            }
            Ok(_) => continue,
            Err(TryRecvError::Disconnected) => return Ok(VideoPoll::End),
            Err(TryRecvError::Empty) => return Ok(VideoPoll::Empty),
        }
    }
}

fn position(base: Duration, started: Instant, clock: &AudioClock, audio: bool) -> Duration {
    if audio {
        base + Duration::from_secs_f64(
            clock.samples.load(Ordering::Acquire) as f64
                / clock.rate.load(Ordering::Acquire).max(1) as f64,
        )
    } else if clock.playing.load(Ordering::Acquire) {
        base + started.elapsed()
    } else {
        base
    }
}

fn probe(file: &Path) -> Result<(u32, u32, bool, Duration), String> {
    let output = crate::platform::tool("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,width,height:format=duration",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(file)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err("Could not inspect preview media".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let width = field(&text, "width=")?
        .parse::<u32>()
        .map_err(|error| error.to_string())?;
    let height = field(&text, "height=")?
        .parse::<u32>()
        .map_err(|error| error.to_string())?;
    let duration = field(&text, "duration=")?
        .parse::<f64>()
        .map_err(|error| error.to_string())?;
    if width == 0
        || height == 0
        || width > 640
        || height > 640
        || !duration.is_finite()
        || duration <= 0.0
    {
        return Err("Preview dimensions or duration are invalid".into());
    }
    Ok((
        width,
        height,
        text.lines().any(|line| line == "codec_type=audio"),
        Duration::from_secs_f64(duration),
    ))
}

fn field<'a>(text: &'a str, prefix: &str) -> Result<&'a str, String> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .ok_or_else(|| format!("Preview is missing {}", prefix.trim_end_matches('=')))
}

fn output_stream(
    receiver: Receiver<AudioPacket>,
    clock: Arc<AudioClock>,
) -> Result<(cpal::Stream, u32), String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("No default audio output device")?;
    let config = device
        .supported_output_configs()
        .map_err(|error| error.to_string())?
        .filter(|range| range.sample_format() == cpal::SampleFormat::F32 && range.channels() == 2)
        .find_map(|range| range.try_with_standard_sample_rate())
        .ok_or("Audio device has no standard stereo float output config")?;
    let rate = config.sample_rate();
    clock.rate.store(u64::from(rate), Ordering::Release);
    let packets = receiver;
    let mut current = Vec::new();
    let mut offset = 0;
    let mut current_generation = usize::MAX;
    let stream = device
        .build_output_stream(
            config.config(),
            move |output: &mut [f32], _| {
                for chunk in output.chunks_mut(2) {
                    if !clock.playing.load(Ordering::Acquire) {
                        chunk.fill(0.0);
                        continue;
                    }
                    let generation = clock.generation.load(Ordering::Acquire);
                    if current_generation != generation {
                        current.clear();
                        offset = 0;
                        current_generation = generation;
                    }
                    if offset >= current.len() {
                        loop {
                            match packets.try_recv() {
                                Ok(AudioPacket(packet_generation, samples))
                                    if packet_generation == generation =>
                                {
                                    current = samples;
                                    offset = 0;
                                    break;
                                }
                                Ok(_) => continue,
                                Err(_) => {
                                    current.clear();
                                    offset = 0;
                                    break;
                                }
                            }
                        }
                    }
                    if offset + 1 < current.len() {
                        chunk[0] = current[offset];
                        chunk[1] = current[offset + 1];
                        offset += 2;
                        clock.samples.fetch_add(1, Ordering::Release);
                    } else {
                        chunk.fill(0.0);
                    }
                }
            },
            |_| {},
            None,
        )
        .map_err(|error| error.to_string())?;
    Ok((stream, rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::thread;

    #[test]
    fn consumed_audio_samples_are_the_media_clock() {
        let clock = AudioClock {
            generation: AtomicUsize::new(0),
            samples: AtomicU64::new(96_000),
            playing: AtomicBool::new(true),
            rate: AtomicU64::new(u64::from(DEFAULT_RATE)),
        };
        assert_eq!(
            position(Duration::from_millis(250), Instant::now(), &clock, true),
            Duration::from_millis(2250)
        );
        clock.samples.store(0, Ordering::Release);
        assert_eq!(
            position(Duration::from_millis(250), Instant::now(), &clock, true),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn invalid_preview_reports_failure_and_is_removed() {
        let file = std::env::temp_dir().join(format!(
            "lith-preview-invalid-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&file, b"not an mp4").unwrap();
        let player = PreviewPlayer::open(file.clone());
        for _ in 0..250 {
            if matches!(player.poll().state, PreviewState::Failed(_)) {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        assert!(matches!(player.poll().state, PreviewState::Failed(_)));
        drop(player);
        for _ in 0..250 {
            if !file.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        assert!(!file.exists());
    }

    #[test]
    fn synthetic_video_pause_seek_and_stop() {
        let file =
            std::env::temp_dir().join(format!("lith-preview-test-{}.mp4", std::process::id()));
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=64x36:rate=30",
                "-t",
                "2",
                "-an",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-y",
            ])
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        let player = PreviewPlayer::open(file.clone());
        for _ in 0..250 {
            if player.poll().state != PreviewState::Opening {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        player.play();
        for _ in 0..250 {
            if player.poll().position >= Duration::from_millis(200) {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        let before_pause = player.poll().position;
        player.pause();
        thread::sleep(Duration::from_millis(80));
        let paused = player.poll().position;
        assert!(paused.abs_diff(before_pause) < Duration::from_millis(30));
        player.seek(Duration::from_secs(1));
        for _ in 0..250 {
            if player.poll().frame.is_some() && player.poll().position >= Duration::from_secs(1) {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        let sought = player.poll();
        assert!(sought.frame.is_some());
        assert!(sought.position >= Duration::from_secs(1));
        assert!(sought.frame.as_ref().unwrap().pts >= Duration::from_secs(1));
        assert!(sought.frame.as_ref().unwrap().pts < Duration::from_millis(1034));
        player.stop();
        for _ in 0..250 {
            if player.poll().state == PreviewState::Stopped {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(player.poll().state, PreviewState::Stopped);
        drop(player);
        for _ in 0..1500 {
            if !file.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        assert!(!file.exists());
    }
}
