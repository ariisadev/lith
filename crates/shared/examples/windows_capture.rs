#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use shared::capture::{FrameMessage, windows::CaptureSession};
    use std::io;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    let capture = CaptureSession::start_primary(60)?;
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut format = None;
        let mut first = None;
        let mut last = None;
        let mut frames = 0;
        while frames < 60 && Instant::now() < deadline {
            match capture.recv_timeout(Duration::from_millis(100)) {
                Ok(FrameMessage::Format(next)) => format = Some(next),
                Ok(FrameMessage::Frame(time, bytes)) => {
                    let format =
                        format.ok_or_else(|| io::Error::other("missing capture format"))?;
                    if bytes.len() != format.width as usize * format.height as usize * 4
                        || last.is_some_and(|last| time <= last)
                    {
                        return Err(io::Error::other("invalid packed frame or timestamp"));
                    }
                    first.get_or_insert(time);
                    last = Some(time);
                    frames += 1;
                }
                Ok(FrameMessage::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => continue,
            }
        }
        let (Some(format), Some(first), Some(last)) = (format, first, last) else {
            return Err(io::Error::other("no frames received"));
        };
        println!(
            "{frames} {} frames, {}x{}, {:.2}s between first and last",
            format.pixel,
            format.width,
            format.height,
            last.duration_since(first).as_secs_f64()
        );
        if frames < 60 {
            return Err(io::Error::other(
                "fewer than 60 frames; move a window and retry",
            ));
        }
        Ok(())
    })();
    capture.stop().and(result)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This example requires Windows Graphics Capture.");
}
