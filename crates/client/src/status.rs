//! What the recorder tells the window and the tray, and a way to hear about changes.
use crate::hotkey::Hotkey;
use crate::recorder::MicrophoneMuteStatus;
use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use tokio::sync::Notify;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Status {
    pub state: String,
    pub notice: String,
    /// Counts the notices, so that the same words said again are told apart.
    pub notices: u64,
    /// Whether the notice reports a problem rather than routine progress.
    pub warning: bool,
    pub available_seconds: f64,
    /// When `available_seconds` was last confirmed while footage is being written.
    pub confirmed_at: Option<Instant>,
    /// Footage of a replay that was turned off is deleted at this time.
    pub kept_until: Option<Instant>,
    pub buffer_bytes: u64,
    pub target_seconds: u32,
    /// The part of the target that fits the buffer at this quality.
    pub capacity_seconds: u32,
    pub encoder: String,
    pub audio: String,
    pub microphone_mute: MicrophoneMuteStatus,
    /// Shortcuts for saving a replay and for turning replay on or off.
    pub hotkeys: [Hotkey; 2],
    pub exporting: bool,
    pub export_revision: u64,
    /// Length of the continuous recording in progress.
    pub recording_seconds: Option<u64>,
    pub last_export: Option<PathBuf>,
    /// Negotiated capture size and pixel format; empty until capture starts.
    pub source: String,
    pub target_fps: u32,
    pub frames_written: u64,
    /// Captured frames discarded because the encoder was busy.
    pub frames_dropped: u64,
    /// Output slots skipped after an encoder stall longer than two seconds.
    pub frames_skipped: u64,
    /// So many frames are dropped that clips may stutter.
    pub struggling: bool,
    /// Whether the microphone is, or would be, recorded.
    pub microphone: bool,
    /// Whether that differs from the settings, until replay is turned off.
    pub microphone_for_now: bool,
    /// Free bytes on the filesystem that holds the replay buffer.
    pub storage_free: Option<u64>,
    pub sound: crate::recorder::SoundReport,
    /// How long the last save took from the key press, and the export alone.
    pub save_ms: Option<(u64, u64)>,
    /// Recent notices as Unix seconds and text, oldest first.
    pub log: VecDeque<(u64, String)>,
    /// Whether a tray icon can bring the window back.
    pub tray: bool,
    /// When the desktop's tray went away; it often returns within seconds.
    pub tray_lost: Option<Instant>,
    /// Set after Quit, while recordings are being finished.
    pub closing: bool,
    /// The window crashed. The recorder goes on until it has nothing left to do.
    pub window_lost: bool,
    /// Asks from the tray or a second launch, waiting for the interface.
    pub requests: Vec<Request>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Bring the window to the front.
    Show,
    /// Open the window only if it is hidden.
    Reveal,
    Quit,
}

const LOG_LIMIT: usize = 100;

impl Status {
    /// Show a notice and keep it in the bounded log.
    pub fn note(&mut self, message: impl Into<String>) {
        self.notice = message.into();
        self.notices = self.notices.wrapping_add(1);
        self.warning = false;
        if self.log.len() == LOG_LIMIT {
            self.log.pop_front();
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        self.log.push_back((now, self.notice.clone()));
    }

    /// Show a notice about a problem.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.note(message);
        self.warning = true;
    }
}

/// The shared status. Whoever changes it wakes the window.
#[derive(Default)]
pub struct Board {
    status: Mutex<Status>,
    changed: Notify,
}

impl Board {
    pub fn new(status: Status) -> Self {
        Self {
            status: Mutex::new(status),
            changed: Notify::new(),
        }
    }

    /// The status stays usable after a panic elsewhere, so the recorder can go on.
    pub fn lock(&self) -> Guard<'_> {
        Guard {
            status: self.status.lock().unwrap_or_else(PoisonError::into_inner),
            changed: false,
            board: self,
        }
    }

    /// Wait for a change since the last call. Only the window waits here.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    /// The status for the window. Counters that always change are left out unless they are shown.
    pub fn view(&self, counters: bool) -> Status {
        let mut status = self.lock().clone();
        if !counters {
            status.frames_written = 0;
            status.frames_dropped = 0;
            status.buffer_bytes = 0;
            status.storage_free = None;
            status.sound = Default::default();
        }
        status
    }
}

pub struct Guard<'a> {
    status: MutexGuard<'a, Status>,
    changed: bool,
    board: &'a Board,
}

impl Deref for Guard<'_> {
    type Target = Status;
    fn deref(&self) -> &Status {
        &self.status
    }
}

impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Status {
        self.changed = true;
        &mut self.status
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if self.changed {
            self.board.changed.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn only_writers_wake_the_window_and_a_panic_does_not_lock_it_out() {
        let board = std::sync::Arc::new(Board::default());
        let wait = || tokio::time::timeout(Duration::from_millis(20), board.changed());
        assert!(board.lock().state.is_empty());
        assert!(wait().await.is_err(), "reading is not a change");
        board.lock().note("one");
        board.lock().note("two");
        assert!(wait().await.is_ok());
        assert!(wait().await.is_err(), "changes are joined");

        let poisoned = board.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.lock();
            panic!("window");
        })
        .join();
        board.lock().frames_written = 5;
        assert_eq!(board.view(false).frames_written, 0);
        assert_eq!(board.view(true).frames_written, 5);
    }
}
