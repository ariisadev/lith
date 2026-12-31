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
    GraphicsCaptureItemType, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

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
        let control = start(fps, None, true, sender, queued.clone())?;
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

/// The file name of the program a window belongs to. Asks for no more than any program may know,
/// because games that protect themselves refuse the rest.
fn program(window: &Window) -> Option<String> {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::{Owned, PWSTR};
    let id = window.process_id().ok()?;
    let mut path = [0_u16; 1024];
    let mut length = path.len() as u32;
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?);
        let path = PWSTR(path.as_mut_ptr());
        QueryFullProcessImageNameW(*process, PROCESS_NAME_WIN32, path, &mut length).ok()?;
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    path.rsplit('\\').next().map(str::to_owned)
}

/// Whether Windows hides a window that calls itself visible, as it does with sleeping Store apps.
fn cloaked(window: &Window) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut cloaked = 0_u32;
    let window = HWND(window.as_raw_hwnd());
    let value = (&raw mut cloaked).cast();
    unsafe { DwmGetWindowAttribute(window, DWMWA_CLOAKED, value, 4) }.is_ok() && cloaked != 0
}

/// Windows that can be recorded, frontmost first, with their program and title.
fn windows() -> io::Result<impl Iterator<Item = (Window, String, String)>> {
    let windows = Window::enumerate().map_err(io::Error::other)?;
    Ok(windows.into_iter().filter_map(|window| {
        // The desktop itself is a window of the file manager.
        let title = window
            .title()
            .ok()
            .filter(|title| !title.is_empty() && title != "Program Manager")?;
        (!cloaked(&window)).then_some(())?;
        Some((window, program(&window)?, title))
    }))
}

/// Programs with a window to record, frontmost first, and the title of that window.
pub fn apps() -> io::Result<Vec<(String, String)>> {
    let mut apps: Vec<(String, String)> = Vec::new();
    for (_, program, title) in windows()? {
        if !apps.iter().any(|(known, _)| *known == program) {
            apps.push((program, title));
        }
    }
    Ok(apps)
}

/// The frontmost window of a program.
pub fn window_of(app: &str) -> io::Result<Window> {
    windows()?
        .find(|(_, program, _)| program.eq_ignore_ascii_case(app))
        .map(|(window, ..)| window)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{app} has no open window. Open it first, or choose another source under Recording"),
            )
        })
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

/// What went wrong, without the capture library's words around it.
fn cause(error: impl std::error::Error) -> io::Error {
    let mut cause: &dyn std::error::Error = &error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    io::Error::other(cause.to_string())
}

/// Feed the recorder's existing bounded channel until capture stops or the source closes. Records
/// the main screen, or only the window of `app`. Without `border`, `allow_borderless` has to be
/// asked first. If Windows still insists on it, `kept` gets the reason.
pub fn capture(
    fps: u32,
    app: Option<&str>,
    border: bool,
    kept: impl FnOnce(String),
    sender: SyncSender<FrameMessage>,
    queued: Arc<FrameGate>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let control = match start(fps, app, border, sender.clone(), queued.clone()) {
        // A recording with a border is better than none.
        Err(error) if !border => {
            let control = start(fps, app, true, sender, queued)?;
            kept(error.to_string());
            control
        }
        result => result?,
    };
    while !stop.load(Ordering::Relaxed) && !control.is_finished() {
        std::thread::sleep(Duration::from_millis(25));
    }
    if control.is_finished() {
        control.wait().map_err(cause)
    } else {
        control.stop().map_err(cause)
    }
}

fn start(
    fps: u32,
    app: Option<&str>,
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
    let flags = (sender, queued, Pacer::new(fps), app.map(str::to_owned));
    match app {
        Some(app) => start_item(window_of(app)?, border, flags),
        None => {
            let screen = Monitor::primary().map_err(io::Error::other)?;
            start_item(screen, border, flags)
        }
    }
}

fn start_item(
    item: impl TryInto<GraphicsCaptureItemType> + Send + 'static,
    border: bool,
    flags: Flags,
) -> io::Result<CaptureControl<Handler, io::Error>> {
    let settings = Settings::new(
        item,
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
        flags,
    );
    Handler::start_free_threaded(settings).map_err(cause)
}

type Flags = (
    SyncSender<FrameMessage>,
    Arc<FrameGate>,
    Pacer,
    Option<String>,
);

struct Handler {
    sender: SyncSender<FrameMessage>,
    queued: Arc<FrameGate>,
    origin: Option<(i64, Instant)>,
    pacer: Pacer,
    format: Option<Format>,
    app: Option<String>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Flags;
    type Error = io::Error;

    fn new(context: Context<Self::Flags>) -> io::Result<Self> {
        let (sender, queued, pacer, app) = context.flags;
        Ok(Self {
            sender,
            queued,
            origin: None,
            pacer,
            format: None,
            app,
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
        // A window can be this small while it is being minimized.
        if self.app.is_some() && format.width.min(format.height) < 2 {
            return Ok(());
        }
        if !(2..=7680).contains(&format.width)
            || !(2..=4320).contains(&format.height)
            || frame.color_format() != ColorFormat::Bgra8
        {
            return Err(io::Error::other("unsupported Windows capture format"));
        }
        let delivered = self.queued.delivered(format);
        if self.format != Some(format) {
            match self.sender.try_send(FrameMessage::Format(delivered)) {
                Ok(()) => self.format = Some(format),
                // Still busy with earlier sizes of a window that is being resized. The next
                // picture says it again.
                Err(mpsc::TrySendError::Full(_)) => return Ok(()),
                Err(error) => return Err(io::Error::other(error)),
            }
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
        Err(io::Error::other(match &self.app {
            // Never the whole screen instead: it may show what nobody meant to record.
            Some(app) => format!("The recorded window of {app} was closed"),
            None => "The recorded screen is gone".into(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_without_a_window_is_refused_by_name() {
        let apps = apps().unwrap();
        assert!(
            apps.iter()
                .all(|(app, title)| !app.is_empty() && !title.is_empty())
        );
        let error = window_of("lith-no-such-game.exe").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(
            error
                .to_string()
                .starts_with("lith-no-such-game.exe has no")
        );
    }

    #[test]
    fn errors_are_told_without_the_library_around_them() {
        #[derive(Debug)]
        struct Outer(io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "Stopped handler error: {}", self.0)
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let told = cause(Outer(io::Error::other("The recorded window was closed")));
        assert_eq!(told.to_string(), "The recorded window was closed");
    }
}
