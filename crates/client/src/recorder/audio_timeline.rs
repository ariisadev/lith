use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::MicrophoneMuteStatus;

pub(super) struct MicrophoneMute {
    requested: AtomicBool,
    applied: AtomicU8,
    available: AtomicBool,
    /// When the microphone was last turned on again.
    unmuted: Mutex<Option<Instant>>,
}

impl MicrophoneMute {
    pub fn new(initially_muted: bool) -> Arc<Self> {
        Arc::new(Self {
            requested: AtomicBool::new(initially_muted),
            applied: AtomicU8::new(0),
            available: AtomicBool::new(false),
            unmuted: Mutex::new(None),
        })
    }

    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    pub fn apply(&self, block: &mut [u8]) -> bool {
        let mut muted = self.requested();
        if !muted {
            // Withdraw an earlier mute confirmation before live samples can be written, then look
            // again: a request after this point sees "pending" until a silent block is out.
            let _ = self
                .applied
                .compare_exchange(2, 0, Ordering::AcqRel, Ordering::Acquire);
            muted = self.requested();
        }
        if muted {
            block.fill(0);
        }
        muted
    }

    /// Silence samples at capture. Blocks arrive late, so keep silencing shortly after an unmute:
    /// they may still hold sound from before it.
    /// A block that began before the unmute stays silent, however late it arrives.
    pub fn capture(&self, block: &mut [u8], quiet_until: &mut Option<Instant>, heard: Instant) {
        let now = Instant::now();
        if self.requested() {
            *quiet_until = Some(now + std::time::Duration::from_millis(100));
        }
        let unmuted = *self.unmuted.lock().unwrap_or_else(PoisonError::into_inner);
        if quiet_until.is_some_and(|until| now < until) || unmuted.is_some_and(|at| heard < at) {
            block.fill(0);
        }
    }

    pub fn acknowledge(&self, muted: bool) {
        self.applied
            .store(if muted { 2 } else { 1 }, Ordering::Release);
    }

    pub fn request(&self, muted: bool) -> Result<(), &'static str> {
        // Keep the choice even while disconnected, so a returning microphone respects it.
        if !muted && self.requested() {
            // Known before any block can pass as live.
            *self.unmuted.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        }
        self.requested.store(muted, Ordering::Release);
        if self.available.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err("Microphone input is unavailable; the choice applies if it returns")
        }
    }

    pub fn set_available(&self, available: bool) {
        self.available.store(available, Ordering::Release);
        if !available {
            self.applied.store(0, Ordering::Release);
        }
    }

    pub fn status(&self) -> MicrophoneMuteStatus {
        if !self.available.load(Ordering::Acquire) {
            return MicrophoneMuteStatus::Unavailable;
        }
        let requested = self.requested();
        let applied = match self.applied.load(Ordering::Acquire) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        };
        if applied == Some(requested) {
            MicrophoneMuteStatus::Confirmed(requested)
        } else {
            MicrophoneMuteStatus::Pending(requested)
        }
    }
}

pub(super) struct Packet {
    pub time: Instant,
    pub data: Vec<u8>,
}

/// What went wrong with sound while it was recorded. Counted where it happens, without locks.
#[derive(Default)]
pub(super) struct SoundHealth {
    gaps: AtomicU64,
    silent_us: AtomicU64,
    lost: AtomicU64,
    device: AtomicU64,
    queue: AtomicU64,
    late_ms: AtomicU64,
}

/// A copy of the counters for the interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SoundReport {
    /// Short holes in sound that was otherwise continuous.
    pub gaps: u64,
    pub silent_ms: u64,
    /// Blocks thrown away because nothing took them in time.
    pub lost: u64,
    /// Interruptions that the sound device itself reported.
    pub device: u64,
    /// The most blocks that ever waited, and the longest that feeding the encoder was late.
    pub queue: u64,
    pub late_ms: u64,
}

impl SoundHealth {
    /// Hand a block on without ever waiting. It is lost if the queue is full. Once recording has
    /// ended nobody takes blocks any more, which is no fault.
    pub fn hand_on(&self, packets: &SyncSender<Packet>, packet: Packet) {
        if let Err(TrySendError::Full(_)) = packets.try_send(packet) {
            self.lose_block();
        }
    }

    pub fn lose_block(&self) {
        self.lost.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(windows)]
    pub fn device_glitch(&self) {
        self.device.fetch_add(1, Ordering::Relaxed);
    }

    pub fn waited(&self, blocks: usize, late: Duration) {
        self.queue.fetch_max(blocks as u64, Ordering::Relaxed);
        let late = late.as_millis() as u64;
        self.late_ms.fetch_max(late, Ordering::Relaxed);
    }

    pub fn report(&self) -> SoundReport {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        SoundReport {
            gaps: read(&self.gaps),
            silent_ms: read(&self.silent_us) / 1000,
            lost: read(&self.lost),
            device: read(&self.device),
            queue: read(&self.queue),
            late_ms: read(&self.late_ms),
        }
    }
}

/// Largest disagreement between sample count and clock that counts as jitter.
#[cfg(unix)]
pub(super) const JITTER: Duration = Duration::from_millis(80);
/// Windows stamps sound with the clock it was played by, so half of that is plenty.
#[cfg(any(windows, test))]
pub(super) const DEVICE_JITTER: Duration = Duration::from_millis(40);

/// WASAPI's requested buffer can retain samples while its callback is descheduled.
#[cfg(any(windows, test))]
pub(super) const WINDOWS_CAPTURE_BUFFER: Duration = Duration::from_millis(200);

/// Samples that a block may be moved to follow the clock, about 20 microseconds. Holes of that
/// size are filled with the sample before them.
fn step(rate: u32) -> u32 {
    rate.div_ceil(48_000)
}

/// How far sound may be from its observed time on average before it is steered back.
const DRIFT: f64 = 0.005;

/// Stamps blocks by their sample count, so jitter in the observed times cannot tear holes between
/// blocks that belong together. No sound device keeps time exactly like the computer, so a lasting
/// difference is made up by a tiny step in each block, which nobody hears.
pub(super) struct SampleClock {
    rate: u32,
    limit: Duration,
    /// When the current unbroken stretch began, and how many samples it has.
    stretch: Option<(Instant, u64)>,
    /// Average seconds that blocks are observed after the time their count gives.
    behind: f64,
}

impl SampleClock {
    pub fn new(rate: u32, limit: Duration) -> Self {
        Self {
            rate,
            limit,
            stretch: None,
            behind: 0.0,
        }
    }

    /// Start time of a block of `frames` that seems to have started at `observed`.
    pub fn stamp(&mut self, observed: Instant, frames: usize) -> Instant {
        self.stamp_with_limit(observed, frames, self.limit)
    }

    #[cfg(any(windows, test))]
    pub fn stamp_after_xrun(&mut self, observed: Instant, frames: usize) -> Instant {
        self.stamp_with_limit(observed, frames, Duration::from_millis(2))
    }

    fn stamp_with_limit(&mut self, observed: Instant, frames: usize, limit: Duration) -> Instant {
        let expected = self.stretch.map(|(began, count)| {
            // Counted from the start each time, so nothing adds up.
            let nanos = u128::from(count) * 1_000_000_000 / u128::from(self.rate);
            began + Duration::from_nanos(nanos as u64)
        });
        let near = expected.filter(|expected| {
            expected.saturating_duration_since(observed) <= limit
                && observed.saturating_duration_since(*expected) <= limit
        });
        if let (Some(expected), Some((began, _))) = (near, &mut self.stretch) {
            let behind = observed.saturating_duration_since(expected).as_secs_f64()
                - expected.saturating_duration_since(observed).as_secs_f64();
            // Over about 500 blocks, so that jitter does not steer.
            self.behind += (behind - self.behind) / 512.0;
            let step = Duration::from_secs(1) * step(self.rate) / self.rate;
            if self.behind > DRIFT {
                *began += step;
                self.behind -= step.as_secs_f64();
            } else if self.behind < -DRIFT {
                *began -= step;
                self.behind += step.as_secs_f64();
            }
        } else {
            self.stretch = Some((observed, 0));
            self.behind = 0.0;
        }
        if let Some((_, count)) = &mut self.stretch {
            *count += frames as u64;
        }
        near.unwrap_or(observed)
    }
}

/// Turns the times of a sound device, which count from an unknown moment, into the clock that
/// video uses.
#[cfg(any(windows, test))]
pub(super) struct DeviceClock {
    /// One moment on both clocks.
    pub instant: Instant,
    pub device: Duration,
}

#[cfg(any(windows, test))]
impl DeviceClock {
    /// When sound that the device stamped with `captured` was heard. Some drivers send nonsense,
    /// so a time that cannot be true is none.
    pub fn instant(&self, captured: Duration, arrival: Instant) -> Option<Instant> {
        let time = if captured >= self.device {
            self.instant.checked_add(captured - self.device)
        } else {
            self.instant.checked_sub(self.device - captured)
        };
        time.filter(|time| {
            arrival.saturating_duration_since(*time) < Duration::from_secs(1)
                && time.saturating_duration_since(arrival) < Duration::from_millis(50)
        })
    }
}

/// Where a timeline ends, set once the last video frame is known.
pub(super) struct TimelineEnd(std::sync::atomic::AtomicI64);

impl Default for TimelineEnd {
    fn default() -> Self {
        Self(i64::MAX.into())
    }
}

impl TimelineEnd {
    pub fn set(&self, length: std::time::Duration, rate: u32) {
        let position = (length.as_secs_f64() * f64::from(rate)).round() as i64;
        self.0.store(position, Ordering::Release);
    }

    /// Bytes of the next block that belong before the end; zero once the timeline is complete.
    pub fn clip(&self, timeline: &Timeline, block: usize) -> usize {
        let left = self
            .0
            .load(Ordering::Acquire)
            .saturating_sub(timeline.position);
        let frames = (block / timeline.frame_bytes) as i64;
        left.clamp(0, frames) as usize * timeline.frame_bytes
    }
}

pub(super) struct Timeline {
    pub origin: Instant,
    pub rate: u32,
    pub frame_bytes: usize,
    pub position: i64,
    pub pending: VecDeque<Packet>,
    /// Where the last block ended, for noticing holes.
    heard: Option<i64>,
    /// The last sample of every channel that was written.
    last: Vec<u8>,
    health: Arc<SoundHealth>,
}

impl Timeline {
    pub fn new(origin: Instant, rate: u32, frame_bytes: usize, health: Arc<SoundHealth>) -> Self {
        Self {
            origin,
            rate,
            frame_bytes,
            position: 0,
            pending: VecDeque::new(),
            heard: None,
            last: vec![0; frame_bytes],
            health,
        }
    }

    fn frame_at(&self, time: Instant) -> i64 {
        let seconds = if time >= self.origin {
            time.duration_since(self.origin).as_secs_f64()
        } else {
            -self.origin.duration_since(time).as_secs_f64()
        };
        (seconds * f64::from(self.rate)).round() as i64
    }

    /// When to commit the next Windows pipe block, including silence if no device is playing.
    #[cfg(any(windows, test))]
    pub fn windows_write_due(&self, frames: usize) -> Instant {
        let block_end = self.position + frames as i64;
        let end = self.origin + Duration::from_secs_f64(block_end as f64 / f64::from(self.rate));
        // Capture hands packets on in order. Once it has reached the end of this block,
        // waiting longer cannot fill any earlier gap. Otherwise don't commit silence while
        // samples can still be waiting in WASAPI's ring. Never wait forever for a quiet device.
        let captured = self.pending.back().is_some_and(|packet| {
            self.frame_at(packet.time) + (packet.data.len() / self.frame_bytes) as i64 >= block_end
        });
        end + if captured {
            Duration::from_millis(120)
        } else {
            WINDOWS_CAPTURE_BUFFER
        }
    }

    pub fn render(&mut self, output: &mut [u8]) {
        output.fill(0);
        let step = i64::from(step(self.rate));
        let end = self.position + (output.len() / self.frame_bytes) as i64;
        while let Some(packet) = self.pending.front() {
            let start = self.frame_at(packet.time);
            if start >= end {
                break;
            }
            let packet_end = start + (packet.data.len() / self.frame_bytes) as i64;
            let from = self.position.max(start);
            let to = end.min(packet_end);
            if from < to {
                let input = (from - start) as usize * self.frame_bytes;
                let output_at = (from - self.position) as usize * self.frame_bytes;
                let len = (to - from) as usize * self.frame_bytes;
                output[output_at..output_at + len]
                    .copy_from_slice(&packet.data[input..input + len]);
                // Windows sends nothing while nothing plays, so a long hole is a pause.
                let hole = self.heard.map_or(0, |heard| from - heard);
                if (1..=step).contains(&hole) {
                    // Steering made it. The part in the block before is filled already.
                    let missing = (hole as usize * self.frame_bytes).min(output_at);
                    for frame in
                        output[output_at - missing..output_at].chunks_exact_mut(self.frame_bytes)
                    {
                        frame.copy_from_slice(&self.last);
                    }
                } else if hole > 0 && hole < i64::from(self.rate) / 4 {
                    self.health.gaps.fetch_add(1, Ordering::Relaxed);
                    let silent = hole as u64 * 1_000_000 / u64::from(self.rate);
                    self.health.silent_us.fetch_add(silent, Ordering::Relaxed);
                }
                self.heard = Some(to);
                self.last
                    .copy_from_slice(&output[output_at + len - self.frame_bytes..output_at + len]);
            }
            if packet_end > end {
                break;
            }
            self.pending.pop_front();
        }
        let missing = self.heard.map_or(0, |heard| end - heard);
        if (1..=step).contains(&missing) {
            let filled = output.len() - missing as usize * self.frame_bytes;
            for frame in output[filled..].chunks_exact_mut(self.frame_bytes) {
                frame.copy_from_slice(&self.last);
            }
        }
        self.position = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_writer_keeps_its_normal_pace_when_audio_has_arrived() {
        let origin = Instant::now();
        let mut timeline = Timeline::new(origin, 48_000, 4, Arc::default());
        let frames = 960;
        let end = origin + Duration::from_millis(20);
        assert_eq!(
            timeline.windows_write_due(frames),
            end + WINDOWS_CAPTURE_BUFFER
        );
        timeline.pending.push_back(Packet {
            time: origin,
            data: vec![1; (frames - 1) * 4],
        });
        assert_eq!(
            timeline.windows_write_due(frames),
            end + WINDOWS_CAPTURE_BUFFER
        );
        timeline.pending.back_mut().unwrap().data.extend([1; 4]);
        assert_eq!(
            timeline.windows_write_due(frames),
            end + Duration::from_millis(120)
        );
    }

    // Simulate WASAPI's 10 ms packets being drained in batches after the callback was
    // descheduled. Wall time is virtual; each sample encodes its original timeline position.
    #[test]
    fn windows_buffered_callbacks_reach_the_pipe_without_drop_or_shift() {
        const RATE: u32 = 8_000;
        const PACKET: usize = 80;
        const BLOCK: usize = 160;
        const TOTAL: usize = RATE as usize * 2;
        let origin = Instant::now();
        let health = Arc::new(SoundHealth::default());
        let mut timeline = Timeline::new(origin, RATE, 2, health.clone());
        let mut next = 0usize;
        let mut actual = Vec::new();
        // Drain every 180 ms, within the requested 200 ms device buffer. After 2 s there
        // is genuine silence: the final pipe blocks must still finish.
        for ms in 0..=2500 {
            let now = origin + Duration::from_millis(ms);
            if ms != 0 && ms % 180 == 0 {
                while next < TOTAL && next + PACKET <= ms as usize * 8 {
                    timeline.pending.push_back(Packet {
                        time: origin + Duration::from_secs_f64(next as f64 / f64::from(RATE)),
                        data: (next..next + PACKET)
                            .flat_map(|frame| (frame as i16 + 1).to_le_bytes())
                            .collect(),
                    });
                    next += PACKET;
                }
            }
            while timeline.windows_write_due(BLOCK) <= now && actual.len() < (TOTAL + BLOCK) * 2 {
                let mut out = [0; BLOCK * 2];
                timeline.render(&mut out);
                actual.extend(out);
            }
        }
        let expected = (0..TOTAL)
            .flat_map(|frame| (frame as i16 + 1).to_le_bytes())
            .chain(std::iter::repeat_n(0, BLOCK * 2));
        assert_eq!(actual.len(), (TOTAL + BLOCK) * 2);
        let wrong = actual
            .into_iter()
            .zip(expected)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(wrong, 0, "valid buffered samples were lost or shifted");
        assert_eq!(health.report().gaps, 0);
    }

    #[test]
    fn xrun_preserves_holes_but_not_small_timestamp_jitter() {
        let origin = Instant::now();
        let mut clock = SampleClock::new(1_000, DEVICE_JITTER);
        assert_eq!(clock.stamp(origin, 10), origin);
        let after_hole = origin + Duration::from_millis(30);
        assert_eq!(clock.stamp_after_xrun(after_hole, 10), after_hole);
        for block in 1..100 {
            let expected = after_hole + Duration::from_millis(block * 10);
            assert_eq!(
                clock.stamp_after_xrun(expected + Duration::from_micros(500), 10),
                expected
            );
        }
    }

    #[test]
    fn microphone_mute_waits_for_a_complete_block_before_confirmation() {
        let mute = MicrophoneMute::new(true);
        assert_eq!(mute.status(), MicrophoneMuteStatus::Unavailable);
        mute.set_available(true);
        assert_eq!(mute.status(), MicrophoneMuteStatus::Pending(true));

        let mut captured_while_muted = [42; 4];
        assert!(mute.apply(&mut captured_while_muted));
        assert_eq!(captured_while_muted, [0; 4]);
        mute.acknowledge(true);
        assert_eq!(mute.status(), MicrophoneMuteStatus::Confirmed(true));

        mute.request(false).unwrap();
        assert_eq!(mute.status(), MicrophoneMuteStatus::Pending(false));
        assert!(!mute.apply(&mut captured_while_muted));
        assert_eq!(captured_while_muted, [0; 4]);
        mute.acknowledge(false);
        assert_eq!(mute.status(), MicrophoneMuteStatus::Confirmed(false));
        // Muting while a live block is still being written must not look confirmed.
        mute.request(true).unwrap();
        mute.acknowledge(true);
        mute.request(false).unwrap();
        assert!(!mute.apply(&mut captured_while_muted));
        mute.request(true).unwrap();
        assert_eq!(mute.status(), MicrophoneMuteStatus::Pending(true));
        mute.set_available(false);
        assert_eq!(mute.status(), MicrophoneMuteStatus::Unavailable);
    }

    #[test]
    fn late_blocks_stay_silent_just_after_unmute() {
        let mute = MicrophoneMute::new(true);
        mute.set_available(true);
        let mut quiet = None;
        let mut block = [42; 4];
        mute.capture(&mut block, &mut quiet, Instant::now());
        assert_eq!(block, [0; 4]);
        mute.request(false).unwrap();
        block.fill(42);
        mute.capture(&mut block, &mut quiet, Instant::now());
        assert_eq!(block, [0; 4]);
        std::thread::sleep(Duration::from_millis(110));
        block.fill(42);
        mute.capture(&mut block, &mut quiet, Instant::now());
        assert_eq!(block, [42; 4]);
    }

    #[test]
    fn a_block_from_before_the_unmute_stays_silent_however_late_it_is() {
        let mute = MicrophoneMute::new(true);
        mute.set_available(true);
        // No callback ran for a while, so none has seen the mute.
        let (mut quiet, heard) = (None, Instant::now());
        std::thread::sleep(Duration::from_millis(5));
        mute.request(false).unwrap();
        let mut block = [42; 4];
        mute.capture(&mut block, &mut quiet, heard);
        assert_eq!(block, [0; 4]);
        block.fill(42);
        mute.capture(&mut block, &mut quiet, Instant::now());
        assert_eq!(block, [42; 4]);
    }

    #[test]
    fn microphone_samples_captured_while_muted_stay_silent_after_unmute() {
        let mute = MicrophoneMute::new(true);
        mute.set_available(true);
        let origin = Instant::now();
        let mut captured = vec![42; 8];
        mute.apply(&mut captured);
        let mut timeline = Timeline::new(origin, 1000, 2, Arc::default());
        timeline.pending = VecDeque::from([Packet {
            time: origin,
            data: captured,
        }]);
        mute.request(false).unwrap();
        let mut output = [0; 8];
        timeline.render(&mut output);
        mute.apply(&mut output);
        assert_eq!(output, [0; 8]);
    }

    #[test]
    fn aligns_packets_and_pads_gaps_without_shifting_audio() {
        let origin = Instant::now();
        let mut timeline = Timeline::new(origin, 1000, 2, Arc::default());
        timeline.pending = VecDeque::from([
            Packet {
                time: origin - Duration::from_millis(1),
                data: vec![1, 1, 2, 2],
            },
            Packet {
                time: origin + Duration::from_millis(3),
                data: vec![3, 3, 4, 4, 5, 5],
            },
        ]);
        let mut block = [0; 8];
        timeline.render(&mut block);
        assert_eq!(block, [2, 2, 0, 0, 0, 0, 3, 3]);
        timeline.render(&mut block);
        assert_eq!(block, [4, 4, 5, 5, 0, 0, 0, 0]);
        assert!(timeline.pending.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn bursty_blocks_render_without_gaps() {
        const RATE: u32 = 48_000;
        const FRAMES: usize = 960;
        let origin = Instant::now();
        let period = Duration::from_millis(20);
        // PipeWire delivers 1024-sample quanta, so 960-sample blocks complete unevenly.
        let mut clock = SampleClock::new(RATE, JITTER);
        let mut pending = VecDeque::new();
        for block in 0..200u32 {
            let quanta = (f64::from(block + 1) * 960.0 / 1024.0).ceil();
            let arrival = origin + Duration::from_secs_f64(quanta * 1024.0 / f64::from(RATE));
            pending.push_back(Packet {
                time: clock.stamp(arrival - period, FRAMES),
                data: vec![1; FRAMES * 2],
            });
        }
        let mut timeline = Timeline::new(origin, RATE, 2, Arc::default());
        timeline.pending = pending;
        let mut output = vec![0; FRAMES * 2 * 190];
        timeline.render(&mut output);
        let first = output.iter().position(|&sample| sample == 1).unwrap();
        assert!(output[first..].iter().all(|&sample| sample == 1));

        // A real device gap still re-anchors instead of shifting later audio.
        let mut clock = SampleClock::new(RATE, JITTER);
        clock.stamp(origin, FRAMES);
        let late = origin + Duration::from_millis(500);
        assert_eq!(clock.stamp(late, FRAMES), late);
    }

    /// Sound that never changes, stamped like Windows does it, as the timeline writes it.
    fn recorded(
        stamp: impl Fn(Instant, Duration, f64) -> Instant,
        limit: Option<Duration>,
    ) -> (Vec<u8>, SoundReport) {
        const RATE: u32 = 48_000;
        const FRAMES: usize = 480;
        let origin = Instant::now();
        let health = Arc::new(SoundHealth::default());
        let mut timeline = Timeline::new(origin, RATE, 2, health.clone());
        let mut clock = limit.map(|limit| SampleClock::new(RATE, limit));
        let mut random = 7u32;
        let mut output = Vec::new();
        for block in 0..1000u32 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = f64::from(random) / f64::from(u32::MAX);
            let captured = Duration::from_millis(u64::from(block) * 10);
            let time = stamp(origin, captured, noise);
            let time = clock
                .as_mut()
                .map_or(time, |clock| clock.stamp(time, FRAMES));
            let data = vec![1; FRAMES * 2];
            timeline.pending.push_back(Packet { time, data });
            // The encoder takes blocks of 20 ms, a while after they were heard.
            if block > 12 && block % 2 == 0 {
                let mut block = vec![0; FRAMES * 4];
                timeline.render(&mut block);
                output.extend(block);
            }
        }
        (output, health.report())
    }

    /// Half an hour from a device whose clock is off by `ppm`, and how the timeline writes it:
    /// silent samples, faults, and the largest distance from when it was heard in milliseconds.
    fn drifted(rate: u32, ppm: f64, noise_ms: f64, limit: Duration) -> (usize, SoundReport, f64) {
        let frames = rate as usize / 50;
        let origin = Instant::now();
        let health = Arc::new(SoundHealth::default());
        let mut timeline = Timeline::new(origin, rate, 1, health.clone());
        let mut clock = SampleClock::new(rate, limit);
        let mut random = 7u32;
        let (mut silent, mut worst) = (0, 0f64);
        let mut output = vec![0; frames];
        for block in 0..90_000u32 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = f64::from(random) / f64::from(u32::MAX) * noise_ms / 1000.0;
            let heard = f64::from(block) * 0.02 * (1.0 + ppm / 1e6) + 0.1;
            let time = clock.stamp(origin + Duration::from_secs_f64(heard + noise), frames);
            // The noise is only ever late, so its middle is as good as a clock can know.
            let ideal = heard + noise_ms / 2000.0;
            let error = time.duration_since(origin).as_secs_f64() - ideal;
            // The first half minute may still settle.
            if block > 1_500 {
                worst = worst.max(error.abs() * 1000.0);
            }
            timeline.pending.push_back(Packet {
                time,
                data: vec![1; frames],
            });
            // Written a while after it was heard, like the encoder takes it.
            if block >= 12 {
                timeline.render(&mut output);
                if block > 20 {
                    silent += output.iter().filter(|sample| **sample == 0).count();
                }
            }
        }
        (silent, health.report(), worst)
    }

    #[test]
    fn a_drifting_clock_leaves_no_holes_and_stays_in_time() {
        let jitter = Duration::from_millis(80);
        for (rate, ppm, noise, limit) in [
            (48_000, 100.0, 0.0, DEVICE_JITTER),
            (48_000, 100.0, 20.0, jitter),
            (48_000, -100.0, 0.0, DEVICE_JITTER),
            (48_000, 300.0, 20.0, jitter),
            // The highest rate that is accepted, where one sample is least.
            (192_000, 300.0, 0.0, DEVICE_JITTER),
        ] {
            let (silent, report, worst) = drifted(rate, ppm, noise, limit);
            let what = format!(
                "{rate} Hz, {ppm} ppm, {noise} ms noise: {silent} silent samples, {report:?}, off by {worst:.1} ms"
            );
            eprintln!("{what}");
            assert_eq!((silent, report.gaps), (0, 0), "{what}");
            assert!(worst < 15.0, "{what}");
        }
    }

    #[test]
    fn stale_position_clocks_do_not_tear_holes_into_windows_sound() {
        // How it was: the time of arrival minus a delay that was measured against the device's
        // position, which is up to one period old.
        let (torn, report) = recorded(
            |origin, captured, noise| origin + captured + Duration::from_millis(10).mul_f64(noise),
            None,
        );
        let silent = torn.iter().filter(|sample| **sample == 0).count();
        assert!(
            silent * 10 > torn.len(),
            "the test no longer shows the fault"
        );
        assert!(report.gaps > 100 && report.silent_ms > 500, "{report:?}");

        // Now the device's own stamp counts, however late the block arrives.
        let device = Duration::from_secs(1234);
        let (whole, report) = recorded(
            |origin, captured, noise| {
                let clock = DeviceClock {
                    instant: origin,
                    device,
                };
                let arrival = origin + captured + Duration::from_millis(60).mul_f64(noise);
                clock.instant(device + captured, arrival).unwrap()
            },
            Some(DEVICE_JITTER),
        );
        assert!(whole.iter().all(|sample| *sample == 1));
        assert_eq!(report, SoundReport::default());

        // A driver without usable stamps falls back to the arrival, and still leaves no holes.
        let (whole, report) = recorded(
            |origin, captured, noise| {
                let clock = DeviceClock {
                    instant: origin,
                    device,
                };
                let arrival = origin + captured + Duration::from_millis(30).mul_f64(noise);
                clock.instant(Duration::ZERO, arrival).unwrap_or(arrival)
            },
            Some(DEVICE_JITTER),
        );
        let first = whole.iter().position(|sample| *sample == 1).unwrap();
        assert!(whole[first..].iter().all(|sample| *sample == 1));
        assert_eq!(report.gaps, 0);
    }

    #[test]
    fn only_a_full_queue_loses_blocks() {
        let health = SoundHealth::default();
        let (sender, input) = std::sync::mpsc::sync_channel(1);
        let packet = || Packet {
            time: Instant::now(),
            data: Vec::new(),
        };
        for _ in 0..3 {
            health.hand_on(&sender, packet());
        }
        assert_eq!(health.report().lost, 2);
        drop(input);
        health.hand_on(&sender, packet());
        assert_eq!(health.report().lost, 2, "recording had ended");
    }

    #[test]
    fn odd_rates_stay_whole_and_pauses_are_not_faults() {
        let origin = Instant::now();
        let health = Arc::new(SoundHealth::default());
        // 11.025 kHz blocks do not last a whole number of nanoseconds.
        let mut timeline = Timeline::new(origin, 11_025, 1, health.clone());
        let mut clock = SampleClock::new(11_025, DEVICE_JITTER);
        let mut samples = 0;
        for block in 0..20_000 {
            let ideal = Duration::from_secs_f64(f64::from(block) * 110.0 / 11_025.0);
            // Half a second without any sound after a while.
            let pause = Duration::from_millis(if block < 10_000 { 0 } else { 500 });
            let time = clock.stamp(origin + ideal + pause, 110);
            timeline.pending.push_back(Packet {
                time,
                data: vec![1; 110],
            });
            let mut output = [0; 110];
            timeline.render(&mut output);
            samples += output.iter().filter(|sample| **sample == 1).count();
        }
        assert_eq!(health.report(), SoundReport::default());
        assert!(samples > 19_000 * 110);
    }
}
