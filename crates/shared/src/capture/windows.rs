use super::{Format, FrameGate, FrameMessage, Pacer, packed_frame};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};
use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

pub struct CaptureSession {
    control: Option<CaptureControl<Handler, io::Error>>,
    receiver: Receiver<FrameMessage>,
    queued: Arc<FrameGate>,
}

impl CaptureSession {
    /// Start capture of the primary display with the Windows capture indicator.
    pub fn start_primary(fps: u32) -> io::Result<Self> {
        let queued = Arc::new(FrameGate::new(fps));
        let (sender, receiver) = queued.channel();
        let control = start(fps, true, sender, queued.clone())?;
        Ok(Self {
            control: Some(control),
            receiver,
            queued,
        })
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<FrameMessage, RecvTimeoutError> {
        let message = self.receiver.recv_timeout(timeout);
        if matches!(message, Ok(FrameMessage::Frame(..))) {
            self.queued.release();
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

/// Ask Windows for the permission to record without its yellow border. It may ask the user, and
/// this waits for the answer. The error says why the border stays.
pub fn allow_borderless() -> Result<(), String> {
    if !GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
        return Err("this version of Windows always shows it".into());
    }
    let access = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
        .and_then(|request| request.join())
        .map_err(|error| error.message())?;
    if access == AppCapabilityAccessStatus::Allowed {
        Ok(())
    } else {
        Err("Windows has not been allowed to hide it".into())
    }
}

/// Feed the recorder's existing bounded channel until capture stops or the source closes. Without
/// `border`, `allow_borderless` has to be asked first. If Windows still insists on it, `kept` gets
/// the reason.
pub fn capture_primary(
    fps: u32,
    border: bool,
    kept: impl FnOnce(String),
    sender: SyncSender<FrameMessage>,
    queued: Arc<FrameGate>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let control = match start(fps, border, sender.clone(), queued.clone()) {
        // A recording with a border is better than none.
        Err(error) if !border => {
            let control = start(fps, true, sender, queued)?;
            kept(error.to_string());
            control
        }
        result => result?,
    };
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
    border: bool,
    sender: SyncSender<FrameMessage>,
    queued: Arc<FrameGate>,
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
        if border {
            DrawBorderSettings::Default
        } else {
            DrawBorderSettings::WithoutBorder
        },
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        (sender, queued, Pacer::new(fps)),
    );
    Handler::start_free_threaded(settings).map_err(io::Error::other)
}

struct Handler {
    sender: SyncSender<FrameMessage>,
    queued: Arc<FrameGate>,
    origin: Option<(i64, Instant)>,
    pacer: Pacer,
    format: Option<Format>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = (SyncSender<FrameMessage>, Arc<FrameGate>, Pacer);
    type Error = io::Error;

    fn new(context: Context<Self::Flags>) -> io::Result<Self> {
        let (sender, queued, pacer) = context.flags;
        Ok(Self {
            sender,
            queued,
            origin: None,
            pacer,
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
        let delivered = self.queued.delivered(format);
        if self.format != Some(format) {
            self.sender
                .try_send(FrameMessage::Format(delivered))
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
        if !self.pacer.accepts(time) {
            return Ok(());
        }
        if !self.queued.claim(delivered.size()) {
            // A fast screen must not count one lost frame several times.
            self.pacer.advance(time);
            return Ok(());
        }

        // Errors below end capture, so the claimed slot needs no release.
        let mut buffer = frame.buffer().map_err(io::Error::other)?;
        let pitch = i32::try_from(buffer.row_pitch()).map_err(io::Error::other)?;
        let bytes = buffer.as_raw_buffer();
        let pixels = packed_frame(
            &self.queued,
            bytes,
            0,
            bytes.len(),
            pitch,
            format.width,
            format.height,
        )
        .ok_or_else(|| io::Error::other("invalid Windows capture stride"))?;
        match self.sender.try_send(FrameMessage::Frame(time, pixels)) {
            Ok(()) => self.pacer.advance(time),
            Err(mpsc::TrySendError::Disconnected(_)) => control.stop(),
            Err(mpsc::TrySendError::Full(_)) => self.queued.release(),
        }
        Ok(())
    }

    fn on_closed(&mut self) -> io::Result<()> {
        Err(io::Error::other("Windows capture source closed"))
    }
}
