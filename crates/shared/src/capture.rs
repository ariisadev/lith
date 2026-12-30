use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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

/// The few frame slots between a capture callback and the recorder.
pub struct FrameGate {
    slots: usize,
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

    /// Reserve a slot, or count a dropped frame when the recorder is too far behind.
    pub fn claim(&self) -> bool {
        // Only the capture callback adds, so nothing can take the slot in between.
        let free = self.waiting.load(Ordering::Relaxed) < self.slots;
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

/// Copy a picture out of the capture's buffer, without the padding between its rows.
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
    let mut out = gate.frame(row.checked_mul(height as usize)?);
    if stride >= 0 && pitch == row {
        out.bytes.copy_from_slice(&bytes[offset..last + row]);
        return Some(out);
    }
    for (y, target) in out.bytes.chunks_exact_mut(row).enumerate() {
        // Both ends were checked above, and all other rows lie between them.
        let start = if stride < 0 {
            offset - y * pitch
        } else {
            offset + y * pitch
        };
        target.copy_from_slice(&bytes[start..start + row]);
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
    }

    #[test]
    fn gate_holds_a_few_frames_and_counts_drops() {
        let gate = FrameGate::new(30);
        for _ in 0..6 {
            assert!(gate.claim());
        }
        assert!(!gate.claim());
        gate.release();
        assert!(gate.claim());
        assert!(!gate.claim());
        assert_eq!(gate.dropped(), 2);
    }
}
