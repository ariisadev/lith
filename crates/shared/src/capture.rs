use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(windows)]
pub mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub pixel: &'static str,
}

impl Format {
    /// Bytes of one picture.
    pub fn size(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

pub enum FrameMessage {
    Format(Format),
    Frame(Instant, Frame),
    Stop,
}

/// Pictures that are not needed any more. A 4K one has 33 MB, which takes longer to get from the
/// system than to fill.
type Spare = Mutex<Vec<Vec<u8>>>;
/// More are only in use while the encoder is behind, and go back to the system afterwards.
const SPARES: usize = 4;

/// One uncompressed picture. Its memory is used again for a later one.
pub struct Frame {
    bytes: Vec<u8>,
    spare: Option<Arc<Spare>>,
}

impl std::ops::Deref for Frame {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl From<Vec<u8>> for Frame {
    fn from(bytes: Vec<u8>) -> Self {
        Self { bytes, spare: None }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if let Some(spare) = &self.spare {
            let mut spare = spare.lock().unwrap_or_else(PoisonError::into_inner);
            if spare.len() < SPARES {
                spare.push(std::mem::take(&mut self.bytes));
            }
        }
    }
}

/// Screens this large are halved while they are copied. One picture has 126 MB, and FFmpeg can
/// hardly move 30 of those into a graphics card in a second.
const HALVED: u32 = 7000;
/// Pictures that wait take no more memory than this, if at least a few of them can.
const WAITING_BYTES: usize = 768 << 20;

/// The few frame slots between a capture callback and the recorder.
pub struct FrameGate {
    slots: usize,
    /// Whether 8K screens are delivered in full, because somebody asked for that size.
    full: bool,
    halved: AtomicBool,
    waiting: AtomicUsize,
    dropped: AtomicU64,
    spare: Arc<Spare>,
}

impl FrameGate {
    /// FFmpeg makes video wait for sound, which reaches it 120 ms later, so 200 ms of frames may
    /// queue. Each is a whole uncompressed picture, so the number must stay small.
    pub fn new(fps: u32) -> Self {
        Self {
            slots: (fps as usize / 5).max(2),
            full: false,
            halved: AtomicBool::new(false),
            waiting: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            spare: Arc::default(),
        }
    }

    /// A channel for these frames that always has room for a few other messages.
    pub fn channel(&self) -> (SyncSender<FrameMessage>, Receiver<FrameMessage>) {
        mpsc::sync_channel(self.slots + 7)
    }

    /// Memory for a picture. What is in it is left over from an earlier one.
    fn frame(&self, size: usize) -> Frame {
        let mut spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner);
        // Another size is of no use after the screen has changed.
        spare.retain(|bytes| bytes.len() == size);
        let bytes = spare.pop();
        drop(spare);
        Frame {
            bytes: bytes.unwrap_or_else(|| vec![0; size]),
            spare: Some(self.spare.clone()),
        }
    }

    /// Deliver 8K screens as they are.
    pub fn in_full(mut self, full: bool) -> Self {
        self.full = full;
        self
    }

    /// What a screen of this format is delivered as.
    pub fn delivered(&self, format: Format) -> Format {
        let halved = !self.full && format.width.max(format.height) >= HALVED;
        self.halved.store(halved, Ordering::Relaxed);
        if !halved {
            return format;
        }
        Format {
            width: format.width / 2,
            height: format.height / 2,
            ..format
        }
    }

    /// Give the memory of spare pictures back once recording has ended.
    pub fn free_spares(&self) {
        self.spare
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Whether the screen is larger than what is delivered.
    pub fn halved(&self) -> bool {
        self.halved.load(Ordering::Relaxed)
    }

    /// Reserve a slot for a picture of `size` bytes, or count a dropped frame when the recorder is
    /// too far behind.
    pub fn claim(&self, size: usize) -> bool {
        let slots = self.slots.min((WAITING_BYTES / size.max(1)).max(3));
        // Only the capture callback adds, so nothing can take the slot in between.
        let free = self.waiting.load(Ordering::Relaxed) < slots;
        if free {
            self.waiting.fetch_add(1, Ordering::Relaxed);
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        free
    }

    pub fn release(&self) {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
    }

    /// Frames that were captured and are not at the encoder yet.
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Thins a capture source to the target rate on a fixed grid.
pub struct Pacer {
    interval: Duration,
    due: Option<Instant>,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Self {
            interval: Duration::from_secs_f64(1.0 / f64::from(fps)),
            due: None,
        }
    }

    /// Compositor jitter delivers frames slightly early, so accept them a quarter interval ahead.
    pub fn accepts(&self, time: Instant) -> bool {
        self.due.is_none_or(|due| time + self.interval / 4 >= due)
    }

    pub fn advance(&mut self, time: Instant) {
        let due = self.due.unwrap_or(time);
        self.due = Some(if time.saturating_duration_since(due) >= self.interval {
            time + self.interval
        } else {
            due + self.interval
        });
    }
}

/// One row out of two, with the average of each four pixels. Two plain steps, which the compiler
/// turns into vector instructions.
fn halve(upper: &[u8], lower: &[u8], between: &mut [u8], target: &mut [u8]) {
    let average = |a: u8, b: u8| ((u16::from(a) + u16::from(b) + 1) >> 1) as u8;
    for ((out, a), b) in between.iter_mut().zip(upper).zip(lower) {
        *out = average(*a, *b);
    }
    let pixels = target.as_chunks_mut::<4>().0.iter_mut();
    for (out, pair) in pixels.zip(between.as_chunks::<8>().0) {
        for channel in 0..4 {
            out[channel] = average(pair[channel], pair[channel + 4]);
        }
    }
}

/// Copy a picture out of the capture's buffer, without the padding between its rows, and in the
/// size that the gate delivers.
pub fn packed_frame(
    gate: &FrameGate,
    bytes: &[u8],
    offset: usize,
    size: usize,
    stride: i32,
    width: u32,
    height: u32,
) -> Option<Frame> {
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
    // Both ends were checked above, and all other rows lie between them.
    let row_at = |y: usize| {
        let start = if stride < 0 {
            offset - y * pitch
        } else {
            offset + y * pitch
        };
        &bytes[start..start + row]
    };
    let screen = Format {
        width,
        height,
        pixel: "",
    };
    let delivered = gate.delivered(screen);
    let mut out = gate.frame(delivered.size());
    if delivered != screen {
        let narrow = delivered.width as usize * 4;
        let lines = |first: usize, target: &mut [u8]| {
            let mut between = vec![0; row];
            for (y, target) in target.chunks_exact_mut(narrow).enumerate() {
                let y = (first + y) * 2;
                halve(row_at(y), row_at(y + 1), &mut between, target);
            }
        };
        // One thread takes 17 ms for this on a Ryzen 5 5600, too long for 60 FPS.
        let middle = delivered.height as usize / 2;
        let (upper, lower) = out.bytes.split_at_mut(middle * narrow);
        std::thread::scope(|scope| {
            scope.spawn(|| lines(0, upper));
            lines(middle, lower);
        });
    } else if stride >= 0 && pitch == row {
        out.bytes.copy_from_slice(&bytes[offset..last + row]);
    } else {
        for (y, target) in out.bytes.chunks_exact_mut(row).enumerate() {
            target.copy_from_slice(row_at(y));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(source: f64, fps: u32) -> usize {
        let origin = Instant::now();
        let mut pacer = Pacer::new(fps);
        (0..(source * 10.0) as u32)
            .filter(|&i| {
                // Deterministic +-1 ms jitter.
                let jitter = f64::from(i.wrapping_mul(2_654_435_761) >> 16) / 65_536.0 * 0.002;
                let time = origin + Duration::from_secs_f64(f64::from(i) / source + jitter);
                let accept = pacer.accepts(time);
                if accept {
                    pacer.advance(time);
                }
                accept
            })
            .count()
    }

    #[test]
    fn pacing_keeps_matching_rates_and_thins_faster_sources() {
        assert_eq!(accepted(60.0, 60), 600);
        for (source, fps) in [(144.0, 60), (120.0, 60), (75.0, 60), (60.0, 30)] {
            let frames = accepted(source, fps) as i64;
            let expected = i64::from(fps) * 10;
            assert!(
                (frames - expected).abs() <= 2,
                "{source} -> {fps}: {frames}"
            );
        }
    }

    #[test]
    fn frames_are_packed_in_every_layout_and_their_memory_is_used_again() {
        let gate = FrameGate::new(30);
        // Two rows of one pixel with four bytes between them.
        let bytes = [1, 1, 1, 1, 9, 9, 9, 9, 2, 2, 2, 2];
        let packed = |offset, stride| packed_frame(&gate, &bytes, offset, 12, stride, 1, 2);
        let first = packed(0, 8).unwrap();
        assert_eq!(first[..], [1, 1, 1, 1, 2, 2, 2, 2]);
        let memory = first.as_ptr();
        drop(first);
        let upside_down = packed(8, -8).unwrap();
        assert_eq!(upside_down[..], [2, 2, 2, 2, 1, 1, 1, 1]);
        assert_eq!(upside_down.as_ptr(), memory);
        assert_eq!(packed(0, 4).unwrap()[..], [1, 1, 1, 1, 9, 9, 9, 9]);
        assert_eq!(packed(0, 0).unwrap()[..], [1, 1, 1, 1, 9, 9, 9, 9]);
        assert!(packed(4, 8).is_none(), "the last row is outside");
        assert!(packed(4, -8).is_none(), "the last row is before the start");
        assert!(packed(0, 2).is_none(), "rows overlap");
        drop(upside_down);
        // Another size gets memory of its own, and too many are not kept.
        assert_eq!(
            packed_frame(&gate, &bytes, 0, 12, 0, 3, 1).unwrap().len(),
            12
        );
        let many: Vec<_> = (0..9).map(|_| packed(0, 8).unwrap()).collect();
        drop(many);
        assert_eq!(gate.spare.lock().unwrap().len(), SPARES);
        gate.free_spares();
        assert!(gate.spare.lock().unwrap().is_empty());
    }

    #[test]
    fn only_8k_screens_are_halved_and_large_pictures_wait_in_smaller_numbers() {
        let screen = |width, height| Format {
            width,
            height,
            pixel: "bgra",
        };
        let gate = FrameGate::new(60);
        assert_eq!(gate.delivered(screen(5120, 1440)), screen(5120, 1440));
        assert!(!gate.halved());
        assert_eq!(gate.delivered(screen(7680, 4320)), screen(3840, 2160));
        assert!(gate.halved());
        let full = FrameGate::new(60).in_full(true);
        assert_eq!(full.delivered(screen(7680, 4320)), screen(7680, 4320));

        // Four grey columns and an odd last row, with padding after each row.
        let (width, height, stride) = (7680usize, 3usize, 7680 * 4 + 64);
        let mut bytes = vec![0u8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let shade = [10, 20, 100, 200][x % 4] + (y % 2) as u8 * 2;
                bytes[y * stride + x * 4..][..4].copy_from_slice(&[shade, shade, shade, 255]);
            }
        }
        let size = bytes.len();
        let frame = packed_frame(&gate, &bytes, 0, size, stride as i32, 7680, 3).unwrap();
        assert_eq!(frame.len(), 3840 * 4);
        assert_eq!(frame[..8], [16, 16, 16, 255, 151, 151, 151, 255]);
        let last = (height - 1) * stride;
        let turned = packed_frame(&gate, &bytes, last, size, -(stride as i32), 7680, 3).unwrap();
        assert_eq!(turned[..], frame[..]);

        let waiting = |size: usize| {
            let gate = FrameGate::new(60);
            (0..100).take_while(|_| gate.claim(size)).count()
        };
        assert_eq!(waiting(screen(3840, 2160).size()), 12);
        assert_eq!(waiting(screen(5120, 2880).size()), 12);
        assert_eq!(waiting(screen(7680, 4320).size()), 6);
        assert_eq!(waiting(usize::MAX), 3);
    }

    #[test]
    fn gate_holds_a_few_frames_and_counts_drops() {
        let gate = FrameGate::new(30);
        for _ in 0..6 {
            assert!(gate.claim(1000));
        }
        assert!(!gate.claim(1000));
        gate.release();
        assert!(gate.claim(1000));
        assert!(!gate.claim(1000));
        assert_eq!(gate.dropped(), 2);
    }
}
