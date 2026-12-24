use super::{Format, FrameMessage, packed_frame};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

pub struct CaptureSession {
    control: Option<CaptureControl<Handler, io::Error>>,
    receiver: Receiver<FrameMessage>,
    queued: Arc<AtomicBool>,
}

impl CaptureSession {
    /// Start capture of the primary display with the Windows capture indicator.
    pub fn start_primary(fps: u32) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(2);
        let queued = Arc::new(AtomicBool::new(false));
        let control = start(fps, sender, queued.clone())?;
        Ok(Self {
            control: Some(control),
            receiver,
            queued,
        })
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<FrameMessage, RecvTimeoutError> {
        let message = self.receiver.recv_timeout(timeout);
        if matches!(message, Ok(FrameMessage::Frame(..))) {
            self.queued.store(false, Ordering::Relaxed);
        }
        if matches!(message, Err(RecvTimeoutError::Timeout))
            && self
                .control
                .as_ref()
                .is_none_or(CaptureControl::is_finished)
        {
            return Err(RecvTimeoutError::Disconnected);
        }
        message
    }

    pub fn stop(mut self) -> io::Result<()> {
        self.finish()
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(control) = self.control.take() else {
            return Ok(());
        };
        let result = if control.is_finished() {
            control.wait()
        } else {
            control.stop()
        };
        result.map_err(io::Error::other)
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// Feed the recorder's existing bounded channel until capture stops or the source closes.
pub fn capture_primary(
    fps: u32,
    sender: SyncSender<FrameMessage>,
    queued: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let control = start(fps, sender, queued)?;
    while !stop.load(Ordering::Relaxed) && !control.is_finished() {
        std::thread::sleep(Duration::from_millis(25));
    }
    if control.is_finished() {
        control.wait().map_err(io::Error::other)
    } else {
        control.stop().map_err(io::Error::other)
    }
}

fn start(
    fps: u32,
    sender: SyncSender<FrameMessage>,
    queued: Arc<AtomicBool>,
) -> io::Result<CaptureControl<Handler, io::Error>> {
    if !(1..=120).contains(&fps) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid capture FPS",
        ));
    }
    let settings = Settings::new(
        Monitor::primary().map_err(io::Error::other)?,
        CursorCaptureSettings::Default,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        (
            sender,
            queued,
            Duration::from_secs_f64(1.0 / f64::from(fps)),
        ),
    );
    Handler::start_free_threaded(settings).map_err(io::Error::other)
}

struct Handler {
    sender: SyncSender<FrameMessage>,
    queued: Arc<AtomicBool>,
    interval: Duration,
    origin: Option<(i64, Instant)>,
    due: Option<Instant>,
    format: Option<Format>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = (SyncSender<FrameMessage>, Arc<AtomicBool>, Duration);
    type Error = io::Error;

    fn new(context: Context<Self::Flags>) -> io::Result<Self> {
        let (sender, queued, interval) = context.flags;
        Ok(Self {
            sender,
            queued,
            interval,
            origin: None,
            due: None,
            format: None,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        control: InternalCaptureControl,
    ) -> io::Result<()> {
        let format = Format {
            width: frame.width(),
            height: frame.height(),
            pixel: "bgra",
        };
        if !(2..=7680).contains(&format.width)
            || !(2..=4320).contains(&format.height)
            || frame.color_format() != ColorFormat::Bgra8
        {
            return Err(io::Error::other("unsupported Windows capture format"));
        }
        if let Some(previous) = self.format {
            if previous != format {
                return Err(io::Error::other(
                    "Windows capture size changed; restart capture",
                ));
            }
        } else {
            self.sender
                .try_send(FrameMessage::Format(format))
                .map_err(io::Error::other)?;
            self.format = Some(format);
        }

        let ticks = frame.timestamp().map_err(io::Error::other)?.Duration;
        // WinRT timestamps count 100 ns units. Anchor them once to the recorder's clock.
        let (first, origin) = *self.origin.get_or_insert_with(|| (ticks, Instant::now()));
        let elapsed = ticks
            .checked_sub(first)
            .and_then(|ticks| u64::try_from(ticks).ok())
            .and_then(|ticks| ticks.checked_mul(100))
            .ok_or_else(|| io::Error::other("invalid Windows capture timestamp"))?;
        let time = origin
            .checked_add(Duration::from_nanos(elapsed))
            .ok_or_else(|| io::Error::other("Windows capture timestamp overflow"))?;
        if self.due.is_some_and(|due| time < due) || self.queued.load(Ordering::Relaxed) {
            return Ok(());
        }

        let mut buffer = frame.buffer().map_err(io::Error::other)?;
        let pitch = i32::try_from(buffer.row_pitch()).map_err(io::Error::other)?;
        let bytes = buffer.as_raw_buffer();
        let pixels = packed_frame(bytes, 0, bytes.len(), pitch, format.width, format.height)
            .ok_or_else(|| io::Error::other("invalid Windows capture stride"))?;
        self.queued.store(true, Ordering::Relaxed);
        match self.sender.try_send(FrameMessage::Frame(time, pixels)) {
            Ok(()) => {
                let due = self.due.unwrap_or(time);
                self.due = Some(if time.duration_since(due) >= self.interval {
                    time + self.interval
                } else {
                    due + self.interval
                });
            }
            Err(mpsc::TrySendError::Disconnected(_)) => control.stop(),
            Err(mpsc::TrySendError::Full(_)) => self.queued.store(false, Ordering::Relaxed),
        }
        Ok(())
    }

    fn on_closed(&mut self) -> io::Result<()> {
        Err(io::Error::other("Windows capture source closed"))
    }
}
