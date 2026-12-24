mod library;
mod preferences;

use crate::recorder::{AudioTrackMode, BUFFER_BYTES, Settings};
use crate::{Command, Status, smart_export, studio::Project};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{
    button, checkbox, column, container, image, pick_list, responsive, row, scrollable, slider,
    text, text_input,
};
use iced::{Border, Element, Length, Subscription, Task, Theme, theme};
use library::{Clip, Preview};
use preferences::Preferences;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub fn run(sender: mpsc::UnboundedSender<Command>, status: Arc<Mutex<Status>>) -> iced::Result {
    iced::application(
        move || {
            (
                App::new(sender.clone(), status.clone()),
                Task::batch([
                    blocking(preferences::load, Message::Loaded),
                    iced::system::theme().map(Message::SystemTheme),
                ]),
            )
        },
        App::update,
        App::view,
    )
    .subscription(App::subscription)
    .theme(|app: &App| app.prefs.theme(app.system_dark))
    .title("Lith")
    .run()
}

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
    Home,
    Clips,
    Settings,
    Studio,
}

#[derive(Debug, Clone, Copy)]
enum Field {
    Duration,
    Fps,
    Bitrate,
    Resolution,
    Output,
    Encoder,
    Shortcut,
    AudioSource,
    MicrophoneSource,
    MicrophoneVolume,
    Prefix,
    ExportPresets,
}

#[derive(Debug, Clone)]
struct Form {
    duration: String,
    fps: String,
    bitrate: String,
    resolution: String,
    output: String,
    encoder: String,
    shortcut: String,
    audio: bool,
    audio_source: String,
    microphone: crate::recorder::MicrophoneSettings,
    microphone_volume: String,
    audio_tracks: AudioTrackMode,
    prefix: String,
    export_presets: String,
    mode: String,
    accent: String,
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
            shortcut: s.shortcut.clone(),
            audio: s.audio,
            audio_source: s.audio_source.clone(),
            microphone: s.microphone.clone(),
            microphone_volume: s.microphone.volume.to_string(),
            audio_tracks: s.audio_tracks,
            prefix: s.filename_prefix.clone(),
            export_presets: prefs.export_presets.join(", "),
            mode: prefs.mode.clone(),
            accent: prefs.accent.clone(),
        }
    }
}

impl Form {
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
        let prefs = Preferences {
            settings: Settings {
                output: self.output.clone().into(),
                duration: self.duration.parse().map_err(|_| "Invalid duration")?,
                fps: self.fps.parse().map_err(|_| "Invalid FPS")?,
                bitrate: self.bitrate.parse().map_err(|_| "Invalid bitrate")?,
                width,
                height,
                encoder: self.encoder.clone(),
                shortcut: self.shortcut.clone(),
                audio: self.audio,
                audio_source: self.audio_source.clone(),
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
    Key(keyboard::Event),
    Loaded(Result<Preferences, String>),
    SystemTheme(theme::Mode),
    Navigate(Tab),
    Start,
    Stop,
    Save,
    Field(Field, String),
    Audio(bool),
    Microphone(bool),
    MicrophoneMute(bool),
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
    Mode(String),
    Accent(String),
    Apply,
    Applied(Result<Preferences, String>),
    Scanned(u64, Result<Vec<Clip>, String>),
    Previewed(u64, PathBuf, Result<Preview, String>),
    Select(PathBuf),
    Search(String),
    Sort(String),
    MoreClips,
    RenameText(String),
    Rename,
    ConfirmDelete,
    CancelDelete,
    Delete,
    Open(PathBuf),
    Opened(Result<(), String>),
    ActionDone(Result<(), String>),
    ExportTarget(String),
    ExportEncoder(&'static str),
    Compress,
    Compressed(Result<(PathBuf, u64, String), String>),
    EditClip(PathBuf),
    ProjectLoaded(Result<(Project, Preview), String>),
    StudioSeek(f64),
    StudioSeekReleased,
    StudioPreviewed(u64, Result<Preview, String>),
    StudioTrimIn(String),
    StudioTrimOut(String),
    StudioSaveTrim,
    StudioSaved(Result<Project, String>),
    StudioRender,
    StudioRendered(Result<PathBuf, String>),
    StudioBack,
}

struct App {
    sender: mpsc::UnboundedSender<Command>,
    status: Arc<Mutex<Status>>,
    shown: Status,
    prefs: Preferences,
    form: Form,
    system_dark: bool,
    ready: bool,
    saving: bool,
    acting: bool,
    scanning: bool,
    rescan: bool,
    preview_busy: bool,
    tab: Tab,
    notice: String,
    clips: Vec<Clip>,
    previews: HashMap<PathBuf, Result<Preview, String>>,
    selected: Option<PathBuf>,
    search: String,
    sort: String,
    visible_clips: usize,
    rename: String,
    confirm_delete: bool,
    loading: bool,
    generation: u64,
    revision: u64,
    export_target: String,
    compression: Option<Arc<Mutex<String>>>,
    export_encoder: &'static str,
    compression_notice: String,
    project: Option<Project>,
    studio_preview: Option<Result<Preview, String>>,
    studio_seek_ns: u64,
    studio_generation: u64,
    studio_loading: bool,
    studio_saving: bool,
    studio_rendering: bool,
    studio_rendered: Option<PathBuf>,
    trim_in: String,
    trim_out: String,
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
    fn new(sender: mpsc::UnboundedSender<Command>, status: Arc<Mutex<Status>>) -> Self {
        let prefs = Preferences::default();
        Self {
            sender,
            status,
            shown: Status::default(),
            form: Form::from(&prefs),
            prefs,
            system_dark: true,
            ready: false,
            saving: false,
            acting: false,
            scanning: false,
            rescan: false,
            preview_busy: false,
            tab: Tab::Home,
            notice: String::new(),
            clips: Vec::new(),
            previews: HashMap::new(),
            selected: None,
            search: String::new(),
            sort: "Newest".into(),
            visible_clips: 50,
            rename: String::new(),
            confirm_delete: false,
            loading: true,
            generation: 0,
            revision: 0,
            export_target: "10".into(),
            compression: None,
            export_encoder: "Auto",
            compression_notice: String::new(),
            project: None,
            studio_preview: None,
            studio_seek_ns: 0,
            studio_generation: 0,
            studio_loading: false,
            studio_saving: false,
            studio_rendering: false,
            studio_rendered: None,
            trim_in: String::new(),
            trim_out: String::new(),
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

    fn scan(&mut self) -> Task<Message> {
        self.selected = None;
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
        self.previews.clear();
        blocking(
            move || library::scan(&dir),
            move |r| Message::Scanned(generation, r),
        )
    }

    fn preview_next(&mut self) -> Task<Message> {
        let mut paths: Vec<_> = self.clips.iter().take(3).map(|c| c.path.clone()).collect();
        if let Some(path) = &self.selected {
            paths.retain(|p| p != path);
            paths.insert(0, path.clone());
        }
        self.previews.retain(|path, _| paths.contains(path));
        if self.preview_busy || self.loading {
            return Task::none();
        }
        let Some(path) = paths.into_iter().find(|p| !self.previews.contains_key(p)) else {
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

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Key(keyboard::Event::KeyPressed {
                key,
                modifiers,
                repeat: false,
                ..
            }) => {
                if key == Key::Named(Named::Tab) && !modifiers.control() {
                    return if modifiers.shift() {
                        iced::widget::operation::focus_previous()
                    } else {
                        iced::widget::operation::focus_next()
                    };
                }
                if modifiers.control()
                    && let Key::Character(key) = &key
                {
                    let message = match key.as_str() {
                        "1" => Some(Message::Navigate(Tab::Home)),
                        "2" => Some(Message::Navigate(Tab::Clips)),
                        "3" => Some(Message::Navigate(Tab::Settings)),
                        "4" if self.tab == Tab::Studio => Some(Message::StudioBack),
                        "s" if self.tab == Tab::Settings => Some(Message::Apply),
                        "s" if self.shown.available_seconds > 0.0 && !self.shown.exporting => {
                            Some(Message::Save)
                        }
                        "r" if self.tab == Tab::Home
                            && self.ready
                            && self.shown.state == "Stopped" =>
                        {
                            Some(Message::Start)
                        }
                        "r" if self.tab == Tab::Home && self.shown.state == "Recording" => {
                            Some(Message::Stop)
                        }
                        "f" if self.tab == Tab::Clips => {
                            return iced::widget::operation::focus("clip-search");
                        }
                        _ => None,
                    };
                    if let Some(message) = message {
                        return self.update(message);
                    }
                }
                if self.tab == Tab::Clips {
                    if key == Key::Named(Named::Delete)
                        && self.selected.is_some()
                        && !self.confirm_delete
                    {
                        return self.update(Message::ConfirmDelete);
                    }
                    if key == Key::Named(Named::Escape) && self.confirm_delete {
                        return self.update(Message::CancelDelete);
                    }
                    if key == Key::Named(Named::Enter) && self.confirm_delete {
                        return self.update(Message::Delete);
                    }
                    if let Key::Named(Named::ArrowUp | Named::ArrowDown) = key
                        && let Some(path) = self.adjacent_clip(key == Key::Named(Named::ArrowDown))
                    {
                        return self.update(Message::Select(path));
                    }
                    if key == Key::Named(Named::Enter)
                        && !self.confirm_delete
                        && let Some(path) = self.selected.clone()
                    {
                        return self.update(Message::Open(path));
                    }
                }
            }
            Message::Tick => {
                let shown = self.status.lock().unwrap().clone();
                if shown.notice != self.shown.notice {
                    self.notice.clear();
                }
                self.shown = shown;
                if self.shown.export_revision != self.revision {
                    self.revision = self.shown.export_revision;
                    return self.scan();
                }
            }
            Message::Loaded(result) => {
                self.ready = true;
                match result {
                    Ok(prefs) => {
                        self.form = Form::from(&prefs);
                        self.prefs = prefs;
                    }
                    Err(e) => self.notice = format!("Could not load preferences: {e}"),
                }
                return self.scan();
            }
            Message::SystemTheme(mode) => self.system_dark = mode != theme::Mode::Light,
            Message::Navigate(tab) => {
                self.tab = tab;
                self.notice.clear();
                self.confirm_delete = false;
                #[cfg(windows)]
                if tab == Tab::Settings {
                    self.audio_devices = None;
                    self.microphone_devices = None;
                    return Task::batch([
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
                if tab == Tab::Settings {
                    self.pulse_microphones = None;
                    self.audio_applications = None;
                    return Task::batch([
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
                if tab == Tab::Clips && self.ready {
                    return self.scan();
                }
            }
            Message::EditClip(path) if !self.acting && !self.loading => {
                self.tab = Tab::Studio;
                self.project = None;
                self.studio_preview = None;
                self.studio_loading = true;
                self.studio_seek_ns = 0;
                return blocking(
                    move || {
                        let duration = library::duration_ns(&path)?;
                        let project = Project::open_or_create(path.clone(), duration)?;
                        let preview = library::preview_at(&path, 0)?;
                        Ok((project, preview))
                    },
                    Message::ProjectLoaded,
                );
            }
            Message::ProjectLoaded(result) => {
                self.studio_loading = false;
                match result {
                    Ok((project, preview)) => {
                        self.studio_seek_ns = 0;
                        if let Some(clip) = project.clips.first() {
                            self.trim_in = format!("{:.3}", clip.source_in_ns as f64 / 1e9);
                            self.trim_out = format!("{:.3}", clip.source_out_ns as f64 / 1e9);
                        }
                        self.project = Some(project);
                        self.studio_preview = Some(Ok(preview));
                    }
                    Err(error) => self.notice = format!("Could not open Studio project: {error}"),
                }
            }
            Message::StudioSeek(value) => {
                self.studio_seek_ns = (value.max(0.0) * 1_000_000_000.0) as u64;
            }
            Message::StudioSeekReleased => {
                let Some(project) = &self.project else {
                    return Task::none();
                };
                let path = project.media.clone();
                let seek = self.studio_seek_ns.min(project.duration_ns);
                self.studio_generation += 1;
                let generation = self.studio_generation;
                self.studio_loading = true;
                return blocking(
                    move || library::preview_at(&path, seek),
                    move |result| Message::StudioPreviewed(generation, result),
                );
            }
            Message::StudioPreviewed(generation, result)
                if generation == self.studio_generation =>
            {
                self.studio_loading = false;
                self.studio_preview = Some(result);
            }
            Message::StudioTrimIn(value) => self.trim_in = value,
            Message::StudioTrimOut(value) => self.trim_out = value,
            Message::StudioSaveTrim if !self.studio_saving => {
                let Some(mut project) = self.project.clone() else {
                    return Task::none();
                };
                let parse_time = |value: &str| {
                    let seconds = value
                        .parse::<f64>()
                        .map_err(|_| "Trim time must be seconds".to_owned())?;
                    if !seconds.is_finite()
                        || seconds < 0.0
                        || seconds > project.duration_ns as f64 / 1e9
                    {
                        return Err("Trim times must be within the clip duration".to_owned());
                    }
                    Ok((seconds * 1e9).round() as u64)
                };
                let (start, end) = match (parse_time(&self.trim_in), parse_time(&self.trim_out)) {
                    (Ok(start), Ok(end)) => (start, end),
                    (Err(error), _) | (_, Err(error)) => {
                        self.notice = error;
                        return Task::none();
                    }
                };
                if let Err(error) = project.set_trim(start, end) {
                    self.notice = error;
                    return Task::none();
                }
                self.studio_saving = true;
                return blocking(
                    move || {
                        project.save()?;
                        Ok(project)
                    },
                    Message::StudioSaved,
                );
            }
            Message::StudioSaved(result) => {
                self.studio_saving = false;
                match result {
                    Ok(project) => {
                        self.trim_in = format!("{:.3}", project.clips[0].source_in_ns as f64 / 1e9);
                        self.trim_out =
                            format!("{:.3}", project.clips[0].source_out_ns as f64 / 1e9);
                        self.project = Some(project);
                        self.notice = "Trim saved to the project.".into();
                    }
                    Err(error) => self.notice = format!("Could not save trim: {error}"),
                }
            }
            Message::StudioRender if !self.studio_rendering && !self.studio_saving => {
                let Some(project) = self.project.clone() else {
                    return Task::none();
                };
                self.studio_rendering = true;
                self.studio_rendered = None;
                return blocking(
                    move || crate::studio::render_trim(&project),
                    Message::StudioRendered,
                );
            }
            Message::StudioRendered(result) => {
                self.studio_rendering = false;
                match result {
                    Ok(path) => {
                        self.notice = format!("Rendered {}", clip_name(&path));
                        self.studio_rendered = Some(path);
                    }
                    Err(error) => self.notice = format!("Could not render clip: {error}"),
                }
            }
            Message::StudioBack => {
                self.tab = Tab::Clips;
                self.studio_loading = false;
            }
            Message::Start => {
                let _ = self
                    .sender
                    .send(Command::Start(self.prefs.settings.clone()));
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
                Field::Shortcut => self.form.shortcut = value,
                Field::AudioSource => self.form.audio_source = value,
                Field::MicrophoneSource => self.form.microphone.source = value,
                Field::MicrophoneVolume => self.form.microphone_volume = value,
                Field::Prefix => self.form.prefix = value,
                Field::ExportPresets => self.form.export_presets = value,
            },
            Message::Audio(v) => self.form.audio = v,
            Message::Microphone(v) => self.form.microphone.enabled = v,
            Message::MicrophoneMute(v) => {
                self.form.microphone.muted = v;
                if self.tab == Tab::Home && self.ready && !self.saving {
                    let mut prefs = self.prefs.clone();
                    prefs.settings.microphone.muted = v;
                    self.saving = true;
                    return blocking(
                        move || {
                            preferences::save(&prefs)?;
                            Ok(prefs)
                        },
                        Message::Applied,
                    );
                }
            }
            Message::AudioTracks(v) => self.form.audio_tracks = v,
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
            Message::Mode(v) => self.form.mode = v,
            Message::Accent(v) => self.form.accent = v,
            Message::Apply if self.ready => match self.form.preferences() {
                Ok(prefs) if !self.saving => {
                    self.saving = true;
                    return blocking(
                        move || {
                            preferences::save(&prefs)?;
                            Ok(prefs)
                        },
                        Message::Applied,
                    );
                }
                Ok(_) => {}
                Err(e) => self.notice = e,
            },
            Message::Applied(result) => {
                self.saving = false;
                match result {
                    Ok(prefs) => {
                        let changed = self.prefs.settings.output != prefs.settings.output;
                        self.prefs = prefs;
                        self.notice =
                            "Settings saved. Recording changes apply on next start.".into();
                        if changed {
                            self.selected = None;
                            return self.scan();
                        }
                    }
                    Err(e) => self.notice = format!("Could not save settings: {e}"),
                }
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
                        self.clips = clips;
                        if self
                            .selected
                            .as_ref()
                            .is_some_and(|p| !self.clips.iter().any(|c| &c.path == p))
                        {
                            self.selected = None;
                        }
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
            Message::Select(path) => {
                if self.loading || !self.clips.iter().any(|c| c.path == path) {
                    return Task::none();
                }
                self.tab = Tab::Clips;
                self.rename = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into();
                self.selected = Some(path.clone());
                self.confirm_delete = false;
                return self.preview_next();
            }
            Message::Search(s) => {
                self.search = s;
                self.visible_clips = 50;
            }
            Message::Sort(s) => {
                self.sort = s;
                self.visible_clips = 50;
            }
            Message::MoreClips => self.visible_clips = self.visible_clips.saturating_add(50),
            Message::RenameText(s) => self.rename = s,
            Message::Rename if !self.acting && !self.loading => {
                if let Some(clip) = self
                    .clips
                    .iter()
                    .find(|c| Some(&c.path) == self.selected.as_ref())
                    .cloned()
                {
                    self.acting = true;
                    self.confirm_delete = false;
                    let dir = self.prefs.settings.output.clone();
                    let name = self.rename.clone();
                    return blocking(
                        move || library::rename(&dir, &clip, &name),
                        Message::ActionDone,
                    );
                }
            }
            Message::ConfirmDelete if !self.acting && !self.loading => self.confirm_delete = true,
            Message::CancelDelete => self.confirm_delete = false,
            Message::Delete if self.confirm_delete && !self.acting && !self.loading => {
                if let Some(clip) = self
                    .clips
                    .iter()
                    .find(|c| Some(&c.path) == self.selected.as_ref())
                    .cloned()
                {
                    self.acting = true;
                    self.confirm_delete = false;
                    let dir = self.prefs.settings.output.clone();
                    return blocking(move || library::delete(&dir, &clip), Message::ActionDone);
                }
            }
            Message::ExportTarget(value) => self.export_target = value,
            Message::ExportEncoder(mode) => self.export_encoder = mode,
            Message::Compress if !self.acting && !self.loading && !self.confirm_delete => {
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
            _ => {}
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            iced::time::every(std::time::Duration::from_millis(250)).map(|_| Message::Tick),
            iced::system::theme_changes().map(Message::SystemTheme),
            keyboard::listen().map(Message::Key),
        ])
    }

    fn view(&self) -> Element<'_, Message> {
        responsive(move |size| {
            let body = match self.tab {
                Tab::Home => self.home(size.width),
                Tab::Clips => self.clips_view(size.width),
                Tab::Settings if !self.ready => text("Loading settings…").into(),
                Tab::Settings => self.settings_view(size.width),
                Tab::Studio => self.studio_view(size.width),
            };
            let nav = row![
                self.nav_button("Home", Tab::Home),
                self.nav_button("Clips", Tab::Clips),
                self.nav_button("Settings", Tab::Settings),
            ]
            .spacing(6);
            column![
                scrollable(container(body).max_width(1080).center_x(Length::Fill))
                    .height(Length::Fill),
                container(container(nav).padding(5).style(surface))
                    .center_x(Length::Fill)
                    .padding(12),
            ]
            .height(Length::Fill)
            .into()
        })
        .into()
    }

    fn nav_button(&self, label: &'static str, tab: Tab) -> Element<'_, Message> {
        let b = button(text(label).size(15))
            .padding([10, 19])
            .style(if self.tab == tab { primary } else { quiet })
            .on_press(Message::Navigate(tab));
        b.into()
    }

    fn home(&self, width: f32) -> Element<'_, Message> {
        let ready = self.shown.available_seconds > 0.0;
        let running = self.shown.state == "Recording";
        let stopped = self.shown.state == "Stopped";
        let failed = self.shown.state == "Recording failed";
        let duration = self.shown.target_seconds;
        let status = column![
            text("Replay buffer").size(14),
            text(if running && ready {
                "Ready to save"
            } else {
                &self.shown.state
            })
            .size(34),
            text(if duration > 0 {
                format!(
                    "{:.1}s / {}s available",
                    self.shown.available_seconds, duration
                )
            } else {
                "Start a buffer to capture your desktop.".into()
            })
            .size(16),
            iced::widget::progress_bar(
                0.0..=f32::from(duration.max(1) as u16),
                self.shown.available_seconds as f32
            )
            .girth(7),
            row![
                button(if self.shown.exporting {
                    "Saving…"
                } else {
                    "Save clip"
                })
                .padding([9, 14])
                .style(if ready { primary } else { quiet })
                .on_press_maybe((ready && !self.shown.exporting).then_some(Message::Save)),
                if stopped {
                    button("Start buffer")
                        .padding([9, 14])
                        .style(if ready { quiet } else { primary })
                        .on_press_maybe(self.ready.then_some(Message::Start))
                } else {
                    button(if failed {
                        "Discard buffer"
                    } else {
                        "Stop buffer"
                    })
                    .padding([9, 14])
                    .style(quiet)
                    .on_press(Message::Stop)
                },
            ]
            .spacing(8),
            if self.prefs.settings.microphone.enabled {
                checkbox(self.prefs.settings.microphone.muted)
                    .label("Mute microphone")
                    .on_toggle(Message::MicrophoneMute)
            } else {
                checkbox(self.prefs.settings.microphone.muted)
                    .label("Microphone disabled · enable it in Settings")
            },
        ]
        .spacing(12);
        let details = card(
            column![
                text("Capture details").size(20),
                text(format!(
                    "Encoder  ·  {}",
                    if self.shown.encoder.is_empty() {
                        "—"
                    } else {
                        &self.shown.encoder
                    }
                )),
                text(format!(
                    "Audio  ·  {}",
                    if self.shown.audio.is_empty() {
                        "—"
                    } else {
                        &self.shown.audio
                    }
                )),
                text(format!(
                    "Save shortcut  ·  {}",
                    if cfg!(windows) && self.shown.shortcut_hint.is_empty() {
                        "Ctrl+S in Lith"
                    } else if self.shown.shortcut_hint.is_empty() {
                        "Unbound"
                    } else {
                        &self.shown.shortcut_hint
                    }
                )),
                text(format!(
                    "Buffer storage  ·  {:.1} MiB",
                    self.shown.buffer_bytes as f64 / 1048576.0
                )),
            ]
            .spacing(7),
        );
        let recent: Element<'_, Message> = if self.loading {
            column![text("Loading recent clips…")].into()
        } else if self.clips.is_empty() {
            column![
                text("No saved clips yet."),
                button("Browse clips")
                    .style(button::secondary)
                    .on_press(Message::Navigate(Tab::Clips))
            ]
            .spacing(8)
            .into()
        } else {
            let tiles: Vec<Element<'_, Message>> = self
                .clips
                .iter()
                .take(3)
                .map(|clip| {
                    let mut tile = column![].spacing(6);
                    if let Some(Ok(preview)) = self.previews.get(&clip.path) {
                        tile = tile.push(image(preview.image.clone()).width(160).height(90));
                    } else {
                        tile = tile.push(
                            container(text("Preview unavailable").size(12))
                                .width(160)
                                .height(90)
                                .center_x(160)
                                .center_y(90)
                                .style(container::rounded_box),
                        );
                    }
                    tile.push(
                        button(text(clip_name(&clip.path)).size(14))
                            .style(button::text)
                            .on_press(Message::Select(clip.path.clone())),
                    )
                    .into()
                })
                .collect();
            if width < 600.0 {
                column(tiles).spacing(10).into()
            } else {
                row(tiles).spacing(12).into()
            }
        };
        let replay: Element<'_, Message> = if width >= 760.0 {
            row![
                container(card(status)).width(Length::FillPortion(2)),
                container(details).width(Length::FillPortion(1))
            ]
            .spacing(14)
            .into()
        } else {
            column![card(status), details].spacing(12).into()
        };
        column![
            heading("Lith", "Instant replay"),
            replay,
            self.feedback(),
            if let Some(path) = &self.shown.last_export {
                row![
                    text(format!("Last saved · {}", clip_name(path))).size(14),
                    button("Open")
                        .style(quiet)
                        .on_press(Message::Open(path.clone())),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
            } else {
                row![]
            },
            text("Recent clips").size(22),
            recent,
        ]
        .spacing(16)
        .padding(20)
        .width(Length::Fill)
        .into()
    }

    fn filtered_clips(&self) -> Vec<&Clip> {
        let query = self.search.to_lowercase();
        let mut clips: Vec<_> = self
            .clips
            .iter()
            .filter(|c| clip_name(&c.path).to_lowercase().contains(&query))
            .collect();
        match self.sort.as_str() {
            "Name" => clips.sort_by_key(|c| clip_name(&c.path).to_lowercase()),
            "Largest" => clips.sort_by_key(|c| std::cmp::Reverse(c.size)),
            _ => {}
        }
        clips
    }

    fn adjacent_clip(&self, forward: bool) -> Option<PathBuf> {
        let clips = self.filtered_clips();
        let next = match clips
            .iter()
            .position(|clip| self.selected.as_ref() == Some(&clip.path))
        {
            Some(index) if forward => index.saturating_add(1).min(clips.len().saturating_sub(1)),
            Some(index) => index.saturating_sub(1),
            None => 0,
        };
        clips.get(next).map(|clip| clip.path.clone())
    }

    fn clips_view(&self, width: f32) -> Element<'_, Message> {
        let clips = self.filtered_clips();
        let mut list = column![].spacing(6);
        for clip in clips.iter().take(self.visible_clips) {
            let selected = self.selected.as_ref() == Some(&clip.path);
            let thumbnail: Element<'_, Message> = match self.previews.get(&clip.path) {
                Some(Ok(preview)) => image(preview.image.clone()).width(72).height(41).into(),
                _ => container(text("Video").size(11))
                    .center_x(72)
                    .center_y(41)
                    .style(surface)
                    .into(),
            };
            list = list.push(
                button(
                    row![
                        thumbnail,
                        column![
                            text(clip_name(&clip.path)).size(15),
                            text(format!(
                                "{:.1} MiB · {}",
                                clip.size as f64 / 1048576.0,
                                clip_date(clip)
                            ))
                            .size(12)
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                    ]
                    .spacing(12)
                    .align_y(iced::Alignment::Center),
                )
                .width(Length::Fill)
                .padding(10)
                .style(if selected { primary } else { quiet })
                .on_press(Message::Select(clip.path.clone())),
            );
        }
        if clips.len() > self.visible_clips {
            list = list.push(
                button("Show more clips")
                    .style(quiet)
                    .on_press(Message::MoreClips),
            );
        }
        let detail = if let Some(path) = &self.selected {
            let mut pane = column![text(clip_name(path)).size(21)].spacing(10);
            if let Some(clip) = self.clips.iter().find(|c| &c.path == path) {
                pane = pane.push(text(clip_date(clip)).size(13));
            }
            match self.previews.get(path) {
                Some(Ok(preview)) => {
                    pane = pane
                        .push(image(preview.image.clone()).width(320).height(180))
                        .push(text(&preview.info).size(14));
                }
                Some(Err(e)) => pane = pane.push(text(format!("Preview unavailable: {e}"))),
                None => pane = pane.push(text("Loading preview…")),
            }
            pane = pane.push(
                row![
                    button("Open").on_press(Message::Open(path.clone())),
                    button("Edit clip")
                        .style(button::secondary)
                        .on_press(Message::EditClip(path.clone())),
                    button("Folder")
                        .style(button::secondary)
                        .on_press(Message::Open(self.prefs.settings.output.clone())),
                ]
                .spacing(8),
            );
            pane = pane
                .push(text("Smart Export").size(17))
                .push(
                    pick_list(
                        self.prefs
                            .export_presets
                            .iter()
                            .map(|size| format!("{size} MB"))
                            .collect::<Vec<_>>(),
                        None::<String>,
                        |value| Message::ExportTarget(value.trim_end_matches(" MB").to_owned()),
                    )
                    .placeholder("Size presets"),
                )
                .push(text("Export encoder").size(14))
                .push(pick_list(
                    ["Auto", "Hardware", "Software"],
                    Some(self.export_encoder),
                    Message::ExportEncoder,
                ))
                .push(text("Maximum file size (MB)").size(14))
                .push(text_input("Target MB", &self.export_target).on_input(Message::ExportTarget))
                .push(
                    button("Export compressed copy")
                        .style(button::secondary)
                        .on_press_maybe(
                            (!self.acting && !self.loading && !self.confirm_delete)
                                .then_some(Message::Compress),
                        ),
                );
            pane = pane
                .push(text("Rename clip").size(14))
                .push(
                    text_input("Clip name", &self.rename)
                        .on_input(Message::RenameText)
                        .on_submit_maybe(
                            (!self.confirm_delete
                                && !self.acting
                                && !self.loading
                                && library::valid_name(&self.rename))
                            .then_some(Message::Rename),
                        ),
                )
                .push(
                    button("Rename").style(button::secondary).on_press_maybe(
                        (!self.acting && !self.loading && library::valid_name(&self.rename))
                            .then_some(Message::Rename),
                    ),
                );
            if self.confirm_delete {
                pane = pane.push(text("Permanently delete this clip?")).push(
                    row![
                        button("Delete permanently")
                            .style(button::danger)
                            .on_press(Message::Delete),
                        button("Cancel")
                            .style(button::secondary)
                            .on_press(Message::CancelDelete)
                    ]
                    .spacing(8),
                );
            } else {
                pane = pane.push(button("Delete clip").style(button::danger).on_press_maybe(
                    (!self.acting && !self.loading).then_some(Message::ConfirmDelete),
                ));
            }
            card(pane)
        } else {
            card(
                column![
                    text("Clip details").size(20),
                    text("Select a clip to inspect it.")
                ]
                .spacing(8),
            )
        };
        let library = if self.loading {
            column![text("Loading clips…")].into()
        } else if self.clips.is_empty() {
            card(
                column![
                    text("No clips found"),
                    text("Saved MP4 clips appear in your output folder.")
                ]
                .spacing(6),
            )
        } else if clips.is_empty() {
            card(column![text("No matching clips.")].spacing(6))
        } else {
            list.into()
        };
        let panes: Element<'_, Message> = if width >= 800.0 {
            row![
                container(library).width(Length::FillPortion(3)),
                container(detail).width(Length::FillPortion(2))
            ]
            .spacing(16)
            .into()
        } else if self.selected.is_some() {
            column![detail, library].spacing(12).into()
        } else {
            library
        };
        column![
            heading("Clips", "Local recording library"),
            row![
                text_input("Search clips", &self.search)
                    .id("clip-search")
                    .on_input(Message::Search)
                    .width(Length::Fill),
                pick_list(
                    ["Newest", "Name", "Largest"],
                    Some(self.sort.as_str()),
                    |s| Message::Sort(s.into())
                ),
                button("Folder")
                    .style(button::secondary)
                    .on_press(Message::Open(self.prefs.settings.output.clone())),
            ]
            .spacing(8),
            panes,
            self.feedback(),
        ]
        .spacing(16)
        .padding(20)
        .width(Length::Fill)
        .into()
    }

    fn studio_view(&self, width: f32) -> Element<'_, Message> {
        let Some(project) = &self.project else {
            return column![
                heading("Lith Studio", "Preparing clip project"),
                text(if self.studio_loading {
                    "Loading media and project…"
                } else {
                    "Select a clip from the library to begin."
                }),
                button("Back to clips").on_press(Message::StudioBack),
                self.feedback(),
            ]
            .spacing(14)
            .padding(20)
            .into();
        };
        let duration = project.duration_ns as f64 / 1_000_000_000.0;
        let current = self.studio_seek_ns as f64 / 1_000_000_000.0;
        let preview: Element<'_, Message> = match &self.studio_preview {
            Some(Ok(preview)) => image(preview.image.clone())
                .width(Length::Fill)
                .height(Length::Shrink)
                .into(),
            Some(Err(error)) => text(format!("Preview unavailable: {error}")).into(),
            None if self.studio_loading => text("Loading preview…").into(),
            None => text("Preview unavailable.").into(),
        };
        let rendered: Element<'_, Message> = if let Some(path) = &self.studio_rendered {
            button("Open rendered clip")
                .style(button::secondary)
                .on_press(Message::Open(path.clone()))
                .into()
        } else {
            text("Render output appears beside the source clip")
                .size(13)
                .into()
        };
        column![
            text("Lith Studio").size(30),
            text(clip_name(&project.media)).size(15),
            container(preview)
                .width(Length::Fill)
                .max_width(if width >= 900.0 { 900 } else { 640 }),
            text(format!("{current:.2}s  /  {duration:.2}s")).size(14),
            slider(
                0.0..=duration as f32,
                current.min(duration) as f32,
                |value| Message::StudioSeek(value as f64),
            )
            .on_release(Message::StudioSeekReleased),
            text("Trim range · seconds").size(15),
            row![
                text_input("In", &self.trim_in).on_input(Message::StudioTrimIn),
                text_input("Out", &self.trim_out).on_input(Message::StudioTrimOut),
                button(if self.studio_saving {
                    "Saving…"
                } else {
                    "Save trim"
                })
                .style(button::secondary)
                .on_press_maybe(
                    (!self.studio_saving && !self.studio_rendering)
                        .then_some(Message::StudioSaveTrim)
                ),
            ]
            .spacing(8),
            button(if self.studio_rendering {
                "Rendering…"
            } else {
                "Render saved trim"
            })
            .style(primary)
            .on_press_maybe(
                (!self.studio_saving && !self.studio_rendering).then_some(Message::StudioRender)
            ),
            rendered,
            text("Project saved beside the original clip. Scrubbing updates a frame preview.")
                .size(13),
            button("Back to clips")
                .style(button::secondary)
                .on_press(Message::StudioBack),
            self.feedback(),
        ]
        .spacing(14)
        .padding(20)
        .width(Length::Fill)
        .into()
    }

    fn settings_view(&self, width: f32) -> Element<'_, Message> {
        let field = |label: &'static str, value: &str, key: Field| -> Element<'_, Message> {
            column![
                text(label).size(14),
                text_input(label, value).on_input(move |v| Message::Field(key, v))
            ]
            .spacing(5)
            .width(Length::Fill)
            .into()
        };
        let recording = card(
            column![
                text("Recording").size(22),
                text("Quality preset").size(14),
                row![
                    button("Balanced")
                        .style(button::secondary)
                        .on_press(Message::Field(Field::Bitrate, "6000".into())),
                    button("High")
                        .style(button::secondary)
                        .on_press(Message::Field(Field::Bitrate, "12000".into())),
                    button("Compact")
                        .style(button::secondary)
                        .on_press(Message::Field(Field::Bitrate, "3000".into())),
                ]
                .spacing(6),
                pair(
                    field("Duration (seconds)", &self.form.duration, Field::Duration),
                    field("FPS", &self.form.fps, Field::Fps),
                    width
                ),
                pair(
                    field("Bitrate (kbps)", &self.form.bitrate, Field::Bitrate),
                    field(
                        "Resolution (Source or WIDTHxHEIGHT)",
                        &self.form.resolution,
                        Field::Resolution
                    ),
                    width
                ),
                text("Encoder").size(14),
                pick_list(
                    if cfg!(windows) {
                        &["Auto", "Software", "NVENC"][..]
                    } else {
                        &["Auto", "Software", "VAAPI", "NVENC"][..]
                    },
                    Some(self.form.encoder.as_str()),
                    |v| Message::Field(Field::Encoder, v.into())
                ),
            ]
            .spacing(10),
        );
        #[cfg(windows)]
        let (audio, shortcuts) = {
            let selected = match &self.audio_devices {
                Some(Ok(devices)) => devices
                    .iter()
                    .find(|d| d.id == self.form.audio_source)
                    .cloned(),
                _ => None,
            };
            let mut audio = column![
                text("Audio").size(22),
                checkbox(self.form.audio)
                    .label("Record desktop audio")
                    .on_toggle(Message::Audio),
            ]
            .spacing(10);
            audio = match &self.audio_devices {
                Some(Ok(devices)) => audio.push(
                    pick_list(devices.clone(), selected, |device| {
                        Message::Field(Field::AudioSource, device.id)
                    })
                    .placeholder("Select a playback device"),
                ),
                Some(Err(error)) => {
                    audio.push(text(format!("Could not list playback devices: {error}")))
                }
                None => audio.push(text("Finding playback devices…")),
            };
            let selected_microphone = match &self.microphone_devices {
                Some(Ok(devices)) => devices
                    .iter()
                    .find(|device| device.id == self.form.microphone.source)
                    .cloned(),
                _ => None,
            };
            audio = audio.push(
                checkbox(self.form.microphone.enabled)
                    .label("Record microphone")
                    .on_toggle(Message::Microphone),
            );
            audio = match &self.microphone_devices {
                Some(Ok(devices)) if self.form.microphone.enabled => audio.push(
                    pick_list(devices.clone(), selected_microphone, |device| {
                        Message::Field(Field::MicrophoneSource, device.id)
                    })
                    .placeholder("Select a microphone"),
                ),
                Some(Ok(_)) => audio.push(text(format!(
                    "Microphone device · {} (enable recording to change)",
                    selected_microphone
                        .as_ref()
                        .map_or("Not selected", |device| device.id.as_str())
                ))),
                Some(Err(error)) => {
                    audio.push(text(format!("Could not list microphones: {error}")))
                }
                None => audio.push(text("Finding microphones…")),
            };
            audio = audio
                .push(
                    checkbox(self.form.microphone.muted)
                        .label("Mute microphone")
                        .on_toggle_maybe(
                            self.form
                                .microphone
                                .enabled
                                .then_some(Message::MicrophoneMute),
                        ),
                )
                .push({
                    let volume = text_input(
                        "Microphone recording volume (0–100)",
                        &self.form.microphone_volume,
                    );
                    column![
                        text("Microphone recording volume (0–100)").size(14),
                        volume.on_input_maybe(
                            self.form
                                .microphone
                                .enabled
                                .then_some(|v| { Message::Field(Field::MicrophoneVolume, v) })
                        ),
                    ]
                    .spacing(5)
                })
                .push(text("Audio tracks").size(14))
                .push(pick_list(
                    [
                        AudioTrackMode::Mixed,
                        AudioTrackMode::Separate,
                        AudioTrackMode::MixedAndSeparate,
                    ],
                    Some(self.form.audio_tracks),
                    Message::AudioTracks,
                ))
                .push(button("Refresh microphones").on_press(Message::RefreshMicrophones));
            (
                card(audio.push(button("Refresh playback devices").on_press(Message::RefreshAudio))),
                card(column![
                    text("Shortcuts").size(22),
                    text(&self.shown.shortcut),
                    field("Save replay shortcut", &self.form.shortcut, Field::Shortcut),
                    text("Example: Ctrl+Shift+F9. Ctrl+S also saves a replay when Lith is focused.").size(13),
                ].spacing(10)),
            )
        };
        #[cfg(unix)]
        let (audio, shortcuts) = {
            let selected_microphone = match &self.pulse_microphones {
                Some(Ok(sources)) => sources
                    .iter()
                    .find(|source| source.id == self.form.microphone.source)
                    .cloned(),
                _ => None,
            };
            let mut audio = column![
                text("Audio").size(22),
                checkbox(self.form.audio)
                    .label("Record desktop audio")
                    .on_toggle(Message::Audio),
                field(
                    "PulseAudio playback monitor source",
                    &self.form.audio_source,
                    Field::AudioSource
                ),
                checkbox(self.form.microphone.enabled)
                    .label("Record microphone")
                    .on_toggle(Message::Microphone),
                checkbox(self.form.microphone.muted)
                    .label("Mute microphone")
                    .on_toggle_maybe(
                        self.form
                            .microphone
                            .enabled
                            .then_some(Message::MicrophoneMute)
                    ),
                column![
                    text("Microphone recording volume (0–100)").size(14),
                    text_input(
                        "Microphone recording volume (0–100)",
                        &self.form.microphone_volume
                    )
                    .on_input_maybe(
                        self.form
                            .microphone
                            .enabled
                            .then_some(|v| { Message::Field(Field::MicrophoneVolume, v) })
                    ),
                ]
                .spacing(5),
            ];
            audio = match &self.pulse_microphones {
                Some(Ok(sources)) if self.form.microphone.enabled => audio.push(
                    pick_list(sources.clone(), selected_microphone, |source| {
                        Message::Field(Field::MicrophoneSource, source.id)
                    })
                    .placeholder("Select a microphone"),
                ),
                Some(Ok(_)) => audio.push(text(format!(
                    "Microphone device · {} (enable recording to change)",
                    selected_microphone
                        .as_ref()
                        .map_or("Not selected", |source| source.id.as_str())
                ))),
                Some(Err(error)) => audio
                    .push(text(format!("Could not list microphones: {error}")))
                    .push(field(
                        "PulseAudio microphone source",
                        &self.form.microphone.source,
                        Field::MicrophoneSource,
                    )),
                None => audio.push(text("Finding microphones…")),
            };
            let application_list = match &self.audio_applications {
                Some(Ok(applications)) if applications.is_empty() => {
                    column![text("No active playback applications found.").size(13)]
                }
                Some(Ok(applications)) => {
                    let mut list = column![];
                    for application in applications {
                        list = list.push(
                            text(format!(
                                "{} · {} stream{}",
                                application.name,
                                application.streams.len(),
                                if application.streams.len() == 1 {
                                    ""
                                } else {
                                    "s"
                                }
                            ))
                            .size(14),
                        );
                    }
                    list
                }
                Some(Err(error)) => {
                    column![text(format!("Could not discover playback apps: {error}")).size(13)]
                }
                None => column![text("Discovering playback applications…").size(13)],
            };
            let audio = card(
                audio
                    .push(button("Refresh microphones").on_press(Message::RefreshPulseMicrophones))
                    .push(text("Audio tracks").size(14))
                    .push(pick_list(
                        [AudioTrackMode::Mixed, AudioTrackMode::Separate, AudioTrackMode::MixedAndSeparate],
                        Some(self.form.audio_tracks),
                        Message::AudioTracks,
                    ))
                    .push(text("Detected playback applications").size(14))
                    .push(application_list)
                    .push(button("Refresh applications").on_press(Message::RefreshApplications))
                    .push(text("Playback sources ending in .monitor are excluded from microphone selection.").size(13))
                    .spacing(10),
            );
            let shortcuts = card(
            column![
                text("Shortcuts").size(22),
                text(format!(
                    "Portal binding  ·  {}",
                    if self.shown.shortcut_hint.is_empty() {
                        "Unbound"
                    } else {
                        &self.shown.shortcut_hint
                    }
                )),
                text(&self.shown.shortcut).size(14),
                field("Requested shortcut", &self.form.shortcut, Field::Shortcut),
                text("CLI fallback: lith-client save").size(14),
            text("In Lith: Ctrl+1–3 switches pages. Ctrl+R toggles capture on Home. Ctrl+S saves a clip or settings.").size(13),
            ]
            .spacing(10),
        );
            (audio, shortcuts)
        };
        let storage = card(
            column![
                text("Storage").size(22),
                field("Output folder", &self.form.output, Field::Output),
                field("Clip filename prefix", &self.form.prefix, Field::Prefix),
                field(
                    "Export presets in MB (comma separated)",
                    &self.form.export_presets,
                    Field::ExportPresets
                ),
                text(format!(
                    "Live buffer  ·  {:.1} / {} MiB",
                    self.shown.buffer_bytes as f64 / 1048576.0,
                    BUFFER_BYTES / 1048576
                ))
                .size(14),
                text("Exports and active snapshots use additional storage.").size(13),
            ]
            .spacing(10),
        );
        let appearance = card(
            column![
                text("Appearance").size(22),
                text("Theme").size(14),
                pick_list(
                    ["System", "Dark", "Light"],
                    Some(self.form.mode.as_str()),
                    |s| Message::Mode(s.into())
                ),
                text("Accent").size(14),
                pick_list(
                    ["Lavender", "Blue", "Teal"],
                    Some(self.form.accent.as_str()),
                    |s| Message::Accent(s.into())
                ),
            ]
            .spacing(10),
        );
        let save = button(if self.saving {
            "Saving…"
        } else {
            "Save settings"
        })
        .padding([9, 14])
        .style(primary)
        .on_press_maybe((!self.saving).then_some(Message::Apply));
        column![
            row![
                container(heading("Settings", "Configure the next recording session"))
                    .width(Length::Fill),
                save,
            ]
            .spacing(10)
            .align_y(iced::Alignment::Center),
            self.feedback(),
            recording,
            pair(audio, shortcuts, width),
            pair(storage, appearance, width),
        ]
        .spacing(16)
        .padding(20)
        .width(Length::Fill)
        .into()
    }

    fn feedback(&self) -> Element<'_, Message> {
        let export = if let Some(progress) = &self.compression {
            format!("Smart Export · {}", progress.lock().unwrap())
        } else {
            self.compression_notice.clone()
        };
        let notice = if self.notice.is_empty() {
            &self.shown.notice
        } else {
            &self.notice
        };
        let mut messages = column![].spacing(6);
        for message in [notice, &export] {
            if !message.is_empty() {
                messages = messages.push(card(text(message.to_owned()).size(14)));
            }
        }
        messages.into()
    }
}

fn clip_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

fn clip_date(clip: &Clip) -> String {
    let age = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .saturating_sub(clip.date);
    let elapsed = if clip.date == 0 {
        "unknown date".into()
    } else if age < 60 {
        "just now".into()
    } else if age < 3600 {
        format!("{}m ago", age / 60)
    } else if age < 86400 {
        format!("{}h ago", age / 3600)
    } else {
        format!("{}d ago", age / 86400)
    };
    format!(
        "{} · {elapsed}",
        if clip.created { "Created" } else { "Modified" }
    )
}

fn heading<'a>(title: &'static str, subtitle: &'static str) -> Element<'a, Message> {
    column![text(title).size(32), text(subtitle).size(15)]
        .spacing(3)
        .into()
}

fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(18)
        .style(surface)
        .into()
}

fn surface(theme: &Theme) -> container::Style {
    let palette = theme.extended_palette();
    container::Style {
        background: Some(palette.background.weak.color.into()),
        border: Border {
            radius: 11.0.into(),
            width: 1.0,
            color: palette.background.neutral.color,
        },
        ..container::Style::default()
    }
}

fn primary(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = button::primary(theme, status);
    style.border.radius = 7.0.into();
    style
}

fn quiet(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = button::text(theme, status);
    style.border.radius = 7.0.into();
    if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        style.background = Some(theme.extended_palette().background.neutral.color.into());
    }
    style
}

fn pair<'a>(a: Element<'a, Message>, b: Element<'a, Message>, width: f32) -> Element<'a, Message> {
    if width < 600.0 {
        column![a, b].spacing(10).into()
    } else {
        row![a, b].spacing(10).into()
    }
}
