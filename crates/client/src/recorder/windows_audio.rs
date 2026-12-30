use super::audio_timeline::{
    DEVICE_JITTER, DeviceClock, MicrophoneMute, Packet, SampleClock, SoundHealth, Timeline,
    TimelineEnd,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::{
    Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
};

pub const DEFAULT: &str = "@DEFAULT_MONITOR@";
pub const DEFAULT_MICROPHONE: &str = "@DEFAULT_SOURCE@";
/// Two seconds of the usual 10 ms blocks, as long as video may wait for an encoder that is held up.
const QUEUE: usize = 200;
/// What Windows keeps for a callback that is late.
const BUFFER: Duration = Duration::from_millis(200);
/// Time between two attempts to connect to a device.
const RETRY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    label: String,
}

#[cfg(test)]
impl Device {
    pub fn of(id: &str) -> Self {
        Self {
            id: id.into(),
            label: id.into(),
        }
    }
}

impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

fn label(device: &cpal::Device) -> String {
    device
        .description()
        .map_or_else(|_| "Playback device".into(), |d| d.name().into())
}

pub fn devices() -> Result<Vec<Device>, String> {
    let host = cpal::default_host();
    let mut list = vec![Device {
        id: DEFAULT.into(),
        label: "Default playback device".into(),
    }];
    for device in host.output_devices().map_err(|e| e.to_string())? {
        if let Ok(id) = device.id() {
            list.push(Device {
                id: id.to_string(),
                label: label(&device),
            });
        }
    }
    Ok(list)
}

pub fn microphone_devices() -> Result<Vec<Device>, String> {
    let host = cpal::default_host();
    let mut list = vec![Device {
        id: DEFAULT_MICROPHONE.into(),
        label: "Default microphone".into(),
    }];
    for device in host.input_devices().map_err(|e| e.to_string())? {
        if let Ok(id) = device.id() {
            list.push(Device {
                id: id.to_string(),
                label: device
                    .description()
                    .map_or_else(|_| "Microphone".into(), |d| d.name().into()),
            });
        }
    }
    Ok(list)
}

/// How the samples of a device look. An encoder run cannot change it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    format: &'static str,
    rate: u32,
    channels: u16,
    frame_bytes: usize,
}

/// What most Windows devices use, for a track whose device is not there yet.
const USUAL: Shape = Shape {
    format: "f32le",
    rate: 48_000,
    channels: 2,
    frame_bytes: 8,
};

/// The last format of each source, for when it is not there while an encoder starts. Otherwise a
/// device that comes and goes would ask for another encoder each time.
static SEEN: Mutex<BTreeMap<(String, bool), Shape>> = Mutex::new(BTreeMap::new());

/// A device that delivers sound from `play` until this is dropped.
struct Connection {
    name: String,
    shape: Shape,
    /// Says why, once the device is gone or is not the default any more.
    lost: Receiver<String>,
    /// Not before the format is known to fit. Also keeps the device's stream.
    play: Box<dyn Fn() -> io::Result<()> + Send>,
}

/// Connects to the device that is wanted now.
type Connect = Box<dyn FnMut(&SyncSender<Packet>) -> io::Result<Connection> + Send>;

pub(super) struct AudioInput {
    pub name: String,
    pub path: String,
    pub format: &'static str,
    pub rate: u32,
    pub channels: u16,
    start: Option<SyncSender<Instant>>,
    end: Arc<TimelineEnd>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    errors: Receiver<String>,
    /// Why the encoder gets no more sound at all.
    failed: Receiver<String>,
    connected: Arc<AtomicBool>,
    reopen: Arc<AtomicBool>,
    /// Whether another device may still be started. Held while one is.
    open: Arc<Mutex<bool>>,
    mute: Option<Arc<MicrophoneMute>>,
}

impl AudioInput {
    /// Record from a device. Without one the track is silent until it appears.
    pub fn open(
        source: &str,
        microphone: bool,
        mute: Option<Arc<MicrophoneMute>>,
        health: Arc<SoundHealth>,
    ) -> io::Result<Self> {
        let (key, capture_mute, capture_health) = (
            (source.to_owned(), microphone),
            mute.clone(),
            health.clone(),
        );
        let seen = || SEEN.lock().unwrap_or_else(PoisonError::into_inner);
        let usual = seen().get(&key).copied().unwrap_or(USUAL);
        let connect = Box::new(move |packets: &SyncSender<Packet>| {
            let device = connect_device(
                &key.0,
                microphone,
                capture_mute.clone(),
                capture_health.clone(),
                packets.clone(),
            )?;
            seen().insert(key.clone(), device.shape);
            Ok(device)
        });
        Self::from_devices(connect, usual, mute, health)
    }

    fn from_devices(
        mut connect: Connect,
        usual: Shape,
        mute: Option<Arc<MicrophoneMute>>,
        health: Arc<SoundHealth>,
    ) -> io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = format!(r"\\.\pipe\lith-audio-{}-{nonce}", std::process::id());
        let pipe = open_pipe(&path)?;
        let (packets, input) = mpsc::sync_channel(QUEUE);
        let (send_error, errors) = mpsc::sync_channel(4);
        let (send_failure, failed) = mpsc::sync_channel(1);
        let connection = connect(&packets)
            .and_then(|device| (device.play)().map(|()| device))
            .map_err(|error| {
                let _ = send_error.try_send(error.to_string());
            })
            .ok();
        let shape = connection.as_ref().map_or(usual, |device| device.shape);
        let name = connection
            .as_ref()
            .map_or("not connected".into(), |device| device.name.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(connection.is_some()));
        let reopen = Arc::new(AtomicBool::new(false));
        let open = Arc::new(Mutex::new(true));
        {
            // Never waited for: Windows can take seconds to answer about a device.
            let (stop, connected, reopen, errors) =
                (stop.clone(), connected.clone(), reopen.clone(), send_error);
            let open = open.clone();
            thread::spawn(move || {
                keep_connected(
                    connection, connect, shape, &packets, &open, &stop, &connected, &reopen,
                    &errors,
                );
            });
        }
        let (start, origin) = mpsc::sync_channel(1);
        let end = Arc::new(TimelineEnd::default());
        let (stopped, worker_end, worker_mute) = (stop.clone(), end.clone(), mute.clone());
        let worker = thread::spawn(move || {
            let Ok(origin) = origin.recv() else { return };
            let timeline = Timeline::new(origin, shape.rate, shape.frame_bytes, health.clone());
            if let Err(error) = send_audio(
                pipe,
                &stopped,
                &worker_end,
                input,
                timeline,
                worker_mute,
                &health,
            ) && !stopped.load(Ordering::Relaxed)
            {
                let _ = send_failure.try_send(error.to_string());
            }
        });
        Ok(Self {
            name,
            path,
            format: shape.format,
            rate: shape.rate,
            channels: shape.channels,
            start: Some(start),
            end,
            stop,
            worker: Some(worker),
            errors,
            failed,
            connected,
            reopen,
            open,
            mute,
        })
    }

    pub fn start(&mut self, time: Instant) {
        if let Some(start) = self.start.take() {
            let _ = start.try_send(time);
        }
    }

    /// Whether there is a device that delivers sound.
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Whether the device that is there now needs an encoder with other settings.
    pub fn needs_reopening(&self) -> bool {
        self.reopen.load(Ordering::Relaxed)
    }

    /// Send audio up to the end of a video of `length`, then close the encoder input.
    pub fn finish(&mut self, length: Duration) {
        self.close();
        self.end.set(length, self.rate);
        self.start.take();
        // A dead encoder never reads, so leave a stuck worker to the stop flag in `drop`.
        let deadline = Instant::now() + Duration::from_secs(2);
        while self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// No microphone may be started for a recording that has ended.
    fn close(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }

    pub fn error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }

    /// Why this input is of no more use, even if its device works.
    pub fn failure(&self) -> Option<String> {
        self.failed.try_recv().ok()
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.close();
        self.stop.store(true, Ordering::Relaxed);
        self.start.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(mute) = &self.mute {
            mute.set_available(false);
        }
    }
}

/// Give this thread its turn before a game and the encoder take every core. It must do little.
fn hurry() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
    };
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
}

/// Replace a device that is lost, until `stop`. The encoder gets silence in the meantime. A device
/// whose samples look different cannot go on in the same encoder run.
#[allow(clippy::too_many_arguments)]
fn keep_connected(
    mut connection: Option<Connection>,
    mut connect: Connect,
    shape: Shape,
    packets: &SyncSender<Packet>,
    open: &Mutex<bool>,
    stop: &AtomicBool,
    connected: &AtomicBool,
    reopen: &AtomicBool,
    errors: &SyncSender<String>,
) {
    let mut tried = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if let Some(device) = &connection {
            match device.lost.recv_timeout(Duration::from_millis(100)) {
                Err(RecvTimeoutError::Timeout) => {}
                lost => {
                    connected.store(false, Ordering::Relaxed);
                    connection = None;
                    let reason = lost.unwrap_or_else(|_| "The device is gone".into());
                    let _ = errors.try_send(reason);
                }
            }
        } else if tried.elapsed() < RETRY {
            thread::sleep(Duration::from_millis(50));
        } else {
            tried = Instant::now();
            match connect(packets) {
                Ok(device) if device.shape == shape => {
                    // Windows may have taken so long that recording has ended.
                    let open = open.lock().unwrap_or_else(PoisonError::into_inner);
                    if !*open {
                        return;
                    }
                    if (device.play)().is_ok() {
                        connection = Some(device);
                        connected.store(true, Ordering::Relaxed);
                    }
                }
                Ok(_) => return reopen.store(true, Ordering::Relaxed),
                Err(_) => {}
            }
        }
    }
}

fn connect_device(
    source: &str,
    microphone: bool,
    mute: Option<Arc<MicrophoneMute>>,
    health: Arc<SoundHealth>,
    packets: SyncSender<Packet>,
) -> io::Result<Connection> {
    let host = cpal::default_host();
    let default_source = if microphone {
        DEFAULT_MICROPHONE
    } else {
        DEFAULT
    };
    let follow_default = source == default_source;
    let device = if follow_default {
        if microphone {
            host.default_input_device()
        } else {
            host.default_output_device()
        }
    } else {
        let devices = if microphone {
            host.input_devices()
                .map_err(io::Error::other)?
                .collect::<Vec<_>>()
        } else {
            host.output_devices()
                .map_err(io::Error::other)?
                .collect::<Vec<_>>()
        };
        devices
            .into_iter()
            .find(|d| d.id().is_ok_and(|id| id.to_string() == source))
    }
    .ok_or_else(|| {
        io::Error::other(if microphone {
            "Windows microphone is unavailable"
        } else {
            "Windows playback device is unavailable"
        })
    })?;
    let id = device.id().map_err(io::Error::other)?;
    let name = label(&device);
    let native = if microphone {
        device.default_input_config().map_err(io::Error::other)?
    } else {
        device.default_output_config().map_err(io::Error::other)?
    };
    let mut config = native.config();
    // The default is the smallest buffer there is, about two callbacks long. Anything that keeps
    // the callback waiting for longer tears the sound. This does not delay it.
    let frames = config.sample_rate * BUFFER.as_millis() as u32 / 1000;
    config.buffer_size = cpal::BufferSize::Fixed(frames);
    let format = match native.sample_format() {
        cpal::SampleFormat::F32 => "f32le",
        cpal::SampleFormat::I16 => "s16le",
        cpal::SampleFormat::I24 | cpal::SampleFormat::I32 => "s32le",
        cpal::SampleFormat::F64 => "f64le",
        _ => {
            return Err(io::Error::other(
                "Unsupported Windows loopback sample format",
            ));
        }
    };
    if !(1..=8).contains(&config.channels) || !(8_000..=192_000).contains(&config.sample_rate) {
        return Err(io::Error::other(
            "Unsupported Windows loopback channel count or sample rate",
        ));
    }
    let frame_bytes = usize::from(config.channels) * native.sample_format().sample_size();
    let rate = config.sample_rate;
    let channels = config.channels;
    let (send_error, lost) = mpsc::sync_channel(1);
    let stream_error = send_error.clone();
    let capture_mute = mute.filter(|_| microphone);
    let mut hurried = false;
    let mut quiet_until = None;
    let device_clock = device_clock()?;
    let mut sample_clock = SampleClock::new(rate, DEVICE_JITTER);
    let xrun = Arc::new(AtomicBool::new(false));
    let capture_xrun = xrun.clone();
    let (capture_health, device_health) = (health.clone(), health.clone());
    let stream = device
        .build_input_stream_raw(
            config,
            native.sample_format(),
            move |data, info| {
                if !std::mem::replace(&mut hurried, true) {
                    hurry();
                }
                // Windows stamps each block with the moment its first sample was played or
                // heard. The callback's own time is of no use: it is the age of the device's
                // position, not the present.
                let captured = info.timestamp().capture;
                let captured = captured.duration_since(cpal::StreamInstant::ZERO);
                let bytes = data.bytes();
                let frames = bytes.len() / frame_bytes;
                // Bound each callback as well as the queue. Missing intervals become silence.
                if frames > rate as usize / 2 {
                    capture_health.lose_block();
                } else {
                    let length = Duration::from_secs_f64(frames as f64 / f64::from(rate));
                    let now = Instant::now();
                    let arrival = now.checked_sub(length).unwrap_or(now);
                    let known = device_clock.instant(captured, arrival);
                    let heard = known.unwrap_or(arrival);
                    let time = if capture_xrun.swap(false, Ordering::Relaxed) {
                        sample_clock.stamp_after_xrun(heard, frames)
                    } else {
                        sample_clock.stamp(heard, frames)
                    };
                    let mut data_bytes = bytes.to_vec();
                    if data.sample_format() == cpal::SampleFormat::I24 {
                        // CPAL right-aligns I24 in an i32. FFmpeg's s32 expects full-scale samples.
                        for sample in data_bytes.as_chunks_mut::<4>().0 {
                            sample.copy_within(..3, 1);
                            sample[0] = 0;
                        }
                    }
                    if let Some(mute) = &capture_mute {
                        // Without a usable time it may have waited in the whole buffer.
                        let earliest = known.unwrap_or_else(|| arrival - BUFFER);
                        mute.capture(&mut data_bytes, &mut quiet_until, earliest);
                    }
                    let packet = Packet {
                        time,
                        data: data_bytes,
                    };
                    capture_health.hand_on(&packets, packet);
                }
            },
            move |error| {
                if error.kind() == cpal::ErrorKind::Xrun {
                    xrun.store(true, Ordering::Relaxed);
                    device_health.device_glitch();
                } else {
                    let source = if microphone { "microphone" } else { "playback" };
                    let _ =
                        stream_error.try_send(format!("Windows {source} capture failed: {error}"));
                }
            },
            Some(Duration::from_secs(2)),
        )
        .map_err(io::Error::other)?;
    let alive = Arc::new(());
    if follow_default {
        // Asking Windows can take long, so it must not hold up the sound.
        let alive = Arc::downgrade(&alive);
        thread::spawn(move || {
            while alive.strong_count() > 0 {
                let host = cpal::default_host();
                let current = if microphone {
                    host.default_input_device()
                } else {
                    host.default_output_device()
                };
                if current.and_then(|device| device.id().ok()).as_ref() != Some(&id) {
                    let _ = send_error.try_send("Default Windows audio device changed".into());
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
    }
    Ok(Connection {
        name,
        shape: Shape {
            format,
            rate,
            channels,
            frame_bytes,
        },
        lost,
        play: Box::new(move || {
            let _watched = &alive;
            stream.play().map_err(io::Error::other)
        }),
    })
}

/// One moment on both the clock that Windows stamps sound with and the one video uses.
fn device_clock() -> io::Result<DeviceClock> {
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };
    let (mut counter, mut frequency) = (0, 0);
    // Neither can fail since Windows XP, but a zero frequency must not divide.
    if unsafe { QueryPerformanceFrequency(&mut frequency) } == 0 || frequency <= 0 {
        return Err(io::Error::last_os_error());
    }
    let instant = Instant::now();
    if unsafe { QueryPerformanceCounter(&mut counter) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let nanos = counter as u128 * 1_000_000_000 / frequency as u128;
    Ok(DeviceClock {
        instant,
        device: Duration::new(
            (nanos / 1_000_000_000) as u64,
            (nanos % 1_000_000_000) as u32,
        ),
    })
}

fn open_pipe(path: &str) -> io::Result<File> {
    let path = crate::platform::wide_path(Path::new(path))?;
    // The owner and SYSTEM can connect. Keep the stream private to this local user.
    let sddl: Vec<u16> = "D:P(A;;GA;;;OW)(A;;GA;;;SY)"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let handle = unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            0,
            0,
            &security,
        )
    };
    let result = if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_handle(handle) })
    };
    unsafe { LocalFree(descriptor) };
    result
}

fn send_audio(
    mut pipe: File,
    stop: &AtomicBool,
    end: &TimelineEnd,
    input: Receiver<Packet>,
    mut timeline: Timeline,
    mute: Option<Arc<MicrophoneMute>>,
    health: &SoundHealth,
) -> io::Result<()> {
    while !stop.load(Ordering::Relaxed) {
        if unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } != 0 {
            break;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING) => thread::sleep(Duration::from_millis(10)),
            _ => return Err(error),
        }
    }
    let frames = timeline.rate as usize / 50;
    let mut block = vec![0; frames * timeline.frame_bytes];
    while !stop.load(Ordering::Relaxed) {
        let due = timeline.origin
            + Duration::from_secs_f64(
                (timeline.position as f64 + frames as f64) / f64::from(timeline.rate),
            )
            + Duration::from_millis(120);
        let wait = due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            thread::sleep(wait.min(Duration::from_millis(10)));
            continue;
        }
        let length = end.clip(&timeline, block.len());
        if length == 0 {
            break;
        }
        let late = Instant::now().saturating_duration_since(due);
        while timeline.pending.len() < QUEUE
            && let Ok(packet) = input.try_recv()
        {
            timeline.pending.push_back(packet);
        }
        health.waited(timeline.pending.len(), late);
        timeline.render(&mut block);
        let applied_mute = mute.as_ref().map(|mute| mute.apply(&mut block));
        let mut bytes = &block[..length];
        let deadline = Instant::now() + Duration::from_secs(5);
        while !bytes.is_empty() && !stop.load(Ordering::Relaxed) {
            match pipe.write(bytes)? {
                0 if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                0 => return Err(io::Error::other("FFmpeg stopped accepting Windows audio")),
                count => bytes = &bytes[count..],
            }
        }
        if bytes.is_empty()
            && let (Some(mute), Some(applied_mute)) = (&mute, applied_mute)
        {
            mute.acknowledge(applied_mute);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A device that delivers a steady tone until it is unplugged.
    struct Fake {
        shape: Shape,
        plugged: Arc<AtomicBool>,
    }

    fn fake(
        devices: Arc<Mutex<Option<Fake>>>,
        health: Arc<SoundHealth>,
        opened: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Connect {
        Box::new(move |packets| {
            let devices = devices.lock().unwrap();
            let device = devices
                .as_ref()
                .filter(|device| device.plugged.load(Ordering::Relaxed))
                .ok_or_else(|| io::Error::other("no device"))?;
            opened.fetch_add(1, Ordering::Relaxed);
            let (shape, plugged) = (device.shape, device.plugged.clone());
            let (gone, lost) = mpsc::sync_channel(1);
            let alive = Arc::new(());
            let (packets, held) = (packets.clone(), Arc::downgrade(&alive));
            let health = health.clone();
            let (play, played) = mpsc::sync_channel(1);
            thread::spawn(move || {
                if played.recv().is_err() {
                    return;
                }
                let mut next = Instant::now();
                while held.strong_count() > 0 {
                    if !plugged.load(Ordering::Relaxed) {
                        let _ = gone.try_send("unplugged".into());
                        return;
                    }
                    let data = vec![42; shape.rate as usize / 100 * shape.frame_bytes];
                    health.hand_on(&packets, Packet { time: next, data });
                    next += Duration::from_millis(10);
                    thread::sleep(next.saturating_duration_since(Instant::now()));
                }
            });
            Ok(Connection {
                name: "Fake".into(),
                shape,
                lost,
                play: Box::new(move || {
                    let _held = &alive;
                    play.try_send(()).map_err(io::Error::other)
                }),
            })
        })
    }

    fn until(what: &str, check: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_device_can_go_and_come_back_any_number_of_times_in_one_run() {
        let plug = || Arc::new(AtomicBool::new(true));
        let shape = Shape {
            format: "s16le",
            rate: 8000,
            channels: 1,
            frame_bytes: 2,
        };
        let plugged = plug();
        let devices = Arc::new(Mutex::new(Some(Fake {
            shape,
            plugged: plugged.clone(),
        })));
        let opened = Arc::default();
        let mut input = AudioInput::from_devices(
            fake(devices.clone(), Arc::default(), Arc::clone(&opened)),
            USUAL,
            None,
            Arc::default(),
        )
        .unwrap();
        assert!(input.connected() && input.error().is_none());
        let mut reader = File::open(&input.path).unwrap();
        input.start(Instant::now());
        let (sound, heard) = mpsc::channel();
        let reading = thread::spawn(move || {
            let mut block = [0; 160];
            while reader.read_exact(&mut block).is_ok() {
                let _ = sound.send(block.iter().all(|sample| *sample == 42));
            }
        });
        let hear = |wanted: bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while heard.recv_timeout(Duration::from_secs(2)) != Ok(wanted) {
                assert!(Instant::now() < deadline, "never heard {wanted}");
            }
        };
        hear(true);
        // More often than an encoder may be restarted within a minute.
        for _ in 0..5 {
            plugged.store(false, Ordering::Relaxed);
            hear(false);
            until("the loss is noticed", || !input.connected());
            assert_eq!(input.error().as_deref(), Some("unplugged"));
            plugged.store(true, Ordering::Relaxed);
            hear(true);
            assert!(input.connected() && !input.needs_reopening());
        }
        assert_eq!(opened.load(Ordering::Relaxed), 6);

        // Another device with other samples cannot use the same encoder run.
        plugged.store(false, Ordering::Relaxed);
        *devices.lock().unwrap() = Some(Fake {
            shape: Shape {
                rate: 16_000,
                ..shape
            },
            plugged: plug(),
        });
        until("it asks for a new run", || input.needs_reopening());
        drop(input);
        reading.join().unwrap();
    }

    #[test]
    fn an_encoder_that_pauses_for_a_second_loses_no_sound() {
        let health = Arc::new(SoundHealth::default());
        let device = Fake {
            shape: USUAL,
            plugged: Arc::new(AtomicBool::new(true)),
        };
        let devices = Arc::new(Mutex::new(Some(device)));
        let connect = fake(devices, health.clone(), Arc::default());
        let mut input = AudioInput::from_devices(connect, USUAL, None, health.clone()).unwrap();
        let mut reader = File::open(&input.path).unwrap();
        input.start(Instant::now() + Duration::from_millis(50));
        let mut second = vec![0; USUAL.rate as usize * USUAL.frame_bytes];
        reader.read_exact(&mut second).unwrap();
        thread::sleep(Duration::from_secs(1));
        for _ in 0..2 {
            reader.read_exact(&mut second).unwrap();
            assert!(
                second.iter().all(|byte| *byte == 42),
                "{:?}",
                health.report()
            );
        }
        let report = health.report();
        assert_eq!((report.lost, report.gaps), (0, 0), "{report:?}");
    }

    #[test]
    fn a_device_with_another_format_never_reaches_the_encoder() {
        let mono = Shape {
            channels: 1,
            frame_bytes: 4,
            ..USUAL
        };
        let mut connect = fake(
            Arc::new(Mutex::new(Some(Fake {
                shape: mono,
                plugged: Arc::new(AtomicBool::new(true)),
            }))),
            Arc::default(),
            Arc::default(),
        );
        let (packets, input) = mpsc::sync_channel(QUEUE);
        let device = connect(&packets).unwrap();
        let (stop, connected, reopen) = <(AtomicBool, AtomicBool, AtomicBool)>::default();
        let (errors, _) = mpsc::sync_channel(1);
        keep_connected(
            None,
            connect,
            USUAL,
            &packets,
            &Mutex::new(true),
            &stop,
            &connected,
            &reopen,
            &errors,
        );
        assert!(reopen.load(Ordering::Relaxed) && !connected.load(Ordering::Relaxed));
        thread::sleep(Duration::from_millis(50));
        assert!(input.try_recv().is_err(), "it was never started");
        (device.play)().unwrap();
        assert!(input.recv_timeout(Duration::from_secs(2)).is_ok());
    }

    #[test]
    fn a_device_that_is_missing_at_the_start_is_used_once_it_appears() {
        let devices = Arc::new(Mutex::new(None));
        let input = AudioInput::from_devices(
            fake(devices.clone(), Arc::default(), Arc::default()),
            USUAL,
            None,
            Arc::default(),
        )
        .unwrap();
        assert!(!input.connected());
        assert_eq!(input.error().as_deref(), Some("no device"));
        *devices.lock().unwrap() = Some(Fake {
            shape: USUAL,
            plugged: Arc::new(AtomicBool::new(true)),
        });
        until("the device is used", || input.connected());
        assert!(!input.needs_reopening());
    }

    #[test]
    fn ffmpeg_reads_windows_pcm_pipe() {
        let path = format!(r"\\.\pipe\lith-ffmpeg-test-{}", std::process::id());
        let pipe = open_pipe(&path).unwrap();
        let stop = AtomicBool::new(false);
        let (sender, input) = mpsc::sync_channel(QUEUE);
        let origin = Instant::now();
        sender
            .send(Packet {
                time: origin,
                data: vec![42; 320],
            })
            .unwrap();
        thread::scope(|scope| {
            let audio_stop = &stop;
            let worker = scope.spawn(move || {
                send_audio(
                    pipe,
                    audio_stop,
                    &TimelineEnd::default(),
                    input,
                    Timeline::new(origin, 8000, 2, Arc::default()),
                    None,
                    &SoundHealth::default(),
                )
            });
            let mut command = tokio::process::Command::new("ffmpeg");
            command.args([
                "-v",
                "error",
                "-probesize",
                "32",
                "-analyzeduration",
                "1",
                "-f",
                "s16le",
                "-ar",
                "8000",
                "-ac",
                "1",
                "-i",
                &path,
                "-t",
                "0.02",
                "-f",
                "s16le",
                "-",
            ]);
            let output = crate::platform::media_output(&mut command, Duration::from_secs(10));
            stop.store(true, Ordering::Relaxed);
            // FFmpeg can close its input as soon as its output duration is met.
            let _ = worker.join().unwrap();
            let output = output.unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(output.stdout, [42; 320]);
        });
    }

    /// The whole way of the sound on Windows but the device: stamped blocks, the queue, the pipe
    /// and FFmpeg, while clips are being exported beside it.
    #[test]
    fn exports_do_not_tear_the_sound_that_is_recorded() {
        const RATE: u32 = 48_000;
        const BLOCK: usize = 480;
        const SECONDS: u32 = 6;
        let dir = std::env::temp_dir().join(format!("lith-sound-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = format!(r"\\.\pipe\lith-sound-test-{}", std::process::id());
        let pipe = open_pipe(&path).unwrap();
        let stop = AtomicBool::new(false);
        let health = Arc::new(SoundHealth::default());
        let (sender, input) = mpsc::sync_channel(QUEUE);
        let clock = device_clock().unwrap();
        let origin = clock.instant;
        thread::scope(|scope| {
            let (stop, health, clock) = (&stop, &health, &clock);
            scope.spawn(move || {
                let mut samples = SampleClock::new(RATE, DEVICE_JITTER);
                for block in 0..(RATE * SECONDS) as usize / BLOCK {
                    let played = Duration::from_millis(block as u64 * 10);
                    let due = origin + played + Duration::from_millis(10);
                    thread::sleep(due.saturating_duration_since(Instant::now()));
                    let arrival = Instant::now() - Duration::from_millis(10);
                    let time = clock.instant(clock.device + played, arrival).unwrap();
                    let data = vec![42; BLOCK * 2];
                    let time = samples.stamp(time, BLOCK);
                    health.hand_on(&sender, Packet { time, data });
                }
            });
            let worker = scope.spawn(move || {
                let timeline = Timeline::new(origin, RATE, 2, health.clone());
                send_audio(
                    pipe,
                    stop,
                    &TimelineEnd::default(),
                    input,
                    timeline,
                    None,
                    health,
                )
            });
            // Clips are joined and checked over and over, like quick saves in a row.
            let exports = scope.spawn(|| {
                let mut count = 0;
                while origin.elapsed() < Duration::from_secs(u64::from(SECONDS)) {
                    let mut export = crate::platform::background_tool("ffmpeg");
                    export
                        .args("-v error -f lavfi -i testsrc=s=1280x720:r=60:d=2".split(' '))
                        .args("-c:v libx264 -preset ultrafast -y".split(' '))
                        .arg(dir.join("export.mp4"));
                    let output =
                        crate::platform::media_output(&mut export, Duration::from_secs(20))
                            .unwrap();
                    assert!(
                        output.status.success(),
                        "export failed: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    count += 1;
                }
                count
            });
            let seconds = (SECONDS - 1).to_string();
            let mut encoder = crate::platform::background_tool("ffmpeg");
            encoder
                .args(
                    "-v error -probesize 32 -analyzeduration 1 -f s16le -ar 48000 -ac 1".split(' '),
                )
                .args(["-i", &path, "-t", &seconds, "-f", "s16le", "-"]);
            let recorded = crate::platform::media_output(&mut encoder, Duration::from_secs(30));
            let exports = exports.join().unwrap();
            stop.store(true, Ordering::Relaxed);
            let _ = worker.join().unwrap();
            let recorded = recorded.unwrap();
            assert!(
                recorded.status.success(),
                "recording failed: {}",
                String::from_utf8_lossy(&recorded.stderr)
            );
            let recorded = recorded.stdout;
            let report = health.report();
            eprintln!("{exports} exports beside the recording: {report:?}");
            assert!(exports > 0);
            assert_eq!(recorded.len(), (RATE * (SECONDS - 1)) as usize * 2);
            assert_eq!(recorded.iter().filter(|sample| **sample != 42).count(), 0);
            assert_eq!((report.gaps, report.lost), (0, 0));
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_pipe_delivers_paced_bytes() {
        let path = format!(r"\\.\pipe\lith-audio-test-{}", std::process::id());
        let pipe = open_pipe(&path).unwrap();
        let mut reader = File::open(path).unwrap();
        let stop = AtomicBool::new(false);
        let (sender, input) = mpsc::sync_channel(QUEUE);
        let origin = Instant::now();
        sender
            .send(Packet {
                time: origin,
                data: vec![42; 320],
            })
            .unwrap();
        thread::scope(|scope| {
            let audio_stop = &stop;
            let worker = scope.spawn(move || {
                send_audio(
                    pipe,
                    audio_stop,
                    &TimelineEnd::default(),
                    input,
                    Timeline::new(origin, 8000, 2, Arc::default()),
                    None,
                    &SoundHealth::default(),
                )
            });
            let mut output = [0; 320];
            let read = reader.read_exact(&mut output);
            stop.store(true, Ordering::Relaxed);
            worker.join().unwrap().unwrap();
            read.unwrap();
            assert_eq!(output, [42; 320]);
        });
    }
}
