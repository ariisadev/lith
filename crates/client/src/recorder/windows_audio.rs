use super::audio_timeline::{Packet, Timeline};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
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
const QUEUE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    label: String,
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

pub(super) struct AudioInput {
    pub name: String,
    pub path: String,
    pub format: &'static str,
    pub rate: u32,
    pub channels: u16,
    _stream: cpal::Stream,
    start: Option<SyncSender<Instant>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    errors: Receiver<String>,
}

impl AudioInput {
    pub fn open(source: &str, microphone: bool) -> io::Result<Self> {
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
        let config = native.config();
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
        let (packets, input) = mpsc::sync_channel(QUEUE);
        let (send_error, errors) = mpsc::sync_channel(1);
        let stream_error = send_error.clone();
        let stream = device
            .build_input_stream_raw(
                config,
                native.sample_format(),
                move |data, info| {
                    let timestamp = info.timestamp();
                    let delay = timestamp.callback.duration_since(timestamp.capture);
                    let bytes = data.bytes();
                    // Bound each callback as well as the queue. Missing intervals become silence.
                    if bytes.len() <= rate as usize * frame_bytes / 2 {
                        let now = Instant::now();
                        let time = now.checked_sub(delay).unwrap_or(now);
                        let mut data_bytes = bytes.to_vec();
                        if data.sample_format() == cpal::SampleFormat::I24 {
                            // CPAL right-aligns I24 in an i32. FFmpeg's s32 expects full-scale samples.
                            for sample in data_bytes.as_chunks_mut::<4>().0 {
                                sample.copy_within(..3, 1);
                                sample[0] = 0;
                            }
                        }
                        let _ = packets.try_send(Packet {
                            time,
                            data: data_bytes,
                        });
                    }
                },
                move |error| {
                    if error.kind() != cpal::ErrorKind::Xrun {
                        let source = if microphone { "microphone" } else { "playback" };
                        let _ = stream_error
                            .try_send(format!("Windows {source} capture failed: {error}"));
                    }
                },
                Some(Duration::from_secs(2)),
            )
            .map_err(io::Error::other)?;
        stream.play().map_err(io::Error::other)?;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = format!(r"\\.\pipe\lith-audio-{}-{nonce}", std::process::id());
        let pipe = open_pipe(&path)?;
        let (start, origin) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            let Ok(origin) = origin.recv() else { return };
            let current = || {
                !follow_default
                    || (if microphone {
                        cpal::default_host().default_input_device()
                    } else {
                        cpal::default_host().default_output_device()
                    })
                    .and_then(|d| d.id().ok())
                    .as_ref()
                        == Some(&id)
            };
            let timeline = Timeline {
                origin,
                rate,
                frame_bytes,
                position: 0,
                pending: VecDeque::new(),
            };
            if let Err(error) = send_audio(pipe, &stopped, input, timeline, current)
                && !stopped.load(Ordering::Relaxed)
            {
                let _ = send_error.try_send(error.to_string());
            }
        });
        Ok(Self {
            name,
            path,
            format,
            rate,
            channels: config.channels,
            _stream: stream,
            start: Some(start),
            stop,
            worker: Some(worker),
            errors,
        })
    }

    pub fn start(&mut self, time: Instant) {
        if let Some(start) = self.start.take() {
            let _ = start.try_send(time);
        }
    }

    pub fn error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.start.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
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
    input: Receiver<Packet>,
    mut timeline: Timeline,
    device_unchanged: impl Fn() -> bool,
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
    let mut checked = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if checked.elapsed() >= Duration::from_secs(1) {
            if !device_unchanged() {
                return Err(io::Error::other("Default Windows playback device changed"));
            }
            checked = Instant::now();
        }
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
        for packet in input.try_iter().take(QUEUE) {
            if timeline.pending.len() < QUEUE {
                timeline.pending.push_back(packet);
            }
        }
        timeline.render(&mut block);
        let mut bytes = block.as_slice();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !bytes.is_empty() && !stop.load(Ordering::Relaxed) {
            match pipe.write(bytes)? {
                0 if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                0 => return Err(io::Error::other("FFmpeg stopped accepting Windows audio")),
                count => bytes = &bytes[count..],
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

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
                    input,
                    Timeline {
                        origin,
                        rate: 8000,
                        frame_bytes: 2,
                        position: 0,
                        pending: VecDeque::new(),
                    },
                    || true,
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
                    input,
                    Timeline {
                        origin,
                        rate: 8000,
                        frame_bytes: 2,
                        position: 0,
                        pending: VecDeque::new(),
                    },
                    || true,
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
