mod clips;
mod controls;
mod diagnostics;
mod ellipsis;
#[cfg(test)]
mod harness;
mod library;
mod meter;
mod motion;
mod overview;
pub mod preferences;
mod reveal;
mod settings;
mod studio;
mod style;
pub use style::{last, span};
mod timeline;

use crate::backend::Command;
use crate::desktop::Behavior;
use crate::recorder::{AudioTrackMode, Settings};
use crate::smart_export;
use crate::status::{Board, Request, Status};
use crate::studio::{Extra, edit::Draft};
use crate::updates;
use clips::{GameFilter, When};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::scrollable::{AbsoluteOffset, RelativeOffset};
use iced::widget::{column, container, row, space, stack, text};
use iced::{Alignment, Element, Length, Point, Size, Subscription, Task, theme, window};
use library::{Clip, Preview};
use motion::slide;
use preferences::Preferences;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use studio::{ExportJob, Studio};
use timeline::Selected;
use tokio::sync::mpsc;

pub fn run(
    sender: mpsc::UnboundedSender<Command>,
    board: Arc<Board>,
    preferences: Preferences,
    background: bool,
) -> iced::Result {
    // A daemon keeps running while its window is closed.
    iced::daemon(
        move || {
            let mut app = App::new(sender.clone(), board.clone(), preferences.clone());
            let window = if background {
                Task::none()
            } else {
                app.open_window()
            };
            let scan = app.scan();
            (
                app,
                Task::batch([
                    window,
                    scan,
                    iced::system::theme().map(Message::SystemTheme),
                    Task::future(async {
                        motion::set_system_still(crate::desktop::reduced_motion().await);
                    })
                    .discard(),
                ]),
            )
        },
        |app: &mut App, message| {
            let tab = app.tab;
            let task = app.update(message);
            app.notice_changes();
            if app.tab == tab {
                return task;
            }
            // Pages share one scrollable, so each has to be opened at its top.
            Task::batch([
                iced::widget::operation::snap_to("page", RelativeOffset::START),
                task,
            ])
        },
        App::view,
    )
    .subscription(App::subscription)
    // The form's look is shown at once, before it is saved.
    .theme(|app: &App, _| app.form.theme(app.system_dark))
    .title("Lith")
    .settings(iced::Settings {
        default_text_size: style::BODY.into(),
        default_font: style::FONT,
        fonts: style::FONT_FILES.map(Into::into).to_vec(),
        ..Default::default()
    })
    .run()
}

const WINDOW: Size = Size::new(1200.0, 760.0);
const SIDEBAR: f32 = 212.0;
/// Sidebar with icons only, for narrow windows.
const RAIL: f32 = 76.0;
/// The backdrop shows this much around the page.
const FRAME: f32 = 10.0;
const BARS_BELOW: f32 = 20.0;
/// A second Delete answers the question only after this.
const TIME_TO_READ: Duration = Duration::from_millis(400);
const NAV_ITEM: f32 = 46.0;
const NAV_GAP: f32 = 4.0;
/// Previews kept in memory, about 520 kB each.
const PREVIEW_LIMIT: usize = 100;

/// How long a second quit counts as an answer to the first.
const QUIT_AGAIN: Duration = Duration::from_secs(10);

fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    message: impl FnOnce(Result<T, String>) -> Message + Send + 'static,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(work)
                .await
                .map_err(|e| e.to_string())?
        },
        message,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Clips,
    Games,
    Recording,
    Settings,
    Diagnostics,
    Studio,
}

/// The search for a newer version, which only starts when asked for. The channel is not saved:
/// it starts as the one that the running version came from.
struct Search {
    channel: updates::Channel,
    state: Checked,
}

enum Checked {
    Not,
    Asking,
    Done(Result<updates::Found, String>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Duration,
    Fps,
    Bitrate,
    Resolution,
    Output,
    Encoder,
    Codec,
    Shortcut,
    AudioSource,
    MicrophoneSource,
    MicrophoneVolume,
    Prefix,
    ExportPresets,
    ToggleShortcut,
}

#[derive(Debug, Clone, PartialEq)]
struct Form {
    duration: String,
    fps: String,
    bitrate: String,
    resolution: String,
    output: String,
    encoder: String,
    codec: String,
    shortcut: String,
    toggle_shortcut: String,
    audio: bool,
    audio_source: String,
    #[cfg(target_os = "linux")]
    linux_audio_mode: crate::recorder::LinuxAudioMode,
    #[cfg(target_os = "linux")]
    selected_audio_applications: Vec<String>,
    microphone: crate::recorder::MicrophoneSettings,
    microphone_volume: String,
    audio_tracks: AudioTrackMode,
    hide_border: bool,
    app: Option<String>,
    prefix: String,
    export_presets: String,
    mode: String,
    accent: String,
    auto_game_detection: bool,
    behavior: Behavior,
    never_replay_for: Vec<String>,
    reduce_motion: bool,
}

impl From<&Preferences> for Form {
    fn from(prefs: &Preferences) -> Self {
        let s = &prefs.settings;
        Self {
            duration: s.duration.to_string(),
            fps: s.fps.to_string(),
            bitrate: s.bitrate.to_string(),
            resolution: s
                .width
                .zip(s.height)
                .map_or_else(|| "Source".into(), |(w, h)| format!("{w}x{h}")),
            output: s.output.display().to_string(),
            encoder: s.encoder.clone(),
            codec: s.codec.clone(),
            shortcut: s.shortcut.clone(),
            toggle_shortcut: s.toggle_shortcut.clone(),
            audio: s.audio,
            audio_source: s.audio_source.clone(),
            #[cfg(target_os = "linux")]
            linux_audio_mode: s.linux_audio_mode,
            #[cfg(target_os = "linux")]
            selected_audio_applications: s.selected_audio_applications.clone(),
            microphone: s.microphone.clone(),
            microphone_volume: s.microphone.volume.to_string(),
            audio_tracks: s.audio_tracks,
            hide_border: s.hide_border,
            app: s.app.clone(),
            prefix: s.filename_prefix.clone(),
            export_presets: prefs.export_presets.join(", "),
            mode: prefs.mode.clone(),
            accent: prefs.accent.clone(),
            auto_game_detection: prefs.auto_game_detection,
            behavior: prefs.behavior,
            never_replay_for: prefs.never_replay_for.clone(),
            reduce_motion: prefs.reduce_motion,
        }
    }
}

impl Form {
    fn theme(&self, system_dark: bool) -> iced::Theme {
        preferences::theme(&self.mode, &self.accent, system_dark)
    }

    fn preferences(&self) -> Result<Preferences, String> {
        let (width, height) = if self.resolution.eq_ignore_ascii_case("source") {
            (None, None)
        } else {
            let (w, h) = self
                .resolution
                .split_once('x')
                .ok_or("Use Source or WIDTHxHEIGHT")?;
            (
                Some(w.parse().map_err(|_| "Invalid width")?),
                Some(h.parse().map_err(|_| "Invalid height")?),
            )
        };
        let key = |text: &str| text.replace(' ', "").to_ascii_lowercase();
        if key(&self.shortcut) == key(&self.toggle_shortcut) {
            return Err("Saving and turning replay on or off need different shortcuts".into());
        }
        if !std::path::Path::new(&self.output).is_absolute() {
            return Err("Choose a clip folder, or type its whole path".into());
        }
        let prefs = Preferences {
            auto_game_detection: self.auto_game_detection,
            behavior: self.behavior,
            never_replay_for: self.never_replay_for.clone(),
            reduce_motion: self.reduce_motion,
            settings: Settings {
                output: self.output.clone().into(),
                duration: self.duration.parse().map_err(|_| "Invalid duration")?,
                fps: self.fps.parse().map_err(|_| "Invalid FPS")?,
                bitrate: self.bitrate.parse().map_err(|_| "Invalid bitrate")?,
                width,
                height,
                hide_border: self.hide_border,
                app: self.app.clone(),
                encoder: self.encoder.clone(),
                codec: self.codec.clone(),
                shortcut: self.shortcut.trim().to_owned(),
                toggle_shortcut: self.toggle_shortcut.trim().to_owned(),
                audio: self.audio,
                audio_source: self.audio_source.clone(),
                #[cfg(target_os = "linux")]
                linux_audio_mode: self.linux_audio_mode,
                #[cfg(target_os = "linux")]
                selected_audio_applications: self.selected_audio_applications.clone(),
                microphone: crate::recorder::MicrophoneSettings {
                    volume: self
                        .microphone_volume
                        .parse()
                        .map_err(|_| "Microphone volume must be 0–100")?,
                    ..self.microphone.clone()
                },
                audio_tracks: self.audio_tracks,
                filename_prefix: self.prefix.clone(),
            },
            export_presets: self
                .export_presets
                .split(',')
                .map(|s| s.trim().to_owned())
                .collect(),
            mode: self.mode.clone(),
            accent: self.accent.clone(),
        };
        prefs.validate()?;
        Ok(prefs)
    }
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    Resized(Size),
    CloseRequested(window::Id),
    Focused(bool),
    Hover(PathBuf),
    Unhover(PathBuf),
    PickFolder,
    #[cfg(windows)]
    HideBorder(bool),
    #[cfg(windows)]
    RefreshSources,
    #[cfg(windows)]
    Sources(Result<Vec<settings::Source>, String>),
    #[cfg(windows)]
    Source(settings::Source),
    FolderPicked(Result<Option<PathBuf>, String>),
    Dismiss,
    DiscardChanges,
    Advanced(bool),
    Able(String, Vec<(&'static str, bool)>),
    ReduceMotion(bool),
    #[cfg(unix)]
    CopyCommand(&'static str),
    #[cfg(unix)]
    ConfigureHotkeys,
    HideExplained,
    Key(keyboard::Event),
    Status(Box<Status>),
    SystemTheme(theme::Mode),
    Navigate(Tab),
    Start,
    Stop,
    Save,
    Field(Field, String),
    Audio(bool),
    Microphone(bool),
    MicrophoneMute(bool),
    /// Record the microphone, or not, without changing the settings.
    MicrophoneNow(bool),
    AudioTracks(AudioTrackMode),
    #[cfg(windows)]
    RefreshAudio,
    #[cfg(windows)]
    AudioDevices(Result<Vec<crate::recorder::windows_audio::Device>, String>),
    #[cfg(windows)]
    RefreshMicrophones,
    #[cfg(windows)]
    MicrophoneDevices(Result<Vec<crate::recorder::windows_audio::Device>, String>),
    #[cfg(unix)]
    PulseMicrophones(Result<Vec<crate::recorder::AudioSource>, String>),
    #[cfg(unix)]
    RefreshPulseMicrophones,
    #[cfg(unix)]
    AudioApplications(Result<Vec<crate::recorder::app_audio::Application>, String>),
    #[cfg(unix)]
    RefreshApplications,
    #[cfg(target_os = "linux")]
    LinuxAudioMode(String),
    #[cfg(target_os = "linux")]
    AudioApplication(String, bool),
    #[cfg(target_os = "linux")]
    ClearAudioApplication(String),
    Mode(String),
    Accent(String),
    AutoGameDetection(bool),
    /// Changed on a settings page, or on the Games page where it is saved at once.
    Behavior(Behavior),
    InstalledGames(Vec<crate::game_detection::Game>),
    /// Leave a game out of the rule, or take it back in.
    NeverReplayFor(String),
    Apply,
    Applied(Result<Preferences, String>),
    Scanned(u64, Result<Vec<Clip>, String>),
    Previewed(u64, PathBuf, Result<Preview, String>),
    ThumbnailShown(PathBuf),
    ThumbnailHidden(PathBuf),
    Select(PathBuf),
    Deselect,
    Selecting(bool),
    MarkAll,
    ClearFilters,
    Game(GameFilter),
    OpenGame(GameFilter),
    FavoritesOnly(bool),
    When(When),
    Favorite(bool),
    FavoriteClip(PathBuf, bool),
    ShowAll,
    CopyReport,
    UpdateChannel(updates::Channel),
    CheckUpdates,
    UpdatesChecked(updates::Channel, Result<updates::Found, String>),
    Browse(String),
    ContinuousRecording(bool),
    #[cfg(unix)]
    ForgetScreen,
    Search(String),
    CategoryText(String),
    SetCategory(Option<String>),
    Sort(String),
    MoreClips,
    RenameText(String),
    Rename,
    ConfirmDelete,
    /// The height of the bars that float over the page, once they are laid out.
    Bars(f32),
    CancelDelete,
    Delete,
    Open(PathBuf),
    Opened(Result<(), String>),
    ActionDone(Result<(), String>),
    ClipsTrashed(Result<(), String>, bool),
    ExportTarget(String),
    ExportEncoder(&'static str),
    Compress,
    Compressed(Result<(PathBuf, u64, String), String>),
    EditClip(PathBuf),
    ProjectLoaded(Result<studio::Opened, String>),
    StudioMedia(u64, Result<studio::Media, String>),
    StudioPicture(
        PathBuf,
        Result<(iced::widget::image::Handle, u32, u32), String>,
    ),
    /// Move the playhead and maybe select what was pressed.
    StudioScrub(u64, Option<Selected>),
    StudioSeekReleased,
    StudioSkip(bool),
    StudioStep(i64),
    StudioPreviewed(u64, Result<Preview, String>),
    StudioPreviewRendered(u64, u64, Result<PathBuf, String>),
    StudioPlayerToggle,
    StudioPlayerTick,
    StudioSelect(Selected),
    /// Select one thing more, or one less.
    StudioAlso(Selected),
    /// Something was pressed at a time and let go without being dragged.
    StudioClick(Selected, u64),
    /// What the project would become if the pointer let go now, or nothing if it was cancelled.
    StudioDrag(Option<Box<Draft>>),
    StudioDrop,
    /// The pointer rests on this frame of the source while it trims.
    StudioRest(u64, u64),
    /// Files are held over the window, at a place if the desktop tells it.
    FilesOver(Vec<PathBuf>, Option<Point>),
    FilesLeft,
    FilesDropped(Vec<PathBuf>, Option<Point>),
    /// Where the parts of Studio were when files were held over them, or dropped.
    FilesAt(u64, bool, Vec<PathBuf>, Point, studio::Places),
    /// Put another video at a time.
    StudioVideo(u64, u64, Result<Extra, String>),
    /// Say where a missing video is now.
    StudioFind(PathBuf),
    StudioFound(PathBuf, Result<Option<PathBuf>, String>),
    StudioReplace(PathBuf, Result<Extra, String>),
    StudioExtra(PathBuf, Result<studio::Footage, String>),
    /// A start or end that is being typed.
    StudioType(bool, String),
    StudioTyped,
    /// Nothing changed for a moment, so playback can be prepared.
    StudioReady(u64),
    /// Scroll the timeline by some pixels, and where it is now.
    StudioScroll(f32),
    StudioScrolled(f32),
    StudioMagnet(bool),
    StudioSnap(bool),
    StudioSplit,
    StudioDelete,
    /// Swap the selected part with the next one, or with the one before.
    StudioMovePart(bool),
    StudioUndo,
    StudioRedo,
    /// Keep a part's footage between two times of the source.
    StudioTrim(usize, u64, u64),
    /// Start or end the part under the playhead right there.
    StudioTrimHere(bool),
    StudioNudge(bool, i64),
    /// Where on the video an overlay lies, and its new size if that changed too.
    StudioPlace(usize, u16, u16, Option<u16>),
    StudioPlaced,
    StudioFormat,
    StudioFraming(Option<crate::studio::framing::Framing>),
    StudioPan(u16, u16),
    StudioExport(crate::studio::framing::Export),
    StudioCancel,
    StudioChange(studio::Change),
    StudioTrackMute(u32, bool),
    StudioAdd(studio::Adding),
    StudioPicked(u64, studio::Adding, Result<Option<PathBuf>, String>),
    /// The length of a music file, and its path if it is to be added.
    StudioMusic(u64, Option<PathBuf>, Result<u64, String>),
    StudioZoom(f32),
    StudioSaved(Result<(), String>),
    StudioRender,
    StudioRendered(u64, Result<PathBuf, String>),
    StudioBack,
}

/// A message shown over the page, so it never moves what is under it.
struct Toast {
    text: String,
    /// Problems stay until they are dismissed.
    until: Option<Instant>,
    leaving: Option<Instant>,
    /// Tells one message from the next.
    number: u64,
}

/// The bar for unsaved settings, from appearing to saying goodbye.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Bar {
    Hidden,
    Open,
    /// Everything was saved, which it shows for a moment.
    Saved(Instant),
    /// On its way out, after saving or after discarding.
    Leaving(Instant, bool),
}

/// How long things that leave are still drawn.
const LEAVE: Duration = Duration::from_millis(260);

struct App {
    sender: mpsc::UnboundedSender<Command>,
    board: Arc<Board>,
    shown: Status,
    prefs: Preferences,
    form: Form,
    system_dark: bool,
    saving: bool,
    /// The save in progress came from a settings page.
    applying: bool,
    acting: bool,
    scanning: bool,
    rescan: bool,
    preview_busy: bool,
    tab: Tab,
    window: Size,
    /// The open window, or none while Lith is hidden in the tray.
    window_id: Option<window::Id>,
    opened: Instant,
    /// The window was closed to come back in front.
    reopen: bool,
    focused: bool,
    modifiers: keyboard::Modifiers,
    toast: Option<Toast>,
    /// The notices the toast already covered: this window's and the recorder's.
    noticed: (String, String, u64),
    bars_height: f32,
    advanced: bool,
    /// The encoders that work here, and whether each can do HEVC. None until somebody looked.
    able: Option<Vec<(&'static str, bool)>>,
    probing_encoders: bool,
    adapter_vendors: String,
    /// Several clips are being chosen.
    selecting: bool,
    marked: BTreeSet<PathBuf>,
    /// The clip that the keys are on while several are being chosen.
    cursor: Option<PathBuf>,
    /// Installed Steam games, once the Games page asked for them.
    installed_games: Option<Vec<crate::game_detection::Game>>,
    notice: String,
    clips: Vec<Clip>,
    previews: HashMap<PathBuf, Result<Preview, String>>,
    /// Clips whose thumbnail is or was on screen, most recent last.
    thumbnails: Vec<PathBuf>,
    selected: Option<PathBuf>,
    search: String,
    sort: String,
    game: GameFilter,
    favorites_only: bool,
    when: When,
    visible_clips: usize,
    rename: String,
    category: String,
    confirm_delete: bool,
    /// When that question was asked.
    asked: Instant,
    loading: bool,
    generation: u64,
    revision: u64,
    export_target: String,
    compression: Option<Arc<Mutex<String>>>,
    export_encoder: &'static str,
    compression_notice: String,
    /// Film and sound of clips that were opened, if they are to stay loaded.
    loaded: std::collections::VecDeque<studio::Loaded>,
    studio: Studio,
    export: Option<ExportJob>,
    /// Counts exports, to tell their results apart.
    exports: u64,
    /// Playback renders that have not come back yet.
    preview_renders: usize,
    /// When it was last said that quitting would stop an export.
    quit_asked: Option<Instant>,
    hovered: Option<PathBuf>,
    /// Counts opened pages, so that each one moves into place.
    pages: u64,
    /// How far the page last moved because the sidebar changed its width.
    shift: f32,
    bar: Bar,
    updates: Search,
    #[cfg(windows)]
    sources: Option<Result<Vec<settings::Source>, String>>,
    #[cfg(windows)]
    audio_devices: Option<Result<Vec<crate::recorder::windows_audio::Device>, String>>,
    #[cfg(windows)]
    microphone_devices: Option<Result<Vec<crate::recorder::windows_audio::Device>, String>>,
    #[cfg(unix)]
    pulse_microphones: Option<Result<Vec<crate::recorder::AudioSource>, String>>,
    #[cfg(unix)]
    audio_applications: Option<Result<Vec<crate::recorder::app_audio::Application>, String>>,
}

impl App {
    fn new(sender: mpsc::UnboundedSender<Command>, board: Arc<Board>, prefs: Preferences) -> Self {
        let shown = board.view(false);
        motion::set_still(prefs.reduce_motion);
        Self {
            sender,
            board,
            shown,
            form: Form::from(&prefs),
            prefs,
            system_dark: true,
            saving: false,
            applying: false,
            acting: false,
            scanning: false,
            rescan: false,
            preview_busy: false,
            tab: Tab::Overview,
            window: WINDOW,
            window_id: None,
            opened: Instant::now(),
            reopen: false,
            focused: true,
            modifiers: keyboard::Modifiers::default(),
            toast: None,
            noticed: Default::default(),
            bars_height: 0.0,
            advanced: false,
            able: None,
            probing_encoders: false,
            adapter_vendors: String::new(),
            selecting: false,
            marked: BTreeSet::new(),
            cursor: None,
            installed_games: None,
            notice: String::new(),
            clips: Vec::new(),
            previews: HashMap::new(),
            thumbnails: Vec::new(),
            selected: None,
            search: String::new(),
            sort: "Newest".into(),
            game: GameFilter::All,
            favorites_only: false,
            when: When::Any,
            visible_clips: 50,
            rename: String::new(),
            category: String::new(),
            confirm_delete: false,
            asked: Instant::now(),
            loading: true,
            generation: 0,
            revision: 0,
            export_target: "10".into(),
            compression: None,
            export_encoder: "Auto",
            compression_notice: String::new(),
            studio: Studio::default(),
            export: None,
            exports: 0,
            preview_renders: 0,
            quit_asked: None,
            loaded: Default::default(),
            hovered: None,
            pages: 0,
            shift: 0.0,
            bar: Bar::Hidden,
            updates: Search {
                channel: updates::Channel::installed(),
                state: Checked::Not,
            },
            #[cfg(windows)]
            sources: None,
            #[cfg(windows)]
            audio_devices: None,
            #[cfg(windows)]
            microphone_devices: None,
            #[cfg(unix)]
            pulse_microphones: None,
            #[cfg(unix)]
            audio_applications: None,
        }
    }

    fn open_window(&mut self) -> Task<Message> {
        let (id, open) = window::open(window::Settings {
            size: self.window,
            min_size: Some(Size::new(640.0, 480.0)),
            // Closing hides Lith in the tray, so `CloseRequested` decides.
            exit_on_close_request: false,
            // The desktop finds the name and the icon of a window through this.
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "org.lith.Client".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        self.window_id = Some(id);
        self.opened = Instant::now();
        // Until the desktop says otherwise.
        self.focused = false;
        #[cfg(target_os = "linux")]
        let open = open.discard().chain(
            window::run(id, |window| {
                let (sender, drops) = iced::futures::channel::mpsc::unbounded();
                crate::drops::listen(window, sender);
                drops
            })
            .then(|drops| {
                Task::run(drops, |drop| match drop {
                    crate::drops::Drop::Over(files, at) => Message::FilesOver(files, Some(at)),
                    crate::drops::Drop::Left => Message::FilesLeft,
                    crate::drops::Drop::Dropped(files, at) => {
                        Message::FilesDropped(files, Some(at))
                    }
                })
            }),
        );
        #[cfg(windows)]
        let open = open
            .discard()
            .chain(window::run(id, |window| crate::platform::set_window_icon(window)).discard());
        open
    }

    fn quit(&mut self) -> Task<Message> {
        if let Some(job) = &self.export
            && !job.cancelled()
        {
            // An export is not thrown away without a word: only quitting again stops it.
            if self
                .quit_asked
                .is_none_or(|asked| asked.elapsed() > QUIT_AGAIN)
            {
                self.quit_asked = Some(Instant::now());
                self.notice = "An export is running. Quit again to stop it.".into();
                // Quitting from the tray, the words need a window.
                return match self.window_id {
                    Some(_) => Task::none(),
                    None => self.open_window(),
                };
            }
            job.cancel();
        }
        // Renders take their files and FFmpeg with them, so they are waited for.
        self.studio.stop();
        if self.studio.defer_quit() {
            return Task::none();
        }
        if self.export.is_some() || self.preview_renders > 0 {
            self.studio.quit_when_done();
            return Task::none();
        }
        if let Some(project) = self.studio.unsaved()
            && let Err(error) = project.save()
        {
            eprintln!("Lith: could not save Studio edits: {error}");
        }
        // Another copy that starts from here on has to wait instead of asking for this window.
        self.board.lock().closing = true;
        // The recorder starts finishing now, even if an export keeps this process open.
        let _ = self.sender.send(Command::Shutdown);
        self.studio.stop();
        #[cfg(target_os = "linux")]
        crate::drops::stop();
        iced::exit()
    }

    /// Turn new notices into a toast. The recorder's warnings already have a place on Overview.
    fn notice_changes(&mut self) {
        let edited = matches!(self.tab, Tab::Recording | Tab::Settings)
            && self.form != Form::from(&self.prefs);
        self.bar = match self.bar {
            _ if edited => Bar::Open,
            Bar::Open => Bar::Leaving(Instant::now(), false),
            other => other,
        };
        let now = (
            self.notice.clone(),
            self.shown.notice.clone(),
            self.shown.notices,
        );
        if now == self.noticed {
            return;
        }
        let recorder = (&now.1, now.2) != (&self.noticed.1, self.noticed.2);
        let text = if recorder { &now.1 } else { &now.0 };
        self.toast =
            if text.is_empty() || recorder && self.shown.warning && self.tab == Tab::Overview {
                None
            } else {
                let lasting = recorder && self.shown.warning;
                Some(Toast {
                    text: match &self.shown.last_export {
                        Some(path) if *text == format!("Saved {}", path.display()) => {
                            "Replay saved".into()
                        }
                        _ => text.clone(),
                    },
                    until: (!lasting).then(|| Instant::now() + Duration::from_secs(8)),
                    leaving: None,
                    number: self.toast.as_ref().map_or(0, |toast| toast.number + 1),
                })
            };
        self.noticed = now;
    }

    /// How much of the lower edge of the page the bars over it take, with a little air.
    fn covered(&self) -> f32 {
        if self.toast.is_none() && self.bar == Bar::Hidden {
            return reveal::EDGE;
        }
        // Their height and the gap under them.
        self.bars_height + BARS_BELOW + reveal::EDGE
    }

    /// Diagnostics and Advanced share one off-thread probe, even if the user switches tabs.
    fn probe_encoders(&mut self) -> Task<Message> {
        if self.able.is_some() || self.probing_encoders {
            return Task::none();
        }
        self.probing_encoders = true;
        blocking(
            || Ok((crate::encoder::adapters::vendors(), crate::encoder::able())),
            |result| {
                let (vendors, able) = result.unwrap_or_default();
                Message::Able(vendors, able)
            },
        )
    }

    fn show_tab(&mut self, tab: Tab) {
        if self.tab == tab {
            return;
        }
        let narrow = self.narrow();
        self.tab = tab;
        self.hovered = None;
        self.pages += 1;
        match (narrow, self.narrow()) {
            (false, true) => self.shift = SIDEBAR - RAIL,
            (true, false) => self.shift = RAIL - SIDEBAR,
            _ => {}
        }
    }

    /// Clips that an action applies to: the marked ones, or the one that is open.
    fn chosen_clips(&self) -> Vec<Clip> {
        self.clips
            .iter()
            .filter(|clip| {
                if self.selecting {
                    self.marked.contains(&clip.path)
                } else {
                    self.selected.as_ref() == Some(&clip.path)
                }
            })
            .cloned()
            .collect()
    }

    fn clip_action_idle(&self) -> bool {
        !self.acting && !self.loading && !self.studio.finishing_save()
    }

    /// Change every chosen clip, continuing past the ones that fail.
    fn change_clips(
        &mut self,
        clips: Vec<Clip>,
        change: impl Fn(&std::path::Path, &Clip) -> Result<(), String> + Send + 'static,
        done: impl FnOnce(Result<(), String>) -> Message + Send + 'static,
    ) -> Task<Message> {
        if clips.is_empty() {
            return Task::none();
        }
        self.acting = true;
        self.confirm_delete = false;
        let dir = self.prefs.settings.output.clone();
        blocking(
            move || {
                let errors: Vec<_> = clips
                    .iter()
                    .filter_map(|clip| change(&dir, clip).err())
                    .collect();
                match errors.as_slice() {
                    [] => Ok(()),
                    [error] => Err(error.clone()),
                    [error, ..] => Err(format!("{} clips failed. First: {error}", errors.len())),
                }
            },
            done,
        )
    }

    fn handle_request(&mut self, request: Request) -> Task<Message> {
        match request {
            Request::Reveal if self.window_id.is_some() => Task::none(),
            #[cfg(windows)]
            Request::Show if let Some(id) = self.window_id => {
                window::minimize(id, false).chain(window::gain_focus(id))
            }
            // Double-clicking the launcher asks for a window that is only just appearing.
            Request::Show
                if self.window_id.is_some()
                    && (self.focused || self.opened.elapsed() < Duration::from_secs(2)) =>
            {
                Task::none()
            }
            Request::Show | Request::Reveal => match self.window_id.take() {
                None => self.open_window(),
                // Wayland cannot raise a window, but a new one opens in front. Replacing it at
                // once can break the connection, so the next tick opens the new one.
                Some(id) => {
                    self.reopen = true;
                    window::close(id)
                }
            },
            Request::Quit => self.quit(),
        }
    }

    fn scan(&mut self) -> Task<Message> {
        self.confirm_delete = false;
        if self.scanning {
            self.rescan = true;
            return Task::none();
        }
        self.generation += 1;
        let generation = self.generation;
        let dir = self.prefs.settings.output.clone();
        self.loading = true;
        self.scanning = true;
        blocking(
            move || library::scan(&dir),
            move |r| Message::Scanned(generation, r),
        )
    }

    fn preview_next(&mut self) -> Task<Message> {
        if self.preview_busy || self.loading {
            return Task::none();
        }
        let Some(path) = self
            .thumbnails
            .iter()
            .rev()
            .find(|path| !self.previews.contains_key(*path))
            .cloned()
        else {
            return Task::none();
        };
        self.preview_busy = true;
        let generation = self.generation;
        let target = path.clone();
        blocking(
            move || library::preview(&target),
            move |r| Message::Previewed(generation, path, r),
        )
    }

    fn send_preferences(&self, prefs: &Preferences) {
        let preferences = Box::new(prefs.clone());
        let _ = self.sender.send(Command::SetPreferences(preferences));
    }

    fn save_preferences(&mut self, prefs: Preferences) -> Task<Message> {
        self.saving = true;
        let on = prefs.behavior.start_at_login;
        let change = (self.prefs.behavior.start_at_login != on).then_some(on);
        // Only a new folder: one on a disk that is not connected must not block other settings.
        let moved = self.prefs.settings.output != prefs.settings.output;
        blocking(
            move || {
                if moved {
                    crate::platform::usable_folder(&prefs.settings.output)?;
                }
                crate::desktop::save_with_login(
                    change,
                    crate::desktop::set_start_at_login,
                    || preferences::save(&prefs),
                )?;
                Ok(prefs)
            },
            Message::Applied,
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        #[cfg(target_os = "linux")]
        crate::drops::want(self.takes_files());
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Key(keyboard::Event::ModifiersChanged(modifiers)) => {
                self.modifiers = modifiers;
            }
            Message::Key(keyboard::Event::KeyPressed {
                key,
                modifiers,
                repeat: false,
                ..
            }) if self.studio.draft.is_none() => {
                if key == Key::Named(Named::Tab) && !modifiers.control() {
                    let focus = if modifiers.shift() {
                        iced::widget::operation::focus_previous()
                    } else {
                        iced::widget::operation::focus_next()
                    };
                    return focus.chain(iced::advanced::widget::operate(reveal::focused(
                        self.covered(),
                    )));
                }
                if modifiers.control()
                    && let Key::Character(key) = &key
                {
                    let message = match key.as_str() {
                        "1" => Some(Message::Navigate(Tab::Overview)),
                        "2" => Some(Message::Navigate(Tab::Clips)),
                        "3" => Some(Message::Navigate(Tab::Games)),
                        "4" => Some(Message::Navigate(Tab::Recording)),
                        "5" => Some(Message::Navigate(Tab::Settings)),
                        "6" => Some(Message::Navigate(Tab::Diagnostics)),
                        "s" if matches!(self.tab, Tab::Recording | Tab::Settings) => {
                            Some(Message::Apply)
                        }
                        "s" if self.shown.available_seconds > 0.0 && !self.shown.exporting => {
                            Some(Message::Save)
                        }
                        "r" if self.tab == Tab::Overview && self.shown.state == "Stopped" => {
                            Some(Message::Start)
                        }
                        "r" if self.tab == Tab::Overview && self.shown.state == "Recording" => {
                            Some(Message::Stop)
                        }
                        "a" if self.tab == Tab::Clips && !self.clips.is_empty() => {
                            Some(Message::MarkAll)
                        }
                        "z" | "Z" if self.tab == Tab::Studio => Some(if modifiers.shift() {
                            Message::StudioRedo
                        } else {
                            Message::StudioUndo
                        }),
                        "f" if self.tab == Tab::Clips => {
                            return iced::widget::operation::focus("clip-search");
                        }
                        _ => None,
                    };
                    if let Some(message) = message {
                        return self.update(message);
                    }
                }
                if self.tab == Tab::Studio && !modifiers.control() && !modifiers.alt() {
                    let message = match key.as_ref() {
                        Key::Named(Named::Space) => Some(Message::StudioPlayerToggle),
                        Key::Character("i") => Some(Message::StudioTrimHere(true)),
                        Key::Character("o") => Some(Message::StudioTrimHere(false)),
                        Key::Character("s") => Some(Message::StudioSplit),
                        Key::Character("m") => self
                            .studio
                            .project
                            .as_ref()
                            .map(|project| Message::StudioMagnet(!project.magnet)),
                        Key::Character("n") => self
                            .studio
                            .project
                            .as_ref()
                            .map(|project| Message::StudioSnap(!project.snap)),
                        Key::Named(Named::Delete | Named::Backspace) => Some(Message::StudioDelete),
                        Key::Named(step @ (Named::ArrowLeft | Named::ArrowRight)) => {
                            // A tenth of a second, or a full one with Shift.
                            let step_ns = if modifiers.shift() {
                                1_000_000_000
                            } else {
                                100_000_000
                            };
                            let back = step == Named::ArrowLeft;
                            Some(Message::StudioStep(if back { -step_ns } else { step_ns }))
                        }
                        _ => None,
                    };
                    return message.map_or_else(Task::none, |message| self.update(message));
                }
                if self.tab == Tab::Clips {
                    // The first press asks and the second one answers.
                    if key == Key::Named(Named::Delete) && !self.chosen_clips().is_empty() {
                        // Two at once, or while the window hung, come before anyone could read it.
                        if self.confirm_delete && self.asked.elapsed() < TIME_TO_READ {
                            return Task::none();
                        }
                        return self.update(if self.confirm_delete {
                            Message::Delete
                        } else {
                            Message::ConfirmDelete
                        });
                    }
                    if key == Key::Named(Named::Escape) && self.confirm_delete {
                        return self.update(Message::CancelDelete);
                    }
                    if key == Key::Named(Named::Escape) && self.selecting {
                        return self.update(Message::Selecting(false));
                    }
                    if key == Key::Named(Named::Escape) && self.selected.is_some() {
                        return self.update(Message::Deselect);
                    }
                    let columns = self.grid_columns() as isize;
                    let step = match key {
                        Key::Named(Named::ArrowLeft) => Some(-1),
                        Key::Named(Named::ArrowRight) => Some(1),
                        Key::Named(Named::ArrowUp) => Some(-columns),
                        Key::Named(Named::ArrowDown) => Some(columns),
                        _ => None,
                    };
                    if let Some((index, path)) = step.and_then(|step| self.adjacent_clip(step)) {
                        self.visible_clips = self.visible_clips.max(index + 1);
                        // While choosing, the arrows only move; Space marks.
                        let select = if self.selecting {
                            self.cursor = Some(path);
                            Task::none()
                        } else {
                            self.update(Message::Select(path))
                        };
                        // Selecting can narrow the grid, so locate the row afterwards.
                        let offset = AbsoluteOffset {
                            x: None,
                            y: Some(self.grid_offset(index)),
                        };
                        return Task::batch([
                            select,
                            iced::widget::operation::scroll_to("clip-grid", offset),
                        ]);
                    }
                    if key == Key::Named(Named::Space)
                        && self.selecting
                        && let Some(path) = self.cursor.clone()
                    {
                        return self.update(Message::Select(path));
                    }
                    if key == Key::Named(Named::Enter)
                        && !self.confirm_delete
                        && !self.selecting
                        && let Some(path) = self.selected.clone()
                    {
                        return self.update(Message::Open(path));
                    }
                }
            }
            Message::Resized(size) => self.window = size,
            Message::Focused(focused) => self.focused = focused,
            Message::Dismiss => {
                if let Some(toast) = &mut self.toast {
                    toast.leaving = Some(Instant::now());
                }
            }
            Message::Hover(path) => self.hovered = Some(path),
            Message::Unhover(path) => {
                if self.hovered.as_ref() == Some(&path) {
                    self.hovered = None;
                }
            }
            Message::PickFolder => {
                return Task::perform(crate::desktop::pick_folder(), Message::FolderPicked);
            }
            Message::FolderPicked(result) => match result {
                Ok(Some(folder)) => self.form.output = folder.display().to_string(),
                Ok(None) => {}
                Err(error) => self.notice = format!("Could not open a folder window: {error}"),
            },
            Message::Status(shown) => {
                if shown.notices != self.shown.notices || shown.notice != self.shown.notice {
                    self.notice.clear();
                }
                self.shown = *shown;
                let mut requests = if self.shown.requests.is_empty() {
                    Vec::new()
                } else {
                    std::mem::take(&mut self.board.lock().requests)
                };
                requests.dedup();
                let mut tasks: Vec<_> = requests
                    .into_iter()
                    .map(|request| self.handle_request(request))
                    .collect();
                if self.shown.export_revision != self.revision {
                    self.revision = self.shown.export_revision;
                    tasks.push(self.scan());
                }
                return Task::batch(tasks);
            }
            Message::Tick => {
                let now = Instant::now();
                if let Some(toast) = &mut self.toast {
                    if toast.leaving.is_none() && toast.until.is_some_and(|until| until < now) {
                        toast.leaving = Some(now);
                    }
                    if toast.leaving.is_some_and(|since| now - since > LEAVE) {
                        self.toast = None;
                        // The same words may have to be said again.
                        self.notice.clear();
                    }
                }
                self.studio.forget_cut(now);
                self.bar = match self.bar {
                    Bar::Saved(since) if now - since > Duration::from_millis(1100) => {
                        Bar::Leaving(now, true)
                    }
                    Bar::Leaving(since, _) if now - since > LEAVE => Bar::Hidden,
                    other => other,
                };
                let mut tasks = Vec::new();
                if std::mem::take(&mut self.reopen) && self.window_id.is_none() {
                    tasks.push(self.open_window());
                }
                if self.studio.save_started.elapsed() > Duration::from_secs(2) {
                    tasks.push(self.keep_project());
                }
                return Task::batch(tasks);
            }
            // A window that was already replaced by a newer one.
            Message::CloseRequested(id) if self.window_id != Some(id) => return window::close(id),
            Message::CloseRequested(id) if self.board.lock().tray => {
                self.window_id = None;
                self.studio.stop();
                return Task::batch([
                    window::close(id),
                    Task::perform(crate::backend::explain_hiding(), |()| {
                        Message::HideExplained
                    }),
                ]);
            }
            Message::CloseRequested(_) => return self.quit(),
            Message::SystemTheme(mode) => self.system_dark = mode != theme::Mode::Light,
            Message::Navigate(tab) => {
                let keep = if self.tab == Tab::Studio {
                    self.studio.stop();
                    self.keep_project()
                } else {
                    Task::none()
                };
                self.show_tab(tab);
                self.notice.clear();
                self.confirm_delete = false;
                self.selecting = false;
                self.marked.clear();
                if tab == Tab::Diagnostics {
                    return Task::batch([keep, self.probe_encoders()]);
                }
                if tab == Tab::Games {
                    return Task::batch([
                        keep,
                        blocking(
                            || Ok(crate::game_detection::installed()),
                            |games| Message::InstalledGames(games.unwrap_or_default()),
                        ),
                    ]);
                }
                #[cfg(windows)]
                if tab == Tab::Recording {
                    self.sources = None;
                    self.audio_devices = None;
                    self.microphone_devices = None;
                    return Task::batch([
                        keep,
                        blocking(settings::sources, Message::Sources),
                        blocking(
                            crate::recorder::windows_audio::devices,
                            Message::AudioDevices,
                        ),
                        blocking(
                            crate::recorder::windows_audio::microphone_devices,
                            Message::MicrophoneDevices,
                        ),
                    ]);
                }
                #[cfg(unix)]
                if tab == Tab::Recording {
                    self.pulse_microphones = None;
                    self.audio_applications = None;
                    return Task::batch([
                        keep,
                        blocking(
                            crate::recorder::microphone_sources,
                            Message::PulseMicrophones,
                        ),
                        blocking(
                            crate::recorder::app_audio::discover,
                            Message::AudioApplications,
                        ),
                    ]);
                }
                if matches!(tab, Tab::Clips | Tab::Games) {
                    return Task::batch([keep, self.scan()]);
                }
                return keep;
            }
            Message::ContinuousRecording(on) => {
                let _ = self.sender.send(Command::SetRecording(on));
            }
            #[cfg(unix)]
            Message::ForgetScreen => {
                let _ = self.sender.send(Command::ForgetScreen);
            }
            Message::Start => {
                let _ = self.sender.send(Command::Start);
            }
            Message::Stop => {
                let _ = self.sender.send(Command::Stop);
            }
            Message::Save => {
                let _ = self.sender.send(Command::Save(None));
            }
            Message::Field(field, value) => match field {
                Field::Duration => self.form.duration = value,
                Field::Fps => self.form.fps = value,
                Field::Bitrate => self.form.bitrate = value,
                Field::Resolution => self.form.resolution = value,
                Field::Output => self.form.output = value,
                Field::Encoder => self.form.encoder = value,
                // Shown with its reason, but it cannot be chosen.
                Field::Codec if value == "AV1" => {}
                Field::Codec => self.form.codec = value,
                Field::Shortcut => self.form.shortcut = value,
                Field::ToggleShortcut => self.form.toggle_shortcut = value,
                Field::AudioSource => self.form.audio_source = value,
                Field::MicrophoneSource => self.form.microphone.source = value,
                Field::MicrophoneVolume => self.form.microphone_volume = value,
                Field::Prefix => self.form.prefix = value,
                Field::ExportPresets => self.form.export_presets = value,
            },
            Message::Behavior(behavior) if self.tab == Tab::Games => {
                if !self.saving {
                    let mut prefs = self.prefs.clone();
                    prefs.behavior = behavior;
                    return self.save_preferences(prefs);
                }
            }
            Message::Behavior(v) => self.form.behavior = v,
            Message::InstalledGames(games) => self.installed_games = Some(games),
            Message::NeverReplayFor(app_id) if !self.saving => {
                let mut prefs = self.prefs.clone();
                let before = prefs.never_replay_for.len();
                prefs.never_replay_for.retain(|other| *other != app_id);
                if before == prefs.never_replay_for.len() {
                    prefs.never_replay_for.push(app_id);
                }
                return self.save_preferences(prefs);
            }
            Message::Advanced(open) => {
                self.advanced = open;
                // Asked once, when somebody looks: it starts FFmpeg for each encoder.
                if open {
                    return self.probe_encoders();
                }
            }
            Message::Able(vendors, able) => {
                self.adapter_vendors = vendors;
                self.able = Some(able);
                self.probing_encoders = false;
            }
            Message::ReduceMotion(on) => {
                self.form.reduce_motion = on;
                motion::set_still(on);
            }
            Message::DiscardChanges => {
                self.form = Form::from(&self.prefs);
                motion::set_still(self.form.reduce_motion);
            }
            #[cfg(unix)]
            Message::CopyCommand(command) => {
                self.notice = "Command copied.".into();
                return iced::clipboard::write(command.into());
            }
            #[cfg(unix)]
            Message::ConfigureHotkeys => {
                let _ = self.sender.send(Command::ConfigureHotkeys);
            }
            Message::Audio(v) => self.form.audio = v,
            Message::Microphone(v) => self.form.microphone.enabled = v,
            Message::MicrophoneMute(v) => self.form.microphone.muted = v,
            Message::MicrophoneNow(on) => {
                let _ = self.sender.send(Command::SetMicrophone(on));
            }
            Message::AudioTracks(v) => self.form.audio_tracks = v,
            #[cfg(windows)]
            Message::HideBorder(v) => self.form.hide_border = v,
            #[cfg(windows)]
            Message::RefreshSources => {
                self.sources = None;
                return blocking(settings::sources, Message::Sources);
            }
            #[cfg(windows)]
            Message::Sources(sources) => {
                self.sources = Some(sources.map(|mut sources| {
                    // The chosen app stays in the list while it is closed.
                    if let Some(app) = &self.form.app {
                        settings::keep_source(&mut sources, app);
                    }
                    sources
                }));
            }
            #[cfg(windows)]
            Message::Source(source) => self.form.app = source.app,
            #[cfg(windows)]
            Message::RefreshAudio => {
                self.audio_devices = None;
                return blocking(
                    crate::recorder::windows_audio::devices,
                    Message::AudioDevices,
                );
            }
            #[cfg(windows)]
            Message::AudioDevices(devices) => self.audio_devices = Some(devices),
            #[cfg(windows)]
            Message::RefreshMicrophones => {
                self.microphone_devices = None;
                return blocking(
                    crate::recorder::windows_audio::microphone_devices,
                    Message::MicrophoneDevices,
                );
            }
            #[cfg(windows)]
            Message::MicrophoneDevices(devices) => self.microphone_devices = Some(devices),
            #[cfg(unix)]
            Message::PulseMicrophones(devices) => self.pulse_microphones = Some(devices),
            #[cfg(unix)]
            Message::RefreshPulseMicrophones => {
                self.pulse_microphones = None;
                return blocking(
                    crate::recorder::microphone_sources,
                    Message::PulseMicrophones,
                );
            }
            #[cfg(unix)]
            Message::AudioApplications(apps) => self.audio_applications = Some(apps),
            #[cfg(unix)]
            Message::RefreshApplications => {
                self.audio_applications = None;
                return blocking(
                    crate::recorder::app_audio::discover,
                    Message::AudioApplications,
                );
            }
            #[cfg(target_os = "linux")]
            Message::LinuxAudioMode(mode) => {
                self.form.linux_audio_mode = if mode == "Selected applications" {
                    crate::recorder::LinuxAudioMode::SelectedApplications
                } else {
                    crate::recorder::LinuxAudioMode::Monitor
                };
            }
            #[cfg(target_os = "linux")]
            Message::AudioApplication(id, included) => {
                if included && !self.form.selected_audio_applications.contains(&id) {
                    self.form.selected_audio_applications.push(id);
                } else if !included {
                    self.form
                        .selected_audio_applications
                        .retain(|selected| selected != &id);
                }
            }
            #[cfg(target_os = "linux")]
            Message::ClearAudioApplication(id) => {
                self.form
                    .selected_audio_applications
                    .retain(|selected| selected != &id);
            }
            Message::Mode(v) => self.form.mode = v,
            Message::Accent(v) => self.form.accent = v,
            Message::AutoGameDetection(enabled) if !self.saving => {
                let mut prefs = self.prefs.clone();
                prefs.auto_game_detection = enabled;
                return self.save_preferences(prefs);
            }
            Message::Apply => match self.form.preferences() {
                Ok(prefs) if !self.saving => {
                    self.applying = true;
                    return self.save_preferences(prefs);
                }
                Ok(_) => {}
                Err(e) => self.notice = e,
            },
            Message::Applied(result) => {
                self.saving = false;
                match result {
                    Ok(prefs) => {
                        let changed = self.prefs.settings.output != prefs.settings.output;
                        self.send_preferences(&prefs);
                        // Edits on a settings page stay when something else was saved.
                        let edited = self.form != Form::from(&self.prefs);
                        let auto_game_detection = prefs.auto_game_detection;
                        let muted = prefs.settings.microphone.muted;
                        let behavior = prefs.behavior;
                        let never = prefs.never_replay_for.clone();
                        self.prefs = prefs;
                        if !self.prefs.behavior.keep_loaded {
                            self.loaded.clear();
                        }
                        if edited && !self.applying {
                            self.form.auto_game_detection = auto_game_detection;
                            self.form.microphone.muted = muted;
                            self.form.behavior.replay_with_games = behavior.replay_with_games;
                            self.form.behavior.stop_with_games = behavior.stop_with_games;
                            self.form.never_replay_for = never;
                        } else {
                            self.form = Form::from(&self.prefs);
                        }
                        if self.applying {
                            self.bar = Bar::Saved(Instant::now());
                        }
                        if changed {
                            self.applying = false;
                            self.selected = None;
                            return self.scan();
                        }
                    }
                    Err(e) => self.notice = format!("Could not save settings: {e}"),
                }
                self.applying = false;
            }
            Message::Scanned(generation, result) if generation == self.generation => {
                self.scanning = false;
                if self.rescan {
                    self.rescan = false;
                    return self.scan();
                }
                self.loading = false;
                match result {
                    Ok(clips) => {
                        // By path, because thousands of clips can be marked.
                        let by_path = |clips: &'_ [Clip]| -> HashMap<PathBuf, Clip> {
                            clips
                                .iter()
                                .map(|clip| (clip.path.clone(), clip.clone()))
                                .collect()
                        };
                        let (old, new) = (by_path(&self.clips), by_path(&clips));
                        self.previews.retain(|path, _| {
                            old.get(path)
                                .zip(new.get(path))
                                .is_some_and(|(old, new)| old.same_file(new))
                        });
                        self.clips = clips;
                        self.thumbnails.retain(|path| new.contains_key(path));
                        if !self
                            .clips
                            .iter()
                            .any(|clip| GameFilter::of(clip) == self.game)
                        {
                            self.game = GameFilter::All;
                        }
                        if self
                            .selected
                            .as_ref()
                            .is_some_and(|path| !new.contains_key(path))
                        {
                            self.selected = None;
                        }
                        self.marked.retain(|path| new.contains_key(path));
                        return self.preview_next();
                    }
                    Err(e) => {
                        self.clips.clear();
                        self.notice = format!("Could not read clips: {e}");
                    }
                }
            }
            Message::Previewed(generation, path, result) => {
                self.preview_busy = false;
                if generation == self.generation && !self.loading {
                    self.previews.insert(path, result);
                }
                return self.preview_next();
            }
            Message::ThumbnailShown(path) => {
                self.thumbnails.retain(|shown| *shown != path);
                self.thumbnails.push(path);
                if self.thumbnails.len() > PREVIEW_LIMIT {
                    self.previews.remove(&self.thumbnails.remove(0));
                }
                return self.preview_next();
            }
            Message::ThumbnailHidden(path) => {
                if !self.previews.contains_key(&path) {
                    self.thumbnails.retain(|shown| *shown != path);
                }
            }
            Message::Deselect => {
                self.selected = None;
                self.confirm_delete = false;
            }
            Message::Selecting(on) => {
                self.selecting = on;
                self.confirm_delete = false;
                self.marked.clear();
                self.cursor = None;
                if let Some(open) = self.selected.take().filter(|_| on) {
                    self.cursor = Some(open.clone());
                    self.marked.insert(open);
                }
            }
            Message::MarkAll => {
                self.selecting = true;
                self.selected = None;
                self.confirm_delete = false;
                self.marked = self
                    .filtered_clips()
                    .into_iter()
                    .map(|clip| clip.path.clone())
                    .collect();
            }
            Message::ClearFilters => {
                self.search.clear();
                self.game = GameFilter::All;
                self.favorites_only = false;
                self.when = When::Any;
            }
            Message::When(when) => {
                self.when = when;
                self.visible_clips = 50;
            }
            Message::Game(game) => {
                self.game = game;
                self.visible_clips = 50;
            }
            Message::OpenGame(game) => {
                self.search.clear();
                self.favorites_only = false;
                self.when = When::Any;
                self.selected = None;
                return Task::batch([
                    self.update(Message::Game(game)),
                    self.update(Message::Navigate(Tab::Clips)),
                ]);
            }
            Message::FavoritesOnly(only) => {
                self.favorites_only = only;
                self.visible_clips = 50;
            }
            Message::CopyReport => {
                self.notice = "Report copied to the clipboard.".into();
                return iced::clipboard::write(self.diagnostics_report());
            }
            Message::Select(path) => {
                if self.loading || !self.clips.iter().any(|c| c.path == path) {
                    return Task::none();
                }
                if self.tab == Tab::Clips && (self.selecting || self.modifiers.command()) {
                    if !self.selecting {
                        let _ = self.update(Message::Selecting(true));
                    }
                    self.confirm_delete = false;
                    self.cursor = Some(path.clone());
                    if !self.marked.remove(&path) {
                        self.marked.insert(path);
                    }
                    return Task::none();
                }
                self.show_tab(Tab::Clips);
                self.rename = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into();
                self.category = self
                    .clips
                    .iter()
                    .find(|clip| clip.path == path)
                    .and_then(|clip| clip.category.clone())
                    .unwrap_or_default();
                self.selected = Some(path);
                self.confirm_delete = false;
            }
            Message::Search(s) => {
                self.search = s;
                self.visible_clips = 50;
            }
            Message::CategoryText(value) => self.category = value,
            Message::SetCategory(category) if self.clip_action_idle() => {
                if let Some(clip) = self
                    .clips
                    .iter()
                    .find(|clip| Some(&clip.path) == self.selected.as_ref())
                    .cloned()
                {
                    self.acting = true;
                    let dir = self.prefs.settings.output.clone();
                    return blocking(
                        move || library::set_manual_category(&dir, &clip, category.as_deref()),
                        Message::ActionDone,
                    );
                }
            }
            Message::Favorite(favorite) if self.clip_action_idle() => {
                return self.change_clips(
                    self.chosen_clips(),
                    move |dir, clip| library::set_favorite(dir, clip, favorite),
                    Message::ActionDone,
                );
            }
            Message::FavoriteClip(path, favorite) if self.clip_action_idle() => {
                if let Some(clip) = self.clips.iter().find(|clip| clip.path == path).cloned() {
                    self.acting = true;
                    let dir = self.prefs.settings.output.clone();
                    return blocking(
                        move || library::set_favorite(&dir, &clip, favorite),
                        Message::ActionDone,
                    );
                }
            }
            Message::ShowAll => {
                self.game = GameFilter::All;
                self.favorites_only = false;
                self.visible_clips = 50;
            }
            Message::Sort(s) => {
                self.sort = s;
                self.visible_clips = 50;
            }
            Message::MoreClips => self.visible_clips = self.visible_clips.saturating_add(50),
            Message::RenameText(s) => self.rename = s,
            Message::Rename if self.clip_action_idle() && !self.studio.loading => {
                if let Some(clip) = self
                    .clips
                    .iter()
                    .find(|c| Some(&c.path) == self.selected.as_ref())
                    .cloned()
                {
                    let dir = self.prefs.settings.output.clone();
                    let name = self.rename.clone();
                    return self.after_project_write(studio::SaveBarrier::Written, move |app| {
                        if app
                            .studio
                            .project
                            .as_ref()
                            .is_some_and(|project| project.media == clip.path)
                        {
                            app.studio.close();
                        }
                        app.acting = true;
                        app.confirm_delete = false;
                        blocking(
                            move || library::rename(&dir, &clip, &name),
                            Message::ActionDone,
                        )
                    });
                }
            }
            Message::Bars(height) => self.bars_height = height,
            Message::ConfirmDelete if self.clip_action_idle() => {
                self.confirm_delete = true;
                self.asked = Instant::now();
            }
            Message::CancelDelete => self.confirm_delete = false,
            Message::Delete
                if self.confirm_delete && self.clip_action_idle() && !self.studio.loading =>
            {
                self.notice.clear();
                let clips = self.chosen_clips();
                return self.after_project_write(studio::SaveBarrier::Finished, move |app| {
                    let open = app
                        .studio
                        .project
                        .as_ref()
                        .filter(|project| clips.iter().any(|clip| clip.path == project.media))
                        .map(|project| project.media.clone());
                    app.studio.trashing = open.is_some();
                    if app.studio.trashing {
                        app.studio.stop();
                    }
                    let removed = Arc::new(AtomicBool::new(false));
                    let removed_by_worker = removed.clone();
                    app.change_clips(
                        clips,
                        move |dir, clip| {
                            library::trash(dir, clip, |path| {
                                crate::platform::trash(path)?;
                                if open.as_deref() == Some(path) {
                                    removed_by_worker.store(true, Ordering::Relaxed);
                                }
                                Ok(())
                            })
                        },
                        move |result| {
                            Message::ClipsTrashed(result, removed.load(Ordering::Relaxed))
                        },
                    )
                });
            }
            Message::ExportTarget(value) => self.export_target = value,
            Message::ExportEncoder(mode) => self.export_encoder = mode,
            Message::Compress if self.clip_action_idle() && !self.confirm_delete => {
                let Some(clip) = self
                    .clips
                    .iter()
                    .find(|c| Some(&c.path) == self.selected.as_ref())
                    .cloned()
                else {
                    return Task::none();
                };
                let target = match smart_export::target_bytes(&self.export_target) {
                    Ok(target) => target,
                    Err(error) => {
                        self.compression_notice = error;
                        return Task::none();
                    }
                };
                let folder = self.prefs.settings.output.clone();
                let progress = Arc::new(Mutex::new("Reading clip…".into()));
                let mode = self.export_encoder;
                let preferred = self.prefs.settings.encoder.clone();
                self.compression_notice.clear();
                self.compression = Some(progress.clone());
                self.acting = true;
                return blocking(
                    move || {
                        library::check_file(&folder, &clip).map_err(|e| e.to_string())?;
                        smart_export::compress(
                            &clip.path,
                            target,
                            mode,
                            &preferred,
                            |name, attempt, percent| {
                                *progress.lock().unwrap() = if attempt == 0 {
                                    format!("{name}…")
                                } else {
                                    format!("{name} · Attempt {attempt} · {percent}%")
                                };
                            },
                        )
                    },
                    Message::Compressed,
                );
            }
            Message::Compressed(result) => {
                self.acting = false;
                self.compression = None;
                self.compression_notice = match result {
                    Ok((path, size, encoder)) => format!(
                        "Saved {} ({:.3} MB) · {encoder}",
                        clip_name(&path),
                        size as f64 / 1_000_000.0
                    ),
                    Err(error) => format!("Smart Export failed: {error}"),
                };
                return self.scan();
            }
            Message::Open(path) => return Task::perform(library::open(path), Message::Opened),
            Message::UpdateChannel(channel) => {
                self.updates = Search {
                    channel,
                    state: Checked::Not,
                };
            }
            Message::CheckUpdates => {
                let channel = self.updates.channel;
                self.updates.state = Checked::Asking;
                return Task::perform(updates::check(channel), move |result| {
                    Message::UpdatesChecked(channel, result)
                });
            }
            // The other channel may have been chosen in the meantime.
            Message::UpdatesChecked(channel, result) if channel == self.updates.channel => {
                self.updates.state = Checked::Done(result);
            }
            Message::UpdatesChecked(..) => {}
            Message::Browse(address) => {
                return Task::perform(library::browse(address), Message::Opened);
            }
            Message::Opened(Err(e)) => self.notice = e,
            Message::Opened(Ok(())) => {}
            Message::ActionDone(result) => {
                self.acting = false;
                match result {
                    Ok(()) => self.notice.clear(),
                    Err(e) => self.notice = e,
                }
                return self.scan();
            }
            message => return self.update_studio(message),
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            Subscription::run_with(
                Updates {
                    board: self.board.clone(),
                    counters: self.tab == Tab::Diagnostics,
                },
                updates,
            ),
            iced::system::theme_changes().map(Message::SystemTheme),
            keyboard::listen().map(Message::Key),
            window::close_requests().map(Message::CloseRequested),
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Window(
                    window::Event::Opened { size, .. } | window::Event::Resized(size),
                ) => Some(Message::Resized(size)),
                iced::Event::Window(window::Event::FileHovered(path)) => {
                    Some(Message::FilesOver(vec![path], None))
                }
                iced::Event::Window(window::Event::FilesHoveredLeft) => Some(Message::FilesLeft),
                iced::Event::Window(window::Event::FileDropped(path)) => {
                    Some(Message::FilesDropped(vec![path], None))
                }
                iced::Event::Window(window::Event::Focused) => Some(Message::Focused(true)),
                iced::Event::Window(window::Event::Unfocused) => Some(Message::Focused(false)),
                _ => None,
            }),
        ];
        // Only while something waits for time to pass; an idle window draws nothing.
        if self.reopen
            || matches!(self.bar, Bar::Saved(_) | Bar::Leaving(..))
            || self
                .toast
                .as_ref()
                .is_some_and(|toast| toast.until.is_some() || toast.leaving.is_some())
            || self.compression.is_some()
            || self.studio.waiting()
            || self.export.is_some()
        {
            let tick = iced::time::every(Duration::from_millis(250));
            subscriptions.push(tick.map(|_| Message::Tick));
        }
        if self.studio.player.is_some() {
            subscriptions.push(
                iced::time::every(std::time::Duration::from_millis(33))
                    .map(|_| Message::StudioPlayerTick),
            );
        }
        Subscription::batch(subscriptions)
    }

    /// Width of a page inside its margins.
    fn content_width(&self) -> f32 {
        let sidebar = if self.narrow() { RAIL } else { SIDEBAR };
        (self.window.width - sidebar - FRAME - 2.0 * self.margin()).min(1500.0)
    }

    /// Studio also gets the space that names in the sidebar would take.
    fn narrow(&self) -> bool {
        self.window.width < 900.0 || self.tab == Tab::Studio
    }

    fn margin(&self) -> f32 {
        if self.tab == Tab::Studio {
            18.0
        } else if self.window.width < 900.0 {
            20.0
        } else {
            30.0
        }
    }

    /// Whether settings fit beside their explanations.
    fn wide(&self) -> bool {
        self.content_width() >= 620.0
    }

    fn view(&self, _window: window::Id) -> Element<'_, Message> {
        let page = match self.tab {
            Tab::Overview => self.overview(),
            Tab::Clips => self.clips_view(),
            Tab::Games => self.games_view(),
            Tab::Recording => self.recording_view(),
            Tab::Settings => self.settings_view(),
            Tab::Diagnostics => self.diagnostics_view(),
            Tab::Studio => self.studio_view(),
        };
        // Forms are easier to read when a control stays near its explanation.
        let form = matches!(self.tab, Tab::Recording | Tab::Settings | Tab::Diagnostics);
        let width = if form {
            self.content_width().min(860.0)
        } else {
            self.content_width()
        };
        let (top, bottom) = match self.tab {
            Tab::Studio => (18.0, 18.0),
            // The library scrolls under the sheet's lower edge.
            Tab::Clips => (24.0, 0.0),
            // Room to scroll the last setting out from under a bar.
            _ => (24.0, if form { 88.0 } else { 28.0 }),
        };
        let page = slide(page, iced::Vector::new(0.0, 22.0), self.pages, true);
        // However tall the bars are, the last line scrolls out from under them.
        let bottom = if self.tab == Tab::Clips {
            bottom
        } else {
            f32::max(bottom, self.covered())
        };
        let page = container(page).width(width + 2.0 * self.margin()).padding(
            iced::Padding::from([0.0, self.margin()])
                .top(top)
                .bottom(bottom),
        );
        // The library keeps its toolbar in place and scrolls its own panes.
        let page: Element<'_, Message> = if self.tab == Tab::Clips {
            page.height(Length::Fill).into()
        } else {
            style::scroll(page)
                .id("page")
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        let sheet = container(stack![page, self.messages()])
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true)
            .style(style::sheet);
        container(row![self.sidebar(), motion::shifted(sheet, self.shift)])
            .padding(iced::Padding::new(FRAME).left(0.0))
            .style(style::recessed)
            .into()
    }

    /// Bars that float over the bottom of the page.
    fn messages(&self) -> Element<'_, Message> {
        let mut bars = column![].spacing(style::NEAR).max_width(660);
        // Behind the sheet's lower edge.
        let below = iced::Vector::new(0.0, 96.0);
        if let Some(toast) = &self.toast {
            let lasting = toast.until.is_none();
            let mut bar = row![].spacing(12).align_y(Alignment::Center);
            if lasting {
                bar = bar.push(style::icon(
                    style::WARNING,
                    style::ICON,
                    style::panel_warning,
                ));
            }
            let bar = container(
                bar.push(
                    text(toast.text.as_str())
                        .size(style::SMALL)
                        .font(style::MEDIUM)
                        .wrapping(text::Wrapping::WordOrGlyph),
                )
                .push(
                    controls::button(
                        container(style::icon(style::CLOSE, 18.0, style::on_container))
                            .center(Length::Fill),
                    )
                    .padding(0)
                    .width(34)
                    .height(34)
                    .style(style::on_hero)
                    .ring(style::on_container)
                    .on_press(Message::Dismiss),
                ),
            )
            .padding(iced::Padding::from([5, 6]).left(20))
            .style(style::floating);
            let shown = toast.leaving.is_none();
            bars = bars.push(slide(bar, below, toast.number, shown));
        }
        if self.bar != Bar::Hidden {
            let shown = !matches!(self.bar, Bar::Leaving(..));
            bars = bars.push(slide(self.unsaved_bar(), below, 0, shown));
        }
        let bars = iced::widget::sensor(bars.align_x(Alignment::Center))
            .on_show(|size| Message::Bars(size.height))
            .on_resize(|size| Message::Bars(size.height));
        container(bars)
            .padding(iced::Padding::from([0.0, self.margin()]).bottom(BARS_BELOW))
            .align_bottom(Length::Fill)
            .center_x(Length::Fill)
            .into()
    }

    fn sidebar<'a>(&'a self) -> Element<'a, Message> {
        let narrow = self.narrow();
        let logo = style::logo(NAV_ITEM, !narrow);
        let list =
            |item: &dyn Fn(&'static str, &'static [u8], Tab, char) -> Element<'a, Message>| {
                column![
                    item("Overview", style::OVERVIEW, Tab::Overview, '1'),
                    item("Clips", style::CLIPS, Tab::Clips, '2'),
                    item("Games", style::GAMES, Tab::Games, '3'),
                    space().height(NAV_ITEM / 2.0),
                    item("Recording", style::RECORDING, Tab::Recording, '4'),
                    item("Settings", style::SETTINGS, Tab::Settings, '5'),
                    item("Diagnostics", style::DIAGNOSTICS, Tab::Diagnostics, '6'),
                ]
                .spacing(NAV_GAP)
            };
        let items = list(&|label, icon, tab, key| self.nav_item(label, icon, tab, key));
        // The same list again, as it looks on the pill.
        let marked = list(&|label, icon, _, _| nav_label(label, icon, narrow, style::on_container));
        let width = if narrow { RAIL } else { SIDEBAR } - 30.0;
        let pill = motion::Highlight {
            content: marked.into(),
            at: nav_top(self.tab),
            size: Size::new(width, NAV_ITEM),
            color: style::container_color,
            text_color: style::on_container,
        };
        container(column![
            container(logo).padding(iced::Padding::ZERO.bottom(26)),
            stack![items, pill],
            space().height(Length::Fill),
            self.export_card(),
            self.recorder_card(),
        ])
        .width(if narrow { RAIL } else { SIDEBAR })
        .height(Length::Fill)
        .padding(iced::Padding::from([12, 15]).bottom(4))
        .into()
    }

    /// A running export, wherever the header of its clip does not show it.
    fn export_card(&self) -> Element<'_, Message> {
        let shown_above = self.tab == Tab::Studio && self.studio.progress.is_some();
        let Some(job) = self.export.as_ref().filter(|_| !shown_above) else {
            return space().into();
        };
        let percent = *job.progress.lock().unwrap();
        let cancel = style::icon_button(
            style::CLOSE,
            "Cancel export",
            style::body,
            Some(Message::StudioCancel),
        );
        let card: Element<'_, Message> = if self.narrow() {
            column![text(format!("{percent}%")).size(style::TINY), cancel]
                .align_x(Alignment::Center)
                .into()
        } else {
            let words = column![
                text(format!("Exporting {percent}%"))
                    .size(style::SMALL)
                    .font(style::MEDIUM),
                style::progress(0.0..=100.0, percent as f32),
            ]
            .spacing(6);
            row![words, cancel]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
        };
        let raised = |theme: &iced::Theme| style::filled_shape(theme.palette().background, 24.0);
        let inside = if self.narrow() {
            iced::Padding::from(4)
        } else {
            iced::Padding::from([8, 8]).left(16)
        };
        column![
            container(card).padding(inside).style(raised),
            space().height(style::NEAR)
        ]
        .into()
    }

    /// The recorder on every page: its state, and the one thing to do about it.
    fn recorder_card(&self) -> Element<'_, Message> {
        use overview::Engine;
        let shown = &self.shown;
        let engine = self.engine();
        let ready = shown.available_seconds > 0.0;
        let (name, detail) = match engine {
            Engine::Stopped if ready => ("Replay is off", "You can still save".into()),
            Engine::Stopped => ("Replay is off", "Nothing is kept".into()),
            Engine::Starting => ("Turning on", "One moment".into()),
            Engine::Failed => ("Stopped", "See Overview".into()),
            Engine::Recording => match shown.recording_seconds {
                Some(seconds) => ("Recording", style::clock(seconds as f64)),
                None if ready => ("Replay is on", "Ready to save".into()),
                None => ("Replay is on", "Just started".into()),
            },
        };
        let (icon, hint, message) = match engine {
            Engine::Stopped => (style::POWER, "Turn on instant replay", Some(Message::Start)),
            _ => (
                style::SAVE,
                "Save replay",
                (ready && !shown.exporting).then_some(Message::Save),
            ),
        };
        let enabled = message.is_some();
        let action = style::tip(
            controls::button(
                container(style::icon(
                    icon,
                    style::ICON,
                    if enabled {
                        style::on_accent
                    } else {
                        style::disabled
                    },
                ))
                .center(Length::Fill),
            )
            .padding(0)
            .width(38)
            .height(38)
            .style(if enabled {
                style::primary
            } else {
                style::secondary
            })
            .on_press_maybe(message),
            hint,
            iced::widget::tooltip::Position::Right,
        );
        let raised = |theme: &iced::Theme| style::filled_shape(theme.palette().background, 24.0);
        if self.narrow() {
            return container(
                column![style::dot(self.engine_color()), action]
                    .spacing(10)
                    .align_x(Alignment::Center),
            )
            .padding(iced::Padding::from([4, 4]).top(12))
            .style(raised)
            .into();
        }
        let words = controls::button(
            column![
                row![
                    style::dot(self.engine_color()),
                    text(name)
                        .size(style::SMALL)
                        .font(style::MEDIUM)
                        .wrapping(text::Wrapping::None)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                style::note(detail).size(style::TINY),
            ]
            .spacing(3),
        )
        .padding(0)
        .width(Length::Fill)
        .style(style::plain)
        .on_press(Message::Navigate(Tab::Overview));
        container(row![words, action].align_y(Alignment::Center))
            .padding(iced::Padding::from([12, 12]).left(16))
            .style(raised)
            .into()
    }

    fn nav_item(
        &self,
        label: &'static str,
        icon: &'static [u8],
        tab: Tab,
        key: char,
    ) -> Element<'_, Message> {
        // A clip open in Studio still belongs to the library.
        let active = self.tab == tab || (self.tab == Tab::Studio && tab == Tab::Clips);
        let narrow = self.narrow();
        let button = controls::button(nav_label(label, icon, narrow, style::muted))
            .padding(0)
            .width(Length::Fill)
            .height(NAV_ITEM)
            .style(move |theme, status| style::nav(theme, status, active))
            .on_press(Message::Navigate(tab));
        if narrow {
            style::tip(
                button,
                format!("{label} (Ctrl+{key})"),
                iced::widget::tooltip::Position::Right,
            )
        } else {
            button.into()
        }
    }

    /// The clip `step` places from the selected one in the filtered list.
    fn adjacent_clip(&self, step: isize) -> Option<(usize, PathBuf)> {
        let clips = self.filtered_clips();
        let index = clips
            .iter()
            .position(|clip| {
                let from = if self.selecting {
                    &self.cursor
                } else {
                    &self.selected
                };
                from.as_ref() == Some(&clip.path)
            })
            .map_or(0, |index| {
                index
                    .checked_add_signed(step)
                    .filter(|next| *next < clips.len())
                    .unwrap_or(index)
            });
        clips.get(index).map(|clip| (index, clip.path.clone()))
    }
}

/// The icon and name of a place in the sidebar.
fn nav_label<'a>(
    label: &'a str,
    icon: &'static [u8],
    narrow: bool,
    color: fn(&iced::Theme) -> iced::Color,
) -> Element<'a, Message> {
    let mut content = row![style::icon(icon, 22.0, color)]
        .spacing(14)
        .align_y(Alignment::Center);
    if !narrow {
        content = content.push(text(label).font(style::MEDIUM));
    }
    let content = container(content)
        .padding([0, if narrow { 0 } else { 18 }])
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(NAV_ITEM);
    if narrow {
        content.align_x(Alignment::Center).into()
    } else {
        content.into()
    }
}

/// The recorder's status as a stream of changes.
struct Updates {
    board: Arc<Board>,
    /// Include counters that change all the time.
    counters: bool,
}

impl std::hash::Hash for Updates {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.counters.hash(state);
    }
}

fn updates(source: &Updates) -> impl iced::futures::Stream<Item = Message> + use<> {
    use iced::futures::SinkExt;
    let (board, counters) = (source.board.clone(), source.counters);
    iced::stream::channel(
        1,
        async move |mut output: iced::futures::channel::mpsc::Sender<_>| {
            let mut sent = None;
            loop {
                let status = board.view(counters);
                if sent.as_ref() != Some(&status) {
                    if output
                        .send(Message::Status(Box::new(status.clone())))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    sent = Some(status);
                }
                board.changed().await;
            }
        },
    )
}

/// Where a page's item lies in the sidebar. Studio is reached from a clip.
fn nav_top(tab: Tab) -> f32 {
    let index = match tab {
        Tab::Overview => 0.0,
        Tab::Clips | Tab::Studio => 1.0,
        Tab::Games => 2.0,
        Tab::Recording => 3.0,
        Tab::Settings => 4.0,
        Tab::Diagnostics => 5.0,
    };
    // The second group starts after a gap.
    let gap = if index >= 3.0 {
        NAV_ITEM / 2.0 + NAV_GAP
    } else {
        0.0
    };
    index * (NAV_ITEM + NAV_GAP) + gap
}

fn clip_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::widget::operation::focusable;

    /// Tab through a whole page in a window of the default size.
    fn walk(app: &App, backwards: bool) {
        let view = app.view(window::Id::unique());
        let mut screen = harness::Screen::new(view, WINDOW.width, WINDOW.height);
        let stops = screen.seen().controls.len();
        assert!(stops > 10);
        for stop in 0..stops {
            screen.operate::<()>(if backwards {
                Box::new(focusable::focus_previous())
            } else {
                Box::new(focusable::focus_next())
            });
            screen.operate::<()>(Box::new(reveal::focused(app.covered())));
            let (bounds, visible) = screen.seen().focused.expect("a focused control");
            assert!(
                visible && bounds.y >= 0.0 && bounds.y + bounds.height <= WINDOW.height,
                "stop {stop} is out of sight: {bounds:?}"
            );
        }
    }

    /// Tab to every control of a page in turn and press a key on it.
    fn press_everywhere(app: &App, pressed: Named) -> Vec<Message> {
        let view = app.view(window::Id::unique());
        let mut screen = harness::Screen::new(view, WINDOW.width, WINDOW.height);
        let stops = screen.seen().controls.len();
        (0..stops)
            .flat_map(|_| {
                screen.operate::<()>(Box::new(focusable::focus_next()));
                screen.press(pressed).0
            })
            .collect()
    }

    #[test]
    fn the_keyboard_uses_lists_sliders_and_game_cards() {
        let mut app = app();
        app.tab = Tab::Recording;
        app.form.audio = true;
        app.form.microphone.enabled = true;
        app.form.microphone_volume = "50".into();
        #[cfg(unix)]
        {
            app.pulse_microphones = Some(Ok(vec![crate::recorder::AudioSource::of("usb")]));
        }
        #[cfg(windows)]
        {
            app.microphone_devices =
                Some(Ok(vec![crate::recorder::windows_audio::Device::of("usb")]));
        }
        let messages = press_everywhere(&app, Named::ArrowRight);
        let set = |wanted: Field| {
            messages.iter().find_map(|message| match message {
                Message::Field(field, value)
                    if std::mem::discriminant(field) == std::mem::discriminant(&wanted) =>
                {
                    Some(value.as_str())
                }
                _ => None,
            })
        };
        assert_eq!(set(Field::MicrophoneSource), Some("usb"));
        assert_eq!(set(Field::MicrophoneVolume), Some("55"));
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::AudioTracks(_)))
        );

        app.tab = Tab::Games;
        app.clips = vec![Clip::at("/clips/a.mp4")];
        assert!(
            press_everywhere(&app, Named::Enter)
                .iter()
                .any(|message| matches!(message, Message::OpenGame(_)))
        );
    }

    #[test]
    fn a_focused_list_keeps_the_keys_that_would_move_among_clips() {
        let list = style::select(
            ["Newest", "Oldest", "Name"],
            Some("Oldest"),
            |sort: &str| Message::Sort(sort.into()),
        );
        let mut screen = harness::Screen::new(list, 200.0, 40.0);
        screen.operate::<()>(Box::new(focusable::focus_next()));
        for (key, chosen) in [(Named::ArrowUp, "Newest"), (Named::ArrowDown, "Name")] {
            let (messages, kept) = screen.press(key);
            assert!(kept, "{key:?}");
            assert!(matches!(&messages[..], [Message::Sort(sort)] if sort == chosen));
        }
        let (messages, kept) = screen.press(Named::Enter);
        assert!(kept && messages.is_empty());
    }

    #[test]
    fn a_focused_slider_keeps_the_arrows_to_itself() {
        // Studio steps the playhead with arrows that no control wanted.
        let slider = || style::slide(0.0..=10.0, 10.0, Message::StudioZoom);
        let mut screen = harness::Screen::new(slider(), 200.0, 40.0);
        assert!(!screen.press(Named::ArrowLeft).1);
        screen.operate::<()>(Box::new(focusable::focus_next()));
        let (messages, kept) = screen.press(Named::ArrowLeft);
        assert!(kept && matches!(messages[..], [Message::StudioZoom(9.0)]));
        // At the end there is nothing to do, and the playhead still stays.
        let (messages, kept) = screen.press(Named::ArrowRight);
        assert!(kept && messages.is_empty());
    }

    #[test]
    fn tab_keeps_the_focused_control_in_sight() {
        let mut app = app();
        for tab in [Tab::Settings, Tab::Recording] {
            app.tab = tab;
            walk(&app, false);
            walk(&app, true);
        }
        // The row of games scrolls sideways, and the details of a clip up and down.
        app.tab = Tab::Clips;
        app.clips = (0..12)
            .map(|game| {
                let mut clip = Clip::at(&format!("/clips/{game}.mp4"));
                clip.category = Some(format!("A game called {game}"));
                clip
            })
            .collect();
        app.selected = Some(app.clips[0].path.clone());
        walk(&app, false);
        walk(&app, true);
    }
    use crate::studio::{Project, TimelineClip};

    const S: u64 = 1_000_000_000;

    fn app() -> App {
        let (sender, _) = mpsc::unbounded_channel();
        let mut app = App::new(sender, Arc::default(), Preferences::default());
        app.loading = false;
        app
    }

    fn key(app: &mut App, key: Named) {
        let _ = app.update(Message::Key(pressed(key)));
    }

    fn pressed(key: Named) -> keyboard::Event {
        keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modified_key: Key::Named(key),
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::default(),
            text: None,
            repeat: false,
        }
    }

    #[test]
    fn the_rule_saves_from_games_and_old_settings_load() {
        let old: Preferences = toml::from_str("[behavior]\nnotify = false\n").unwrap();
        assert!(!old.behavior.replay_with_games && !old.behavior.stop_with_games);
        assert!(old.never_replay_for.is_empty() && !old.behavior.notify);
        let mut app = app();
        app.prefs.never_replay_for = vec!["570".into()];
        app.form = Form::from(&app.prefs);
        // A save from a settings page must not lose the excluded games.
        assert_eq!(app.form.preferences().unwrap().never_replay_for, ["570"]);
    }

    #[test]
    fn a_long_name_ends_with_dots_inside_its_card() {
        let mut app = app();
        app.tab = Tab::Clips;
        let name = "a very long name ".repeat(4);
        app.clips = vec![Clip::at(&format!("/clips/{name}.mp4"))];
        for (width, height) in [(640.0, 480.0), (1200.0, 760.0)] {
            app.window = Size::new(width, height);
            let view = app.view(window::Id::unique());
            let seen = harness::Screen::new(view, width, height).seen();
            let (shown, bounds) = seen
                .texts
                .iter()
                .find(|(text, _)| text.starts_with("a very"))
                .expect("the card's title");
            assert!(shown.ends_with('…'), "{shown}");
            assert!(bounds.x + bounds.width <= width, "{bounds:?}");
        }
    }

    #[test]
    fn diagnostics_uses_two_columns_where_there_is_room() {
        let mut app = app();
        app.tab = Tab::Diagnostics;
        for (width, height, beside) in [(1200.0, 760.0, true), (640.0, 480.0, false)] {
            app.window = Size::new(width, height);
            let view = app.view(window::Id::unique());
            let seen = harness::Screen::new(view, width, height).seen();
            let (capture, storage) = (seen.text("Capture"), seen.text("Replay storage"));
            assert_eq!(capture.y == storage.y, beside, "at {width}");
        }
    }

    #[test]
    fn the_delete_question_is_in_sight_when_delete_would_answer_it() {
        let mut app = app();
        app.tab = Tab::Clips;
        app.clips = vec![Clip::at("/clips/a.mp4")];
        app.selected = Some(app.clips[0].path.clone());
        app.confirm_delete = true;
        for (width, height) in [(640.0, 480.0), (1200.0, 760.0)] {
            app.window = Size::new(width, height);
            let view = app.view(window::Id::unique());
            let seen = harness::Screen::new(view, width, height).seen();
            for words in ["Move this clip to the trash?", "Move to trash", "Cancel"] {
                let bounds = seen.text(words);
                assert!(bounds.y + bounds.height < height, "{words}: {bounds:?}");
            }
        }
    }

    #[test]
    fn a_confirmation_takes_over_no_focus() {
        let mut app = app();
        app.tab = Tab::Clips;
        app.clips = vec![Clip::at("/clips/a.mp4")];
        app.selecting = true;
        app.marked.insert(app.clips[0].path.clone());
        for focused in ["Select all", "Add to favorites", "Move to trash"] {
            app.confirm_delete = false;
            let view = app.view(window::Id::unique());
            let mut screen = harness::Screen::new(view, WINDOW.width, WINDOW.height);
            let words = screen.seen().text(focused);
            while !screen
                .seen()
                .focused
                .is_some_and(|(button, _)| button.contains(words.center()))
            {
                screen.operate::<()>(Box::new(focusable::focus_next()));
            }
            let tree = screen.into_tree();
            key(&mut app, Named::Delete);
            assert!(app.confirm_delete);
            let view = app.view(window::Id::unique());
            let mut screen = harness::Screen::resume(view, WINDOW.width, WINDOW.height, tree);
            let pressed = screen.press(Named::Enter).0;
            assert!(pressed.is_empty(), "{focused}: {pressed:?}");
        }
    }

    #[test]
    fn the_recorder_saying_the_same_again_is_shown_again() {
        let mut app = app();
        let mut status = Status::default();
        for press in 0..2 {
            status.note("Instant replay is off, so nothing was saved");
            let _ = app.update(Message::Status(Box::new(status.clone())));
            app.notice_changes();
            assert!(app.toast.is_some(), "press {press}");
            // Dismissed and gone.
            app.toast = None;
            app.notice_changes();
        }
    }

    #[test]
    fn tab_stops_above_both_floating_bars() {
        let mut app = app();
        app.tab = Tab::Settings;
        app.form.output = "/elsewhere".into();
        app.notice = "Clip added".into();
        app.notice_changes();
        // The bars are measured once they are on the screen.
        let view = app.view(window::Id::unique());
        let heights = harness::Screen::new(view, WINDOW.width, WINDOW.height).redraw();
        for message in heights {
            let _ = app.update(message);
        }
        assert!(app.bars_height > 90.0, "{}", app.bars_height);
        let view = app.view(window::Id::unique());
        let mut screen = harness::Screen::new(view, WINDOW.width, WINDOW.height);
        let top = WINDOW.height - app.covered();
        // The toast's button and the two of the unsaved bar come last.
        let stops = screen.seen().controls.len() - 3;
        for stop in 0..stops {
            screen.operate::<()>(Box::new(focusable::focus_next()));
            screen.operate::<()>(Box::new(reveal::focused(app.covered())));
            let (bounds, visible) = screen.seen().focused.expect("a focused control");
            let beside = bounds.x < SIDEBAR;
            assert!(
                beside || visible && bounds.y + bounds.height <= top,
                "stop {stop} is covered: {bounds:?}"
            );
        }
    }

    #[test]
    fn a_full_row_of_games_gets_a_scrollbar() {
        let mut app = app();
        app.tab = Tab::Clips;
        // The height of the row of chips: it grows by the bar that lies under them.
        let row = |app: &mut App, games: usize| {
            app.clips = (0..games)
                .map(|game| {
                    let mut clip = Clip::at(&format!("/clips/{game}.mp4"));
                    clip.category = Some(format!("A game called {game}"));
                    clip
                })
                .collect();
            let view = app.view(window::Id::unique());
            let seen = harness::Screen::new(view, WINDOW.width, WINDOW.height).seen();
            let row = seen.scrolls.iter().find(|(_, held)| held.height < 60.0);
            row.expect("the row of chips").0.height
        };
        assert!(row(&mut app, 10) > row(&mut app, 2) + 10.0);
    }

    #[test]
    fn the_same_message_is_shown_again_after_it_has_gone() {
        let mut app = app();
        let send = |app: &mut App, message| {
            let _ = app.update(message);
            app.notice_changes();
        };
        let failed = || Message::Opened(Err("no player".into()));
        for dismissed in [false, true] {
            send(&mut app, failed());
            let toast = app.toast.as_mut().expect("a message");
            if dismissed {
                send(&mut app, Message::Dismiss);
            } else {
                toast.until = Some(Instant::now() - Duration::from_secs(1));
                send(&mut app, Message::Tick);
            }
            std::thread::sleep(LEAVE + Duration::from_millis(20));
            send(&mut app, Message::Tick);
            assert!(app.toast.is_none());
        }
        send(&mut app, failed());
        assert!(app.toast.is_some());
    }

    #[test]
    fn enter_never_trashes_a_clip_and_marks_follow_the_selection() {
        let dir = std::env::temp_dir().join(format!("lith-ui-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(dir.join(format!("{name}.mp4")), name).unwrap();
        }
        let mut app = app();
        app.prefs.settings.output = dir.clone();
        app.clips = library::scan(&dir).unwrap();
        app.show_tab(Tab::Clips);
        let paths: Vec<_> = app.clips.iter().map(|clip| clip.path.clone()).collect();
        let _ = app.update(Message::Select(paths[0].clone()));
        key(&mut app, Named::Delete);
        assert!(app.confirm_delete);
        // Enter in the search field reaches the window as well.
        key(&mut app, Named::Enter);
        assert!(app.confirm_delete && !app.acting);
        key(&mut app, Named::Escape);
        assert!(!app.confirm_delete && !app.acting);
        // Holding the key down answers nothing.
        key(&mut app, Named::Delete);
        let mut held = pressed(Named::Delete);
        if let keyboard::Event::KeyPressed { repeat, .. } = &mut held {
            *repeat = true;
        }
        let _ = app.update(Message::Key(held));
        assert!(app.confirm_delete && !app.acting);
        // Nor does a second press before the question can have been read.
        key(&mut app, Named::Delete);
        assert!(app.confirm_delete && !app.acting);
        app.asked -= TIME_TO_READ;
        // The task that would move the file is dropped, so nothing is trashed.
        key(&mut app, Named::Delete);
        assert!(app.acting);
        app.acting = false;
        app.confirm_delete = false;

        let _ = app.update(Message::Selecting(true));
        let _ = app.update(Message::Select(paths[2].clone()));
        let chosen: Vec<_> = app
            .chosen_clips()
            .into_iter()
            .map(|clip| clip.path)
            .collect();
        assert_eq!(chosen, [paths[0].clone(), paths[2].clone()]);
        let _ = app.update(Message::Select(paths[0].clone()));
        assert_eq!(app.chosen_clips().len(), 1);
        let _ = app.update(Message::Selecting(false));
        assert!(app.marked.is_empty());

        // The keyboard alone: arrows move without marking, Space marks.
        let _ = app.update(Message::Selecting(true));
        key(&mut app, Named::ArrowRight);
        key(&mut app, Named::ArrowRight);
        assert!(app.marked.is_empty() && app.cursor.as_ref() == Some(&paths[1]));
        key(&mut app, Named::Space);
        key(&mut app, Named::ArrowRight);
        key(&mut app, Named::Space);
        assert_eq!(app.chosen_clips().len(), 2);
        key(&mut app, Named::Space);
        assert_eq!(app.chosen_clips().len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn files_go_where_they_are_dropped_and_a_cut_can_be_taken_back() {
        let mut app = app();
        let project = Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 20 * S,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 20 * S,
                extra: None,
            }],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: Default::default(),
            framing: None,
            export: Default::default(),
        };
        // Without an open clip there is nothing to drop on, and Lith says so.
        let _ = app.update(Message::FilesDropped(vec!["a.png".into()], None));
        assert!(app.notice.contains("Open a clip"));
        app.tab = Tab::Studio;
        let _ = app.update(Message::EditClip(project.media.clone()));
        let _ = app.update(Message::ProjectLoaded(Ok((
            project.clone(),
            None,
            None,
            None,
        ))));
        assert!(app.takes_files());
        let extra = Extra {
            path: "other.mp4".into(),
            duration_ns: 5 * S,
            sound: None,
        };
        let _ = app.update(Message::StudioVideo(0, 15 * S, Ok(extra.clone())));
        let _ = app.update(Message::StudioMusic(0, Some("old.mp3".into()), Ok(S)));
        assert_eq!(app.studio.project.as_ref(), Some(&project));
        assert_eq!(app.studio.music_ns, None);

        let _ = app.update(Message::StudioVideo(1, 15 * S, Ok(extra)));
        let clips = |app: &App| app.studio.project.as_ref().unwrap().clips.clone();
        assert_eq!(clips(&app).len(), 2);
        assert_eq!(
            (app.studio.selected, app.studio.playhead),
            (Selected::Part(1), 20 * S)
        );
        assert!(clips(&app)[1].extra.is_some());
        let _ = app.update(Message::StudioUndo);

        // A typed end cuts, and for a moment one press brings it back.
        let _ = app.update(Message::StudioSelect(Selected::Part(0)));
        let _ = app.update(Message::StudioType(false, "0:07.5".into()));
        let _ = app.update(Message::StudioTyped);
        assert_eq!(clips(&app)[0].source_out_ns, 7_500_000_000);
        assert!(app.studio.waiting(), "a tick has to end the offer");
        let _ = app.update(Message::StudioUndo);
        assert_eq!(app.studio.project, Some(project.clone()));
        let _ = app.update(Message::StudioType(true, "nonsense".into()));
        let _ = app.update(Message::StudioTyped);
        assert!(app.notice.contains("nonsense"));
        assert_eq!(app.studio.project, Some(project));
    }

    #[test]
    fn overview_says_when_the_save_shortcut_works_only_inside_lith() {
        let mut app = app();
        app.shown.state = "Recording".into();
        assert!(app.replay_words(30).1.starts_with("A full line"));
        app.shown.hotkeys[crate::hotkey::SAVE].problem = Some("F9 is taken".into());
        assert!(app.replay_words(30).1.starts_with("F9 could not"));
    }

    #[test]
    fn a_missing_video_can_be_pointed_to() {
        let mut app = app();
        let extra = |path: &str| Extra {
            path: path.into(),
            duration_ns: 5 * S,
            sound: None,
        };
        let clip = |position_ns, extra| TimelineClip {
            position_ns,
            source_in_ns: 0,
            source_out_ns: 5 * S,
            extra,
        };
        app.tab = Tab::Studio;
        app.studio.project = Some(Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 5 * S,
            clips: vec![clip(0, None), clip(5 * S, Some(extra("/nowhere/old.mp4")))],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: Default::default(),
            framing: None,
            export: Default::default(),
        });
        let old = PathBuf::from("/nowhere/old.mp4");
        let _ = app.update(Message::StudioExtra(old.clone(), Err("gone".into())));
        assert!(app.notice.contains("old.mp4 is missing"));
        let _ = app.update(Message::StudioReplace(old, Ok(extra("/somewhere/new.mp4"))));
        let project = app.studio.project.as_ref().unwrap();
        assert_eq!(project.extras(), [&extra("/somewhere/new.mp4")]);
        let _ = app.update(Message::StudioUndo);
        let project = app.studio.project.as_ref().unwrap();
        assert_eq!(project.extras(), [&extra("/nowhere/old.mp4")]);
    }

    #[test]
    fn a_new_shape_and_a_drag_of_the_picture_can_be_undone() {
        use crate::studio::framing::{Aspect, Framing};
        const S: u64 = 1_000_000_000;
        let mut app = app();
        app.tab = Tab::Studio;
        app.studio.project = Some(Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 5 * S,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 5 * S,
                extra: None,
            }],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: Default::default(),
            framing: None,
            export: Default::default(),
        });
        let tall = Framing::new(Aspect::Tall);
        let framing = |app: &App| app.studio.project.as_ref().unwrap().framing;
        let _ = app.update(Message::StudioFraming(Some(tall)));
        let _ = app.update(Message::StudioPan(100, 5000));
        let _ = app.update(Message::StudioPan(200, 5000));
        let _ = app.update(Message::StudioPlaced);
        assert_eq!(framing(&app).unwrap().x, 200);
        let _ = app.update(Message::StudioUndo);
        assert_eq!(framing(&app), Some(tall));
        let _ = app.update(Message::StudioUndo);
        assert_eq!(framing(&app), None);
    }

    fn open_in_studio(app: &mut App, media: &str) {
        let project = Project::of_track(media.into(), 5_000_000_000, 0);
        let mut project = project;
        project.clips = vec![TimelineClip {
            position_ns: 0,
            source_in_ns: 0,
            source_out_ns: 5_000_000_000,
            extra: None,
        }];
        app.tab = Tab::Studio;
        let _ = app.update(Message::ProjectLoaded(Ok((
            project,
            None,
            Some((1920, 1080)),
            None,
        ))));
    }

    #[test]
    fn an_export_is_kept_and_told_apart_when_another_clip_is_opened() {
        let mut app = app();
        open_in_studio(&mut app, "one.mp4");
        let _ = app.update(Message::StudioRender);
        let first = app.exports;
        assert!(app.studio.progress.is_some());
        let _ = app.update(Message::EditClip("two.mp4".into()));
        open_in_studio(&mut app, "two.mp4");
        // It is still there to be seen and cancelled, and no second one starts beside it.
        assert!(app.studio.progress.is_none());
        let _ = app.update(Message::StudioRender);
        assert_eq!(app.exports, first);
        // Back at its own clip, the header has it again.
        let _ = app.update(Message::EditClip("one.mp4".into()));
        open_in_studio(&mut app, "one.mp4");
        assert!(app.studio.progress.is_some());
        let _ = app.update(Message::StudioCancel);
        assert!(app.export.as_ref().unwrap().cancelled());
        // The result of another export changes nothing.
        let _ = app.update(Message::StudioRendered(first + 1, Ok("x.mp4".into())));
        assert!(app.export.is_some());
        let _ = app.update(Message::EditClip("two.mp4".into()));
        open_in_studio(&mut app, "two.mp4");
        let _ = app.update(Message::StudioRendered(first, Ok("one-edited.mp4".into())));
        assert!(app.export.is_none() && app.studio.progress.is_none());
        let _ = app.update(Message::StudioRender);
        assert_eq!(app.exports, first + 1);
    }

    #[test]
    fn quitting_asks_about_an_export_and_waits_for_every_render() {
        let mut app = app();
        app.window_id = Some(window::Id::unique());
        open_in_studio(&mut app, "one.mp4");
        let _ = app.update(Message::StudioRender);
        let _ = app.update(Message::StudioPlayerToggle);
        assert_eq!(app.preview_renders, 1);
        let _ = app.quit();
        assert!(app.notice.contains("Quit again"), "{}", app.notice);
        assert!(!app.export.as_ref().unwrap().cancelled() && !app.board.lock().closing);
        let _ = app.quit();
        assert!(app.export.as_ref().unwrap().cancelled() && !app.board.lock().closing);
        let _ = app.update(Message::StudioRendered(
            app.exports,
            Err("Cancelled".into()),
        ));
        // The playback render has not come back yet.
        assert!(!app.board.lock().closing);
        let _ = app.update(Message::StudioPreviewRendered(
            0,
            0,
            Err("Cancelled".into()),
        ));
        assert!(app.board.lock().closing);
    }

    #[test]
    fn a_late_preview_of_the_last_clip_does_not_start_a_second_one() {
        let mut app = app();
        open_in_studio(&mut app, "one.mp4");
        let _ = app.update(Message::StudioPlayerToggle);
        let _ = app.update(Message::EditClip("two.mp4".into()));
        open_in_studio(&mut app, "two.mp4");
        let _ = app.update(Message::StudioPlayerToggle);
        assert!(app.studio.preparing && app.preview_renders == 2);
        let _ = app.update(Message::StudioPreviewRendered(
            0,
            0,
            Err("Cancelled".into()),
        ));
        assert!(app.studio.preparing && app.preview_renders == 1);
    }

    #[test]
    fn a_finished_drag_is_one_step_and_a_cancelled_one_is_none() {
        use crate::studio::edit::{self, Edge, Grip, Rules};
        let clip = |position_ns, source_in_ns, source_out_ns| TimelineClip {
            position_ns,
            source_in_ns,
            source_out_ns,
            extra: None,
        };
        let project = Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 20 * S,
            clips: vec![clip(0, 0, 5 * S), clip(5 * S, 5 * S, 20 * S)],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: Default::default(),
            framing: None,
            export: Default::default(),
        };
        let mut app = app();
        app.studio.project = Some(project.clone());
        let drag = |edge, to: u64| {
            let grip = Grip {
                target: Selected::Part(0),
                edge,
                at: 5 * S,
            };
            let rules = Rules {
                reach: 0,
                playhead: 0,
                music_ns: 0,
            };
            let draft = edit::drag(&project, &[Selected::Part(0)], grip, to as i64, &rules);
            Message::StudioDrag(Some(Box::new(draft)))
        };
        let _ = app.update(Message::StudioScrub(4 * S, None));
        let _ = app.update(drag(Edge::End, 3 * S));
        assert_eq!(app.studio.project, Some(project.clone()), "only a draft");
        // Keys that would change the project wait until the pointer lets go.
        key(&mut app, Named::Delete);
        let _ = app.update(Message::StudioDrag(None));
        let _ = app.update(Message::StudioDrop);
        assert_eq!(app.studio.project, Some(project.clone()));

        for to in [4 * S, 3 * S, 2 * S] {
            let _ = app.update(drag(Edge::End, to));
        }
        let _ = app.update(Message::StudioDrop);
        let trimmed = app.studio.project.clone().unwrap();
        assert_eq!(trimmed.timeline_duration_ns(), 17 * S);
        assert!(app.studio.playhead < 2 * S, "at the cut");
        let _ = app.update(Message::StudioUndo);
        assert_eq!(app.studio.project, Some(project.clone()), "in one step");
        let _ = app.update(Message::StudioRedo);
        assert_eq!(app.studio.project, Some(trimmed));
        let _ = app.update(Message::StudioUndo);

        // Moved behind the other part, it stays selected under its new number.
        let _ = app.update(drag(Edge::Whole, 19 * S));
        let _ = app.update(Message::StudioDrop);
        assert_eq!(app.studio.selected, Selected::Part(1));
        // The magnet can be undone, snapping is a setting.
        let _ = app.update(Message::StudioMagnet(false));
        let _ = app.update(Message::StudioSnap(false));
        let _ = app.update(Message::StudioUndo);
        let now = app.studio.project.as_ref().unwrap();
        assert!(now.magnet && !now.snap);
        // Several things are removed in one step, but never the whole video.
        let _ = app.update(Message::StudioAlso(Selected::Part(0)));
        let _ = app.update(Message::StudioDelete);
        assert_eq!(app.studio.project.as_ref().unwrap().clips.len(), 2);
    }

    #[test]
    fn studio_edits_close_gaps_and_can_be_undone() {
        let mut app = app();
        app.studio.project = Some(Project {
            version: 1,
            media: "clip.mp4".into(),
            duration_ns: 20 * S,
            clips: vec![TimelineClip {
                position_ns: 0,
                source_in_ns: 0,
                source_out_ns: 20 * S,
                extra: None,
            }],
            magnet: true,
            snap: true,
            master_volume: 100,
            audio_tracks: Vec::new(),
            creative: Default::default(),
            framing: None,
            export: Default::default(),
        });
        let spans = |app: &App| -> Vec<_> {
            let clips = &app.studio.project.as_ref().unwrap().clips;
            clips
                .iter()
                .map(|clip| {
                    (
                        clip.position_ns / S,
                        clip.source_in_ns / S,
                        clip.source_out_ns / S,
                    )
                })
                .collect()
        };
        for at in [5, 12] {
            let _ = app.update(Message::StudioScrub(at * S, None));
            let _ = app.update(Message::StudioSplit);
        }
        assert_eq!(spans(&app), [(0, 0, 5), (5, 5, 12), (12, 12, 20)]);
        let _ = app.update(Message::StudioTrim(0, S, 5 * S));
        assert_eq!(spans(&app), [(0, 1, 5), (4, 5, 12), (11, 12, 20)]);
        let _ = app.update(Message::StudioSelect(Selected::Part(1)));
        let _ = app.update(Message::StudioDelete);
        assert_eq!(spans(&app), [(0, 1, 5), (4, 12, 20)]);

        // Dragging a title about is one step to undo, and shortening keeps it inside.
        let _ = app.update(Message::StudioScrub(9 * S, None));
        let _ = app.update(Message::StudioAdd(studio::Adding::Text));
        for x in [100, 200, 300] {
            let _ = app.update(Message::StudioPlace(0, x, 50, None));
        }
        let _ = app.update(Message::StudioPlaced);
        let _ = app.update(Message::StudioTrim(1, 12 * S, 15 * S));
        let project = app.studio.project.as_ref().unwrap();
        assert_eq!(project.timeline_duration_ns(), 7 * S);
        assert!(project.validate().is_ok());
        for _ in 0..2 {
            let _ = app.update(Message::StudioUndo);
        }
        let creative = &app.studio.project.as_ref().unwrap().creative;
        let crate::studio::creative::Overlay::Text(title) = &creative.overlays[0] else {
            panic!("the title is gone");
        };
        assert_ne!(title.x, 100, "one undo takes the whole drag back");
        for _ in 0..5 {
            let _ = app.update(Message::StudioUndo);
        }
        assert_eq!(spans(&app), [(0, 0, 20)]);
        // The last part stays.
        let _ = app.update(Message::StudioDelete);
        assert_eq!(spans(&app).len(), 1);
    }
}
