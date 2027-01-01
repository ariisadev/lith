//! The recorder's owner. It keeps the settings, turns replay on and off and saves, whether or not
//! there is a window.
use crate::desktop::{self, Behavior};
use crate::game_detection;
use crate::hotkey;
use crate::recorder::session::Recording;
use crate::recorder::{self, FfmpegRecorder, MicrophoneMuteStatus, Settings};
use crate::status::Board;
use crate::status::Request;
use crate::tray;
use crate::ui::preferences::Preferences;
use crate::ui::{last, span};
#[cfg(unix)]
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
#[cfg(unix)]
use ashpd::desktop::{PersistMode, Session, SessionPortal};
#[cfg(unix)]
use futures_util::StreamExt;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub enum Command {
    Start,
    Stop,
    /// The shortcut, the tray or the command line, where no window shows what happened.
    Toggle,
    /// Record the microphone, or not, until replay is turned off.
    SetMicrophone(bool),
    SetPreferences(Box<Preferences>),
    /// Start or finish a continuous recording of the running buffer.
    SetRecording(bool),
    /// Ask which screen to capture on the next start.
    #[cfg(unix)]
    ForgetScreen,
    /// Open the desktop's own editor for Lith's shortcuts.
    #[cfg(unix)]
    ConfigureHotkeys,
    Save(Option<oneshot::Sender<Result<PathBuf, String>>>),
    Shutdown,
}

type SharedRecorder = Arc<Mutex<FfmpegRecorder>>;

fn recorded(settings: &Settings) -> bool {
    settings.microphone.enabled && !settings.microphone.muted
}

/// Footage of a replay that was turned off, until it is saved, continued or too old.
struct Kept {
    recorder: SharedRecorder,
    until: Instant,
}

struct Starting {
    cancel: oneshot::Sender<()>,
    task: JoinHandle<CaptureResult>,
}

struct Backend {
    board: Arc<Board>,
    sender: mpsc::UnboundedSender<Command>,
    settings: Settings,
    auto_game_detection: bool,
    behavior: Behavior,
    never_replay_for: Vec<String>,
    games: game_detection::Watch,
    recorder: Option<SharedRecorder>,
    /// The recorder stopped by itself; its footage can still be saved.
    failed: bool,
    kept: Option<Kept>,
    starting: Option<Starting>,
    recording: Option<Recording>,
    finishing: Option<JoinHandle<()>>,
    /// The latest problem the recorder reported while a continuous recording ran.
    recording_warning: Option<String>,
    export: Option<JoinHandle<()>>,
    #[cfg(unix)]
    screencast: Option<PortalTask>,
    /// Tell the desktop once recording really runs.
    announce: bool,
    hotkeys: Option<PortalTask>,
    configure: Option<mpsc::UnboundedSender<()>>,
    /// Whether to record the microphone for now, if that was changed outside the settings.
    microphone: Option<bool>,
    /// Whether the running recorder has the microphone as an input.
    listening: bool,
}

impl Backend {
    fn new(
        board: Arc<Board>,
        sender: mpsc::UnboundedSender<Command>,
        preferences: &Preferences,
    ) -> Self {
        Self {
            board,
            sender,
            settings: preferences.settings.clone(),
            auto_game_detection: preferences.auto_game_detection,
            behavior: preferences.behavior,
            never_replay_for: preferences.never_replay_for.clone(),
            games: Default::default(),
            recorder: None,
            failed: false,
            kept: None,
            starting: None,
            recording: None,
            finishing: None,
            recording_warning: None,
            export: None,
            #[cfg(unix)]
            screencast: None,
            announce: false,
            hotkeys: None,
            configure: None,
            microphone: None,
            listening: false,
        }
    }

    /// The settings with the microphone as it was chosen for now.
    fn current(&self) -> Settings {
        let mut settings = self.settings.clone();
        if let Some(on) = self.microphone {
            settings.microphone.enabled |= on;
            settings.microphone.muted = !on;
        }
        settings
    }

    fn show_microphone(&self) {
        let mut status = self.board.lock();
        status.microphone = recorded(&self.current());
        status.microphone_for_now = status.microphone != recorded(&self.settings);
    }

    /// Whether replay is on or about to be.
    fn running(&self) -> bool {
        self.starting.is_some() || (self.recorder.is_some() && !self.failed)
    }

    /// Record the microphone, or not, until replay is turned off. The settings stay as they are.
    async fn set_microphone(&mut self, on: bool) {
        let running = self.running();
        if running && self.starting.is_none() && self.listening {
            // Between two encoders it cannot be changed, and the tray must not say otherwise.
            if self.mute(!on) {
                self.microphone = Some(on);
            }
        } else if running {
            if self.recording.is_some() {
                self.board
                    .lock()
                    .warn("Stop your recording first, then turn the microphone on");
                return;
            }
            // The microphone is a new input, so the recorder starts again with the same footage.
            let keep = self.behavior.keep_seconds;
            self.behavior.keep_seconds = keep.max(60);
            self.stop().await;
            self.behavior.keep_seconds = keep;
            self.microphone = Some(on);
            self.start();
        } else {
            self.microphone = Some(on);
        }
        self.show_microphone();
    }

    fn alert(&self, title: &'static str, body: String) {
        if self.behavior.notify {
            tokio::spawn(async move { desktop::notify(title, &body).await });
        }
    }

    /// The key that saves, for messages.
    fn save_key(&self) -> String {
        let status = self.board.lock();
        status.hotkeys[hotkey::SAVE]
            .assigned
            .clone()
            .unwrap_or_else(|| "Save".into())
    }

    async fn apply(&mut self, preferences: Preferences) {
        let keys =
            |settings: &Settings| (settings.shortcut.clone(), settings.toggle_shortcut.clone());
        let changed = self.hotkeys.is_none() || keys(&self.settings) != keys(&preferences.settings);
        if self.settings.microphone != preferences.settings.microphone {
            self.microphone = None;
        }
        self.settings = preferences.settings;
        // A clip folder is chosen anew because the old one is full or gone.
        let kept = self.kept.as_ref().map(|kept| &kept.recorder);
        for recorder in self.recorder.iter().chain(kept) {
            recorder.lock().unwrap().set_output(&self.settings);
        }
        if self.running() {
            // The recorder keeps its microphone until it starts again, so keep saying what it does.
            let mut status = self.board.lock();
            status.microphone_for_now = status.microphone != recorded(&self.settings);
        } else {
            self.show_microphone();
        }
        self.auto_game_detection = preferences.auto_game_detection;
        self.behavior = preferences.behavior;
        self.never_replay_for = preferences.never_replay_for;
        if !self.behavior.replay_with_games {
            self.games = Default::default();
        }
        if changed {
            stop_portal(self.hotkeys.take()).await;
            let (configure, asked) = mpsc::unbounded_channel();
            let (cancel, stop) = oneshot::channel();
            let (save, toggle) = keys(&self.settings);
            let task = tokio::spawn(hotkey::run(
                self.sender.clone(),
                [save, toggle],
                asked,
                stop,
                self.board.clone(),
            ));
            self.configure = Some(configure);
            self.hotkeys = Some((cancel, task));
        }
    }

    fn start(&mut self) {
        if self.starting.is_some() || (self.recorder.is_some() && !self.failed) {
            return;
        }
        if let Some(recorder) = self.recorder.take() {
            // A failed recorder's footage goes on in the new one.
            self.failed = false;
            self.kept = Some(Kept {
                recorder,
                until: Instant::now() + Duration::from_secs(60),
            });
        }
        {
            let mut status = self.board.lock();
            status.state = if cfg!(windows) {
                "Starting Windows capture…"
            } else {
                "Requesting screen capture permission…"
            }
            .into();
            status.notice.clear();
            status.warning = false;
            status.target_seconds = self.settings.duration;
            status.target_fps = self.settings.fps;
            status.source.clear();
            status.frames_written = 0;
            status.frames_dropped = 0;
            status.frames_skipped = 0;
            status.struggling = false;
            status.encoder.clear();
            status.audio.clear();
            status.microphone_mute = MicrophoneMuteStatus::Unavailable;
        }
        recover_recordings(&self.settings, self.board.clone());
        let (cancel, stop) = oneshot::channel();
        let kept = self.kept.as_ref().map(|kept| kept.recorder.clone());
        let settings = self.current();
        self.listening = settings.microphone.enabled;
        self.show_microphone();
        let task = tokio::spawn(start_capture(settings, kept, stop));
        self.starting = Some(Starting { cancel, task });
    }

    /// Turn replay on as Lith opens, without erasing what it has to say about its settings.
    fn start_unasked(&mut self) {
        let told = {
            let status = self.board.lock();
            status.warning.then(|| status.notice.clone())
        };
        self.start();
        if let Some(notice) = told {
            let mut status = self.board.lock();
            status.notice = notice;
            status.warning = true;
        }
    }

    /// Stop capturing at once. The footage stays for a while, in case this was a slip.
    async fn stop(&mut self) {
        self.board.lock().microphone_mute = MicrophoneMuteStatus::Unavailable;
        if let Some(starting) = self.starting.take() {
            let kept = self.kept.as_ref().map(|kept| kept.recorder.clone());
            cancel_start(starting, kept).await;
        }
        #[cfg(unix)]
        stop_portal(self.screencast.take()).await;
        if let Some(recorder) = self.recorder.take() {
            // Turning a failed replay off is how its footage is discarded.
            let keep = if self.failed {
                0
            } else {
                self.behavior.keep_seconds
            };
            let halted = recorder.clone();
            let _ = tokio::task::spawn_blocking(move || halted.lock().unwrap().halt()).await;
            let footage = recorder.lock().unwrap().report().available_seconds > 0.0;
            if let Some(recording) = self.recording.take() {
                self.finish(recording, Some(recorder.clone()));
            }
            if keep > 0 && footage {
                self.kept = Some(Kept {
                    recorder,
                    until: Instant::now() + Duration::from_secs(u64::from(keep)),
                });
            } else {
                self.discard(recorder);
            }
        }
        self.failed = false;
        self.announce = false;
        self.microphone = None;
        self.show_microphone();
        self.show_stopped();
    }

    fn show_stopped(&self) {
        let seconds = self.kept.as_ref().map_or(0.0, |kept| {
            kept.recorder.lock().unwrap().report().available_seconds
        });
        let mut status = self.board.lock();
        status.state = "Stopped".into();
        status.available_seconds = seconds;
        status.confirmed_at = None;
        status.kept_until = self.kept.as_ref().map(|kept| kept.until);
        status.recording_seconds = None;
        status.buffer_bytes = 0;
        status.encoder.clear();
        status.audio.clear();
    }

    /// Delete a replay's files without holding up anything else. An export that still reads them
    /// has its own copies.
    fn discard(&self, recorder: SharedRecorder) {
        tokio::task::spawn_blocking(move || drop(recorder));
    }

    async fn toggle(&mut self) {
        if self.starting.is_none() && (self.recorder.is_none() || self.failed) {
            self.announce = true;
            self.start();
            return;
        }
        self.games.rule.turned_off_by_hand();
        self.stop().await;
        let body = self.stopped_body();
        self.alert("Instant replay is off", body);
    }

    /// What can still be saved after replay was turned off.
    fn stopped_body(&self) -> String {
        let (seconds, keep) = (
            self.board.lock().available_seconds as u64,
            u64::from(self.behavior.keep_seconds),
        );
        if self.kept.is_some() {
            format!(
                "{} still saves the {} for {}.",
                self.save_key(),
                last(seconds),
                span(keep),
            )
        } else {
            "Nothing is being recorded.".into()
        }
    }

    /// Turn replay on or off because a game started or ended, and say so.
    async fn games_seen(&mut self, games: Vec<game_detection::Game>) {
        let on = self.running();
        // A recording that was started by hand is not ended by a game.
        let stop = self.behavior.stop_with_games && self.recording.is_none();
        let turn = self
            .games
            .rule
            .look(&games, &self.never_replay_for, on, stop);
        match turn {
            Some(game_detection::Turn::On(game)) => {
                self.start();
                let words = format!("{} started, so instant replay is turning on", game.name);
                self.board.lock().note(&words);
                self.alert(
                    "Turning on instant replay",
                    format!("{} started.", game.name),
                );
            }
            Some(game_detection::Turn::Off) => {
                self.stop().await;
                self.board
                    .lock()
                    .note("The game ended, so instant replay is off");
                let body = format!("The game ended. {}", self.stopped_body());
                self.alert("Instant replay is off", body);
            }
            None => {}
        }
    }

    fn set_recording(&mut self, on: bool) {
        if !on {
            if let Some(recording) = self.recording.take() {
                self.finish(recording, None);
            }
            return;
        }
        if self.recording.is_some() {
            return;
        }
        let active = self.recorder.as_ref().filter(|_| !self.failed);
        match active.map(|recorder| recorder.lock().unwrap().start_recording()) {
            Some(Ok(started)) => {
                self.recording_warning = None;
                self.recording = Some(started);
            }
            Some(Err(error)) => self
                .board
                .lock()
                .warn(format!("Could not start recording: {error}")),
            None => self
                .board
                .lock()
                .note("Turn on instant replay before recording"),
        }
    }

    /// Returns whether the recorder took it.
    fn mute(&self, muted: bool) -> bool {
        let result = self
            .recorder
            .as_ref()
            .ok_or_else(|| "Recording has not started".to_owned())
            .and_then(|recorder| recorder.lock().unwrap().request_microphone_mute(muted));
        let taken = result.is_ok();
        let mut status = self.board.lock();
        match result {
            Ok(()) => {
                status.microphone_mute = MicrophoneMuteStatus::Pending(muted);
                if status.notice.starts_with("Microphone mute unavailable:") {
                    status.notice.clear();
                }
            }
            Err(error) => {
                status.microphone_mute = MicrophoneMuteStatus::Unavailable;
                status.warn(format!("Microphone mute unavailable: {error}"));
            }
        }
        taken
    }

    fn save(&mut self, reply: Option<oneshot::Sender<Result<PathBuf, String>>>) {
        let refuse = |shown: &str, error: &str| {
            self.board.lock().note(shown);
            tokio::spawn(self.behavior.report_save(Err(error.into())));
        };
        if self.export.as_ref().is_some_and(|job| !job.is_finished()) {
            let error = "Another replay is still being saved.";
            refuse(error, error);
            if let Some(reply) = reply {
                let _ = reply.send(Err(error.into()));
            }
            return;
        }
        let source = self
            .recorder
            .as_ref()
            .or(self.kept.as_ref().map(|kept| &kept.recorder))
            .cloned();
        let Some(recorder) = source else {
            refuse(
                "Instant replay is off, so nothing was saved",
                "Instant replay is off.",
            );
            if let Some(reply) = reply {
                let _ = reply.send(Err("instant replay is off".into()));
            }
            return;
        };
        self.board.lock().exporting = true;
        let (board, behavior, detect) =
            (self.board.clone(), self.behavior, self.auto_game_detection);
        let pressed = Instant::now();
        self.export = Some(tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                let snapshot = FfmpegRecorder::snapshot_at(&recorder, pressed)
                    .map_err(|error| error.to_string())?;
                drop(recorder);
                let began = Instant::now();
                let path = snapshot.save().map_err(|error| error.to_string())?;
                let took = (pressed.elapsed(), began.elapsed());
                let classification_error = detect
                    .then(|| {
                        let roots = game_detection::steam_library_roots();
                        game_detection::detect_current_user(&roots).and_then(|game| {
                            game_detection::store_auto_category(&path, &game).err()
                        })
                    })
                    .flatten();
                Ok::<_, String>((path, classification_error, took))
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result);
            {
                let mut status = board.lock();
                status.exporting = false;
                match &result {
                    Ok((path, category_error, (total, export))) => {
                        let millis = |time: &Duration| time.as_millis() as u64;
                        status.save_ms = Some((millis(total), millis(export)));
                        status.last_export = Some(path.clone());
                        status.export_revision = status.export_revision.wrapping_add(1);
                        match category_error {
                            None => status.note(format!("Saved {}", path.display())),
                            Some(error) => status.warn(format!(
                                "Saved {}; categorization failed: {error}",
                                path.display()
                            )),
                        }
                    }
                    Err(error) => status.warn(format!("Export failed: {error}")),
                }
            }
            let result = result.map(|(path, ..)| path);
            let report = result.clone().map(|path| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
            // A slow notification must not delay the next save.
            tokio::spawn(behavior.report_save(report));
        }));
    }

    /// Capture is running, or could not start.
    fn started(&mut self, result: CaptureResult) {
        match result {
            Ok(Some((session, mut recorder))) => {
                // The clip folder may have changed while the desktop asked for the screen.
                recorder.set_output(&self.settings);
                #[cfg(unix)]
                {
                    self.screencast = Some(watch_session(session, recorder.error.clone()));
                }
                #[cfg(windows)]
                let () = session;
                let capacity = recorder.capacity();
                self.recorder = Some(Arc::new(Mutex::new(recorder)));
                if let Some(kept) = self.kept.take() {
                    self.discard(kept.recorder);
                }
                let mut status = self.board.lock();
                status.state = "Starting encoder…".into();
                status.capacity_seconds = capacity;
                status.kept_until = None;
            }
            Ok(None) => self.show_stopped(),
            Err(error) => {
                self.announce = false;
                if self.behavior.sound {
                    desktop::sound(false);
                }
                self.alert("Instant replay did not start", error.clone());
                self.show_stopped();
                self.board.lock().warn(error);
            }
        }
    }

    fn finish(&mut self, recording: Recording, recorder: Option<SharedRecorder>) {
        self.finish_ended(recording, recorder, None);
    }

    /// `early` says that nobody asked for the end, and why it came if that is known.
    fn finish_ended(
        &mut self,
        recording: Recording,
        recorder: Option<SharedRecorder>,
        early: Option<Option<String>>,
    ) {
        let earlier = self.finishing.take();
        self.finishing = Some(finish_recording(
            recording,
            recorder,
            earlier,
            self.board.clone(),
            self.behavior,
            early,
        ));
    }

    /// Notice what happened without being asked for. Returns whether there is still something to do.
    async fn tick(&mut self) -> bool {
        // A full disk or a failed recorder ends the recording by itself.
        if let Some(ended) = self.recording.take_if(|recording| recording.is_finished()) {
            // A failed replay is reported by itself.
            let early = (!self.failed).then(|| {
                let pending = self
                    .recorder
                    .as_ref()
                    .and_then(|recorder| recorder.try_lock().ok()?.take_warning());
                pending.or(self.recording_warning.take())
            });
            self.finish_ended(ended, None, early);
        }
        let recording_seconds = self
            .recording
            .as_ref()
            .map(|recording| recording.started.elapsed().as_secs());
        if self.board.lock().recording_seconds != recording_seconds {
            self.board.lock().recording_seconds = recording_seconds;
        }
        // Footage that is about to be continued is not too old yet.
        if self.starting.is_none()
            && let Some(kept) = self.kept.take_if(|kept| kept.until <= Instant::now())
        {
            self.discard(kept.recorder);
            self.show_stopped();
        }
        let error = self
            .recorder
            .as_ref()
            .and_then(|recorder| recorder.try_lock().ok()?.error.lock().unwrap().take());
        if let Some(error) = error {
            self.fail(error).await;
        } else if !self.failed {
            self.report();
        }
        let status = self.board.lock();
        let idle = self.recorder.is_none()
            && self.kept.is_none()
            && self.starting.is_none()
            && self.export.as_ref().is_none_or(JoinHandle::is_finished)
            && self.finishing.as_ref().is_none_or(JoinHandle::is_finished);
        !(status.window_lost && idle)
    }

    async fn fail(&mut self, error: String) {
        #[cfg(unix)]
        stop_portal(self.screencast.take()).await;
        if let Some(recorder) = self.recorder.clone() {
            let _ = tokio::task::spawn_blocking(move || recorder.lock().unwrap().halt()).await;
        }
        self.failed = true;
        self.announce = false;
        if self.behavior.sound {
            desktop::sound(false);
        }
        self.alert("Recording stopped", error.clone());
        let available = self.recorder.as_ref().map_or(0.0, |recorder| {
            recorder.lock().unwrap().report().available_seconds
        });
        let mut status = self.board.lock();
        status.available_seconds = available;
        status.confirmed_at = None;
        status.microphone_mute = MicrophoneMuteStatus::Unavailable;
        status.warn(error);
        status.state = "Recording failed".into();
    }

    /// Pass on what the recorder reports.
    fn report(&mut self) {
        let Some(recorder) = self
            .recorder
            .as_ref()
            .and_then(|recorder| recorder.try_lock().ok())
        else {
            return;
        };
        let report = recorder.report();
        let (active, warning) = (recorder.is_active(), recorder.take_warning());
        drop(recorder);
        let mut status = self.board.lock();
        let live = status.state == "Recording";
        if active && (!live || status.available_seconds != report.available_seconds) {
            let before = status.confirmed_at.filter(|_| live);
            let grown = report.available_seconds - status.available_seconds;
            status.confirmed_at = Some(confirmed(before, grown, Instant::now()));
        }
        status.available_seconds = report.available_seconds;
        status.encoder = report.encoder;
        status.audio = report.audio;
        status.microphone_mute = report.microphone_mute;
        status.buffer_bytes = report.bytes;
        status.source = report.source;
        status.frames_written = report.written;
        status.frames_dropped = report.dropped;
        status.frames_skipped = report.skipped;
        status.storage_free = report.storage_free;
        status.sound = report.sound;
        let captured = report.written + report.dropped;
        // More than one frame in fifty, once there are enough to judge.
        status.struggling = captured > 600 && report.dropped * 50 > captured;
        if let Some(warning) = warning {
            if self.recording.is_some() {
                self.recording_warning = Some(warning.clone());
            }
            status.warn(warning);
        }
        if active && !live {
            status.state = "Recording".into();
            drop(status);
            if std::mem::take(&mut self.announce) {
                let last = last(u64::from(self.settings.duration));
                let body = format!("{} saves the {last}.", self.save_key());
                self.alert("Instant replay is on", body);
            }
        }
    }

    async fn shut_down(mut self) {
        if let Some(starting) = self.starting.take() {
            cancel_start(starting, None).await;
        }
        stop_portal(self.hotkeys.take()).await;
        #[cfg(unix)]
        stop_portal(self.screencast.take()).await;
        if let Some(recorder) = self.recorder.take() {
            let halted = recorder.clone();
            let _ = tokio::task::spawn_blocking(move || halted.lock().unwrap().halt()).await;
            if let Some(recording) = self.recording.take() {
                self.finish(recording, Some(recorder));
            } else {
                let _ = tokio::task::spawn_blocking(move || drop(recorder)).await;
            }
        }
        if let Some(finishing) = self.finishing.take() {
            let _ = finishing.await;
        }
        if let Some(export) = self.export.take() {
            let _ = export.await;
        }
        if let Some(kept) = self.kept.take() {
            let _ = tokio::task::spawn_blocking(move || drop(kept)).await;
        }
    }
}

pub async fn run(
    mut receiver: mpsc::UnboundedReceiver<Command>,
    sender: mpsc::UnboundedSender<Command>,
    board: Arc<Board>,
    preferences: Preferences,
    background: bool,
) {
    #[cfg(unix)]
    let (socket_stop, socket_task) = {
        let (sender, board) = (sender.clone(), board.clone());
        let (socket_stop, socket_cancel) = oneshot::channel();
        let socket_task = tokio::spawn(async move {
            if let Err(error) = crate::socket_server(sender, socket_cancel, board.clone()).await {
                board
                    .lock()
                    .warn(format!("Clip command unavailable: {error}"));
            }
        });
        (socket_stop, socket_task)
    };
    #[cfg(unix)]
    match tokio::time::timeout(
        Duration::from_secs(2),
        ashpd::register_host_app("org.lith.Client".try_into().expect("valid app ID")),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => eprintln!("Lith: desktop portal app registration unavailable: {e}"),
        Err(_) => eprintln!("Lith: desktop portal app registration timed out"),
    }
    let checked = board.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(error) = crate::platform::check_tools() {
            checked.lock().warn(error);
        }
    });
    // A crash can leave footage behind, which nobody could save any more.
    tokio::task::spawn_blocking(recorder::remove_stale_buffers);
    #[cfg(target_os = "linux")]
    let mut tray_task = Some(tokio::spawn(start_tray(
        sender.clone(),
        board.clone(),
        background,
    )));
    #[cfg(target_os = "linux")]
    let mut tray: Option<ksni::Handle<tray::Tray>> = None;
    #[cfg(windows)]
    let tray = tray::windows::Tray::start(sender.clone(), board.clone());
    #[cfg(windows)]
    if background && tray.is_none() {
        // Without a tray icon the window is the only way to reach Lith.
        board.lock().requests.push(Request::Reveal);
    }
    let mut tray_view = tray::View::default();

    let start = preferences.behavior.start_buffer;
    let mut backend = Backend::new(board.clone(), sender, &preferences);
    backend.apply(preferences).await;
    // After a crash people open Lith to look for their recording, before they turn replay on.
    recover_recordings(&backend.settings, board.clone());
    if start {
        backend.start_unasked();
    }
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            command = receiver.recv() => match command {
                Some(Command::Start) => backend.start(),
                Some(Command::Stop) => {
                    backend.games.rule.turned_off_by_hand();
                    backend.stop().await;
                }
                Some(Command::Toggle) => backend.toggle().await,
                Some(Command::SetMicrophone(on)) => backend.set_microphone(on).await,
                Some(Command::SetRecording(on)) => backend.set_recording(on),
                Some(Command::SetPreferences(preferences)) => backend.apply(*preferences).await,
                #[cfg(unix)]
                Some(Command::ForgetScreen) => {
                    let result = screen_token_path().map_or(Ok(()), std::fs::remove_file);
                    board.lock().note(match result {
                        Err(error) if error.kind() != io::ErrorKind::NotFound => {
                            format!("Could not forget the saved screen: {error}")
                        }
                        _ => "Lith will ask for a screen on the next start".into(),
                    });
                }
                #[cfg(unix)]
                Some(Command::ConfigureHotkeys) => {
                    if let Some(configure) = &backend.configure {
                        let _ = configure.send(());
                    }
                }
                Some(Command::Save(reply)) => backend.save(reply),
                Some(Command::Shutdown) | None => break,
            },
            result = async { (&mut backend.starting.as_mut().unwrap().task).await },
                if backend.starting.is_some() =>
            {
                backend.starting = None;
                backend.started(result.map_err(|e| e.to_string()).and_then(|result| result));
            }
            games = backend.games.running(), if backend.behavior.replay_with_games => {
                backend.games_seen(games).await;
            }
            _ = tick.tick() => {
                if !backend.tick().await {
                    break;
                }
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(task) = tray_task.take_if(|task| task.is_finished()) {
            tray = task.await.ok().flatten();
        }
        {
            // One lock for both, because the tray may come back in between.
            let mut status = board.lock();
            let lost = status.tray_lost;
            if lost.is_some_and(|lost| lost.elapsed() > Duration::from_secs(10)) {
                status.tray_lost = None;
                status.tray = false;
                status.requests.push(Request::Reveal);
            }
        }
        let view = tray::View::from(&*board.lock());
        if let Some(tray) = &tray
            && view != tray_view
        {
            tray_view = view.clone();
            show_in_tray(tray, view).await;
        }
    }
    drop(receiver);
    // Finishing a recording can take a while after the window is gone.
    let view = {
        let mut status = board.lock();
        status.closing = true;
        tray::View::from(&*status)
    };
    if let Some(tray) = &tray {
        show_in_tray(tray, view).await;
    }
    backend.shut_down().await;
    #[cfg(unix)]
    {
        drop(socket_stop);
        let _ = socket_task.await;
    }
}

/// When the footage that is ready now was complete. Each check notices that a little late, so
/// footage that grew as fast as time passed keeps its rhythm.
fn confirmed(before: Option<Instant>, grown: f64, now: Instant) -> Instant {
    before
        .map(|at| at + Duration::from_secs_f64(grown.max(0.0)))
        .filter(|at| *at <= now && now.duration_since(*at) < Duration::from_secs(1))
        .unwrap_or(now)
}

#[cfg(windows)]
type CaptureSession = ((), FfmpegRecorder);
#[cfg(unix)]
type CaptureSession = (Session<'static, Screencast<'static>>, FfmpegRecorder);
type CaptureResult = Result<Option<CaptureSession>, String>;
type PortalTask = (oneshot::Sender<()>, tokio::task::JoinHandle<()>);

#[cfg(unix)]
async fn close_session<T: SessionPortal>(session: Session<'_, T>) {
    let _ = tokio::time::timeout(Duration::from_secs(2), session.close()).await;
}

async fn stop_portal(task: Option<PortalTask>) {
    if let Some((cancel, task)) = task {
        drop(cancel);
        let _ = task.await;
    }
}

async fn cancel_start(starting: Starting, kept: Option<SharedRecorder>) {
    let _ = starting.cancel.send(());
    if let Ok(Ok(Some((_session, mut recorder)))) = starting.task.await {
        #[cfg(unix)]
        close_session(_session).await;
        let _ = tokio::task::spawn_blocking(move || {
            // It may have taken the kept footage already.
            if let (Some(kept), Some(buffer)) = (kept, recorder.hand_over()) {
                kept.lock().unwrap().take_back(buffer);
            }
        })
        .await;
    }
}

/// The portal's token for the last approved screen, so later starts need no prompt.
#[cfg(unix)]
fn screen_token_path() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|state| state.join("lith").join("screen-token"))
}

#[cfg(unix)]
fn store_screen_token(token: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = screen_token_path().ok_or_else(|| io::Error::other("no state directory"))?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("no state directory"))?;
    std::fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".screen-token-{}", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| file.write_all(token.as_bytes()))
        .and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

/// What to say about a continuous recording that is over: the notice, and a title and text for
/// someone who cannot see the window, if they have to know.
fn recording_over(
    result: Result<&[PathBuf], String>,
    early: Option<Option<String>>,
) -> (String, Option<(&'static str, String)>) {
    let clips = match result {
        Ok(clips) => clips,
        Err(error) => {
            return (
                format!("Recording failed: {error}"),
                Some(("Recording not saved", error)),
            );
        }
    };
    let names: Vec<_> = clips.iter().map(|c| c.display().to_string()).collect();
    let saved = format!("Saved {}", names.join(", "));
    let Some(reason) = early else {
        return (saved, None);
    };
    let reason = reason.map_or_else(String::new, |reason| format!(" {reason}"));
    let name = clips.last().and_then(|clip| clip.file_name());
    let name = name.unwrap_or_default().to_string_lossy();
    (
        format!("Recording ended early. {saved}.{reason}"),
        Some(("Recording ended early", format!("Saved {name}.{reason}"))),
    )
}

/// Join a continuous recording in the background. The recorder's segments stay until then.
fn finish_recording(
    recording: Recording,
    recorder: Option<Arc<Mutex<FfmpegRecorder>>>,
    earlier: Option<tokio::task::JoinHandle<()>>,
    board: Arc<Board>,
    behavior: Behavior,
    early: Option<Option<String>>,
) -> tokio::task::JoinHandle<()> {
    recording.request_stop();
    {
        let mut status = board.lock();
        status.recording_seconds = None;
        status.note("Finishing recording…");
    }
    let finish = move || {
        let short = recording.short.clone();
        let result = recording.finish();
        drop(recorder);
        let mut status = board.lock();
        let (mut notice, alert) = match &result {
            Ok(clips) => {
                status.last_export = clips.last().cloned();
                status.export_revision = status.export_revision.wrapping_add(1);
                recording_over(Ok(clips), early)
            }
            Err(error) => recording_over(Err(error.to_string()), early),
        };
        let short = result.is_ok() && short.load(std::sync::atomic::Ordering::Relaxed);
        if short {
            notice += ", but the last moments may be missing because the encoder was too slow";
        }
        if short || alert.is_some() {
            status.warn(notice);
        } else {
            status.note(notice);
        }
        alert
    };
    tokio::spawn(async move {
        if let Some(earlier) = earlier {
            let _ = earlier.await;
        }
        if let Ok(Some((title, body))) = tokio::task::spawn_blocking(finish).await {
            if behavior.sound {
                desktop::sound(false);
            }
            // Awaited, so that closing Lith does not cut it off.
            if behavior.notify {
                desktop::notify(title, &body).await;
            }
        }
    })
}

/// Join recordings that a crashed Lith left in the clip folder.
fn recover_recordings(settings: &Settings, board: Arc<Board>) {
    let (output, prefix) = (settings.output.clone(), settings.filename_prefix.clone());
    tokio::task::spawn_blocking(move || {
        for result in recorder::session::recover(&output, &prefix) {
            let mut status = board.lock();
            match result {
                Ok((clip, damaged)) => {
                    match damaged {
                        None => status.note(format!("Recovered {}", clip.display())),
                        Some(folder) => status.warn(format!(
                            "Recovered {} up to a damaged part. The remaining footage is in {}",
                            clip.display(),
                            folder.display()
                        )),
                    }
                    status.export_revision = status.export_revision.wrapping_add(1);
                }
                Err(error) => status.warn(format!("Could not recover a recording: {error}")),
            }
        }
    });
}

/// Say once where Lith went when its window first closes.
pub async fn explain_hiding() {
    #[cfg(unix)]
    let marker = screen_token_path().map(|path| path.with_file_name("tray-explained"));
    #[cfg(windows)]
    let marker = std::env::var_os("LOCALAPPDATA")
        .map(|folder| PathBuf::from(folder).join("Lith").join("tray-explained"));
    if let Some(marker) = marker {
        let _ = marker.parent().map(std::fs::create_dir_all);
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker)
            .is_ok()
        {
            desktop::notify(
                "Lith is still running",
                "Click its tray icon to open it, or right-click to quit.",
            )
            .await;
        }
    }
}

#[cfg(target_os = "linux")]
async fn show_in_tray(tray: &ksni::Handle<tray::Tray>, view: tray::View) {
    tray.update(|tray| tray.view = view).await;
}

#[cfg(windows)]
async fn show_in_tray(tray: &tray::windows::Tray, view: tray::View) {
    tray.update(view);
}

/// Show the tray icon, waiting for a desktop that is still starting.
#[cfg(target_os = "linux")]
async fn start_tray(
    sender: mpsc::UnboundedSender<Command>,
    board: Arc<Board>,
    background: bool,
) -> Option<ksni::Handle<tray::Tray>> {
    use ksni::TrayMethods;
    for _ in 0..15 {
        let tray = tray::Tray {
            view: tray::View::from(&*board.lock()),
            board: board.clone(),
            sender: sender.clone(),
        };
        if let Ok(handle) = tray.spawn().await {
            board.lock().tray = true;
            return Some(handle);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    if background {
        // Without a tray icon the window is the only way to reach Lith.
        board.lock().requests.push(Request::Reveal);
    }
    None
}

#[cfg(unix)]
async fn start_capture(
    settings: Settings,
    kept: Option<SharedRecorder>,
    mut stop: oneshot::Receiver<()>,
) -> CaptureResult {
    settings.validate().map_err(|e| e.to_string())?;
    let (screencast, session) = tokio::select! {
        _ = &mut stop => return Ok(None),
        result = async {
            let screencast = Screencast::new().await?;
            let session = screencast.create_session().await?;
            Ok::<_, ashpd::Error>((screencast, session))
        } => result.map_err(|e| e.to_string())?,
    };
    let result = tokio::select! {
        _ = &mut stop => Ok(None),
        result = async {
            // Not every desktop can share single windows, and those refuse to be asked for them.
            let offered = screencast.available_source_types().await.unwrap_or_default();
            let sources = (offered & SourceType::Window) | SourceType::Monitor;
            let token = screen_token_path().and_then(|path| std::fs::read_to_string(path).ok());
            screencast.select_sources(&session, CursorMode::Embedded, sources, false, token.as_deref(), PersistMode::ExplicitlyRevoked).await.map_err(|e| e.to_string())?.response().map_err(|e| e.to_string())?;
            let response = screencast.start(&session, None).await.map_err(|e| e.to_string())?.response().map_err(|e| format!("Screen capture denied or cancelled: {e}"))?;
            if let Some(Err(error)) = response.restore_token().map(store_screen_token) {
                eprintln!("Lith: screen choice was not saved: {error}");
            }
            let node = response.streams().first().ok_or("Nothing was selected")?.pipe_wire_node_id();
            let fd = screencast.open_pipe_wire_remote(&session).await.map_err(|e| e.to_string())?;
            std::fs::create_dir_all(&settings.output).map_err(|e| format!("The clip folder cannot be used: {e}"))?;
            // Taken only now, so footage survives a start that is refused or cancelled.
            let buffer = kept.and_then(|kept| kept.lock().unwrap().hand_over());
            FfmpegRecorder::start(fd, node, settings, buffer).map(Some).map_err(|e| e.to_string())
        } => result,
    };
    match result {
        Ok(Some(recorder)) => Ok(Some((session, recorder))),
        result => {
            close_session(session).await;
            result.map(|_| None)
        }
    }
}

#[cfg(windows)]
async fn start_capture(
    settings: Settings,
    kept: Option<SharedRecorder>,
    mut stop: oneshot::Receiver<()>,
) -> CaptureResult {
    tokio::task::spawn_blocking(move || {
        // Before the footage is taken, which would be lost if this failed.
        settings.validate()?;
        if let Some(app) = &settings.app {
            shared::capture::windows::window_of(app)?;
        }
        std::fs::create_dir_all(&settings.output)?;
        if stop.try_recv().is_ok() {
            return Ok(None);
        }
        let buffer = kept.and_then(|kept| kept.lock().unwrap().hand_over());
        // Cancelled from here on, `cancel_start` gives the footage back.
        FfmpegRecorder::start(settings, buffer).map(|recorder| Some(((), recorder)))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e: std::io::Error| e.to_string())
}

/// Notice when screen sharing is ended from outside, such as in the desktop's panel.
#[cfg(unix)]
fn watch_session(
    session: Session<'static, Screencast<'static>>,
    error: Arc<Mutex<Option<String>>>,
) -> PortalTask {
    let (cancel, stop) = oneshot::channel();
    let task = tokio::spawn(async move {
        tokio::select! {
            _ = stop => {}
            result = async {
                let closed = session.receive_closed().await?;
                futures_util::pin_mut!(closed);
                let _ = closed.next().await;
                Ok::<_, ashpd::Error>(())
            } => {
                let message = match result {
                    Ok(()) => "Screen sharing ended".into(),
                    Err(e) => format!("Could not monitor screen sharing: {e}"),
                };
                *error.lock().unwrap() = Some(message);
            }
        }
        close_session(session).await;
    });
    (cancel, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Status;

    #[test]
    fn footage_that_is_noticed_late_does_not_disturb_its_rhythm() {
        let start = Instant::now();
        let after = |seconds: f64| start + Duration::from_secs_f64(seconds);
        assert_eq!(confirmed(None, 2.0, start), start);
        // Two more seconds, noticed 0.3 s late, were still complete after two seconds.
        assert_eq!(confirmed(Some(start), 2.0, after(2.3)), after(2.0));
        // Never in the future, and a real delay is not hidden.
        assert_eq!(confirmed(Some(start), 4.0, after(2.3)), after(2.3));
        assert_eq!(confirmed(Some(start), 2.0, after(4.0)), after(4.0));
        // An old segment made room for a slightly shorter one.
        assert_eq!(confirmed(Some(start), -0.02, after(2.0)), after(2.0));
    }

    #[tokio::test]
    async fn the_microphone_changes_for_now_and_the_settings_stay() {
        let board = Arc::new(Board::new(Status::default()));
        let mut preferences = Preferences::default();
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut backend = Backend::new(board.clone(), sender, &preferences);
        let shown = || {
            let status = board.lock();
            (status.microphone, status.microphone_for_now)
        };
        backend.set_microphone(true).await;
        assert_eq!(shown(), (true, true));
        let next = backend.current().microphone;
        assert!(next.enabled && !next.muted, "the next recording has it");
        assert!(!backend.settings.microphone.enabled);
        backend.stop().await;
        assert_eq!(shown(), (false, false), "turning replay off ends it");
        // Other settings leave it alone, the microphone's own settings replace it.
        backend.set_microphone(true).await;
        preferences.behavior.sound = false;
        backend.settings.shortcut = preferences.settings.shortcut.clone();
        backend.hotkeys = Some((oneshot::channel().0, tokio::spawn(async {})));
        backend.apply(preferences.clone()).await;
        assert_eq!(shown(), (true, true));
        preferences.settings.microphone.enabled = true;
        backend.apply(preferences).await;
        assert_eq!(shown(), (true, false));
        backend.set_microphone(false).await;
        assert_eq!(shown(), (false, true));
        assert!(backend.current().microphone.muted);
    }

    #[tokio::test]
    async fn footage_outlives_turning_off_and_a_lost_window_but_not_its_time() {
        let dir = std::env::temp_dir().join(format!("lith-backend-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let replay = dir.join("replay");
        let board = Arc::new(Board::new(Status {
            state: "Recording".into(),
            ..Status::default()
        }));
        let mut preferences = Preferences::default();
        // No messages on the desktop that runs the tests.
        (preferences.behavior.notify, preferences.behavior.sound) = (false, false);
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut backend = Backend::new(board.clone(), sender, &preferences);
        backend.recorder = Some(Arc::new(Mutex::new(recorder::tests::synthetic(&dir))));
        let deadline = Instant::now() + Duration::from_secs(12);
        while board.lock().available_seconds == 0.0 {
            assert!(backend.tick().await && Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(board.lock().confirmed_at.is_some());

        // The window crashes: recording goes on.
        board.lock().window_lost = true;
        assert!(backend.tick().await);
        // A recorder that refuses to mute goes on as it was, and so does what is shown.
        backend.listening = true;
        backend.set_microphone(false).await;
        assert_eq!(backend.microphone, None);

        backend.stop().await;
        {
            let status = board.lock();
            assert_eq!(status.state, "Stopped");
            assert!(status.available_seconds > 0.0);
            let left = status.kept_until.unwrap() - Instant::now();
            assert!(left > Duration::from_secs(55) && left <= Duration::from_secs(60));
        }
        assert!(backend.tick().await, "footage can still be saved");
        let (reply, saved) = oneshot::channel();
        std::fs::create_dir(dir.join("clips")).unwrap();
        backend.save(Some(reply));
        assert!(saved.await.unwrap().unwrap().exists());

        // A start that is refused leaves the footage where it was.
        backend.started(Err("denied".into()));
        assert!(board.lock().kept_until.is_some() && replay.exists());

        backend.kept.as_mut().unwrap().until = Instant::now();
        backend.export.take().unwrap().await.unwrap();
        assert!(!backend.tick().await, "nothing is left to do");
        assert_eq!(board.lock().kept_until, None);
        assert_eq!(board.lock().available_seconds, 0.0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while replay.exists() {
            assert!(Instant::now() < deadline, "expired footage stays on disk");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A backend whose replay is about to run, without a screen to capture.
    fn starting(board: &Arc<Board>, preferences: &Preferences) -> Backend {
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut backend = Backend::new(board.clone(), sender, preferences);
        backend.hotkeys = Some((oneshot::channel().0, tokio::spawn(async {})));
        let (cancel, cancelled) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = cancelled.await;
            Ok(None)
        });
        backend.starting = Some(Starting { cancel, task });
        backend
    }

    #[tokio::test]
    async fn new_microphone_settings_do_not_change_what_is_said_about_a_running_replay() {
        let board = Arc::new(Board::default());
        let mut preferences = Preferences::default();
        preferences.settings.microphone.enabled = true;
        let shown = || {
            let status = board.lock();
            (status.microphone, status.microphone_for_now)
        };
        let mut backend = starting(&board, &preferences);
        backend.show_microphone();
        preferences.settings.microphone.enabled = false;
        backend.apply(preferences.clone()).await;
        assert_eq!(shown(), (true, true), "the voice is still recorded");
        preferences.behavior.sound = false;
        backend.apply(preferences.clone()).await;
        assert_eq!(shown(), (true, true));
        backend.stop().await;
        assert_eq!(shown(), (false, false));

        // Muted for now, then another volume: it stays muted and says so.
        preferences.settings.microphone.enabled = true;
        let mut backend = starting(&board, &preferences);
        backend.microphone = Some(false);
        backend.show_microphone();
        preferences.settings.microphone.volume = 40;
        backend.apply(preferences).await;
        assert_eq!(shown(), (false, true));
    }

    #[tokio::test]
    async fn starting_by_itself_keeps_the_warning_about_settings() {
        let dir = std::env::temp_dir().join(format!("lith-warning-{}", std::process::id()));
        let board = Arc::new(Board::default());
        let mut preferences = Preferences::default();
        preferences.settings.output = dir;
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut backend = Backend::new(board.clone(), sender, &preferences);
        board.lock().warn("Some settings could not be read");
        backend.start_unasked();
        // Before it gets to ask for a screen.
        backend.starting.take().unwrap().task.abort();
        let status = board.lock();
        assert_eq!(status.notice, "Some settings could not be read");
        assert!(status.warning && status.state.contains("capture"));
        assert_eq!(status.log.len(), 1);
    }

    #[tokio::test]
    async fn a_recording_that_ends_by_itself_is_announced_with_its_reason() {
        let dir = std::env::temp_dir().join(format!("lith-ended-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        let board = Arc::new(Board::default());
        let mut preferences = Preferences::default();
        preferences.settings.output = dir.join("clips");
        (preferences.behavior.notify, preferences.behavior.sound) = (false, false);
        let (sender, _receiver) = mpsc::unbounded_channel();
        let mut backend = Backend::new(board.clone(), sender, &preferences);
        backend.recorder = Some(Arc::new(Mutex::new(recorder::tests::synthetic(&dir))));
        let deadline = Instant::now() + Duration::from_secs(30);
        let wait = async |backend: &mut Backend, seconds: f64| {
            while board.lock().available_seconds < seconds {
                backend.tick().await;
                assert!(Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        wait(&mut backend, 0.5).await;
        backend.set_recording(true);
        let ready = board.lock().available_seconds;
        wait(&mut backend, ready + 2.0).await;
        backend.recording_warning = Some("The clip folder is almost full.".into());
        // The recorder ends, and the recording with it, without being asked.
        backend.recorder.as_ref().unwrap().lock().unwrap().halt();
        while backend.recording.is_some() {
            backend.tick().await;
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        backend.finishing.take().unwrap().await.unwrap();
        let status = board.lock().clone();
        assert!(status.warning, "{}", status.notice);
        assert!(
            status.notice.starts_with("Recording ended early. Saved ")
                && status.notice.ends_with("The clip folder is almost full."),
            "{}",
            status.notice
        );
        drop(backend);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_recording_that_went_wrong_asks_for_attention() {
        let clips = [PathBuf::from("/clips/a.mp4")];
        assert_eq!(recording_over(Ok(&clips), None).1, None);
        assert_eq!(
            recording_over(Ok(&clips), Some(None)).1,
            Some(("Recording ended early", "Saved a.mp4.".into()))
        );
        let (notice, alert) = recording_over(Err("disk gone".into()), None);
        assert_eq!(notice, "Recording failed: disk gone");
        assert_eq!(alert, Some(("Recording not saved", "disk gone".into())));
    }
}
